//! Playback invocations derived during the same admission transaction as
//! authored state; they cannot be edited independently afterwards.
use super::parameters::{ClipTiming, MarkOrigin, prepare_program_values};
use super::*;
use crate::effect::ParamValue;
use crate::sequence::AutomationTarget;
use crate::site::Member;
use crate::validation::{AdmissionProblem, ProjectValidationError, ValidationProblem, at};
use donder_language::SequenceTiming;
use donder_language::time::SampleTime;
use donder_language::values::Value;
use indexmap::IndexMap;
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use std::num::NonZeroU32;
use std::sync::Arc;

#[derive(Debug, Default)]
pub(in crate::project) struct ProjectInputs {
    pub(in crate::project) shows: IndexMap<ShowId, Arc<CompositionInputs>>,
    pub(super) layouts: IndexMap<crate::layout::LayoutId, super::geometry::LayoutGeometry>,
    pub(super) routes: Arc<super::patch::AdmittedRoutes>,
}

impl ProjectInputs {
    pub(in crate::project) fn admit(
        project: &DonderProject,
        previous: Option<&DonderProject>,
    ) -> Result<Self, ProjectValidationError> {
        // Sequences admit independently, so they are spread over the cores;
        // the indexed collect keeps project order, so the first problem in
        // that order wins.
        let defs_unchanged = previous.filter(|old| project.definitions_same_allocation(old));
        let admitted = project
            .objects::<crate::Sequence>()
            .collect::<Vec<_>>()
            .into_par_iter()
            .map(|(sequence_id, sequence)| {
                let id = ShowId::Sequence(sequence_id);
                if let Some(old) = defs_unchanged
                    && old
                        .get::<Sequence>(sequence_id)
                        .is_some_and(|s| std::ptr::eq(s, sequence))
                    && (project.same_derived(old)
                        || old
                            .sequence_derivations(sequence)
                            .iter()
                            .all(|key| project.derived(key) == old.derived(key)))
                {
                    return Ok((id, Arc::clone(&old.accepted_inputs.shows[&id])));
                }
                admit_sequence(project, previous, sequence_id, sequence)
                    .map(|inputs| (id, Arc::new(inputs)))
            })
            .collect::<Vec<_>>();
        let mut shows = IndexMap::new();
        for show in admitted {
            let (id, inputs) = show?;
            shows.insert(id, inputs);
        }
        if let Some(old) = defs_unchanged.filter(|old| {
            project.consoles.same_allocation(&old.consoles)
                && project.input_devices.same_allocation(&old.input_devices)
                && project.same_derived(old)
        }) {
            for (id, _) in project.objects::<Console>() {
                let show = ShowId::Console(id);
                shows.insert(show, Arc::clone(&old.accepted_inputs.shows[&show]));
            }
        } else {
            shows.extend(
                super::console::admit(project)?
                    .into_iter()
                    .map(|(id, inputs)| (id, Arc::new(inputs))),
            );
        }
        let layouts = if let Some(old) = previous.filter(|old| {
            project.layouts.same_allocation(&old.layouts)
                && project.fixtures.same_allocation(&old.fixtures)
        }) {
            old.accepted_inputs.layouts.clone()
        } else {
            super::geometry::admit(project, previous)?
        };
        let routes = if let Some(old) = previous.filter(|old| {
            project.root.same_allocation(&old.root)
                && project.controllers.same_allocation(&old.controllers)
                && project.fixtures.same_allocation(&old.fixtures)
                && project.layout_route_targets_unchanged_from(old)
        }) {
            Arc::clone(&old.accepted_inputs.routes)
        } else {
            Arc::new(super::patch::admit(project)?)
        };
        Ok(Self {
            shows,
            layouts,
            routes,
        })
    }
}

