//! Vixen's Butterfly effect: the library's Butterfly, the same formulas on
//! the same grid (Strings or Locations), y up as Vixen's buffer. Speed motion
//! integrates its speed curve as Vixen accumulates it.

use super::plasma::orientation;
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;
use donder_language::{
    values::Color, values::Gradient, values::GradientSpace, values::GradientStop,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Motion {
    Iterations,
    Speed,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let chunks = cx.int("BackgroundChunks", 1);
    let skips = cx.int("BackgroundSkips", 2);
    let butterfly_type = cx.choice("ButterflyType", "Type1", |name| match name {
        "Type1" => Some("Type1"),
        "Type2" => Some("Type2"),
        "Type3" => Some("Type3"),
        "Type4" => Some("Type4"),
        "Type5" => Some("Type5"),
        _ => None,
    });
    let color_scheme = cx.choice("ColorScheme", "Gradient", |name| match name {
        "Gradient" => Some("Gradient"),
        "Rainbow" => Some("Rainbow"),
        _ => None,
    });
    let direction = cx.choice("Direction", "Forward", |name| match name {
        "Forward" => Some("Forward"),
        "Backwards" => Some("Backward"),
        _ => None,
    });
    let gradient = if super::plasma::present(cx, "Gradient") {
        cx.gradient("Gradient")
    } else {
        even_gradient(&[[255, 0, 0], [0, 255, 0]])
    };
    let iterations = cx.int("Iterations", 2);
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let motion = cx.choice("MovementType", Motion::Iterations, |name| match name {
        "Iterations" => Some(Motion::Iterations),
        "Speed" => Some(Motion::Speed),
        _ => None,
    });
    let orientation = orientation(cx);
    let repeat = cx.int("Repeat", 1);
    let speed = cx.curve("SpeedCurve", VixenCurve::flat(60.0));
    let positioning = cx.positioning(orientation);
    if butterfly_type == "Type5" && positioning == Value::Option("Locations") {
        cx.approximate(
            "ButterflyType Type5 by Locations: sized on the frame's 101 units, not preview pixels",
        );
    }
    let speed_motion = motion == Motion::Speed;
    let motion = match motion {
        Motion::Iterations => Value::Variant(
            "Iterations",
            vec![
                ("iterations", Value::Int(iterations)),
                ("direction", Value::Option(direction)),
            ],
        ),
        Motion::Speed => Value::Option("Speed"),
    };
    let mut params = vec![
        ("gradient", Value::Gradient(gradient)),
        ("butterfly_type", Value::Option(butterfly_type)),
        ("color_scheme", Value::Option(color_scheme)),
        ("motion", motion),
        ("speed", Value::follow(&speed, |v| v)),
        ("repeat", Value::Int(repeat)),
        ("background_chunks", Value::Int(chunks)),
        ("background_skips", Value::Int(skips)),
        ("intensity", Value::follow(&level, |v| v / 100.0)),
        ("positioning", positioning),
    ];
    // Leave out what the clip's options do not use.
    params.retain(|(name, _)| *name != "speed" || speed_motion);
    Ok(vec![cx.clip(target, "Butterfly", params)])
}

/// A gradient through `colors` at even spacing, as Vixen's default
/// gradients are.
pub(super) fn even_gradient(colors: &[[u8; 3]]) -> Gradient {
    let last = colors.len().saturating_sub(1).max(1) as f32;
    Gradient {
        space: GradientSpace::LinearRgb,
        stops: colors
            .iter()
            .enumerate()
            .map(|(index, rgb)| GradientStop {
                position: index as f32 / last,
                color: Color::from_bytes(*rgb),
            })
            .collect(),
    }
}
