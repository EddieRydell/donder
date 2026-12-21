//! Select Matching searches the admitted sequence without building an inspector
//! for each candidate. Results retain the seeds and follow document order.
use crate::{
    Focus, Workspace,
    dto::SequenceSelection,
    show::{Result, Show, duration, invalid},
};
use donder_model::data::{Clip, ClipContent, Id, Link, Placement, Value};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceClipTimeMatch {
    pub enabled: bool,
    pub tolerance_seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceClipParamMatch {
    pub name: String,
    pub tolerance: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceClipMatch {
    pub effect_type: bool,
    pub same_lane: bool,
    pub automations: bool,
    pub start: SequenceClipTimeMatch,
    pub end: SequenceClipTimeMatch,
    pub duration: SequenceClipTimeMatch,
}

impl Default for SequenceClipMatch {
    fn default() -> Self {
        Self {
            effect_type: true,
            same_lane: false,
            automations: false,
            start: Default::default(),
            end: Default::default(),
            duration: Default::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceClipMatchRequest {
    pub ids: Vec<usize>,
    pub criteria: SequenceClipMatch,
    pub params: Vec<SequenceClipParamMatch>,
}

fn within(a: &Value, b: &Value, tolerance: f64) -> bool {
    match (a, b) {
        (Value::Integer(x), Value::Integer(y)) => f64::from(x.abs_diff(*y)) <= tolerance,
        (Value::Float(x), Value::Float(y)) => (x - y).abs() <= tolerance as f32,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| within(a, b, tolerance))
        }
        _ => a == b,
    }
}

struct Attributes<'a> {
    times: [u64; 3],
    values: Vec<&'a Value>,
}

impl SequenceClipMatch {
    // Index the exact criteria first. The common effect-only search can then
    // select any number of seed clips without comparing every pair.
    fn key<'a>(&self, clip: &'a Clip) -> (Option<&'a Link>, Option<&'a Link>) {
        let effect = match &clip.content {
            ClipContent::Effect { effect, .. } if self.effect_type => Some(effect),
            _ => None,
        };
        (effect, self.same_lane.then_some(&clip.target))
    }
}

impl SequenceClipMatchRequest {
    fn attributes<'a>(&self, show: &'a Show<'_>, clip: &'a Clip) -> Result<Option<Attributes<'a>>> {
        let Placement::Timed { start, duration } = clip.placement else {
            return Err(invalid("Expected a timed sequence clip"));
        };
        let end = start
            .0
            .checked_add(duration.0)
            .ok_or_else(|| invalid("Invalid clip end"))?;
        let mut values = Vec::with_capacity(self.params.len());
        if !self.params.is_empty() {
            let ClipContent::Effect { effect, params, .. } = &clip.content else {
                return Ok(None);
            };
            let def = show
                .session
                .project
                .definition(effect, false)
                .map_err(|e| invalid(e.message))?;
            for filter in &self.params {
                let Some(parameter) = def.parameter(&filter.name) else {
                    return Ok(None);
                };
                let value = params
                    .iter()
                    .find(|(name, _)| name == &parameter.name)
                    .map(|(_, value)| value)
                    .or(parameter.default.as_ref())
                    .ok_or_else(|| invalid("Missing effect parameter"))?;
                values.push(value);
            }
        }
        Ok(Some(Attributes {
            times: [start.0, end, duration.0],
            values,
        }))
    }
}

impl Workspace {
    pub fn match_clips(
        &self,
        id: Id,
        request: &SequenceClipMatchRequest,
    ) -> Result<SequenceSelection> {
        let show = Show::open(
            self.session(),
            &Focus {
                object: Some(id),
                ..Default::default()
            },
        )?;
        if show.length.is_none() {
            return Err(invalid("Expected a sequence"));
        }
        let rules = &request.criteria;
        let tolerance = |rule: &SequenceClipTimeMatch| -> Result<u64> {
            let limit = duration(rule.tolerance_seconds)?;
            Ok(if rule.enabled { limit.0 } else { u64::MAX })
        };
        let limits = [
            tolerance(&rules.start)?,
            tolerance(&rules.end)?,
            tolerance(&rules.duration)?,
        ];
        if request
            .params
            .iter()
            .any(|p| !p.tolerance.is_finite() || p.tolerance < 0.)
        {
            return Err(invalid("Invalid parameter tolerance"));
        }
        let selected: BTreeSet<_> = request.ids.iter().copied().collect();
        let mut seeds: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for &id in &selected {
            let clip = show.clip(id)?;
            if let Some(attrs) = request.attributes(&show, clip)? {
                seeds.entry(rules.key(clip)).or_default().push(attrs);
            }
        }
        let mut ids = vec![];
        for (index, clip) in show.clips.iter().enumerate() {
            let id = index + 1;
            if selected.contains(&id) {
                ids.push(id);
                continue;
            }
            if !rules.automations && matches!(clip.content, ClipContent::Automation { .. }) {
                continue;
            }
            let Some(group) = seeds.get(&rules.key(clip)) else {
                continue;
            };
            let Some(attrs) = request.attributes(&show, clip)? else {
                continue;
            };
            // All tolerances must hold for the same seed.
            if group.iter().any(|seed| {
                seed.times
                    .into_iter()
                    .zip(attrs.times)
                    .zip(limits)
                    .all(|((a, b), limit)| a.abs_diff(b) <= limit)
                    && seed
                        .values
                        .iter()
                        .zip(&attrs.values)
                        .zip(&request.params)
                        .all(|((a, b), p)| within(a, b, p.tolerance))
            }) {
                ids.push(id);
            }
        }
        Ok(SequenceSelection::Clips { ids })
    }
}