/// One sequence's clip and operator invocations.
fn admit_sequence(
    project: &DonderProject,
    previous: Option<&DonderProject>,
    sequence_id: crate::SequenceId,
    sequence: &Sequence,
) -> Result<CompositionInputs, ProjectValidationError> {
    let reusable = reusable_effect_inputs(project, previous, sequence_id, sequence);
    let mut clips = Vec::with_capacity(sequence.composition.clips.len());
    let clip_targets = super::automation::clip_targets(&sequence.composition);
    for clip in &sequence.composition.clips {
        let Some(effect) = clip.effect() else {
            continue;
        };
        let Some((start, duration)) = clip.timing() else {
            unreachable!("validation keeps a sequence's clips timed");
        };
        if let Some(invocation) = reusable.get(&clip.id).and_then(|(previous, invocation)| {
            std::sync::Arc::ptr_eq(previous, clip).then(|| std::sync::Arc::clone(invocation))
        }) {
            clips.push(Some(invocation));
            continue;
        }
        let id = &effect.definition;
        let definition = &project.reusable::<crate::ScriptDefinition>()[id];
        if effect.param_error.is_some() {
            clips.push(None);
            continue;
        }
        let Some(compiled) = definition.compiled() else {
            clips.push(None);
            continue;
        };
        let values = resolve_values(
            project,
            MarkOrigin::Authored(sequence),
            compiled,
            &effect.params,
            ClipTiming {
                start: crate::clock::sample_time(start),
                duration: crate::clock::sample_duration(duration),
            },
        );
        let mut automation = super::automation::admit_targets(
            &sequence.composition,
            Some((project, &sequence.audio)),
            definition.params(),
            clip_targets.get(&clip.id).cloned().unwrap_or_default(),
        )
        .map_err(at(sequence_id))?
        .into_vec();
        automation.extend(
            super::automation::own_curves(
                project,
                Some((
                    &sequence.audio,
                    crate::sample_time(start),
                    crate::sample_duration(duration),
                )),
                definition.params(),
                &effect.params,
            )
            .map_err(at(sequence_id))?,
        );
        let invocation = compiled
            .invoke(values.into_vec(), automation.into())
            .map_err(|error| {
                at(sequence_id)(invalid(AdmissionProblem::Binding(
                    Member::Clip(clip.id),
                    error,
                )))
            })?;
        clips.push(Some(std::sync::Arc::new(ClipInputs {
            invocation,
            live: Box::default(),
        })));
    }
    let mut operators = IndexMap::new();
    for node in &sequence.composition.graph.nodes {
        let CompositionGraphNodeKind::Operator(operator) = &node.kind else {
            continue;
        };
        let id = &operator.operator;
        let definition = &project.reusable::<crate::ScriptDefinition>()[id];
        if operator.param_error.is_some() {
            continue;
        }
        let Some(compiled) = definition.compiled() else {
            continue;
        };
        let values = resolve_values(
            project,
            MarkOrigin::Authored(sequence),
            compiled,
            &operator.params,
            ClipTiming {
                start: SampleTime::from_ticks(0),
                duration: crate::clock::sample_duration(&sequence.duration),
            },
        );
        let mut automation = super::automation::admit(
                &sequence.composition,
                Some((project, &sequence.audio)),
                definition.params(),
                |target| matches!(target, AutomationTarget::CompositionNodeParam { node_id, .. } if node_id == &node.id),
            ).map_err(at(sequence_id))?.into_vec();
        automation.extend(
            super::automation::own_curves(
                project,
                Some((
                    &sequence.audio,
                    SampleTime::default(),
                    crate::sample_duration(&sequence.duration),
                )),
                definition.params(),
                &operator.params,
            )
            .map_err(at(sequence_id))?,
        );
        let invocation = compiled
            .invoke(values.into_vec(), automation.into())
            .map_err(|error| {
                at(sequence_id)(invalid(AdmissionProblem::Binding(
                    Member::Node(node.id.clone()),
                    error,
                )))
            })?;
        operators.insert(node.id.clone(), invocation);
    }
    Ok(CompositionInputs {
        derivations: Default::default(),
        timing: admit_timing(sequence),
        clips: clips.into(),
        operators,
        operator_automations: IndexMap::new(),
    })
}

/// Validation proved the sequence's timing fits the playback clock.
fn admit_timing(sequence: &Sequence) -> SequenceTiming {
    fn proven<T>() -> T {
        unreachable!("validation proves the sequence's timing")
    }
    let frame_count = u32::try_from(sequence.frame_count()).unwrap_or_else(|_| proven());
    SequenceTiming::new(
        NonZeroU32::new(sequence.frame_rate).unwrap_or_else(proven),
        NonZeroU32::new(frame_count).unwrap_or_else(proven),
        NonZeroU32::new(crate::clock::sample_duration(&sequence.duration).as_ticks())
            .unwrap_or_else(proven),
    )
}

/// The program's values: every declared parameter's override or default,
/// then the enum options' fields.
pub(super) fn resolve_values(
    project: &DonderProject,
    marks: MarkOrigin<'_>,
    definition: &donder_language::surface::CheckedDefinition,
    overrides: &IndexMap<donder_language::values::Identifier, ParamValue>,
    timing: ClipTiming,
) -> Box<[Value]> {
    prepare_program_values(project, marks, definition, overrides, timing).into()
}

/// The previous admission's invocations of `sequence`'s clips, when every
/// input of a clip's invocation other than the clip itself is unchanged: the
/// definitions, the sequence's mark collections and its automation. A clip
/// that is still the same allocation then admits to the same invocation.
fn reusable_effect_inputs<'a>(
    project: &DonderProject,
    previous: Option<&'a DonderProject>,
    sequence_id: crate::SequenceId,
    sequence: &Sequence,
) -> std::collections::HashMap<
    crate::effect::ClipId,
    (
        &'a std::sync::Arc<crate::effect::Clip>,
        &'a std::sync::Arc<ClipInputs>,
    ),
> {
    let Some(previous) = previous else {
        return Default::default();
    };
    let (Some(before), Some(inputs)) = (
        previous.get::<crate::Sequence>(sequence_id),
        previous
            .accepted_inputs
            .shows
            .get(&ShowId::Sequence(sequence_id)),
    ) else {
        return Default::default();
    };
    if !project.definitions_same_allocation(previous)
        || before.composition.marks != sequence.composition.marks
        || !before
            .composition
            .clips
            .iter()
            .filter(|clip| clip.automation().is_some())
            .eq(sequence
                .composition
                .clips
                .iter()
                .filter(|clip| clip.automation().is_some()))
        || before.audio != sequence.audio
        || !project.same_derived(previous)
    {
        return Default::default();
    }
    before
        .composition
        .clips
        .iter()
        .filter(|clip| clip.effect().is_some())
        .zip(inputs.clips.iter())
        .filter_map(|(clip, inputs)| Some((clip.id, (clip, inputs.as_ref()?))))
        .collect()
}

pub(super) fn invalid(problem: AdmissionProblem) -> ValidationProblem {
    ValidationProblem::Admission(problem)
}
