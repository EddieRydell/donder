//! Vixen's Tree effect: the library's Tree on the same grid, y up as Vixen's
//! buffer. Vixen's sideways sweep moves a cell a frame, so its speed is
//! Vixen's frame rate. Its mirrored directions are a row off; Donder's are
//! exact mirrors.

use super::plasma::{orientation, present, red_lime_blue};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{VixenCurve, solid};
use donder_language::values::Color;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let colors = cx.gradients("Colors", red_lime_blue());
    let background = if present(cx, "BackgroundColor") {
        cx.gradient("BackgroundColor")
    } else {
        solid(Color::from_bytes([255, 0, 0]))
    };
    let color_type = cx.choice("ColorType", "Static", |name| match name {
        "Static" => Some("Static"),
        "Twinkle" => Some("Twinkle"),
        "Alternate" => Some("Alternate"),
        "AlternatePixel" => Some("AlternatePixel"),
        _ => None,
    });
    let direction = cx.choice("BranchDirection", "Up", |name| match name {
        "Up" => Some("Up"),
        "Down" => Some("Down"),
        "Left" => Some("Left"),
        "Right" => Some("Right"),
        "UpRight" => Some("UpRight"),
        "UpLeft" => Some("UpLeft"),
        "DownRight" => Some("DownRight"),
        "DownLeft" => Some("DownLeft"),
        "Alternate" => Some("Alternate"),
        "None" => Some("None"),
        _ => None,
    });
    let speed = cx.int("Speed", 10) as f64;
    let branches = cx.int("Branches", 10);
    let toggle_blend = cx.boolean("ToggleBlend", true);
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let blend = cx.curve("BlendCurve", VixenCurve::flat(70.0));
    let background_level = cx.curve("BackgroundLevelCurve", VixenCurve::flat(70.0));
    let orientation = orientation(cx);
    let positioning = cx.positioning(orientation);
    let frame_rate = 1.0 / cx.frame.as_secs_f64();
    Ok(vec![cx.clip(
        target,
        "Tree",
        vec![
            ("colors", Value::Gradients(colors)),
            ("background", Value::Gradient(background)),
            ("color_type", Value::Option(color_type)),
            ("branch_direction", Value::Option(direction)),
            // Vixen's growth counter runs `Speed` cells every 50 ms.
            ("speed", Value::Float(20.0 * speed)),
            ("sweep_speed", Value::Float(frame_rate)),
            ("branches", Value::Int(branches)),
            ("toggle_blend", Value::Bool(toggle_blend)),
            ("blend", Value::follow(&blend, |v| v / 100.0)),
            (
                "background_level",
                Value::follow(&background_level, |v| v / 100.0),
            ),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
