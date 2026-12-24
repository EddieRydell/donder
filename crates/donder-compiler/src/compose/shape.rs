//! Curves and gradients whose values make their queries arithmetic. An
//! instance knows its fixed curve and gradient values, so a constant curve or
//! gradient is its value, a two-point curve a clamped line and a two-stop
//! linear RGB gradient a clamped mix. The coefficients become slots, so
//! instances whose resources share a shape still share a program; a
//! coefficient of 0, 1 or -1 is a constant, which folds.
use crate::optimize::{
    directed::{Arg, Fact, Plan},
    rebuild::CurveQuery,
};
use crate::semantics::Graph;
use donder_language::ir::{Node, Op};
use donder_language::sampling::{CurveTables, sample_gradient};
use donder_language::{
    values::Curve, values::Gradient, values::GradientSpace, values::Type, values::Value,
};
use std::collections::HashMap;

enum CurveShape {
    Constant(Arg),
    /// `base + slope * clamp(position, start, end)`; a crossing of a value
    /// from `low` to `high` is at `bias + value * scale`.
    Line {
        start: Arg,
        end: Arg,
        base: Arg,
        slope: Arg,
        bias: Arg,
        scale: Arg,
        low: Arg,
        high: Arg,
    },
}

enum GradientShape {
    Constant(u32),
    /// `mix(first, last, clamp((position - start) * inverse, 0, 1))`.
    Mix {
        recipe: &'static Plan,
        first: u32,
        last: u32,
        start: Arg,
        inverse: Arg,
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
                recipe,
                first,
                last,
                start,
                inverse,
            } => {
                let start = start.node(target);
                let inverse = inverse.node(target);
                let Plan::Blend(expr) = recipe else {
                    unreachable!("gradient shape")
                };
                expr.apply(
                    target,
                    &[
                        at.into(),
                        start.into(),
                        inverse.into(),
                        Arg::Slot(first),
                        Arg::Slot(last),
                    ],
                )
            }
        })
    }
}

fn shaped_query(target: &mut Graph, shape: &CurveShape, query: CurveQuery) -> Option<Node> {
    let fact = Fact::ShapeQuery {
        constant: matches!(shape, CurveShape::Constant(_)),
        query: query.kind(),
    };
    match (fact.plan(), shape, query) {
        (Plan::Keep, _, _) => None,
        (Plan::Constant, CurveShape::Constant(value), _) => Some(value.node(target)),
        (
            Plan::Sample(expr),
            CurveShape::Line {
                start,
                end,
                base,
                slope,
                ..
            },
            CurveQuery::Sample(at),
        ) => Some(expr.apply(target, &[at.into(), *start, *end, *base, *slope])),
        (
            Plan::Crossing(expr),
            CurveShape::Line {
                bias,
                scale,
                low,
                high,
                ..
            },
            CurveQuery::FirstCrossing(value, bound) | CurveQuery::LastCrossing(value, bound),
        ) => Some(expr.apply(
            target,
            &[value.into(), bound.into(), *bias, *scale, *low, *high],
        )),
        _ => unreachable!("curve query"),
    }
}

fn coefficient(value: f32, fixed: &mut impl FnMut(Value) -> u32) -> Arg {
    let fact = Fact::CoefficientValue {
        zero: value == 0.0,
        one: value == 1.0,
        negative_one: value == -1.0,
    };
    match fact.plan() {
        Plan::Literal => Arg::Float(value),
        Plan::Slot => Arg::Slot(fixed(Value::Float(value))),
        _ => unreachable!("coefficient"),
    }
}

fn curve_shape(curve: &Curve, fixed: &mut impl FnMut(Value) -> u32) -> Option<CurveShape> {
    let tables = CurveTables::new(&curve.points);
    let points = &tables.points;
    let first = points[0];
    let fact = Fact::CurveShape {
        constant: points
            .iter()
            .all(|p| p.value.to_bits() == first.value.to_bits()),
        pair: points.len() == 2,
        ordered: points.get(1).is_some_and(|p| first.position < p.position),
    };
    match fact.plan() {
        Plan::Keep => None,
        Plan::Constant => Some(CurveShape::Constant(coefficient(first.value, fixed))),
        Plan::Line => {
            let slope = tables.slopes[1];
            let crossing = tables.crossings[0];
            let mut coefficient = |value| coefficient(value, fixed);
            Some(CurveShape::Line {
                start: coefficient(first.position),
                end: coefficient(points[1].position),
                base: coefficient(first.value - first.position * slope),
                slope: coefficient(slope),
                bias: coefficient(crossing.position_bias),
                scale: coefficient(crossing.position_scale),
                low: coefficient(crossing.min_value),
                high: coefficient(crossing.max_value),
            })
        }
        _ => unreachable!("curve shape"),
    }
}

fn gradient_shape(
    gradient: &Gradient,
    fixed: &mut impl FnMut(Value) -> u32,
) -> Option<GradientShape> {
    let stops = &gradient.stops;
    let color = |position| Value::Color(sample_gradient(gradient, position));
    let recipe = Fact::GradientShape {
        constant: stops.windows(2).all(|pair| pair[0].color == pair[1].color),
        pair: stops.len() == 2,
        ordered: stops.get(1).is_some_and(|p| stops[0].position < p.position),
        linear: gradient.space == GradientSpace::LinearRgb,
    }
    .plan();
    match recipe {
        Plan::Keep => None,
        Plan::Constant => {
            let position = stops.first().map_or(0.0, |stop| stop.position);
            Some(GradientShape::Constant(fixed(color(position))))
        }
        Plan::Blend(_) => {
            let (start, end) = (stops[0].position, stops[1].position);
            Some(GradientShape::Mix {
                recipe,
                first: fixed(color(start)),
                last: fixed(color(end)),
                start: coefficient(start, fixed),
                inverse: coefficient(1.0 / (end - start), fixed),
            })
        }
        _ => unreachable!("gradient shape"),
    }
}

/// The type of a coefficient slot holding `value`.
pub(super) fn coefficient_type(value: &Value) -> Type {
    match value {
        Value::Color(_) => Type::Color,
        _ => Type::Float,
    }
}
