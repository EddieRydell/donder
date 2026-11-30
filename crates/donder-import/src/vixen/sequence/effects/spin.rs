//! Vixen's Spin: pulses start around the target's items at an even speed,
//! revolution after revolution, the last ending with the effect. Pixel items
//! become the library's Spin; items that are fixtures or groups of unequal
//! size become a Pulse clip per pulse. Items, colors and the background
//! level work as Chase's.

use super::chase::{
    ColorHandling, Items, Selection, background, color_at, millis, plan, ramp, slice, span,
};
use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{WHITE, solid};

/// `SpinSpeedFormat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Speed {
    RevolutionCount,
    RevolutionFrequency,
    FixedTime,
}

/// `SpinPulseLengthFormat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PulseLength {
    FixedTime,
    PercentageOfRevolution,
    EvenlyDistributedAcrossSegments,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let gradient = cx.gradient("ColorGradient");
    let handling = cx.choice(
        "ColorHandling",
        ColorHandling::StaticColor,
        ColorHandling::parse,
    );
    let default_level = cx.double("DefaultLevel", 0.0);
    let depth = cx.int("DepthOfEffect", 0);
    // Before EnableDefaultLevel existed a default level above zero applied.
    let enable_default = match cx.text("EnableDefaultLevel") {
        Some(_) => cx.boolean("EnableDefaultLevel", false),
        None => default_level > 0.0,
    };
    let pulse = cx.curve("PulseCurve", ramp());
    let pulse_length = cx.choice(
        "PulseLengthFormat",
        PulseLength::EvenlyDistributedAcrossSegments,
        |name| {
            Some(match name {
                "FixedTime" => PulseLength::FixedTime,
                "PercentageOfRevolution" => PulseLength::PercentageOfRevolution,
                "EvenlyDistributedAcrossSegments" => PulseLength::EvenlyDistributedAcrossSegments,
                _ => return None,
            })
        },
    );
    let overlap = cx.int("PulseOverlap", 0) as f64;
    let percentage = cx.int("PulsePercentage", 10) as f64;
    let pulse_time = cx.int("PulseTime", 100) as f64;
    let reverse = cx.boolean("ReverseSpin", false);
    let revolution_count = cx.double("RevolutionCount", 3.0);
    let frequency = cx.double("RevolutionFrequency", 2.0);
    let revolution_time = cx.int("RevolutionTime", 500) as f64;
    let speed = cx.choice("SpeedFormat", Speed::RevolutionCount, |name| {
        Some(match name {
            "RevolutionCount" => Speed::RevolutionCount,
            "RevolutionFrequency" => Speed::RevolutionFrequency,
            "FixedTime" => Speed::FixedTime,
            _ => return None,
        })
    });
    // An empty static color reads as white.
    let empty = contract::field(cx.data, "StaticColor")
        .and_then(|color| contract::text(color, "state"))
        .is_some_and(|state| state.trim() == "0");
    let static_color = if empty {
        WHITE
    } else {
        cx.color("StaticColor", WHITE)
    };
    let selection = cx.choice("TargetNodeSelection", Selection::Group, Selection::parse);
    let plans = plan(cx, depth, selection)?;

    let duration = millis(cx.node.duration);
    let shape = Value::Curve(pulse.normalized());
    let mut clips = Vec::new();
    if enable_default && default_level > 0.0 {
        clips.extend(background(
            cx,
            &plans,
            handling,
            &gradient,
            static_color,
            default_level,
        ));
    }
    for plan in &plans {
        let count = match plan {
            Items::Pixels { count, .. } => *count,
            Items::Fixtures(fixtures) => fixtures.len(),
        };
        let n = count as f64;
        // `Spin.cs` `DoRendering`: the pulse's constant and per-revolution
        // parts, the revolution time and the pulse time, in ms.
        let (constant, fraction) = match pulse_length {
            PulseLength::FixedTime if overlap == 0.0 => (pulse_time, 0.0),
            PulseLength::FixedTime => ((duration / n + overlap).min(duration - 1.0), 0.0),
            PulseLength::PercentageOfRevolution => (0.0, percentage / 100.0),
            PulseLength::EvenlyDistributedAcrossSegments => (0.0, 1.0 / n),
        };
        let revolution = match speed {
            Speed::RevolutionCount => {
                let turns = revolution_count + fraction - 1.0 / n;
                let turns = if turns > 0.0 {
                    turns
                } else if revolution_count > 0.0 {
                    revolution_count
                } else {
                    1.0
                };
                (duration - constant) / turns
            }
            Speed::RevolutionFrequency => 1000.0 / frequency,
            Speed::FixedTime => revolution_time,
        };
        let pulse_ms = constant + revolution * fraction;
        if !(revolution > 0.0 && revolution.is_finite() && pulse_ms > 0.0) {
            cx.approximate("Spin speed: no revolution time; plays nothing");
            continue;
        }
        // Item k's color: where the head is when its pulse starts.
        let across = |item: usize| {
            let at = if reverse {
                (item as f64 + 1.0) / n
            } else {
                item as f64 / n
            };
            color_at(&gradient, at)
        };
        match plan {
            // One item never hands over: one pulse.
            Items::Pixels {
                target, count: 1, ..
            } => {
                let colors = match handling {
                    ColorHandling::StaticColor => solid(static_color),
                    ColorHandling::GradientForEachPulse => gradient.clone(),
                    ColorHandling::GradientThroughWholeEffect => {
                        slice(&gradient, 0.0, (pulse_ms / duration).min(1.0))
                    }
                    ColorHandling::ColorAcrossItems => {
                        solid(color_at(&gradient, if reverse { 1.0 } else { 0.0 }))
                    }
                };
                let whole = cx.clip(
                    *target,
                    "Pulse",
                    vec![
                        ("gradient", Value::Gradient(colors)),
                        ("pulse_shape", shape.clone()),
                    ],
                );
                clips.push(span(cx, whole, 0.0, pulse_ms));
            }
            Items::Pixels {
                target, group_size, ..
            } => {
                // In turns: the pulse's width, the head's whole travel, and
                // the turns over which pulses start.
                let width = pulse_ms / revolution;
                let travel = duration / revolution;
                let revolutions = travel - width + 1.0 / n;
                if speed != Speed::RevolutionCount
                    && ((travel - width) * n)
                        .fract()
                        .min(1.0 - ((travel - width) * n).fract())
                        > 1e-3
                {
                    cx.approximate("SpeedFormat: a pulse may start just before the end, cut off");
                }
                if !(0.01..=100000.0).contains(&(width * n)) || revolutions > 1000.0 {
                    cx.approximate("Spin pulse length or revolutions: outside the library's range");
                }
                let colors = match handling {
                    ColorHandling::StaticColor => solid(static_color),
                    ColorHandling::ColorAcrossItems if reverse => {
                        slice(&gradient, 1.0 / n, 1.0 + 1.0 / n)
                    }
                    _ => gradient.clone(),
                };
                clips.push(cx.clip(
                    *target,
                    "Spin",
                    vec![
                        ("gradient", Value::Gradient(colors)),
                        ("gradient_mode", handling.mode()),
                        ("pulse_overlap", Value::Float(width * n)),
                        ("chase_position", Value::Curve(ramp().normalized())),
                        ("revolutions", Value::Float(revolutions.max(0.0))),
                        ("reverse", Value::Bool(reverse)),
                        ("pulse_shape", shape.clone()),
                        ("group_size", Value::Int(*group_size as i64)),
                    ],
                ));
            }
            Items::Fixtures(fixtures) => {
                // Every pulse that starts by the effect's end less a pulse.
                let mut turn = 0_u32;
                'turns: loop {
                    for place in 0..count {
                        let start = (f64::from(turn) + place as f64 / n) * revolution;
                        if start > duration - pulse_ms + 1e-6 || (count == 1 && turn > 0) {
                            break 'turns;
                        }
                        let item = if reverse { count - 1 - place } else { place };
                        let end = (start + pulse_ms).min(duration);
                        let colors = match handling {
                            ColorHandling::StaticColor => solid(static_color),
                            ColorHandling::GradientForEachPulse => gradient.clone(),
                            ColorHandling::GradientThroughWholeEffect => {
                                slice(&gradient, start / duration, end / duration)
                            }
                            ColorHandling::ColorAcrossItems => solid(across(item)),
                        };
                        let whole = cx.clip(
                            fixtures[item],
                            "Pulse",
                            vec![
                                ("gradient", Value::Gradient(colors)),
                                ("pulse_shape", shape.clone()),
                            ],
                        );
                        clips.push(span(cx, whole, start, end - start));
                    }
                    turn += 1;
                }
            }
        }
    }
    Ok(clips)
}
