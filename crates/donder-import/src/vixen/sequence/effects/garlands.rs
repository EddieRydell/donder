//! Vixen's Garlands effect: the library's Garlands. On Vixen's Strings layout
//! the rings, their spacing and sags are Vixen's cells; Speed motion
//! integrates its speed curve as Vixen accumulates it.

use super::plasma::{orientation, present, red_lime_blue, strings_grid};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Movement {
    Iterations,
    Speed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Up,
    Down,
    Left,
    Right,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let colors = cx.gradients("Colors", red_lime_blue());
    let direction = cx.choice("Direction", Direction::Up, |name| match name {
        "Up" => Some(Direction::Up),
        "Down" => Some(Direction::Down),
        "Left" => Some(Direction::Left),
        "Right" => Some(Direction::Right),
        _ => None,
    });
    let iterations = cx.int("Iterations", 1) as f64;
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let movement = cx.choice("MovementType", Movement::Iterations, |name| match name {
        "Iterations" => Some(Movement::Iterations),
        "Speed" => Some(Movement::Speed),
        _ => None,
    });
    // `Type` is an int, 0..4.
    let garland_type = cx.choice("Type", "Type0", |name| match name {
        "0" => Some("Type0"),
        "1" => Some("Type1"),
        "2" => Some("Type2"),
        "3" => Some("Type3"),
        "4" => Some("Type4"),
        _ => None,
    });
    // Legacy sliders, converted only when the spacing curve is missing:
    // spacing 1..20 and speed 1..100.
    let old_spacing = cx.int("Spacing", 0) as f64;
    let old_speed = cx.int("Speed", 0) as f64;
    let (spacing, speed) = if present(cx, "SpacingCurve") {
        (
            cx.curve("SpacingCurve", VixenCurve::flat(10.0)),
            cx.curve("SpeedCurve", VixenCurve::flat(30.0)),
        )
    } else {
        let speed = if present(cx, "SpeedCurve") {
            cx.curve("SpeedCurve", VixenCurve::flat(30.0))
        } else {
            VixenCurve::flat((old_speed - 1.0) * 100.0 / 99.0)
        };
        (VixenCurve::flat((old_spacing - 1.0) * 100.0 / 19.0), speed)
    };
    let orientation = orientation(cx);
    let positioning = cx.positioning(orientation);
    match strings_grid(&positioning) {
        None => cx.approximate(
            "TargetPositioning Locations: rings and sags in frame units, not element rows",
        ),
        Some((width, height)) if movement == Movement::Iterations => {
            // Vixen moves the stack a whole number of quarter rows a frame,
            // which can slow it down a lot or stop it.
            let rows = if matches!(direction, Direction::Left | Direction::Right) {
                width
            } else {
                height
            };
            let sp = (1.0 + spacing.at(0.0) * 0.19).round().max(1.0);
            let separation = (sp * height / 100.0).floor() + 3.0;
            let limit = rows * separation * 4.0;
            let frames = (cx.node.duration.as_secs_f64() / cx.frame.as_secs_f64()).floor();
            let step = limit / frames;
            if step.floor() < 0.9 * step {
                cx.approximate("Iterations: Vixen's whole-step motion, slower or still there, plays at full speed");
            }
        }
        Some(_) => {}
    }
    let frame_ms = cx.frame.as_secs_f64() * 1000.0;
    let direction = match direction {
        Direction::Up => "Up",
        Direction::Down => "Down",
        Direction::Left => "Left",
        Direction::Right => "Right",
    };
    let motion = match movement {
        Movement::Iterations => "Iterations",
        Movement::Speed => "Speed",
    };
    Ok(vec![cx.clip(
        target,
        "Garlands",
        vec![
            ("colors", Value::Gradients(colors)),
            ("direction", Value::Option(direction)),
            ("garland_type", Value::Option(garland_type)),
            ("motion", Value::Option(motion)),
            ("iterations", Value::Float(iterations)),
            // Vixen drops the stack `max(1, (1 + 0.99 s) F / 50)` quarter
            // rows a frame.
            (
                "speed",
                Value::follow(&speed, move |s| {
                    250.0 * ((1.0 + 0.99 * s) * frame_ms / 50.0).max(1.0) / frame_ms
                }),
            ),
            ("spacing", Value::follow(&spacing, |v| v)),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
