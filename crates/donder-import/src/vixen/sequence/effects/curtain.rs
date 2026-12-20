//! Vixen's Curtain effect: the library's Curtain. Position movement maps
//! directly (Vixen's hidden iterations and direction still apply); every
//! Iterations direction is the opening curtain under a position curve per
//! iteration, which reproduces Vixen's open and close limits with their swag.

use super::plasma::{orientation, strings_grid};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;
use donder_language::{
    values::Color, values::Curve, values::CurvePoint, values::Gradient, values::GradientSpace,
    values::GradientStop,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Open,
    Close,
    OpenClose,
    CloseOpen,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edge {
    Left,
    Center,
    Right,
    Bottom,
    Middle,
    Top,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Movement {
    Iterations,
    Position,
}

fn curve(points: &[(f64, f64)]) -> Curve {
    Curve {
        points: points
            .iter()
            .map(|(position, value)| CurvePoint {
                position: *position as f32,
                value: *value as f32,
            })
            .collect(),
    }
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let direction = cx.choice("Direction", Direction::Open, |name| match name {
        "CurtainOpen" => Some(Direction::Open),
        "CurtainClose" => Some(Direction::Close),
        "CurtainOpenClose" => Some(Direction::OpenClose),
        "CurtainCloseOpen" => Some(Direction::CloseOpen),
        _ => None,
    });
    let edge = cx.choice("Edge", Edge::Center, |name| match name {
        "Left" => Some(Edge::Left),
        "Center" => Some(Edge::Center),
        "Right" => Some(Edge::Right),
        "Bottom" => Some(Edge::Bottom),
        "Middle" => Some(Edge::Middle),
        "Top" => Some(Edge::Top),
        _ => None,
    });
    let gradient = if super::plasma::present(cx, "Gradient") {
        cx.gradient("Gradient")
    } else {
        let stop = |position, rgb| GradientStop {
            position,
            color: Color::from_bytes(rgb),
        };
        Gradient {
            space: GradientSpace::LinearRgb,
            stops: vec![stop(0.0, [255, 0, 0]), stop(1.0, [0, 255, 0])],
        }
    };
    let intensity_per_iteration = cx.boolean("IntensityPerIteration", false);
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    // A file from before the setting moves by iterations.
    let movement = cx.choice("MovementType", Movement::Iterations, |name| match name {
        "Iterations" => Some(Movement::Iterations),
        "Position" => Some(Movement::Position),
        _ => None,
    });
    let position = cx.curve(
        "PositionCurve",
        VixenCurve(vec![(0.0, 100.0), (50.0, 0.0), (100.0, 100.0)]),
    );
    // Vixen shows `Speed` as Iterations.
    let iterations = cx.int("Speed", 1) as f64;
    let swag = cx.int("Swag", 1);
    let orientation = orientation(cx);
    let positioning = cx.positioning(orientation);

    let (direction, position_curve) = match movement {
        Movement::Position => {
            let open = matches!(direction, Direction::Open | Direction::OpenClose);
            (if open { "Open" } else { "Close" }, position.normalized())
        }
        // The opening curtain covers `length - p (length + 2 swag)`, so a
        // closing phase is p = 1 - phase, and the curve is 1 - p.
        Movement::Iterations => {
            let curve = match direction {
                Direction::Open => curve(&[(0.0, 1.0), (1.0, 0.0)]),
                Direction::Close => curve(&[(0.0, 0.0), (1.0, 1.0)]),
                Direction::OpenClose => curve(&[(0.0, 1.0), (0.5, 0.0), (1.0, 1.0)]),
                Direction::CloseOpen => {
                    // Vixen's second half opens from `(2 phase - 1) length +
                    // 2 swag phase`: s, the swag over the length, stays.
                    let vertical = matches!(edge, Edge::Bottom | Edge::Middle | Edge::Top);
                    let s = match strings_grid(&positioning) {
                        Some((width, height)) if height > 1.0 => {
                            let swag_cells = (swag as f64 * width / 40.0).floor();
                            swag_cells / if vertical { height } else { width }
                        }
                        Some(_) => 0.0,
                        None => {
                            if vertical && swag > 0 {
                                cx.approximate("CurtainCloseOpen vertical edge, Locations: swag share of the height taken as of the width");
                            }
                            swag as f64 / 40.0
                        }
                    };
                    let start = 1.0 - s / (1.0 + 2.0 * s);
                    curve(&[(0.0, 0.0), (0.5, 1.0), (0.5, start), (1.0, 0.0)])
                }
            };
            ("Open", curve)
        }
    };
    let edge = match edge {
        Edge::Left => "Left",
        Edge::Center => "Center",
        Edge::Right => "Right",
        Edge::Bottom => "Bottom",
        Edge::Middle => "Middle",
        Edge::Top => "Top",
    };
    Ok(vec![cx.clip(
        target,
        "Curtain",
        vec![
            ("gradient", Value::Gradient(gradient)),
            ("position_curve", Value::Curve(position_curve)),
            ("intensity_curve", Value::Curve(level.normalized())),
            ("direction", Value::Option(direction)),
            ("edge", Value::Option(edge)),
            ("iterations", Value::Float(iterations)),
            ("swag", Value::Int(swag)),
            (
                "intensity_per_iteration",
                Value::Bool(intensity_per_iteration),
            ),
            ("positioning", positioning),
        ],
    )])
}
