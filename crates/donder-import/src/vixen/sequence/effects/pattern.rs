//! Vixen's Pattern effect (data class `WeaveData`): the library's Weave, a
//! woven grid or a brick wall on the same grid, y up as Vixen's buffer.

use super::plasma::{orientation, present};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{VixenCurve, solid};
use donder_language::values::Color;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let pattern = cx.choice("PatternType", "Weave", |name| match name {
        "Weave" => Some("Weave"),
        "Brick" => Some("Brick"),
        _ => None,
    });
    let horizontal = cx.gradients(
        "HorizontalColors",
        vec![solid(Color::from_bytes([255, 0, 0]))],
    );
    let vertical = cx.gradients(
        "VerticalColors",
        vec![
            solid(Color::from_bytes([0, 128, 0])),
            solid(Color::from_bytes([255, 255, 255])),
        ],
    );
    let direction = cx.choice("Direction", "Up", |name| match name {
        "Up" => Some("Up"),
        "Down" => Some("Down"),
        "Expand" => Some("Expand"),
        "Compress" => Some("Compress"),
        "Left" => Some("Left"),
        "Right" => Some("Right"),
        "HorizontalExpand" => Some("HorizontalExpand"),
        "HorizontalCompress" => Some("HorizontalCompress"),
        "CenterCompress" => Some("CenterCompress"),
        "CenterExpand" => Some("CenterExpand"),
        _ => None,
    });
    let speed = cx.curve("SpeedCurve", VixenCurve::flat(10.0));
    if speed.constant().is_none() {
        cx.approximate(
            "SpeedCurve: integrated; Vixen moves by the current speed times the time elapsed",
        );
    }
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let rotation = cx.curve("RotationAngle", VixenCurve::flat(50.0));
    let highlight = cx.boolean("Highlight", false);
    let show_3d = cx.boolean("Show3D", false);
    let advanced = cx.boolean("AdvancedSizing", false);
    let turn_bricks = cx.boolean("TransposeTile", false);
    let thickness = cx.int("WeaveThickness", 5) as f64;
    let spacing = cx.int("WeaveSpacing", 5) as f64;
    let horizontal_thickness = cx.int("WeaveHorizontalThickness", 5) as f64;
    let vertical_thickness = cx.int("WeaveVerticalThickness", 5) as f64;
    let horizontal_spacing = cx.int("WeaveHorizontalSpacing", 5) as f64;
    let vertical_spacing = cx.int("WeaveVerticalSpacing", 5) as f64;
    let highlight_percentage = cx.int("HighlightPercentage", 5) as f64;
    // Vixen's brick mode shows WeaveThickness as the brick height and
    // BrickHeight as the mortar's; the serialized MortarHeight is read nowhere.
    let _ = cx.int("MortarHeight", 5);
    let mortar_height = cx.int("BrickHeight", 5) as f64;
    let brick_width = cx.int("BrickWidth", 15) as f64;
    let mortar = if present(cx, "MortarColor") {
        cx.gradient("MortarColor")
    } else {
        solid(Color::from_bytes([0, 0, 0]))
    };
    let orientation = orientation(cx);
    let positioning = cx.positioning(orientation);
    // Strings highlight a bar's first row; Locations a share of it.
    let highlight_size = match positioning {
        Value::Option("Locations") => highlight_percentage / 100.0,
        _ => 0.0,
    };
    let (ht, hs, vt, vs) = if advanced {
        (
            horizontal_thickness,
            horizontal_spacing,
            vertical_thickness,
            vertical_spacing,
        )
    } else {
        (thickness, spacing, thickness, spacing)
    };
    Ok(vec![cx.clip(
        target,
        "Weave",
        vec![
            ("pattern", Value::Option(pattern)),
            ("horizontal_colors", Value::Gradients(horizontal)),
            ("vertical_colors", Value::Gradients(vertical)),
            ("mortar_color", Value::Gradient(mortar)),
            ("direction", Value::Option(direction)),
            // Vixen moves `v / 100 * 0.2` of the smaller side every 50 ms.
            ("speed", Value::follow(&speed, |v| 0.04 * v)),
            ("rotation", Value::follow(&rotation, |v| 3.6 * v - 180.0)),
            ("vertical_thickness", Value::Float(vt / 100.0)),
            ("vertical_spacing", Value::Float(vs / 100.0)),
            ("horizontal_thickness", Value::Float(ht / 100.0)),
            ("horizontal_spacing", Value::Float(hs / 100.0)),
            ("brick_width", Value::Float(brick_width / 100.0)),
            ("brick_height", Value::Float(thickness / 100.0)),
            ("mortar_height", Value::Float(mortar_height / 100.0)),
            ("turn_bricks", Value::Bool(turn_bricks)),
            ("highlight", Value::Bool(highlight)),
            ("highlight_size", Value::Float(highlight_size)),
            ("show_3d", Value::Bool(show_3d)),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
