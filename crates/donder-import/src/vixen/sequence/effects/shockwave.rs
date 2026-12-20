//! Vixen's Shockwave: the library's Shockwave, a ring or diamond growing by
//! its radius curve, eased by Vixen's acceleration formula. On Vertical
//! strings Vixen reads its X curve along the strings and its Y curve across
//! them, which the mapping keeps.

use super::plasma::{orientation, present};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;
use donder_language::values::Color;

/// `ShockWaveType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Circle,
    Diamond,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let default_gradient = donder_language::values::Gradient {
        space: donder_language::values::GradientSpace::LinearRgb,
        stops: [(0.0, [255, 0, 0]), (0.5, [0, 255, 0]), (1.0, [0, 0, 255])]
            .map(|(position, rgb)| donder_language::values::GradientStop {
                position,
                color: Color::from_bytes(rgb),
            })
            .to_vec(),
    };
    let gradient = if present(cx, "Gradient") {
        cx.gradient("Gradient")
    } else {
        default_gradient
    };
    let orientation = orientation(cx);
    let positioning = cx.positioning(orientation);
    let locations = positioning == Value::Option("Locations");
    let shape = cx.choice("ShockWaveType", Shape::Circle, |name| match name {
        "Circle" => Some(Shape::Circle),
        "Diamond" => Some(Shape::Diamond),
        _ => None,
    });
    let blend_edges = cx.boolean("BlendEdges", true);
    let scaled_radius = cx.boolean("ScaledRadius", true);

    // Version 1 data: whole-number settings, converted as `[OnDeserialized]`
    // converts them.
    let legacy = !present(cx, "WidthCurve");
    let (mut center_x, mut center_y) = (cx.int("CenterX", 0) as f64, cx.int("CenterY", 0) as f64);
    let (start_width, end_width) = (cx.int("StartWidth", 0) as f64, cx.int("EndWidth", 0) as f64);
    let (start_radius, end_radius) = (
        cx.int("StartRadius", 0) as f64,
        cx.int("EndRadius", 0) as f64,
    );
    let acceleration = cx.int("Acceleration", 0) as f64;
    let linear = |from: f64, to: f64| VixenCurve(vec![(0.0, from), (100.0, to)]);
    let width = if legacy {
        linear(start_width / 255.0 * 100.0, end_width / 255.0 * 100.0)
    } else {
        cx.curve(
            "WidthCurve",
            linear(2.0 / 255.0 * 100.0, 4.0 / 255.0 * 100.0),
        )
    };
    let center_y_curve = if legacy && !present(cx, "CenterYCurve") {
        if locations {
            center_y = 100.0 - center_y;
        } else if orientation == "Vertical" {
            std::mem::swap(&mut center_x, &mut center_y);
        }
        VixenCurve::flat(center_y)
    } else {
        cx.curve("CenterYCurve", VixenCurve::flat(50.0))
    };
    let center_x_curve = if legacy && !present(cx, "CenterXCurve") {
        VixenCurve::flat(center_x)
    } else {
        cx.curve("CenterXCurve", VixenCurve::flat(50.0))
    };
    let acceleration = if legacy && !present(cx, "AccelerationCurve") {
        VixenCurve::flat((acceleration + 10.0) / 20.0 * 100.0)
    } else {
        cx.curve("AccelerationCurve", VixenCurve::flat(55.0))
    };
    let radius = if legacy && !present(cx, "RadiusCurve") {
        linear(start_radius / 750.0 * 100.0, end_radius / 750.0 * 100.0)
    } else {
        cx.curve("RadiusCurve", linear(0.0, 100.0))
    };

    // Vertical strings: Vixen's X curve runs along the strings.
    let (across, along) = if !locations && orientation == "Vertical" {
        (center_y_curve, center_x_curve)
    } else {
        (center_x_curve, center_y_curve)
    };
    if locations && (!scaled_radius || width.constant() != Some(0.0)) {
        cx.approximate("Locations: width and unscaled radius in frame units, not preview pixels");
    }
    Ok(vec![cx.clip(
        target,
        "Shockwave",
        vec![
            ("gradient", Value::Gradient(gradient)),
            ("radius_curve", Value::Curve(radius.normalized())),
            ("width_curve", Value::Curve(width.normalized())),
            (
                "shape",
                Value::Option(if shape == Shape::Diamond {
                    "Diamond"
                } else {
                    "Circle"
                }),
            ),
            ("center_x", Value::follow(&across, |v| v / 100.0)),
            ("center_y", Value::follow(&along, |v| v / 100.0)),
            (
                "acceleration",
                Value::follow(&acceleration, |v| v / 100.0 * 20.0 - 10.0),
            ),
            ("blend_edges", Value::Bool(blend_edges)),
            ("scaled_radius", Value::Bool(scaled_radius)),
            ("positioning", positioning),
        ],
    )])
}
