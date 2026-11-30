//! Vixen's Strobe: flashes of the gradient and intensity curve, on for half
//! of each cycle. A steady cycle is the library's Strobe; Advanced timing,
//! whose cycle and on time follow curves from flash to flash, and the mark
//! sources, whose cycle each mark sets, become a Pulse clip per flash.

use super::chase::{millis, span};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;

/// `StrobeSource`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    TimeInterval,
    /// Each mark's label is its cycle in ms.
    MarkCollection,
    /// Each mark's duration is its cycle.
    MarkCollectionLabelDuration,
}

/// `StrobeMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Simple,
    Advanced,
}

/// Where a cycle starts, in ms into the effect, and how long its flashes repeat.
struct Class {
    start: f64,
    cycle: f64,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let colors = cx.gradient("Colors");
    let cycle_time = cx.int("CycleTime", 150) as f64;
    let variation = cx.curve("CycleVariationCurve", VixenCurve::flat(100.0));
    // Vixen saves GroupLevel but never reads it.
    let _ = cx.int("GroupLevel", 0);
    let intensity = cx.curve(
        "IntensityCurve",
        VixenCurve(vec![(0.0, 0.0), (50.0, 100.0), (100.0, 0.0)]),
    );
    let on_time = cx.curve("OnTimeCurve", VixenCurve::flat(50.0));
    let mode = cx.choice("StrobeMode", Mode::Simple, |name| {
        Some(match name {
            "Simple" => Mode::Simple,
            "Advanced" => Mode::Advanced,
            _ => return None,
        })
    });
    let source = cx.choice("StrobeSource", Source::TimeInterval, |name| {
        Some(match name {
            "TimeInterval" => Source::TimeInterval,
            "MarkCollection" => Source::MarkCollection,
            "MarkCollectionLabelDuration" => Source::MarkCollectionLabelDuration,
            _ => return None,
        })
    });
    let shape = Value::Curve(intensity.normalized());
    let flash = |cx: &Context<'_>, start: f64, length: f64| {
        let whole = cx.clip(
            target,
            "Pulse",
            vec![
                ("gradient", Value::Gradient(colors.clone())),
                ("pulse_shape", shape.clone()),
            ],
        );
        span(cx, whole, start, length)
    };
    let duration = millis(cx.node.duration);

    if source == Source::TimeInterval {
        if cycle_time < 1.0 {
            cx.approximate("CycleTime 0: Vixen never advances; plays nothing");
            return Ok(Vec::new());
        }
        if mode == Mode::Simple {
            if cycle_time < 3.0 {
                cx.approximate("CycleTime: under the library's 3 ms");
            }
            return Ok(vec![cx.clip(
                target,
                "Strobe",
                vec![
                    ("colors", Value::Gradient(colors.clone())),
                    ("intensity_curve", shape.clone()),
                    ("cycle_time_ms", Value::Float(cycle_time)),
                ],
            )]);
        }
        // Advanced: each flash takes its cycle and on time from the curves
        // where it starts, on for its on time less Vixen's 1 ms.
        let mut clips = Vec::new();
        let mut start = 0.0;
        while start < duration {
            let at = start / duration * 100.0;
            let cycle = (1.0 + variation.at(at) * (cycle_time - 1.0) / 100.0).max(1.0);
            let on = cycle * on_time.at(at) / 100.0 - 1.0;
            if on > 0.0 {
                clips.push(flash(cx, start, on));
            }
            start += cycle;
        }
        return Ok(clips);
    }

    // Mark sources: the marks over the effect start cycles, the first one
    // also from the effect's start when it begins later; flashes restart at
    // each mark, and one that would run into the next mark is shortened.
    let Some(collection) = cx.mark_collection("MarkCollectionId") else {
        return Ok(Vec::new());
    };
    let begin = cx.node.start;
    let end = begin + cx.node.duration;
    let mut classes: Vec<Class> = Vec::new();
    let mut first = true;
    let mut unreadable = false;
    for (mark_start, mark_length, label) in &collection.marks {
        if *mark_start + *mark_length < begin || *mark_start > end {
            continue;
        }
        let cycle = match source {
            Source::MarkCollectionLabelDuration => millis(*mark_length).trunc(),
            _ => label.trim().parse::<i32>().map_or_else(
                |_| {
                    unreadable = true;
                    150.0
                },
                f64::from,
            ),
        };
        if first && *mark_start > begin {
            classes.push(Class { start: 0.0, cycle });
        }
        first = false;
        if *mark_start < begin {
            continue;
        }
        classes.push(Class {
            start: millis(*mark_start - begin),
            cycle,
        });
    }
    if unreadable {
        cx.approximate("MarkCollection: a label that is no number cycles at 150 ms");
    }
    let Some(last) = classes.last().map(|class| class.cycle) else {
        return Ok(Vec::new());
    };
    classes.push(Class {
        start: duration,
        cycle: last,
    });
    let mut clips = Vec::new();
    for pair in classes.windows(2) {
        let (class, next) = (&pair[0], &pair[1]);
        if class.cycle < 1.0 {
            cx.approximate("Mark cycle 0: Vixen never advances; plays nothing there");
            continue;
        }
        let mut start = class.start;
        while start < next.start && start < duration {
            let at = start / duration * 100.0;
            let share = if mode == Mode::Simple {
                0.5
            } else {
                on_time.at(at) / 100.0
            };
            let mut on = class.cycle * share;
            if start + on > next.start {
                on = (next.start - 1.0 - start) / 2.0;
            }
            if on - 1.0 > 0.0 {
                clips.push(flash(cx, start, on - 1.0));
            }
            start += class.cycle;
        }
    }
    Ok(clips)
}
