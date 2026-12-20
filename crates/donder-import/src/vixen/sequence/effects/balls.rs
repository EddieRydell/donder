//! Vixen's Balls: the library's Ball, on Vixen's Strings layout or the
//! Locations frame. Sizes and edge widths become Vixen's whole cells on
//! Strings; colliding balls pass through each other.

use super::plasma::{orientation, present, red_lime_blue, strings_grid};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::{VixenCurve, solid};
use donder_language::values::Color;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fill {
    Fade,
    Empty,
    Solid,
    Gradient,
    Inverse,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let colors = cx.gradients("Colors", red_lime_blue());
    let background = if present(cx, "BackgroundColor") {
        cx.gradient("BackgroundColor")
    } else {
        solid(Color::from_bytes([255, 250, 250]))
    };
    let speed_variation = cx.curve("SpeedVariationCurve", VixenCurve::flat(5.0));
    let center_speed = cx.curve("CenterSpeedCurve", VixenCurve::flat(20.0));
    let size = cx.curve("SizeCurve", VixenCurve::flat(30.0));
    let count = cx.curve("BallCountCurve", VixenCurve::flat(7.0));
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let edge = cx.curve("BallEdgeWidthCurve", VixenCurve::flat(1.0));
    let random_max = cx.curve("RandomMaxCurve", VixenCurve::flat(50.0));
    let fill = cx.choice("BallFill", Fill::Fade, |name| match name {
        "Fade" => Some(Fill::Fade),
        "Empty" => Some(Fill::Empty),
        "Solid" => Some(Fill::Solid),
        "Gradient" => Some(Fill::Gradient),
        "Inverse" => Some(Fill::Inverse),
        _ => None,
    });
    let wrap = cx.choice("BallType", false, |name| match name {
        "Bounce" => Some(false),
        "Wrap" => Some(true),
        _ => None,
    });
    let collide = cx.boolean("Collide", false);
    let _ = cx.boolean("ChangeCollideColor", true);
    let random_radius = cx.boolean("RandomRadius", false);
    let random_movement = cx.boolean("RandomMovement", false);
    let orientation = orientation(cx);
    // Saved but superseded by BallType and BallFill.
    for legacy in ["Inverse", "Filled", "Wrap", "Fade"] {
        let _ = cx.boolean(legacy, false);
    }
    let positioning = cx.positioning(orientation);
    let grid = strings_grid(&positioning);

    if collide {
        cx.approximate("Collide: balls pass through each other");
    }
    if random_movement {
        cx.approximate("RandomMovement: each ball wanders around its start");
    }
    // Vixen's radius, `int S(Size, int(minB / 2), 1)` cells, as hundredths of
    // half the smaller side.
    let size = match grid {
        Some((w, h)) => {
            let smaller = w.min(h);
            Value::follow(&size, move |v| {
                (1.0 + v / 100.0 * ((smaller / 2.0).floor() - 1.0))
                    .floor()
                    .max(1.0)
                    * 200.0
                    / smaller
            })
        }
        None => Value::follow(&size, |v| v),
    };
    // A new velocity every Rand(5, randMax) frames.
    let frame_seconds = cx.frame.as_secs_f64();
    let turn_time = Value::follow(&random_max, move |v| {
        ((5.0 + (5.0 + 0.35 * v).floor() - 1.0) / 2.0).max(1.0) * frame_seconds
    });
    let fill = match fill {
        Fill::Fade => "Fade",
        Fill::Empty => "Empty",
        Fill::Solid => "Solid",
        Fill::Gradient => "Gradient",
        Fill::Inverse => "Inverse",
    };
    Ok(vec![cx.clip(
        target,
        "Ball",
        vec![
            ("colors", Value::Gradients(colors)),
            ("background", Value::Gradient(background)),
            (
                "ball_count",
                Value::follow(&count, |v| (1.0 + v * 0.99).floor()),
            ),
            (
                "ball_type",
                Value::Option(if wrap { "Wrap" } else { "Bounce" }),
            ),
            ("ball_fill", Value::Option(fill)),
            ("size", size),
            ("random_radius", Value::Bool(random_radius)),
            ("center_speed", Value::follow(&center_speed, |v| v)),
            ("speed_variation", Value::follow(&speed_variation, |v| v)),
            ("random_movement", Value::Bool(random_movement)),
            ("turn_time", turn_time),
            (
                "edge_width",
                Value::follow(&edge, |v| (1.0 + v * 0.39).floor()),
            ),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
