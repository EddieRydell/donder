//! Vixen's Spirograph effect: the library's Spirograph on Vixen's grid, y up
//! as Vixen's buffer. Vixen turns the pattern a degree per frame times the
//! speed, so its speed is per second of Vixen's frame time.

use super::plasma::{orientation, present, red_lime_blue};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let colors = cx.gradients("Colors", red_lime_blue());
    let color_type = cx.choice("Type", "Standard", |name| match name {
        "Standard" => Some("Standard"),
        "Random" => Some("Random"),
        "Rainbow" => Some("Rainbow"),
        _ => None,
    });
    let outer = cx.int("OCR", 88) as f64;
    let inner = cx.int("ICR", 21) as f64;
    let animate = cx.boolean("Animate", true);
    // Vixen reads ColorChase nowhere.
    let _ = cx.boolean("ColorChase", false);
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    // Legacy int sliders, converted as `OnDeserialized` does when the
    // distance curve is missing: each slider's range onto 0..100.
    let legacy = |cx: &mut Context<'_>, name: &str, max: f64| {
        let value = cx.int(name, 0) as f64;
        VixenCurve::flat((value - 1.0) / (max - 1.0) * 100.0)
    };
    let (distance, range, spirograph_range, speed) = if present(cx, "DistanceCurve") {
        let _ = (
            cx.int("Distance", 0),
            cx.int("Range", 0),
            cx.int("SpirographRange", 0),
            cx.int("Speed", 0),
        );
        (
            cx.curve("DistanceCurve", VixenCurve::flat(50.0)),
            cx.curve("RangeCurve", VixenCurve::flat(35.0)),
            cx.curve("SpirographRangeCurve", VixenCurve::flat(33.0)),
            cx.curve("SpeedCurve", VixenCurve::flat(2.0)),
        )
    } else {
        let distance = legacy(cx, "Distance", 100.0);
        let range = if present(cx, "RangeCurve") {
            cx.curve("RangeCurve", VixenCurve::flat(35.0))
        } else {
            legacy(cx, "Range", 200.0)
        };
        let spirograph_range = if present(cx, "SpirographRangeCurve") {
            cx.curve("SpirographRangeCurve", VixenCurve::flat(33.0))
        } else {
            legacy(cx, "SpirographRange", 300.0)
        };
        let speed = if present(cx, "SpeedCurve") {
            cx.curve("SpeedCurve", VixenCurve::flat(2.0))
        } else {
            legacy(cx, "Speed", 100.0)
        };
        (distance, range, spirograph_range, speed)
    };
    let frame_ms = cx.frame.as_secs_f64() * 1000.0;
    let orientation = orientation(cx);
    let positioning = cx.positioning(orientation);
    Ok(vec![cx.clip(
        target,
        "Spirograph",
        vec![
            ("colors", Value::Gradients(colors)),
            ("color_type", Value::Option(color_type)),
            ("outer_circle_radius", Value::Float(outer)),
            ("inner_circle_radius", Value::Float(inner)),
            (
                "speed",
                Value::follow(&speed, move |v| 1000.0 * v / frame_ms),
            ),
            ("distance", Value::follow(&distance, |v| v)),
            ("color_range", Value::follow(&range, |v| v)),
            ("spirograph_range", Value::follow(&spirograph_range, |v| v)),
            ("animate", Value::Bool(animate)),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
