//! Vixen's Snow Storm: the library's SnowStorm. Vixen's flakes are random
//! walks that drift left a cell or two a step; the likeness draws each as a
//! wandering drift with Vixen's step rate, drift, tail and colors.

use super::meteors::slider;
use super::plasma::{orientation, present, red_lime_blue};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColorType {
    RainBow,
    Range,
    Palette,
    Gradient,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let colors = cx.gradients("Colors", red_lime_blue());
    let color_type = cx.choice("ColorType", ColorType::Palette, |name| match name {
        "RainBow" => Some(ColorType::RainBow),
        "Range" => Some(ColorType::Range),
        "Palette" => Some(ColorType::Palette),
        "Gradient" => Some(ColorType::Gradient),
        _ => None,
    });
    let reverse = cx.boolean("ReverseDirection", false);
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let orientation = orientation(cx);
    // `[OnDeserialized]`: whole numbers become curves when the length curve
    // is missing.
    let legacy = !present(cx, "LengthCurve");
    let speed = cx.int("Speed", 0) as f64;
    let count = cx.int("Count", 0) as f64;
    let length = cx.int("Length", 0) as f64;
    let (speed, count, length) = if legacy {
        (
            VixenCurve::flat(slider(speed, 100.0, 1.0)),
            VixenCurve::flat(slider(count, 100.0, 1.0)),
            VixenCurve::flat((length - 1.0) / 19.0 * 100.0),
        )
    } else {
        (
            cx.curve("SpeedCurve", VixenCurve::flat(50.0)),
            cx.curve("CountCurve", VixenCurve::flat(10.0)),
            cx.curve("LengthCurve", VixenCurve::flat(25.0)),
        )
    };
    let positioning = cx.positioning(orientation);
    cx.approximate("Flakes: random walks drawn as wandering drifts");
    // A flake steps a frame with chance ceil(S F / 50) / 20, S = S(Speed, 100, 1).
    let frame_ms = cx.frame.as_secs_f64() * 1000.0;
    let steps = Value::follow(&speed, |v| {
        ((1.0 + 0.99 * v) * frame_ms / 50.0)
            .max(1.0)
            .ceil()
            .min(20.0)
            / 20.0
            * 1000.0
            / frame_ms
    });
    let color_type = match color_type {
        ColorType::RainBow => "Rainbow",
        ColorType::Range => "Range",
        ColorType::Palette => "Palette",
        ColorType::Gradient => "Gradient",
    };
    Ok(vec![cx.clip(
        target,
        "SnowStorm",
        vec![
            ("colors", Value::Gradients(colors)),
            ("color_type", Value::Option(color_type)),
            ("count", Value::follow(&count, |v| v)),
            ("tail_length", Value::follow(&length, |v| v)),
            ("speed", steps),
            ("reverse", Value::Bool(reverse)),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
