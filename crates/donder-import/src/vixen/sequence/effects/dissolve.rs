//! Vixen's Dissolve: blocks of GroupLevel items light and go out, in random
//! or sequential order, as many as the dissolve curve says, each running its
//! gradient and level over the span it is lit. Vixen steps the count every
//! 25 ms; the likeness follows the curve smoothly. Mark modes dissolve once
//! per mark span (one clip each), or step the lit share at each mark.

use super::twinkle::{items, seed};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::{ClipSpec, Value};
use crate::vixen::sequence::values::{self, GradientLevel, VixenCurve, WHITE};
use donder_language::{values::Curve, values::CurvePoint};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    TimeInterval,
    MarkCollection,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkType {
    PerMark,
    PerMarkFill,
    PerMarkDissolve,
    MarkLabelValue,
    MarkLabelPixels,
}

/// Whether the curve only rises or only falls.
fn monotonic(curve: &VixenCurve) -> bool {
    let mut points = curve.0.clone();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    let steps: Vec<f64> = points
        .windows(2)
        .map(|pair| pair[1].1 - pair[0].1)
        .collect();
    steps.iter().all(|step| *step >= 0.0) || steps.iter().all(|step| *step <= 0.0)
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let both = cx.boolean("BothDirections", false);
    let color_per_step = cx.boolean("ColorPerStep", true);
    let pairs = cx.gradient_levels(
        "Colors",
        vec![GradientLevel {
            gradient: values::solid(WHITE),
            level: VixenCurve::flat(100.0),
        }],
    );
    let depth = cx.int("DepthOfEffect", 1);
    let together = cx.boolean("DirectionsTogether", false);
    // Vixen's default stores its points last first.
    let mut curve = cx.curve(
        "DissolveCurve",
        VixenCurve(vec![(100.0, 0.0), (0.0, 100.0)]),
    );
    curve.0.sort_by(|a, b| a.0.total_cmp(&b.0));
    let flip = cx.boolean("DissolveFlip", true);
    let mark_type = cx.choice("DissolveMarkType", MarkType::PerMark, |name| match name {
        "PerMark" => Some(MarkType::PerMark),
        "PerMarkFill" => Some(MarkType::PerMarkFill),
        "PerMarkDissolve" => Some(MarkType::PerMarkDissolve),
        "MarkLabelValue" => Some(MarkType::MarkLabelValue),
        "MarkLabelPixels" => Some(MarkType::MarkLabelPixels),
        _ => None,
    });
    // Unused by Vixen's renderer.
    let _method = cx.boolean("DissolveMethod", false);
    let mode = cx.choice("DissolveMode", Mode::TimeInterval, |name| match name {
        "TimeInterval" => Some(Mode::TimeInterval),
        "MarkCollection" => Some(Mode::MarkCollection),
        _ => None,
    });
    let enable_depth = cx.boolean("EnableDepth", false);
    let group_colors = cx.boolean("GroupColors", false);
    let group_level = cx.int("GroupLevel", 1).max(1);
    let random_color = cx.boolean("RandomColor", true);
    let random = cx.boolean("RandomDissolve", true);
    let starting = (cx.int("StartingNode", 1) - 1).max(0);
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let items = if enable_depth {
        items(cx, depth)
    } else {
        Value::Option("Pixels")
    };
    let seed = seed(cx);

    // Blocks move two at a time.
    let paired = if color_per_step {
        both && together
    } else {
        !(both && !together)
    };
    if paired {
        cx.approximate("Dissolve in pairs: groups light and go out one at a time");
    }

    let marks = match mode {
        Mode::TimeInterval => None,
        Mode::MarkCollection => {
            let start = cx.node.start;
            let end = start + cx.node.duration;
            cx.mark_collection("MarkCollectionId").map(|collection| {
                collection
                    .marks
                    .iter()
                    .filter(|(at, length, _)| *at + *length >= start && *at <= end)
                    .map(|(at, _, text)| (at.as_secs_f64() - start.as_secs_f64(), text.clone()))
                    .collect::<Vec<_>>()
            })
        }
    };
    let duration = cx.node.duration.as_secs_f64();
    let clip = |cx: &Context<'_>, pairs: &[GradientLevel], dissolve_curve: Curve, seed: f64| {
        cx.clip(
            target,
            "Dissolve",
            vec![
                (
                    "colors",
                    Value::Gradients(pairs.iter().map(|pair| pair.gradient.clone()).collect()),
                ),
                (
                    "levels",
                    Value::Curves(pairs.iter().map(|pair| pair.level.normalized()).collect()),
                ),
                ("dissolve_curve", Value::Curve(dissolve_curve)),
                ("items", items.clone()),
                ("group_level", Value::Int(group_level)),
                ("random_dissolve", Value::Bool(random)),
                ("starting_group", Value::Int(starting)),
                ("both_directions", Value::Bool(both)),
                ("dissolve_flip", Value::Bool(flip)),
                ("random_color", Value::Bool(random_color)),
                ("group_colors", Value::Bool(group_colors)),
                ("random_seed", Value::Float(seed)),
            ],
        )
    };
    let turning =
        || "DissolveCurve that turns: lit spans and the order groups go out are approximate";

    match marks {
        // A missing collection is one span over the effect.
        None if mode == Mode::TimeInterval || mark_type == MarkType::PerMark => {
            if !monotonic(&curve) {
                cx.approximate(turning());
            }
            Ok(vec![clip(cx, &pairs, curve.normalized(), seed)])
        }
        None => Ok(Vec::new()),
        Some(marks) if mark_type == MarkType::PerMark => {
            if !monotonic(&curve) {
                cx.approximate(turning());
            }
            // A full dissolve over each span between marks, its order and
            // colors drawn anew.
            let mut ends: Vec<f64> = marks.iter().map(|(at, _)| *at).collect();
            ends.push(duration);
            let mut specs: Vec<ClipSpec> = Vec::new();
            let mut from = 0.0_f64;
            for (index, end) in ends.into_iter().enumerate() {
                let (span_start, span_end) = (from.max(0.0), end.min(duration));
                from = end;
                if span_end <= span_start {
                    continue;
                }
                let span_seed = (seed + index as f64) % 1_000_000.0;
                let chosen: Vec<GradientLevel> = if color_per_step {
                    let pick = if random_color {
                        (span_seed as usize) % pairs.len()
                    } else {
                        index % pairs.len()
                    };
                    vec![pairs[pick].clone()]
                } else {
                    pairs.clone()
                };
                let mut spec = clip(cx, &chosen, curve.normalized(), span_seed);
                spec.start = cx.node.start + Duration::from_secs_f64(span_start);
                spec.duration = Duration::from_secs_f64(span_end - span_start);
                specs.push(spec);
            }
            Ok(specs)
        }
        Some(marks) => {
            // One step at the effect's start and at each later mark, lit
            // until the effect ends or a later step puts it out.
            let steps = marks.len();
            if steps < 1 {
                return Ok(Vec::new());
            }
            let blocks = match cx.target_node() {
                Some(node) => {
                    let count = if enable_depth && depth > 0 {
                        cx.targets.at_depth(node, depth as u32).len()
                    } else {
                        cx.targets.leaves(node).len()
                    };
                    (count as i64 + group_level - 1) / group_level
                }
                None => 1,
            }
            .max(1) as f64;
            let label = |text: &str| text.trim().parse::<i64>().unwrap_or(0) as f64;
            let spans = (steps as f64 - 1.0).max(1.0);
            let share = |index: usize, text: &str| -> f64 {
                let share = match mark_type {
                    MarkType::MarkLabelValue => (blocks * label(text) / 100.0).ceil() / blocks,
                    MarkType::MarkLabelPixels => label(text) / blocks,
                    MarkType::PerMarkFill => (index as f64 + 1.0) / spans,
                    MarkType::PerMarkDissolve => (steps as f64 - 1.0 - index as f64) / spans,
                    MarkType::PerMark => 1.0,
                };
                share.clamp(0.0, 1.0)
            };
            let mut points = Vec::new();
            for (index, (at, text)) in marks.iter().enumerate() {
                let position = if index == 0 {
                    0.0
                } else {
                    (at / duration).clamp(0.0, 1.0)
                };
                if let Some(last) = points.last().copied() {
                    let CurvePoint { value, .. } = last;
                    points.push(CurvePoint {
                        position: position as f32,
                        value,
                    });
                }
                points.push(CurvePoint {
                    position: position as f32,
                    value: share(index, text) as f32,
                });
            }
            if let Some(last) = points.last().copied() {
                points.push(CurvePoint {
                    position: 1.0,
                    value: last.value,
                });
            }
            Ok(vec![clip(cx, &pairs, Curve::linear(points), seed)])
        }
    }
}
