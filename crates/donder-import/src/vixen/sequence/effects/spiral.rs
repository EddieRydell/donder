//! Vixen's Spiral effect: the library's Spiral on Vixen's Strings layout,
//! which Spiral always uses. Rotation is in cells of that grid as Vixen's,
//! and Speed motion integrates its speed curve as Vixen accumulates it.

use super::plasma::{orientation, present, red_lime_blue};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let colors = cx.gradients("Colors", red_lime_blue());
    let blend = cx.boolean("Blend", false);
    let direction = cx.choice("Direction", "Forward", |name| match name {
        "Forward" => Some("Forward"),
        "None" => Some("None"),
        "Backwards" => Some("Backwards"),
        _ => None,
    });
    let grow = cx.boolean("Grow", false);
    let shrink = cx.boolean("Shrink", false);
    let show_3d = cx.boolean("Show3D", false);
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let motion = cx.choice("MovementType", "Iterations", |name| match name {
        "Iterations" => Some("Iterations"),
        "Speed" => Some("Speed"),
        _ => None,
    });
    let repeat = cx.int("Repeat", 1);
    // Vixen shows `Speed` as Iterations.
    let iterations = cx.int("Speed", 1);
    // Legacy sliders, converted only when the rotation curve is missing:
    // rotation -150..150 and thickness 1..100.
    let old_rotation = cx.int("Rotation", 0) as f64;
    let old_thickness = cx.int("Thickness", 0) as f64;
    let legacy = !present(cx, "RotationCurve");
    let curve = |cx: &Context<'_>, name: &str, default: f64, converted: f64| {
        if legacy && !present(cx, name) {
            VixenCurve::flat(converted)
        } else {
            cx.curve(name, VixenCurve::flat(default))
        }
    };
    let rotation = curve(cx, "RotationCurve", 57.0, (old_rotation + 150.0) / 3.0);
    let thickness = curve(
        cx,
        "ThicknessCurve",
        60.0,
        (old_thickness - 1.0) * 100.0 / 99.0,
    );
    let speed = curve(cx, "SpeedCurve", 70.0, 70.0);
    let orientation = orientation(cx);
    let positioning = cx.positioning(orientation);
    Ok(vec![cx.clip(
        target,
        "Spiral",
        vec![
            ("colors", Value::Gradients(colors)),
            ("motion", Value::Option(motion)),
            ("direction", Value::Option(direction)),
            ("iterations", Value::Float(iterations as f64)),
            // Vixen moves `-80 + 1.6 s` fiftieths of the width a second.
            ("speed", Value::follow(&speed, |s| (1.6 * s - 80.0) / 50.0)),
            ("repeat", Value::Int(repeat)),
            ("rotation", Value::follow(&rotation, |v| v)),
            ("thickness", Value::follow(&thickness, |v| v)),
            ("grow", Value::Bool(grow)),
            ("shrink", Value::Bool(shrink)),
            ("blend", Value::Bool(blend)),
            ("show_3d", Value::Bool(show_3d)),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
