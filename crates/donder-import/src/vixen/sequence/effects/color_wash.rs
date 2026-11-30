//! Vixen's ColorWash effect: the library's Colorwash on the same grid
//! (Strings or Locations). Speed motion integrates its speed curve as Vixen
//! accumulates it, and Shimmer blinks at Vixen's frame rate.

use super::butterfly::even_gradient;
use super::plasma::{orientation, present};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let gradient = if present(cx, "Gradient") {
        cx.gradient("Gradient")
    } else {
        even_gradient(&[[255, 0, 0], [0, 255, 0], [0, 0, 255]])
    };
    let horizontal_fade = cx.boolean("HorizontalFade", false);
    let iterations = cx.int("Iterations", 1);
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let motion = cx.choice("MovementType", "Iterations", |name| match name {
        "Iterations" => Some("Iterations"),
        "Speed" => Some("Speed"),
        _ => None,
    });
    let orientation = orientation(cx);
    let shimmer = cx.boolean("Shimmer", false);
    let speed = cx.curve("SpeedCurve", VixenCurve::flat(23.0));
    let wash_type = cx.choice("Type", "Center", |name| match name {
        "Center" => Some("Center"),
        "Outer" => Some("Outer"),
        "Invert" => Some("Invert"),
        _ => None,
    });
    let vertical_fade = cx.boolean("VerticalFade", false);
    let positioning = cx.positioning(orientation);
    let frame_ms = cx.frame.as_secs_f64() * 1000.0;
    // Vixen advances Speed motion `speed / 1000` of the gradient a frame,
    // scaled to 50 ms frames on Strings but not by Locations.
    let per_frame = if positioning == Value::Option("Locations") {
        50.0 / frame_ms
    } else {
        1.0
    };
    let mut params = vec![
        ("gradient", Value::Gradient(gradient)),
        ("wash_type", Value::Option(wash_type)),
        ("motion", Value::Option(motion)),
        ("iterations", Value::Int(iterations)),
        ("speed", Value::follow(&speed, |v| v * per_frame)),
        ("horizontal_fade", Value::Bool(horizontal_fade)),
        ("vertical_fade", Value::Bool(vertical_fade)),
        ("shimmer", Value::Bool(shimmer)),
        // Every other Vixen frame is dark.
        ("shimmer_rate", Value::Float(500.0 / frame_ms)),
        ("intensity", Value::follow(&level, |v| v / 100.0)),
        ("positioning", positioning),
    ];
    // Leave out what the clip's options do not use.
    params.retain(|(name, _)| match *name {
        "iterations" => motion == "Iterations",
        "speed" => motion == "Speed",
        "shimmer_rate" => shimmer,
        _ => true,
    });
    Ok(vec![cx.clip(target, "Colorwash", params)])
}
