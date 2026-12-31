use crate::composition::{Composition, CompositionGraphNodeId};
use crate::effect::{Clip, ClipContent, ClipId, CurveValue, ParamValue, Placement};
pub(crate) use crate::identity::SequenceId;
use donder_language::sampling::{sample_curve, sub_segment_tension};
use donder_language::values::Identifier;
use donder_language::{DonderDuration, DonderTime};
use donder_language::{values::Curve, values::CurvePoint};

#[derive(Clone, Debug, PartialEq)]
pub struct Sequence {
    pub description: Option<String>,
    pub duration: DonderDuration,
    pub frame_rate: u32,
    pub audio: SequenceAudio,
    pub composition: Composition,
}

impl Sequence {
    pub(crate) fn frame_count(&self) -> u128 {
        (self.duration.as_nanos() * u128::from(self.frame_rate))
            .div_ceil(u128::from(donder_language::NANOS_PER_SECOND))
    }
}

/// A curve that drives the parameters it binds while its clip plays.
#[derive(Clone, Debug, PartialEq)]
pub struct Automation {
    pub curve: crate::AutomationCurve,
    pub bindings: Vec<Binding>,
}

/// Well under one frame at any supported frame rate.
const CROP_TOLERANCE_SECONDS: f64 = 1e-4;

/// Automation curves hold normalized values that parameters map onto their
/// ranges.
pub(crate) fn curve_is_normalized(curve: &Curve) -> bool {
    curve
        .points
        .iter()
        .all(|point| (0.0..=1.0).contains(&point.value))
}

/// The part of a normalized `0..1` value a binding uses: 0 lands on `low` and
/// 1 on `high`, so a window of `0.0..0.7` caps the parameter at 70% of its
/// range and `low > high` inverts it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub low: f32,
    pub high: f32,
}

impl Window {
    pub const FULL: Self = Self {
        low: 0.0,
        high: 1.0,
    };

    pub fn is_normalized(self) -> bool {
        (0.0..=1.0).contains(&self.low) && (0.0..=1.0).contains(&self.high)
    }

    pub fn apply(self, value: f32) -> f32 {
        self.low + (self.high - self.low) * value
    }

    fn apply_to_curve(self, curve: &Curve) -> Curve {
        let tensions = if self.high < self.low {
            curve.tensions.iter().map(|&t| -t).collect()
        } else if self.high == self.low {
            vec![0.0; curve.tensions.len()]
        } else {
            curve.tensions.clone()
        };
        Curve {
            points: curve
                .points
                .iter()
                .map(|point| CurvePoint {
                    position: point.position,
                    value: self.apply(point.value),
                })
                .collect(),
            tensions,
        }
    }
}

impl Clip {
    fn end(&self) -> Option<core::time::Duration> {
        self.timing()
            .map(|(start, duration)| start.0.saturating_add(duration.0))
    }

    /// Whether both are timed and play at once.
    pub fn overlaps(&self, other: &Clip) -> bool {
        match (self.timing(), other.timing(), self.end(), other.end()) {
            (Some((start, _)), Some((other_start, _)), Some(end), Some(other_end)) => {
                start.0 < other_end && other_start.0 < end
            }
            _ => false,
        }
    }

    /// Move a timed clip's window over fixed content: an automation's points
    /// outside the window are dropped, and an edge that cuts through its curve
    /// gains a point holding the value it cut through.
    pub fn crop(&mut self, start: DonderTime, duration: DonderDuration) {
        let Placement::Timed {
            start: old_start,
            duration: old_duration,
        } = &mut self.placement
        else {
            return;
        };
        if let ClipContent::Automation(automation) = &mut self.content
            && let crate::AutomationCurve::Manual(curve) = &mut automation.curve
        {
            *curve = crop_curve(
                curve,
                (old_start.0.as_secs_f64(), old_duration.0.as_secs_f64()),
                (start.0.as_secs_f64(), duration.0.as_secs_f64()),
            );
        }
        *old_start = start;
        *old_duration = duration;
    }

