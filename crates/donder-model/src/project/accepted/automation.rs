//! Resolve authored automation to declaration slots during project admission.
use crate::composition::Composition;
use crate::effect::{ClipId, CurveValue, ParamValue};
use crate::project::DonderProject;
use crate::sequence::AutomationTarget;
use crate::validation::{AdmissionProblem, ValidationProblem};
use donder_language::surface::ParamDecl;
use donder_language::{
    AutomationBinding, AutomationSource, time::SampleDuration, time::SampleTime, values::Identifier,
};
use indexmap::IndexMap;

use std::collections::HashMap;
use std::sync::Arc;

/// The curve values among `overrides` that drive their parameters over the
/// invocation's own time, as an automation drives a parameter.
pub(super) fn own_curves(
    project: &DonderProject,
    window: Option<(&crate::SequenceAudio, SampleTime, SampleDuration)>,
    params: &[ParamDecl],
    overrides: &IndexMap<Identifier, ParamValue>,
) -> Result<Vec<AutomationBinding>, ValidationProblem> {
    let mut automation = Vec::new();
    for (index, param) in params.iter().enumerate() {
        let Some(value @ ParamValue::Curve(source)) = overrides.get(&param.name) else {
            continue;
        };
        if !value.follows_curve(param) {
            continue;
        }
        let curve = match source {
            CurveValue::Literal(curve) => curve.clone(),
            CurveValue::Audio(settings) => {
                let (audio, start, duration) =
                    window.unwrap_or_else(|| unreachable!("sequence only"));
                settings.playback(project, audio, start, duration)
            }
            CurveValue::Linked(id) => project.reusable::<crate::CurveDefinition>()[id]
                .curve
                .clone(),
        };
        automation.push(AutomationBinding {
            source: AutomationSource::Own(Arc::new(curve)),
            mapping: param.automation_mapping().unwrap_or_else(|| {
                unreachable!("validation proves a parameter that follows a curve is automatable")
            }),
            param_index: u16::try_from(index)
                .map_err(|_| ValidationProblem::Admission(AdmissionProblem::TooManyParams))?,
        });
    }
    Ok(automation)
}

/// Automations bound to the same target are merged into one curve, so playback
/// sees a single binding per target.
pub(super) fn admit(
    composition: &Composition,
    source: Option<(&DonderProject, &crate::SequenceAudio)>,
    params: &[ParamDecl],
    target: impl Fn(&AutomationTarget) -> bool,
) -> Result<Box<[AutomationBinding]>, ValidationProblem> {
    let mut targets = Vec::new();
    for binding in composition
        .clips
        .iter()
        .filter_map(|clip| clip.automation())
        .flat_map(|automation| &automation.bindings)
    {
        if target(&binding.target) && !targets.contains(&&binding.target) {
            targets.push(&binding.target);
        }
    }
    admit_targets(composition, source, params, targets)
}

/// Each clip's automated parameters in `composition`, in binding order, so
/// admitting every clip reads the bindings once instead of once per clip.
pub(super) fn clip_targets(composition: &Composition) -> HashMap<ClipId, Vec<&AutomationTarget>> {
    let mut targets = HashMap::<ClipId, Vec<&AutomationTarget>>::new();
    for binding in composition
        .clips
        .iter()
        .filter_map(|clip| clip.automation())
        .flat_map(|automation| &automation.bindings)
    {
        if let AutomationTarget::ClipParam { clip_id, .. } = &binding.target {
            let clip = targets.entry(*clip_id).or_default();
            if !clip.contains(&&binding.target) {
                clip.push(&binding.target);
            }
        }
    }
    targets
}

/// The automations of `targets`, distinct targets bound in `composition`.
pub(super) fn admit_targets(
    composition: &Composition,
    source: Option<(&DonderProject, &crate::SequenceAudio)>,
    params: &[ParamDecl],
    targets: Vec<&AutomationTarget>,
) -> Result<Box<[AutomationBinding]>, ValidationProblem> {
    targets
        .into_iter()
        .map(|target| {
            let name = target.param();
            fn proven<T>() -> T {
                unreachable!("validation proves an automated parameter is automatable")
            }
            let index = params
                .iter()
                .position(|param| &param.name == name)
                .unwrap_or_else(proven);
            let mapping = params[index].automation_mapping().unwrap_or_else(proven);
            let param_index = u16::try_from(index)
                .map_err(|_| ValidationProblem::Admission(AdmissionProblem::TooManyParams))?;
            let automation = composition
                .merged_automation(target, source)
                .unwrap_or_else(|| unreachable!("the target came from a binding"));
            let mut curve = automation.curve;
            curve
                .points
                .sort_by(|left, right| left.position.total_cmp(&right.position));
            Ok(AutomationBinding {
                source: AutomationSource::Curve {
                    start: crate::clock::sample_time(&automation.start),
                    duration: crate::clock::sample_duration(&automation.duration),
                    curve: Arc::new(curve),
                },
                mapping,
                param_index,
            })
        })
        .collect()
}
