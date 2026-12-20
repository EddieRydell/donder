//! Curves and gradients whose values make their queries arithmetic. An
//! instance knows its fixed curve and gradient values, so a constant curve or
//! gradient is its value, a two-point curve a clamped line and a two-stop
//! linear RGB gradient a clamped mix. The coefficients become slots, so
//! instances whose resources share a shape still share a program; a
//! coefficient of 0, 1 or -1 is a constant, which folds.
use crate::optimize::rebuild::CurveQuery;
use crate::semantics::Graph;
use donder_language::ir::{Binary, Node, Op, Ternary};
use donder_language::sampling::{CurveTables, sample_gradient};
use donder_language::{
    values::Curve, values::Gradient, values::GradientSpace, values::Type, values::Value,
};
use std::cmp::Ordering;
use std::collections::HashMap;

/// A float coefficient: a constant that folds, or a slot.
#[derive(Clone, Copy)]
enum Coefficient {
    Constant(f32),
    Slot(u32),
}

impl Coefficient {
    fn node(self, target: &mut Graph) -> Node {
        match self {
            Self::Constant(value) => target.float(value),
            Self::Slot(slot) => target.add(Op::Param(slot)),
        }
    }
}

enum CurveShape {
    Constant(Coefficient),
    /// `base + slope * clamp(position, start, end)`; a crossing of a value
    /// from `low` to `high` is at `bias + value * scale`.
    Line {
        start: Coefficient,
        end: Coefficient,
        base: Coefficient,
        slope: Coefficient,
        bias: Coefficient,
        scale: Coefficient,
        low: Coefficient,
        high: Coefficient,
    },
}

enum GradientShape {
    Constant(u32),
    /// `mix(first, last, clamp((position - start) * inverse, 0, 1))`.
    Mix {
        first: u32,
        last: u32,
        start: Coefficient,
        inverse: Coefficient,
    },
}

/// The shapes of an instance's fixed curve and gradient slots.
#[derive(Default)]
pub(super) struct Shapes {
    curves: HashMap<u32, CurveShape>,
    gradients: HashMap<u32, GradientShape>,
}

impl Shapes {
    /// The shape of slot `slot` holding `value`, if it has one; `fixed`
    /// makes a slot holding a coefficient.
    pub(super) fn add(&mut self, slot: u32, value: &Value, fixed: &mut impl FnMut(Value) -> u32) {
        match value {
            Value::Curve(curve) => {
                if let Some(shape) = curve_shape(curve, fixed) {
                    self.curves.insert(slot, shape);
                }
            }
            Value::Gradient(gradient) => {
                if let Some(shape) = gradient_shape(gradient, fixed) {
                    self.gradients.insert(slot, shape);
                }
            }
            _ => {}
        }
    }

    /// Whether queries of `curve` have a shape.
    pub(super) fn has_curve(&self, target: &Graph, curve: Node) -> bool {
        matches!(target.op(curve), Op::Param(slot) if self.curves.contains_key(slot))
    }

    /// `query` of `curve`: arithmetic for a shaped curve, otherwise the query.
    pub(super) fn curve_query(&self, target: &mut Graph, curve: Node, query: CurveQuery) -> Node {
        let shape = match target.op(curve) {
            Op::Param(slot) => self.curves.get(slot),
            _ => None,
        };
        shape
            .and_then(|shape| shaped_query(target, shape, query))
            .unwrap_or_else(|| query.of(target, curve))
    }

    /// A sample of a shaped `gradient` at `at`.
    pub(super) fn gradient_sample(
        &self,
        target: &mut Graph,
        gradient: Node,
        at: Node,
    ) -> Option<Node> {
        let Op::Param(slot) = target.op(gradient) else {
            return None;
        };
        Some(match *self.gradients.get(slot)? {
            GradientShape::Constant(color) => target.add(Op::Param(color)),
            GradientShape::Mix {
                first,
                last,
                start,
                inverse,
            } => {
                let start = start.node(target);
                let inverse = inverse.node(target);
                let offset = target.binary(Binary::Subtract, at, start);
                let scaled = target.binary(Binary::Multiply, offset, inverse);
                let (zero, one) = (target.float(0.0), target.float(1.0));
                let amount = target.ternary(Ternary::Clamp, scaled, zero, one);
                let first = target.add(Op::Param(first));
                let last = target.add(Op::Param(last));
                target.ternary(Ternary::Mix, first, last, amount)
            }
        })
    }
}