    /// Keep the part of a timed clip before `at` and return the part after it
    /// as clip `id`. Each half keeps its part of the curves that the effect's
    /// parameters follow, so the halves play as the whole did.
    pub fn split_off(
        &mut self,
        at: DonderTime,
        id: ClipId,
        project: &crate::DonderProject,
    ) -> Option<Clip> {
        let (start, end) = (self.timing()?.0.clone(), self.end()?);
        if at.0 <= start.0 || at.0 >= end {
            return None;
        }
        let window = (start.0.as_secs_f64(), (end - start.0).as_secs_f64());
        let mut right = self.clone();
        right.id = id;
        right.crop(at.clone(), DonderDuration(end - at.0));
        self.crop(start.clone(), DonderDuration(at.0 - start.0));
        right.crop_followed_curves(project, window);
        self.crop_followed_curves(project, window);
        Some(right)
    }

    /// Cut the curves its effect's parameters follow, which ran over
    /// `window`, in seconds, to the clip's own window.
    fn crop_followed_curves(&mut self, project: &crate::DonderProject, window: (f64, f64)) {
        let Some((start, duration)) = self.timing() else {
            return;
        };
        let to = (start.0.as_secs_f64(), duration.0.as_secs_f64());
        let Some(effect) = self.effect_mut() else {
            return;
        };
        let Some(definition) = project.get::<crate::ScriptDefinition>(effect.definition) else {
            return;
        };
        for param in definition.params() {
            let Some(value) = effect.params.get_mut(&param.name) else {
                continue;
            };
            let curve = match &*value {
                ParamValue::Curve(CurveValue::Literal(curve)) if value.follows_curve(param) => {
                    curve.clone()
                }
                ParamValue::Curve(CurveValue::Linked(id)) if value.follows_curve(param) => {
                    match project.reusable::<crate::CurveDefinition>().get(id) {
                        Some(definition) => definition.curve.clone(),
                        None => continue,
                    }
                }
                _ => continue,
            };
            *value = ParamValue::Curve(CurveValue::Literal(crop_curve(&curve, window, to)));
        }
    }
}

impl Automation {
    /// The binding of `target`, when the automation drives it.
    pub fn binding(&self, target: &AutomationTarget) -> Option<&Binding> {
        self.bindings
            .iter()
            .find(|binding| &binding.target == target)
    }

    /// Drive `target` through `window`, in place of any binding it had.
    pub fn bind(&mut self, target: AutomationTarget, window: Window) {
        self.bindings.retain(|binding| binding.target != target);
        self.bindings.push(Binding { target, window });
    }

    /// The curve as `target` sees it, through the window of its binding.
    fn windowed_curve(
        &self,
        target: &AutomationTarget,
        source: Option<(&crate::DonderProject, &SequenceAudio)>,
        start: donder_language::time::SampleTime,
        duration: donder_language::time::SampleDuration,
    ) -> Option<Curve> {
        let binding = self.binding(target)?;
        let generated;
        let curve = match &self.curve {
            crate::AutomationCurve::Manual(curve) => curve,
            crate::AutomationCurve::Audio(settings) => {
                let (project, audio) = source?;
                generated = settings.playback(project, audio, start, duration);
                &generated
            }
        };
        Some(binding.window.apply_to_curve(curve))
    }
}

