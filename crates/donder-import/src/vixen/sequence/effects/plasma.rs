//! Vixen's Plasma effect: the library's Plasma, the same formula on the same
//! grid (Strings or Locations), y up as Vixen's buffer. Exact but for Vixen's
//! 8-bit color rounding.

use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{VixenCurve, solid};
use donder_language::{values::Color, values::Gradient};

/// Vixen's default color list: solid red, lime and blue.
pub(super) fn red_lime_blue() -> Vec<Gradient> {
    [[255, 0, 0], [0, 255, 0], [0, 0, 255]]
        .map(|rgb| solid(Color::from_bytes(rgb)))
        .to_vec()
}

/// Whether the data member `name` is written and not null, as Vixen's
/// `[OnDeserialized]` legacy conversions test it.
pub(super) fn present(cx: &Context<'_>, name: &str) -> bool {
    contract::field(cx.data, name).is_some()
}

/// The effect's `Orientation` (`StringOrientation`) as the library's option.
pub(super) fn orientation(cx: &mut Context<'_>) -> &'static str {
    cx.choice("Orientation", "Vertical", |name| match name {
        "Vertical" => Some("Vertical"),
        "Horizontal" => Some("Horizontal"),
        _ => None,
    })
}

/// Vixen's buffer width and height in cells, for a `positioning` value on
/// the Strings layout.
pub(super) fn strings_grid(positioning: &Value) -> Option<(f64, f64)> {
    let Value::Variant("Strings", fields) = positioning else {
        return None;
    };
    let field = |name: &str| {
        fields.iter().find_map(|(field, value)| match value {
            Value::Int(value) if *field == name => Some(*value as f64),
            _ => None,
        })
    };
    let (count, length) = (field("string_count")?, field("string_length")?);
    let horizontal = fields
        .iter()
        .any(|(field, value)| *field == "orientation" && *value == Value::Option("Horizontal"));
    Some(if horizontal {
        (length, count)
    } else {
        (count, length)
    })
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let colors = cx.gradients("Colors", red_lime_blue());
    let color_type = cx.choice("ColorType", "Normal", |name| match name {
        "Normal" => Some("Normal"),
        "Preset1" => Some("Preset1"),
        "Preset2" => Some("Preset2"),
        "Preset3" => Some("Preset3"),
        "Preset4" => Some("Preset4"),
        _ => None,
    });
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let plasma_style = cx.int("PlasmaStyle", 1);
    // Legacy sliders: line density 1..10 and speed 1..100, converted only
    // when the line density curve is missing.
    let old_density = cx.int("LineDensity", 0) as f64;
    let old_speed = cx.int("Speed", 0) as f64;
    let (line_density, speed) = if present(cx, "LineDensityCurve") {
        (
            cx.curve("LineDensityCurve", VixenCurve::flat(10.0)),
            cx.curve("SpeedCurve", VixenCurve::flat(10.0)),
        )
    } else {
        let speed = if present(cx, "SpeedCurve") {
            cx.curve("SpeedCurve", VixenCurve::flat(10.0))
        } else {
            VixenCurve::flat((old_speed - 1.0) * 100.0 / 99.0)
        };
        (VixenCurve::flat((old_density - 1.0) * 100.0 / 9.0), speed)
    };
    let orientation = orientation(cx);
    let positioning = cx.positioning(orientation);
    Ok(vec![cx.clip(
        target,
        "Plasma",
        vec![
            ("colors", Value::Gradients(colors)),
            ("color_type", Value::Option(color_type)),
            ("plasma_style", Value::Int(plasma_style)),
            ("speed", Value::follow(&speed, |v| v)),
            ("line_density", Value::follow(&line_density, |v| v)),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
