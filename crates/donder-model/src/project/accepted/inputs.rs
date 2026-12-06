//! Playback invocations derived during the same admission transaction as
//! authored state; they cannot be edited independently afterwards.
use super::parameters::{ClipTiming, MarkOrigin, prepare_program_values};
use super::*;
use crate::effect::ParamValue;
use crate::sequence::AutomationTarget;
use crate::site::Member;
use crate::validation::{AdmissionProblem, ProjectValidationError, ValidationProblem, at};
use donder_runtime_types::SampleTime;
use donder_runtime_types::SequenceTiming;
use donder_runtime_types::Value;
use indexmap::IndexMap;
use std::num::NonZeroU32;

#[derive(Debug, Default)]
pub(in crate::project) struct ProjectInputs {
    pub(super) shows: IndexMap<ShowId, CompositionInputs>,
    pub(super) layouts: IndexMap<crate::layout::LayoutId, super::geometry::LayoutGeometry>,
    pub(super) routes: super::patch::AdmittedRoutes,
}

impl ProjectInputs {
    pub(in crate::project) fn admit(
        project: &DonderProject,
        previous: Option<&DonderProject>,
    ) -> Result<Self, ProjectValidationError> {
        // Sequences admit independently, so they are spread over the cores
        // and kept in project order; the first problem in that order wins.
        let sequences = project.objects::<crate::Sequence>().collect::<Vec<_>>();
        let workers = std::thread::available_parallelism()
            .map_or(1, |count| count.get())
            .clamp(1, sequences.len().max(1));
        let admit_one = |index: usize| {
            let (sequence_id, sequence) = sequences[index];
            admit_sequence(project, previous, sequence_id, sequence)
                .map(|inputs| (ShowId::Sequence(sequence_id), inputs))
        };
        let next = std::sync::atomic::AtomicUsize::new(0);
        // One sequence, or one core, is admitted here without a thread.
        let mut admitted = if workers <= 1 {
            (0..sequences.len())
                .map(|index| (index, admit_one(index)))
                .collect::<Vec<_>>()
        } else {
            std::thread::scope(|scope| {
                let handles = (0..workers)
                    .map(|_| {
                        let (next, admit_one, count) = (&next, &admit_one, sequences.len());
                        scope.spawn(move || {
                            let mut done = Vec::new();
                            loop {
                                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if index >= count {
                                    return done;
                                }
                                done.push((index, admit_one(index)));
                            }
                        })
                    })
                    .collect::<Vec<_>>();
                handles
                    .into_iter()
                    .flat_map(|handle| {
                        handle
                            .join()
                            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                    })
                    .collect::<Vec<_>>()
            })
        };
        admitted.sort_by_key(|(index, _)| *index);
        let mut shows = IndexMap::new();
        for (_, show) in admitted {
            let (id, inputs) = show?;
            shows.insert(id, inputs);
        }
        shows.extend(super::console::admit(project)?);
        Ok(Self {
            shows,
            layouts: super::geometry::admit(project, previous)?,
            routes: super::patch::admit(project)?,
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
            clips.push(invocation);
            continue;
        }
        let id = &effect.definition;
        let definition = &project.reusable::<crate::ScriptDefinition>()[id];
        let values = resolve_values(
            project,
            MarkOrigin::Authored(sequence),
            definition.compiled(),
            &effect.params,
            ClipTiming {
                start: crate::clock::sample_time(start),
                duration: crate::clock::sample_duration(duration),
            },
        );
        let compiled = definition.compiled();
        let mut automation = super::automation::admit_targets(
            &sequence.composition,
            definition.params(),
            clip_targets.get(&clip.id).cloned().unwrap_or_default(),
        )
        .map_err(at(sequence_id))?
        .into_vec();
        automation.extend(
            super::automation::own_curves(project, definition.params(), &effect.params)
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
        clips.push(std::sync::Arc::new(ClipInputs {
            invocation,
            live: Box::default(),
        }));
    }
    let mut operators = IndexMap::new();
    for node in &sequence.composition.graph.nodes {
        let CompositionGraphNodeKind::Operator(operator) = &node.kind else {
            continue;
        };
        let id = &operator.operator;
        let definition = &project.reusable::<crate::ScriptDefinition>()[id];
        let values = resolve_values(
            project,
            MarkOrigin::Authored(sequence),
            definition.compiled(),
            &operator.params,
            ClipTiming {
                start: SampleTime::from_ticks(0),
                duration: crate::clock::sample_duration(&sequence.duration),
            },
        );
        let compiled = definition.compiled();
        let mut automation = super::automation::admit(
                &sequence.composition,
                definition.params(),
                |target| matches!(target, AutomationTarget::CompositionNodeParam { node_id, .. } if node_id == &node.id),
            ).map_err(at(sequence_id))?.into_vec();
        automation.extend(
            super::automation::own_curves(project, definition.params(), &operator.params)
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
    definition: &donder_language::compiler::CompiledDefinition,
    overrides: &IndexMap<donder_runtime_types::Identifier, ParamValue>,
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
        .map(|(clip, inputs)| (clip.id, (clip, inputs)))
        .collect()
}

pub(super) fn invalid(problem: AdmissionProblem) -> ValidationProblem {
    ValidationProblem::Admission(problem)
}
