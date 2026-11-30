//! Vixen's PinWheel effect (3.12): the library's Pinwheel on the same grid,
//! with Vixen's y-down hub math. The movement slider is converted with the
//! profile's frame time as Vixen scales it; like Vixen, the rate is the
//! curve's value at the moment, not integrated.

use super::plasma::{orientation, present, red_lime_blue};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{GradientLevel, VixenCurve};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColorType {
    Standard,
    Gradient,
    Random,
    Rainbow,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Movement {
    Iterations,
    Speed,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let arms = cx.int("Arms", 8);
    let color_type = cx.choice("ColorType", ColorType::Standard, |name| match name {
        "Standard" => Some(ColorType::Standard),
        "Gradient" => Some(ColorType::Gradient),
        "Random" => Some(ColorType::Random),
        "Rainbow" => Some(ColorType::Rainbow),
        _ => None,
    });
    let default_colors = red_lime_blue()
        .into_iter()
        .map(|gradient| GradientLevel {
            gradient,
            level: VixenCurve::flat(100.0),
        })
        .collect();
    let colors = cx.gradient_levels("Colors", default_colors);
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let movement = cx.choice("MovementType", Movement::Iterations, |name| match name {
        "Iterations" => Some(Movement::Iterations),
        "Speed" => Some(Movement::Speed),
        _ => None,
    });
    let blade = cx.choice("PinWheelBladeType", "Flat", |name| match name {
        "Flat" => Some("Flat"),
        "ThreeD" => Some("ThreeD"),
        "Inverted3D" => Some("InvertedThreeD"),
        "Fan" => Some("Fan"),
        _ => None,
    });
    // The deprecated 3D switch becomes the ThreeD blade.
    let blade = if cx.boolean("PinWheel3D", false) {
        "ThreeD"
    } else {
        blade
    };
    // Forward and Backward as the library's rotation slider's ends.
    let rotation = cx.choice("Rotation", 100.0, |name| match name {
        "Forward" => Some(100.0),
        "Backward" => Some(0.0),
        _ => None,
    });

    // Legacy integer sliders, converted only when the twist curve is missing.
    let old = [
        ("Twist", cx.int("Twist", 0) as f64),
        ("Thickness", cx.int("Thickness", 0) as f64),
        ("Size", cx.int("Size", 0) as f64),
        ("Speed", cx.int("Speed", 0) as f64),
        ("XOffset", cx.int("XOffset", 0) as f64),
        ("YOffset", cx.int("YOffset", 0) as f64),
        ("CenterStart", cx.int("CenterStart", 0) as f64),
    ];
    let old = |name: &str| {
        old.iter()
            .find(|(field, _)| *field == name)
            .map_or(0.0, |(_, value)| *value)
    };
    let legacy = !present(cx, "TwistCurve");
    let curve = |cx: &Context<'_>, name: &str, default: f64, converted: f64| {
        if legacy && !present(cx, name) {
            VixenCurve::flat(converted)
        } else {
            cx.curve(name, VixenCurve::flat(default))
        }
    };
    let twist = curve(cx, "TwistCurve", 56.0, (old("Twist") + 500.0) / 10.0);
    let thickness = curve(
        cx,
        "ThicknessCurve",
        15.0,
        (old("Thickness") - 1.0) * 100.0 / 99.0,
    );
    let size = curve(cx, "SizeCurve", 23.0, (old("Size") - 1.0) * 100.0 / 399.0);
    let speed = curve(cx, "SpeedCurve", 5.0, (old("Speed") - 1.0) * 100.0 / 49.0);
    let x_offset = curve(cx, "XOffsetCurve", 50.0, (old("XOffset") + 100.0) / 2.0);
    let y_offset = curve(cx, "YOffsetCurve", 50.0, (old("YOffset") + 100.0) / 2.0);
    let center_hub = curve(cx, "CenterHubCurve", 0.0, old("CenterStart"));
    // Files from before the setting are in cell offsets, unless both offsets
    // sit at the center.
    let offset_percentage = cx.boolean("OffsetPercentage", false)
        || (x_offset == VixenCurve::flat(50.0) && y_offset == VixenCurve::flat(50.0));

    let orientation = orientation(cx);
    let positioning = cx.positioning(orientation);
    if !offset_percentage && positioning == Value::Option("Locations") {
        cx.approximate(
            "OffsetPercentage false: Locations offsets in frame units, not preview pixels",
        );
    }
    if color_type == ColorType::Rainbow {
        cx.approximate("ColorType Rainbow: hues change 20 times a second, not every frame");
    }

    // Vixen's movement `m` turns `k` times over the effect, or `k` degrees a
    // frame.
    let frame_ms = cx.frame.as_secs_f64() * 1000.0;
    let k = move |m: f64| ((1.0 + 0.49 * m) * frame_ms / 50.0).max(1.0);
    let motion = match movement {
        Movement::Iterations => ("turns", Value::follow(&speed, k)),
        Movement::Speed => (
            "speed",
            Value::follow(&speed, move |m| 1000.0 * k(m) / frame_ms),
        ),
    };
    let color_type = match color_type {
        ColorType::Standard => "Standard",
        ColorType::Gradient => "Gradient",
        ColorType::Random => "Random",
        ColorType::Rainbow => "Rainbow",
    };
    let motion_type = match movement {
        Movement::Iterations => "Iterations",
        Movement::Speed => "Speed",
    };
    let seed = (cx.node.start.as_millis() % 1_000_000) as f64;
    let (gradients, levels) = colors
        .into_iter()
        .map(|pair| (pair.gradient, pair.level.normalized()))
        .unzip();
    Ok(vec![cx.clip(
        target,
        "Pinwheel",
        vec![
            ("colors", Value::Gradients(gradients)),
            ("levels", Value::Curves(levels)),
            ("color_type", Value::Option(color_type)),
            ("motion", Value::Option(motion_type)),
            ("arms", Value::Int(arms)),
            motion,
            ("thickness", Value::follow(&thickness, |v| v)),
            ("size", Value::follow(&size, |v| v)),
            ("twist", Value::follow(&twist, |v| v)),
            ("rotation", Value::Float(rotation)),
            ("x_offset", Value::follow(&x_offset, |v| v / 100.0)),
            ("y_offset", Value::follow(&y_offset, |v| v / 100.0)),
            // Vixen's hub is never under 1%.
            (
                "center_hub",
                Value::follow(&center_hub, |v| v.max(1.0) / 100.0),
            ),
            ("offset_percentage", Value::Bool(offset_percentage)),
            // 3.12 sizes the arms by the height in percent mode.
            ("size_scale_basis", Value::Option("Height")),
            ("blade_type", Value::Option(blade)),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("random_seed", Value::Float(seed)),
            ("positioning", positioning),
        ],
    )])
}