fn shaped_query(target: &mut Graph, shape: &CurveShape, query: CurveQuery) -> Option<Node> {
    match (shape, query) {
        (CurveShape::Constant(value), CurveQuery::Sample(_)) => Some(value.node(target)),
        (
            CurveShape::Line {
                start,
                end,
                base,
                slope,
                ..
            },
            CurveQuery::Sample(at),
        ) => {
            let (start, end) = (start.node(target), end.node(target));
            let held = target.ternary(Ternary::Clamp, at, start, end);
            let (base, slope) = (base.node(target), slope.node(target));
            let rise = target.binary(Binary::Multiply, held, slope);
            Some(target.binary(Binary::Add, base, rise))
        }
        (
            CurveShape::Line {
                bias,
                scale,
                low,
                high,
                ..
            },
            CurveQuery::FirstCrossing(value, bound) | CurveQuery::LastCrossing(value, bound),
        ) => {
            // A line reaches each value of its span once.
            let (bias, scale) = (bias.node(target), scale.node(target));
            let product = target.binary(Binary::Multiply, value, scale);
            let at = target.binary(Binary::Add, bias, product);
            let (low, high) = (low.node(target), high.node(target));
            let above = target.binary(Binary::GreaterEqual, value, low);
            let below = target.binary(Binary::LessEqual, value, high);
            let side = match query {
                CurveQuery::FirstCrossing(..) => Binary::GreaterEqual,
                _ => Binary::LessEqual,
            };
            let placed = target.binary(side, at, bound);
            let no = target.bool(false);
            let inside = target.select(below, placed, no);
            let reached = target.select(above, inside, no);
            let missing = target.float(f32::NAN);
            Some(target.select(reached, at, missing))
        }
        _ => None,
    }
}

/// A coefficient of `value`: 0, 1 and -1 are constants.
fn coefficient(value: f32, fixed: &mut impl FnMut(Value) -> u32) -> Coefficient {
    if [0.0, 1.0, -1.0].contains(&value) {
        Coefficient::Constant(value)
    } else {
        Coefficient::Slot(fixed(Value::Float(value)))
    }
}

fn curve_shape(curve: &Curve, fixed: &mut impl FnMut(Value) -> u32) -> Option<CurveShape> {
    let tables = CurveTables::new(&curve.points);
    let points = &tables.points;
    let first = points[0];
    if points
        .iter()
        .all(|point| point.value.to_bits() == first.value.to_bits())
    {
        return Some(CurveShape::Constant(coefficient(first.value, fixed)));
    }
    let [_, last] = points.as_slice() else {
        return None;
    };
    if first.position.partial_cmp(&last.position) != Some(Ordering::Less) {
        return None;
    }
    let slope = tables.slopes[1];
    let crossing = tables.crossings[0];
    let mut coefficient = |value| coefficient(value, fixed);
    Some(CurveShape::Line {
        start: coefficient(first.position),
        end: coefficient(last.position),
        base: coefficient(first.value - first.position * slope),
        slope: coefficient(slope),
        bias: coefficient(crossing.position_bias),
        scale: coefficient(crossing.position_scale),
        low: coefficient(crossing.min_value),
        high: coefficient(crossing.max_value),
    })
}

fn gradient_shape(
    gradient: &Gradient,
    fixed: &mut impl FnMut(Value) -> u32,
) -> Option<GradientShape> {
    let stops = &gradient.stops;
    let color = |position| Value::Color(sample_gradient(gradient, position));
    if stops.windows(2).all(|pair| pair[0].color == pair[1].color) {
        let position = stops.first().map_or(0.0, |stop| stop.position);
        return Some(GradientShape::Constant(fixed(color(position))));
    }
    let [first, last] = stops.as_slice() else {
        return None;
    };
    if gradient.space != GradientSpace::LinearRgb
        || first.position.partial_cmp(&last.position) != Some(Ordering::Less)
    {
        return None;
    }
    let inverse = 1.0 / (last.position - first.position);
    Some(GradientShape::Mix {
        first: fixed(color(first.position)),
        last: fixed(color(last.position)),
        start: coefficient(first.position, fixed),
        inverse: coefficient(inverse, fixed),
    })
}

/// The type of a coefficient slot holding `value`.
pub(super) fn coefficient_type(value: &Value) -> Type {
    match value {
        Value::Color(_) => Type::Color,
        _ => Type::Float,
    }
}
