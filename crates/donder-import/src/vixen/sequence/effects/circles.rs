//! Vixen's Circles effect: the library's Circles, the same rings on the same
//! grid, y up as Vixen's buffer. Vixen rounds each pixel's distance and the
//! offsets to whole cells; Donder's rings are smooth.

use super::plasma::{orientation, red_lime_blue};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let colors = cx.gradients("Colors", red_lime_blue());
    let direction = cx.choice("CircleRadialDirection", "Out", |name| match name {
        "Out" => Some("Out"),
        "In" => Some("In"),
        _ => None,
    });
    let fill = cx.choice("CircleFill", "Fade", |name| match name {
        "Fade" => Some("Fade"),
        "Empty" => Some("Empty"),
        "GradientOverTime" => Some("GradientOverTime"),
        "GradientOverElement" => Some("GradientOverElement"),
        _ => None,
    });
    // Vixen reads Inverse nowhere.
    let _ = cx.boolean("Inverse", false);
    let speed = cx.curve("CenterSpeedCurve", VixenCurve::flat(8.0));
    let edge = cx.curve("CircleEdgeWidthCurve", VixenCurve::flat(1.0));
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let size = cx.curve("SizeCurve", VixenCurve::flat(100.0));
    let count = cx.curve("CircleCountCurve", VixenCurve::flat(70.0));
    let x_offset = cx.curve("XOffsetCurve", VixenCurve::flat(50.0));
    let y_offset = cx.curve("YOffsetCurve", VixenCurve::flat(50.0));
    let orientation = orientation(cx);
    let positioning = cx.positioning(orientation);
    Ok(vec![cx.clip(
        target,
        "Circles",
        vec![
            ("colors", Value::Gradients(colors)),
            ("fill", Value::Option(fill)),
            ("direction", Value::Option(direction)),
            // Vixen moves the bands `0.1 v F / 50 / 4` rings a frame of F ms.
            ("speed", Value::follow(&speed, |v| v / 2.0)),
            ("edge_width", Value::follow(&edge, |v| v / 100.0)),
            ("size", Value::follow(&size, |v| 1.1 * v / 100.0)),
            ("count", Value::follow(&count, |v| v)),
            // Above 50 the center moves right and up, up to 1.1 of the larger side.
            (
                "offset_x",
                Value::follow(&x_offset, |v| (v - 50.0) / 50.0 * 1.1),
            ),
            (
                "offset_y",
                Value::follow(&y_offset, |v| (v - 50.0) / 50.0 * 1.1),
            ),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