/// `curve` over the window `(start, duration)`, in seconds, cropped to the
/// window `to`. GUI timing passes through f32 seconds, so an edge that did not
/// move can shift slightly: points this close to an edge stay inside it.
fn crop_curve(curve: &Curve, (old_start, old_duration): (f64, f64), to: (f64, f64)) -> Curve {
    if curve.points.is_empty() {
        return Curve::linear(Vec::new());
    }
    let (new_start, new_duration) = to;
    let new_end = new_start + new_duration;
    let (inner_start, inner_end) = (
        new_start - CROP_TOLERANCE_SECONDS,
        new_end + CROP_TOLERANCE_SECONDS,
    );
    let time = |position: f32| old_start + f64::from(position) * old_duration;
    let value_at =
        |seconds: f64| sample_curve(curve, ((seconds - old_start) / old_duration) as f32);
    let cut_left = curve
        .points
        .iter()
        .any(|point| time(point.position) < inner_start);
    let cut_right = curve
        .points
        .iter()
        .any(|point| time(point.position) > inner_end);
    let kept: Vec<(usize, f64, f32)> = curve
        .points
        .iter()
        .enumerate()
        .map(|(index, point)| (index, time(point.position), point.value))
        .filter(|(_, seconds, _)| (inner_start..=inner_end).contains(seconds))
        .collect();
    let mut points: Vec<(f64, f32)> = Vec::with_capacity(kept.len() + 2);
    let mut tensions: Vec<f32> = Vec::with_capacity(kept.len() + 1);

    let add_left = cut_left
        && kept
            .first()
            .is_none_or(|(_, seconds, _)| *seconds > new_start);
    let add_right = cut_right && kept.last().is_none_or(|(_, seconds, _)| *seconds < new_end);

    if let (Some(&(first_idx, first_time, _)), Some(&(last_idx, last_time, _))) =
        (kept.first(), kept.last())
    {
        if add_left {
            points.push((new_start, value_at(new_start)));
            let tension = if first_idx > 0 {
                let prev_time = time(curve.points[first_idx - 1].position);
                let span = first_time - prev_time;
                if span > 0.0 {
                    let u = ((new_start - prev_time) / span).clamp(0.0, 1.0) as f32;
                    sub_segment_tension(curve.segment_tension(first_idx - 1), u, 1.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            tensions.push(tension);
        }
        for (slot, &(index, seconds, value)) in kept.iter().enumerate() {
            if slot > 0 {
                tensions.push(curve.segment_tension(index - 1));
            }
            points.push((seconds, value));
        }
        if add_right {
            let tension = if last_idx + 1 < curve.points.len() {
                let next_time = time(curve.points[last_idx + 1].position);
                let span = next_time - last_time;
                if span > 0.0 {
                    let u = ((new_end - last_time) / span).clamp(0.0, 1.0) as f32;
                    sub_segment_tension(curve.segment_tension(last_idx), 0.0, u)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            tensions.push(tension);
            points.push((new_end, value_at(new_end)));
        }
    } else if add_left && add_right {
        // Both crop edges fall inside one segment (no points in between).
        let left_idx = curve
            .points
            .iter()
            .rposition(|point| time(point.position) < inner_start);
        let tension = match left_idx {
            Some(idx) if idx + 1 < curve.points.len() => {
                let t0 = time(curve.points[idx].position);
                let t1 = time(curve.points[idx + 1].position);
                let span = t1 - t0;
                if span > 0.0 {
                    let u0 = ((new_start - t0) / span).clamp(0.0, 1.0) as f32;
                    let u1 = ((new_end - t0) / span).clamp(0.0, 1.0) as f32;
                    sub_segment_tension(curve.segment_tension(idx), u0, u1)
                } else {
                    0.0
                }
            }
            _ => 0.0,
        };
        points.push((new_start, value_at(new_start)));
        tensions.push(tension);
        points.push((new_end, value_at(new_end)));
    } else if add_left {
        points.push((new_start, value_at(new_start)));
    } else if add_right {
        points.push((new_end, value_at(new_end)));
    }

    Curve {
        points: points
            .into_iter()
            .map(|(seconds, value)| CurvePoint {
                position: ((seconds - new_start) / new_duration).clamp(0.0, 1.0) as f32,
                value,
            })
            .collect(),
        tensions,
    }
}

/// Every automation bound to one target, merged into a single curve.
pub struct MergedAutomation {
    pub(crate) start: DonderTime,
    pub(crate) duration: DonderDuration,
    pub(crate) curve: Curve,
}

impl Composition {
    /// The value its clip or operator node gives the parameter `target`
    /// addresses, when it gives one.
    pub fn param_value(&self, target: &AutomationTarget) -> Option<&crate::ParamValue> {
        match target {
            AutomationTarget::ClipParam { clip_id, param } => {
                self.clip(*clip_id)?.effect()?.params.get(param)
            }
            AutomationTarget::CompositionNodeParam { node_id, param } => {
                match &self
                    .graph
                    .nodes
                    .iter()
                    .find(|node| &node.id == node_id)?
                    .kind
                {
                    crate::CompositionGraphNodeKind::Operator(operator) => {
                        operator.params.get(param)
                    }
                    _ => None,
                }
            }
        }
    }

    /// The timedautomations bound to `target`, merged. Automations bound to one
    /// target never overlap. Before the first, the merged curve holds its
    /// first value, and each gap holds the value the previous one ended on.
    pub fn merged_automation(
        &self,
        target: &AutomationTarget,
        source: Option<(&crate::DonderProject, &SequenceAudio)>,
    ) -> Option<MergedAutomation> {
        // Each automation's timing, with its curve through its own window.
        let mut clips = self
            .clips
            .iter()
            .filter_map(|clip| {
                let (start, duration) = clip.timing()?;
                Some((
                    start,
                    duration,
                    clip.automation()?.windowed_curve(
                        target,
                        source,
                        crate::sample_time(start),
                        crate::sample_duration(duration),
                    )?,
                ))
            })
            .collect::<Vec<_>>();
        if let [(start, duration, curve)] = clips.as_slice() {
            return Some(MergedAutomation {
                start: (*start).clone(),
                duration: (*duration).clone(),
                curve: curve.clone(),
            });
        }
        clips.sort_by_key(|(start, ..)| start.0);
        let start = clips.first()?.0.0;
        let end = clips
            .iter()
            .map(|(start, duration, _)| start.0.saturating_add(duration.0))
            .max()?;
        let span = (end - start).as_secs_f64();
        let position =
            |seconds: f64| ((seconds - start.as_secs_f64()) / span).clamp(0.0, 1.0) as f32;
        let last = clips.len() - 1;
        let mut points = Vec::new();
        let mut tensions = Vec::new();
        let mut push_point = |point: CurvePoint, tension: f32| {
            if !points.is_empty() {
                tensions.push(tension);
            }
            points.push(point);
        };
        let mut held = None;
        for (index, (clip_start, clip_duration, curve)) in clips.iter().enumerate() {
            if curve.points.is_empty() {
                continue;
            }
            let clip_start = clip_start.0.as_secs_f64();
            let clip_duration = clip_duration.0.as_secs_f64();
            if index > 0 {
                let start_position = position(clip_start);
                if let Some(value) = held {
                    push_point(
                        CurvePoint {
                            position: start_position,
                            value,
                        },
                        0.0,
                    );
                }
                push_point(
                    CurvePoint {
                        position: start_position,
                        value: sample_curve(curve, 0.0),
                    },
                    0.0,
                );
            }
            for (point_index, point) in curve.points.iter().enumerate() {
                let incoming = if point_index == 0 {
                    0.0
                } else {
                    curve.segment_tension(point_index - 1)
                };
                push_point(
                    CurvePoint {
                        position: position(clip_start + f64::from(point.position) * clip_duration),
                        value: point.value,
                    },
                    incoming,
                );
            }
            if index < last {
                let value = sample_curve(curve, 1.0);
                push_point(
                    CurvePoint {
                        position: position(clip_start + clip_duration),
                        value,
                    },
                    0.0,
                );
                held = Some(value);
            }
        }
        Some(MergedAutomation {
            start: DonderTime(start),
            duration: DonderDuration(end - start),
            curve: Curve { points, tensions },
        })
    }
}

impl MergedAutomation {
    /// The automation over a target's time range, with target-relative positions.
    /// Preserve coincident points: they encode steps, and the last point wins at a boundary.
    pub fn curve_in_range(&self, start: &DonderTime, duration: &DonderDuration) -> Curve {
        let automation_duration = self.duration.as_seconds_f64().max(f64::EPSILON);
        let range_duration = duration.as_seconds_f64().max(f64::EPSILON);
        let start_position =
            (start.as_seconds_f64() - self.start.as_seconds_f64()) / automation_duration;
        let end_position = start_position + range_duration / automation_duration;
        let mut points = vec![CurvePoint {
            position: 0.0,
            value: sample_curve(&self.curve, start_position as f32),
        }];
        let mut tensions = Vec::new();
        let kept: Vec<(usize, f32, f32)> = self
            .curve
            .points
            .iter()
            .enumerate()
            .filter_map(|(index, point)| {
                let position = ((f64::from(point.position) - start_position) * automation_duration
                    / range_duration) as f32;
                (position > 0.0 && position <= 1.0).then_some((index, position, point.value))
            })
            .collect();

        if let (Some(&(first_idx, _, _)), Some(&(last_idx, last_rel_pos, _))) =
            (kept.first(), kept.last())
        {
            let first_tension = if first_idx > 0 {
                let p0 = f64::from(self.curve.points[first_idx - 1].position);
                let p1 = f64::from(self.curve.points[first_idx].position);
                if p0 < start_position && start_position < p1 {
                    let u = ((start_position - p0) / (p1 - p0)).clamp(0.0, 1.0) as f32;
                    sub_segment_tension(self.curve.segment_tension(first_idx - 1), u, 1.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            tensions.push(first_tension);
            for (slot, &(index, position, value)) in kept.iter().enumerate() {
                if slot > 0 {
                    tensions.push(self.curve.segment_tension(index - 1));
                }
                points.push(CurvePoint { position, value });
            }
            if last_rel_pos < 1.0 {
                let end_tension = if last_idx + 1 < self.curve.points.len() {
                    let p0 = f64::from(self.curve.points[last_idx].position);
                    let p1 = f64::from(self.curve.points[last_idx + 1].position);
                    if p0 < end_position && end_position < p1 {
                        let u = ((end_position - p0) / (p1 - p0)).clamp(0.0, 1.0) as f32;
                        sub_segment_tension(self.curve.segment_tension(last_idx), 0.0, u)
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                tensions.push(end_tension);
                points.push(CurvePoint {
                    position: 1.0,
                    value: sample_curve(&self.curve, end_position as f32),
                });
            }
        } else {
            let span_tension = self
                .curve
                .points
                .windows(2)
                .enumerate()
                .find_map(|(idx, pair)| {
                    let p0 = f64::from(pair[0].position);
                    let p1 = f64::from(pair[1].position);
                    (p0 <= start_position && end_position <= p1 && p1 > p0).then(|| {
                        let u0 = ((start_position - p0) / (p1 - p0)).clamp(0.0, 1.0) as f32;
                        let u1 = ((end_position - p0) / (p1 - p0)).clamp(0.0, 1.0) as f32;
                        sub_segment_tension(self.curve.segment_tension(idx), u0, u1)
                    })
                })
                .unwrap_or(0.0);
            tensions.push(span_tension);
            points.push(CurvePoint {
                position: 1.0,
                value: sample_curve(&self.curve, end_position as f32),
            });
        }
        Curve { points, tensions }
    }
}

/// An automation's drive of one parameter, through a window of its curve.
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub target: AutomationTarget,
    pub window: Window,
}

/// A parameter an automation drives or a console's `Set` sets: of a clip, or of
/// an operator node of the composition graph.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum AutomationTarget {
    ClipParam {
        clip_id: ClipId,
        param: Identifier,
    },
    CompositionNodeParam {
        node_id: CompositionGraphNodeId,
        param: Identifier,
    },
}

impl AutomationTarget {
    pub fn param(&self) -> &Identifier {
        match self {
            Self::ClipParam { param, .. } | Self::CompositionNodeParam { param, .. } => param,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SequenceAudio {
    None,
    Asset(AssetId),
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct AssetId(pub u32);
