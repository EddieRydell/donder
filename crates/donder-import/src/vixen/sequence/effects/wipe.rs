//! Vixen's Wipe: a pulse that sweeps the target's elements by their preview
//! location. Vertical, Horizontal and the diagonals are the library's Wipe
//! along a direction; Circle, Diamond and Burst its RadialWipe. Count wipes
//! pass a pulse a number of times, PulseLength wipes repeat a pulse of a set
//! time back to back, and Movement wipes carry a comet along a curve, which
//! plays smoothly where Vixen steps every 50 ms. Files older than Wipe's
//! version 7 store the direction with its sense (Up, Left, In, ...) and
//! `WipeByCount`, which Vixen's migration turns into today's fields.

use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;
use donder_language::{values::Curve, values::CurvePoint};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Vertical,
    Horizontal,
    DiagonalUp,
    DiagonalDown,
    Burst,
    Circle,
    Diamond,
}

/// A stored direction and the sense the old directions carry.
#[derive(Clone, Copy)]
enum Stored {
    Current(Direction),
    Old(Direction, bool),
}

fn direction(name: &str) -> Option<Stored> {
    Some(match name {
        "Vertical" => Stored::Current(Direction::Vertical),
        "Horizontal" => Stored::Current(Direction::Horizontal),
        "DiagonalUp" => Stored::Current(Direction::DiagonalUp),
        "DiagonalDown" => Stored::Current(Direction::DiagonalDown),
        "Burst" => Stored::Current(Direction::Burst),
        "Circle" => Stored::Current(Direction::Circle),
        "Dimaond" => Stored::Current(Direction::Diamond),
        "Up" => Stored::Old(Direction::Vertical, true),
        "Down" => Stored::Old(Direction::Vertical, false),
        "Right" => Stored::Old(Direction::Horizontal, false),
        "Left" => Stored::Old(Direction::Horizontal, true),
        "In" => Stored::Old(Direction::Burst, true),
        "Out" => Stored::Old(Direction::Burst, false),
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Movement {
    Count,
    PulseLength,
    Comet,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColorHandling {
    ThroughEffect,
    AcrossItems,
}

/// Whether the curve never falls.
fn rising(curve: &VixenCurve) -> bool {
    let mut points = curve.0.clone();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    points.windows(2).all(|pair| pair[1].1 >= pair[0].1)
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let per_count = cx.boolean("ColorAcrossItemPerCount", true);
    let gradient = cx.gradient("ColorGradient");
    let handling = cx.choice(
        "ColorHandling",
        ColorHandling::ThroughEffect,
        |name| match name {
            "GradientThroughWholeEffect" => Some(ColorHandling::ThroughEffect),
            "ColorAcrossItems" => Some(ColorHandling::AcrossItems),
            _ => None,
        },
    );
    let pulse = cx.curve(
        "Curve",
        VixenCurve(vec![(0.0, 0.0), (50.0, 100.0), (100.0, 0.0)]),
    );
    let stored = cx.choice(
        "Direction",
        Stored::Current(Direction::Horizontal),
        direction,
    );
    let movement_curve = cx.curve(
        "MovementCurve",
        VixenCurve(vec![(0.0, 0.0), (100.0, 100.0)]),
    );
    let passes = cx.int("PassCount", 1);
    let percent = cx.double("PulsePercent", 33.0) / 100.0;
    let pulse_ms = cx.int("PulseTime", 1000) as f64;
    let reverse_color = cx.boolean("ReverseColorDirection", true);
    let reverse_direction = cx.boolean("ReverseDirection", false);
    let wipe_by_count = cx.boolean("WipeByCount", false);
    let movement = cx.choice("WipeMovement", Movement::Count, |name| match name {
        "Count" => Some(Movement::Count),
        "PulseLength" => Some(Movement::PulseLength),
        "Movement" => Some(Movement::Comet),
        _ => None,
    });
    let wipe_off = cx.boolean("WipeOff", false);
    let wipe_on = cx.boolean("WipeOn", false);
    let x_offset = cx.double("XOffset", 0.0);
    let y_offset = cx.double("YOffset", 0.0);

    // Vixen's migration to version 7: an old direction it does not know
    // becomes an outward Burst.
    let (direction, reverse, movement) = if cx.version < 7 {
        let (direction, reverse) = match stored {
            Stored::Old(direction, reverse) => (direction, reverse),
            Stored::Current(_) => (Direction::Burst, false),
        };
        (
            direction,
            reverse,
            if wipe_by_count {
                Movement::Count
            } else {
                Movement::PulseLength
            },
        )
    } else {
        let direction = match stored {
            Stored::Current(direction) | Stored::Old(direction, _) => direction,
        };
        (direction, reverse_direction, movement)
    };

    let effect_ms = cx.node.duration.as_secs_f64() * 1000.0;
    let radial = matches!(
        direction,
        Direction::Burst | Direction::Circle | Direction::Diamond
    );
    let ramp = Value::Curve(Curve {
        points: vec![
            CurvePoint {
                position: 0.0,
                value: 0.0,
            },
            CurvePoint {
                position: 1.0,
                value: 1.0,
            },
        ],
    });
    let mut gradient_mode = "PerPulse";
    let mut mode = "Pass";
    let mut extend_to_end = false;
    let mut rigid = false;
    let mut wipe_position = ramp;
    let (width, pass_count, scale) = match movement {
        Movement::Count => {
            if passes <= 0 {
                return Ok(Vec::new());
            }
            if handling == ColorHandling::AcrossItems {
                if per_count || passes == 1 {
                    gradient_mode = "AcrossItems";
                } else {
                    gradient_mode = "ThroughEffect";
                    cx.approximate(
                        "ColorAcrossItems over several passes: gradient through the effect",
                    );
                }
            }
            mode = match (wipe_on, wipe_off) {
                (true, true) => "OnOff",
                (true, false) => "On",
                (false, true) => "Off",
                (false, false) => "Pass",
            };
            (percent / passes as f64, passes, "Shape")
        }
        Movement::PulseLength => {
            if pulse_ms <= 0.0 {
                return Ok(Vec::new());
            }
            // A pass every pulse length, each pixel lit for one pass.
            let repeats = effect_ms / pulse_ms;
            let count = repeats.round().max(1.0);
            if (repeats - count).abs() > 0.01 || count > 100.0 {
                cx.approximate("PulseLength: passes fitted to the effect's length");
            }
            if handling == ColorHandling::AcrossItems {
                gradient_mode = "ThroughEffect";
                cx.approximate("PulseLength ColorAcrossItems: gradient through the effect");
            }
            extend_to_end = true;
            let count = count.min(100.0);
            (1.0 / count, count as i64, "Effect")
        }
        Movement::Comet => {
            // The comet is PulsePercent of the target long, in Vixen's own
            // location units (on a diagonal, of the width over Vixen's
            // nominal diagonal steps, half the span on a square).
            let comet = match direction {
                Direction::DiagonalUp | Direction::DiagonalDown => {
                    cx.approximate("Movement on a diagonal: comet sized as on a square target");
                    percent / 2.0
                }
                _ => percent,
            };
            if comet <= 0.0 {
                return Ok(Vec::new());
            }
            if reverse_color && !rising(&movement_curve) {
                cx.approximate("ReverseColorDirection: the comet keeps its colors moving back");
            }
            rigid = true;
            wipe_position = Value::Curve(movement_curve.normalized());
            let width = if radial { comet } else { comet / (1.0 + comet) };
            (width, 1, "Comet")
        }
    };
    // Movement runs in Vixen's ascending order whatever ReverseDirection says.
    let reverse = reverse && movement != Movement::Comet;
    let pulse_shape = Value::Curve(pulse.normalized());
    let gradient = Value::Gradient(gradient);
    if radial {
        let shape = match direction {
            Direction::Circle => "Circle",
            Direction::Diamond => "Diamond",
            _ => "Burst",
        };
        return Ok(vec![cx.clip(
            target,
            "RadialWipe",
            vec![
                ("gradient", gradient),
                ("gradient_mode", Value::Option(gradient_mode)),
                ("mode", Value::Option(mode)),
                ("shape", Value::Option(shape)),
                ("pulse_scale", Value::Option(scale)),
                ("pulse_width", Value::Float(width)),
                ("center_x", Value::Float(x_offset / 100.0)),
                ("center_y", Value::Float(y_offset / 100.0)),
                ("reverse", Value::Bool(reverse)),
                ("passes", Value::Int(pass_count)),
                ("wipe_position", wipe_position),
                ("extend_to_end", Value::Bool(extend_to_end)),
                ("pulse_shape", pulse_shape),
            ],
        )]);
    }
    // Vixen's location y grows down the screen; Donder's y is up.
    let angle = match (direction, reverse) {
        (Direction::Horizontal, false) => 0.0,
        (Direction::Horizontal, true) => 180.0,
        (Direction::Vertical, false) => 270.0,
        (Direction::Vertical, true) => 90.0,
        (Direction::DiagonalUp, false) => 45.0,
        (Direction::DiagonalUp, true) => 135.0,
        (Direction::DiagonalDown, false) => 315.0,
        (_, _) => 225.0,
    };
    // Movement and reversed wipes take Vixen's ascending order.
    let angle = if movement == Movement::Comet {
        match direction {
            Direction::Horizontal => 180.0,
            Direction::Vertical => 90.0,
            Direction::DiagonalUp => 135.0,
            _ => 225.0,
        }
    } else {
        angle
    };
    Ok(vec![cx.clip(
        target,
        "Wipe",
        vec![
            ("gradient", gradient),
            ("gradient_mode", Value::Option(gradient_mode)),
            ("mode", Value::Option(mode)),
            ("pulse_width", Value::Float(width)),
            ("direction_angle", Value::Float(angle)),
            ("passes", Value::Int(pass_count)),
            ("wipe_position", wipe_position),
            ("rigid_pulse", Value::Bool(rigid)),
            ("extend_to_end", Value::Bool(extend_to_end)),
            ("pulse_shape", pulse_shape),
        ],
    )])
}
