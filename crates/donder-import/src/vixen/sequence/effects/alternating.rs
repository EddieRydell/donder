//! Vixen's Alternating: blocks of GroupLevel items take the gradient and
//! level pairs in turn, shifting IntervalSkipCount pairs each interval: a
//! fixed interval, the whole effect, or the spans between a mark
//! collection's marks. Version 1 files store two colors (each a static color
//! and level or a gradient and curve) which Vixen's migration turns into a
//! list, the second color first.

use super::twinkle::items;
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{self, GradientLevel, VixenCurve};
use donder_language::{values::Color, values::Gradient};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    TimeInterval,
    MarkCollection,
}

/// One color of a version 1 effect.
fn old_pair(cx: &mut Context<'_>, n: u8) -> GradientLevel {
    let is_static = cx.boolean(&format!("StaticColor{n}"), false);
    if is_static {
        let color = cx.rgb(&format!("Color{n}"), Color::BLACK);
        let level = cx.double(&format!("Level{n}"), 0.0) * 100.0;
        GradientLevel {
            gradient: values::solid(color),
            level: VixenCurve::flat(level),
        }
    } else {
        GradientLevel {
            gradient: cx.gradient(&format!("ColorGradient{n}")),
            level: cx.curve(
                &format!("Curve{n}"),
                VixenCurve(vec![(0.0, 0.0), (100.0, 100.0)]),
            ),
        }
    }
}

fn red_lime() -> Vec<GradientLevel> {
    [[255, 0, 0], [0, 255, 0]]
        .into_iter()
        .map(|rgb| GradientLevel {
            gradient: values::solid(Color::from_bytes(rgb)),
            level: VixenCurve::flat(100.0),
        })
        .collect()
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let old = cx.version < 2;
    let mode = cx.choice("AlternatingMode", Mode::TimeInterval, |name| match name {
        "TimeInterval" => Some(Mode::TimeInterval),
        "MarkCollection" => Some(Mode::MarkCollection),
        _ => None,
    });
    let (pairs, enable_static, group_level, skip) = if old {
        // Version 1, as Vixen's migration reads it.
        let pairs = vec![old_pair(cx, 2), old_pair(cx, 1)];
        let enable = cx.boolean("Enable", false);
        (pairs, !enable, cx.int("GroupEffect", 0), 1)
    } else {
        let pairs = cx.gradient_levels("Colors", red_lime());
        (
            pairs,
            cx.boolean("EnableStatic", false),
            cx.int("GroupLevel", 1),
            cx.int("IntervalSkipCount", 1),
        )
    };
    let depth = cx.int("DepthOfEffect", 0);
    let enable_depth = cx.boolean("EnableDepth", false);
    let interval = cx.int("Interval", 500);
    let marks = cx.mark_collection("MarkCollectionId").map(|marks| marks.id);
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let items = if enable_depth {
        items(cx, depth)
    } else {
        Value::Option("Pixels")
    };
    let group_level = group_level.max(1);
    let (gradients, levels): (Vec<Gradient>, Vec<_>) = pairs
        .into_iter()
        .map(|pair| (pair.gradient, pair.level.normalized()))
        .unzip();
    let timing = match (mode, marks) {
        (Mode::MarkCollection, Some(_)) => Value::Option("Marks"),
        // Vixen plays a missing collection as one interval.
        (Mode::MarkCollection, None) => Value::Option("Static"),
        (Mode::TimeInterval, _) if enable_static => Value::Option("Static"),
        (Mode::TimeInterval, _) => {
            if interval <= 0 {
                return Ok(Vec::new());
            }
            Value::Variant(
                "Interval",
                vec![("interval_ms", Value::Float(interval as f64))],
            )
        }
    };
    // Vixen counts only the marks that reach into the effect; the library
    // counts every mark, so the pairs turn back by the marks before them.
    let (gradients, levels) = match cx.mark_collection("MarkCollectionId") {
        Some(collection) if mode == Mode::MarkCollection => {
            let start = cx.node.start;
            let before = collection
                .marks
                .iter()
                .filter(|(at, length, _)| *at + *length < start)
                .count() as i64;
            let shift = (before * skip).rem_euclid(gradients.len() as i64) as usize;
            let (mut gradients, mut levels) = (gradients, levels);
            gradients.rotate_right(shift);
            levels.rotate_right(shift);
            (gradients, levels)
        }
        _ => (gradients, levels),
    };
    let clip = cx.clip(
        target,
        "Alternating",
        vec![
            ("colors", Value::Gradients(gradients)),
            ("levels", Value::Curves(levels)),
            ("timing", timing),
            ("beats", Value::Marks(marks)),
            ("items", items),
            ("group_level", Value::Int(group_level)),
            ("interval_skip_count", Value::Int(skip)),
        ],
    );
    Ok(vec![clip])
}
