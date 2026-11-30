//! Vixen's Bars effect: the library's Bars on the same grid (Strings or
//! Locations), y up as Vixen's buffer, flat or zig-zag, turned by the
//! rotation curve. Speed motion integrates its speed curve as Vixen
//! accumulates it, at Vixen's frame rate (Vixen steps the bars per frame).

use super::plasma::{orientation, red_lime_blue, strings_grid};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BarType {
    Flat,
    ZigZag,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Motion {
    Iterations,
    Speed,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let bar_type = cx.choice("BarType", BarType::Flat, |name| match name {
        "Flat" => Some(BarType::Flat),
        "ZigZag" => Some(BarType::ZigZag),
        _ => None,
    });
    let colors = cx.gradients("Colors", red_lime_blue());
    let direction = cx.choice("Direction", "Up", |name| match name {
        "Up" => Some("Up"),
        "Down" => Some("Down"),
        "Expand" => Some("Expand"),
        "Compress" => Some("Compress"),
        "Left" => Some("Left"),
        "Right" => Some("Right"),
        "HExpand" => Some("HorizontalExpand"),
        "HCompress" => Some("HorizontalCompress"),
        "AlternateUp" => Some("AlternateUp"),
        "AlternateDown" => Some("AlternateDown"),
        "AlternateLeft" => Some("AlternateLeft"),
        "AlternateRight" => Some("AlternateRight"),
        _ => None,
    });
    let highlight = cx.boolean("Highlight", false);
    let highlight_percentage = cx.int("HighlightPercentage", 5) as f64;
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let motion = cx.choice("MovementType", Motion::Iterations, |name| match name {
        "Iterations" => Some(Motion::Iterations),
        "Speed" => Some(Motion::Speed),
        _ => None,
    });
    let orientation = orientation(cx);
    let repeat = cx.int("Repeat", 1);
    let rotation = cx.curve("RotationAngle", VixenCurve::flat(50.0));
    // Vixen releases of late 2021 gave Bars older than rotation a flat 0 curve
    // (VIX-3077), which later versions play as a half turn; those bars were
    // made unturned.
    let rotation = if rotation == VixenCurve::flat(0.0) {
        cx.approximate(
            "RotationAngle flat 0 (Vixen's VIX-3077 default): played unturned, not a half turn",
        );
        VixenCurve::flat(50.0)
    } else {
        rotation
    };
    let show_3d = cx.boolean("Show3D", false);
    // Vixen shows `Speed` as Iterations.
    let iterations = cx.int("Speed", 1);
    let speed = cx.curve("SpeedCurve", VixenCurve::flat(50.0));
    let amplitude = cx.int("ZigZagAmplitude", 25) as f64;
    let thickness = cx.int("ZigZagBarThickness", 5) as f64;
    let period = cx.int("ZigZagPeriod", 25) as f64;
    let spacing = cx.int("ZigZagSpacing", 5) as f64;
    let positioning = cx.positioning(orientation);
    let frame_ms = cx.frame.as_secs_f64() * 1000.0;
    let alternate = direction.starts_with("Alternate");
    // Vixen's buffer in cells: exact on Strings; by Locations the library's
    // frame of about 100 units.
    let grid = strings_grid(&positioning);
    let scale = grid.map_or(100.0, |(width, height)| width.min(height));
    let (bar_type, motion, speed) = match bar_type {
        BarType::Flat => {
            if motion == Motion::Speed && speed.0.iter().any(|(_, value)| *value < 50.0) {
                cx.approximate(
                    "MovementType Speed below 50: bars run backward, without Vixen's stall at zero",
                );
            }
            let motion = match motion {
                Motion::Iterations => "Iterations",
                Motion::Speed => "Speed",
            };
            // `-15 + 0.3 s` hundredths of a pass every frame.
            let speed = Value::follow(&speed, |v| (0.3 * v - 15.0) * 10.0 / frame_ms);
            (Value::Option("Flat"), motion, speed)
        }
        BarType::ZigZag => {
            // Vixen moves zig-zags `s / 100 * int(scale / 5)` cells per 50 ms,
            // reading the curve's start; alternate directions accumulate it
            // per frame in whole tiles of colors.
            let cells = (scale * 0.2).floor();
            let speed = if alternate {
                if grid.is_none() {
                    cx.approximate(
                        "BarType ZigZag alternate by Locations: speed for a 100-cell grid",
                    );
                }
                let thick = (thickness / 100.0 * scale).floor().max(1.0);
                let tile = colors.len() as f64 * (thick + (spacing / 100.0 * scale).floor());
                Value::follow(&speed, |v| {
                    v / 100.0 * cells / 100.0 * 1000.0 / frame_ms * tile / scale
                })
            } else {
                Value::Float(speed.at(0.0) / 100.0 * cells * 20.0 / scale)
            };
            let fields = vec![
                ("thickness", Value::Float(thickness)),
                ("spacing", Value::Float(spacing)),
                ("period", Value::Float(period)),
                ("amplitude", Value::Float(amplitude)),
            ];
            (Value::Variant("ZigZag", fields), "Speed", speed)
        }
    };
    let locations = grid.is_none();
    let mut params = vec![
        ("colors", Value::Gradients(colors)),
        ("direction", Value::Option(direction)),
        ("bar_type", bar_type),
        ("motion", Value::Option(motion)),
        ("iterations", Value::Int(iterations)),
        ("speed", speed),
        ("repeat", Value::Int(repeat)),
        ("rotation", Value::follow(&rotation, |v| v * 3.6 - 180.0)),
        ("highlight", Value::Bool(highlight)),
        // Strings highlight one cell of each bar.
        (
            "highlight_size",
            Value::Float(if locations { highlight_percentage } else { 0.0 }),
        ),
        ("show_3d", Value::Bool(show_3d)),
        ("intensity", Value::follow(&level, |v| v / 100.0)),
        ("positioning", positioning),
    ];
    // Leave out what the clip's options do not use.
    params.retain(|(name, _)| match *name {
        "iterations" => motion == "Iterations",
        "speed" => motion == "Speed",
        "highlight_size" => highlight,
        _ => true,
    });
    Ok(vec![cx.clip(target, "Bars", params)])
}
