//! Vixen's Border effect: the library's Border on the same grid (Strings or
//! Locations), y up as Vixen's buffer, in Simple, Advanced or Marquee mode.

use super::butterfly::even_gradient;
use super::plasma::{orientation, present};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{VixenCurve, solid};
use donder_language::values::Color;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Simple,
    Advanced,
    Marquee,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let band_size = cx.int("BandSize", 3) as f64;
    let border_size = cx.curve("BorderSizeCurve", VixenCurve::flat(100.0));
    // Old files size the height with the width's curve.
    let border_height = cx.curve("BorderHeightCurve", border_size.clone());
    let mode = cx.choice("BorderMode", Mode::Simple, |name| match name {
        "Simple" => Some(Mode::Simple),
        "Advanced" => Some(Mode::Advanced),
        "Marquee" => Some(Mode::Marquee),
        _ => None,
    });
    let border_type = cx.choice("BorderType", "Single", |name| match name {
        "Single" => Some("Single"),
        "Independent" => Some("Independent"),
        _ => None,
    });
    let bottom = cx.curve("BottomThicknessCurve", VixenCurve::flat(10.0));
    let colors = cx.gradients(
        "Colors",
        [[255, 0, 0], [0, 255, 0], [255, 255, 255]]
            .map(|rgb| solid(Color::from_bytes(rgb)))
            .to_vec(),
    );
    let gradient = if present(cx, "Gradient") {
        cx.gradient("Gradient")
    } else {
        even_gradient(&[[255, 0, 0], [0, 255, 0]])
    };
    let gradient_mode = cx.choice("GradientMode", "OverTime", |name| match name {
        "OverTime" => Some("OverTime"),
        "AcrossElement" => Some("Across"),
        "VerticalAcrossElement" => Some("Vertical"),
        "DiagonalBottomTopElement" => Some("DiagonalBottomTop"),
        "DiagonalTopBottomElement" => Some("DiagonalTopBottom"),
        _ => None,
    });
    let left = cx.curve("LeftThicknessCurve", VixenCurve::flat(10.0));
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let orientation = orientation(cx);
    let layout = cx.choice("RenderLevel", "Rings", |name| match name {
        "Level0" => Some("Rings"),
        "Level1" => Some("Rows"),
        "Level2" => Some("Columns"),
        _ => None,
    });
    let render_scale = cx.int("RenderScaleFactor", 4).max(1) as f64;
    let reverse = cx.boolean("Reverse", false);
    let right = cx.curve("RightThicknessCurve", VixenCurve::flat(10.0));
    let simple_width = cx.int("SimpleBorderWidth", 1);
    let skip_size = cx.int("SkipSize", 0) as f64;
    let speed = cx.curve("Speed", VixenCurve::flat(10.0));
    let stagger = cx.int("Stagger", 0) as f64;
    let thickness = cx.int("Thickness", 1) as f64;
    let thickness_curve = cx.curve("ThicknessCurve", VixenCurve::flat(20.0));
    let top = cx.curve("TopThicknessCurve", VixenCurve::flat(10.0));
    let wrap_x = cx.boolean("WrapX", false);
    let wrap_y = cx.boolean("WrapY", false);
    let x_offset = cx.curve("XOffsetCurve", VixenCurve::flat(50.0));
    let y_offset = cx.curve("YOffsetCurve", VixenCurve::flat(50.0));
    let x_scale = cx.int("XScale", 100) as f64;
    let y_scale = cx.int("YScale", 100) as f64;
    let positioning = cx.positioning(orientation);
    let locations = positioning == Value::Option("Locations");
    // Enum fields hold one value: a changing curve plays at its middle.
    let mut changing = false;
    let mut units = |curve: &VixenCurve| {
        changing |= curve.constant().is_none();
        Value::Float(curve.at(50.0))
    };
    // Vixen reads the level curve over 0..1 instead of 0..100, so only its
    // start counts: as a 0..1 level in Marquee mode, as 0..100 (full but
    // near zero) by Locations in the others.
    let start_level = |scale: f64| Value::Float((level.at(0.0) / scale).min(1.0));
    let (border_mode, intensity) = match mode {
        Mode::Simple => {
            if locations {
                cx.approximate("SimpleBorderWidth by Locations: frame units, not preview pixels");
            } else if x_offset.constant() != Some(50.0) || y_offset.constant() != Some(50.0) {
                cx.approximate("BorderMode Simple: hidden X/Y offset curves not applied");
            }
            let mode = Value::Variant(
                "Simple",
                vec![("simple_border_width", Value::Int(simple_width))],
            );
            (
                mode,
                if locations {
                    start_level(1.0)
                } else {
                    Value::follow(&level, |v| v / 100.0)
                },
            )
        }
        Mode::Advanced => {
            let fields = vec![
                ("border_type", Value::Option(border_type)),
                ("thickness", units(&thickness_curve)),
                ("top_thickness", units(&top)),
                ("bottom_thickness", units(&bottom)),
                ("left_thickness", units(&left)),
                ("right_thickness", units(&right)),
                ("border_size", units(&border_size)),
                ("border_height", units(&border_height)),
                ("x_offset", units(&x_offset)),
                ("y_offset", units(&y_offset)),
            ];
            if changing {
                cx.approximate("BorderMode Advanced: changing size, thickness or offset curves held at their middle");
            }
            let mode = Value::Variant("Advanced", fields);
            (
                mode,
                if locations {
                    start_level(1.0)
                } else {
                    Value::follow(&level, |v| v / 100.0)
                },
            )
        }
        Mode::Marquee => {
            // By Locations Vixen draws on cells of RenderScaleFactor preview
            // pixels but sizes bands in preview pixels.
            let size = if locations {
                cx.approximate("Marquee by Locations: cells and speed on the frame's 101 units, not preview pixels");
                render_scale
            } else {
                1.0
            };
            let fields = vec![
                ("layout", Value::Option(layout)),
                ("band_size", Value::Float(band_size * size)),
                ("skip_size", Value::Float(skip_size * size)),
                ("thickness", Value::Float(thickness * size)),
                ("stagger", Value::Float(stagger * size)),
                ("reverse", Value::Bool(reverse)),
                ("x_scale", Value::Float(x_scale)),
                ("y_scale", Value::Float(y_scale)),
                ("x_offset", units(&x_offset)),
                ("y_offset", units(&y_offset)),
                ("wrap_x", Value::Bool(wrap_x)),
                ("wrap_y", Value::Bool(wrap_y)),
            ];
            if changing {
                cx.approximate("BorderMode Marquee: changing offset curves held at their middle");
            }
            (Value::Variant("Marquee", fields), start_level(100.0))
        }
    };
    Ok(vec![cx.clip(
        target,
        "Border",
        vec![
            ("gradient", Value::Gradient(gradient)),
            ("border_mode", border_mode),
            ("gradient_mode", Value::Option(gradient_mode)),
            ("colors", Value::Gradients(colors)),
            // Vixen's speed is cells a second.
            ("speed", Value::follow(&speed, |v| v)),
            ("intensity", intensity),
            ("positioning", positioning),
        ],
    )])
}
