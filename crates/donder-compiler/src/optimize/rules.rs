//! Numeric analyses and construction shared by declarative rewrites.
use super::directed::{Fact, Plan};
use crate::semantics::Graph;
use donder_language::ir::{Binary, Node, Op, Ternary};
use donder_language::values::Value;

/// Evaluate a clamped expression on the tail selected by a strict
/// comparison. When this gives the branch value, the choice is redundant.
/// A missing comparison still takes the original false arm.
pub(super) fn at_edge(
    g: &mut Graph,
    n: Node,
    x: Node,
    side: Binary,
    bound: Node,
    depth: u8,
) -> Option<Node> {
    if g.constant_value(n).is_some() {
        return Some(n);
    }
    if depth == 0 {
        return None;
    }
    match *g.op(n) {
        Op::Ternary(Ternary::Clamp, y, lo, hi) => {
            let fact = Fact::Edge {
                side: side.into(),
                same_input: x == y,
                low: bound == lo,
                high: bound == hi,
                finite: g.annotation(lo).is_finite() && g.annotation(hi).is_finite(),
                ordered: g.annotation(lo).max <= g.annotation(hi).min,
            };
            match fact.plan() {
                Plan::Keep => None,
                expr => Some(expr.build(g, &[n, bound])),
            }
        }
        Op::Binary(op, a, b) => match (Fact::EdgeBinary { op: op.into() }).plan() {
            Plan::Keep => None,
            expr => {
                let a = at_edge(g, a, x, side, bound, depth - 1)?;
                let b = at_edge(g, b, x, side, bound, depth - 1)?;
                Some(expr.build(g, &[a, b]))
            }
        },
        _ => None,
    }
}

/// Under real arithmetic with a missing value, x +/- z = x if z has
/// range {0} and can only be missing when x is missing too. In particular
/// a collapsed clamp can discard a whole subexpression in this context.
pub(super) fn defined(g: &Graph, n: Node, given: Node) -> bool {
    g.annotation(n).is_finite()
        || crate::semantics::interval::assuming(g, n, [(given, g.annotation(given).present())])
            .is_finite()
}

/// Factor out a literal in the numerator or denominator without actually
/// forming a reciprocal in the program.
pub(super) fn exponential_scale(g: &Graph, n: Node) -> (i64, i64, f64) {
    let split = |n| match *g.op(n) {
        Op::Binary(Binary::Multiply, a, b) => match g.constant_value(b) {
            Some(Value::Float(k)) => (a, f64::from(*k)),
            _ => (n, 1.0),
        },
        _ => (n, 1.0),
    };
    if let Op::Binary(Binary::Divide, a, b) = *g.op(n) {
        let (x, k) = split(a);
        let (y, l) = split(b);
        (x.index() as i64, y.index() as i64, k / l)
    } else {
        let (x, k) = split(n);
        (x.index() as i64, -1, k)
    }
}

pub(super) fn power(g: &mut Graph, base: Node, k: u32) -> Node {
    let fact = Fact::Exponent {
        one: k == 1,
        even: k.is_multiple_of(2),
    };
    match fact.plan() {
        Plan::Halve(expr) => {
            let half = power(g, base, k / 2);
            expr.build(g, &[base, half])
        }
        expr => expr.build(g, &[base]),
    }
}
