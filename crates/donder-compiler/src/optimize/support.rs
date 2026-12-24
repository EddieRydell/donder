//! Numerical proofs and cost observations for strip culling.
use super::directed::{Fact, Plan};
use crate::{semantics::Graph, vm::Terms};
use donder_language::ir::{Binary, Node, Op, Ternary, Unary};
use donder_language::values::Type;

pub(super) struct Mask {
    pub weight: Node,
    pub checks: Vec<Check>,
}

// These are hypotheses to try, never restrictions on the source. Powers
// of two give the interval pass and the generated comparisons equal bounds.
pub(super) const LIMIT: f32 = 65536.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Check {
    Magnitude(Node),
    Positive(Node),
}

/// Try to prove the other factor finite by checking only inputs computed
/// outside the loop. Bound the number of proofs and discard redundant
/// hypotheses. Failure leaves the original computation intact.
pub(super) fn finite_when(g: &Graph, color: Node) -> Option<Vec<Check>> {
    use crate::semantics::interval::{Interval, assuming};
    if g.annotation(color).is_finite() {
        return Some(Vec::new());
    }
    let limit = f64::from(LIMIT);
    let mut checks = Vec::new();
    for n in donder_language::ir::reachable(g, color) {
        if g.loops_of(n).is_empty() {
            continue;
        }
        for input in g.op(n).operands() {
            if !g.loops_of(input).is_empty() || *g.ty(input) != Type::Float {
                continue;
            }
            let r = g.annotation(input);
            let check = if !r.is_finite() || r.min < -limit || r.max > limit {
                Check::Magnitude(input)
            } else if r.min == 0.0 && r.max >= limit.recip() {
                Check::Positive(input)
            } else {
                continue;
            };
            if !checks.contains(&check) {
                checks.push(check);
                if checks.len() > 16 {
                    return None;
                }
            }
        }
    }
    let proven = |xs: &[Check]| {
        let facts = xs.iter().map(|&test| match test {
            Check::Magnitude(n) => (n, Interval::new(-limit, limit, false)),
            Check::Positive(n) => (n, Interval::new(limit.recip(), g.annotation(n).max, false)),
        });
        assuming(g, color, facts).is_finite()
    };
    if !proven(&checks) {
        return None;
    }
    for i in (0..checks.len()).rev() {
        let fact = checks.remove(i);
        if !proven(&checks) {
            checks.insert(i, fact);
        }
    }
    Some(checks)
}

/// A product containing a saturating ramp can be exactly zero on an
/// interval. For costly color sums, use the reducer's existing mask to
/// skip that contribution. Compare the computed weight, never an estimate.
pub(super) fn mask(g: &Graph, reducer: donder_language::ir::Reducer, body: Node) -> Option<Mask> {
    let Op::Binary(op, color, weight) = *g.op(body) else {
        return None;
    };
    let source = Fact::MaskSource {
        reducer: reducer.into(),
        op: op.into(),
        left: g.ty(color).into(),
        right: g.ty(weight).into(),
        looped: !g.loops_of(weight).is_empty(),
    };
    if !source.admitted() {
        return None;
    }
    fn ramp(g: &Graph, n: Node, left: u8) -> bool {
        left != 0
            && match *g.op(n) {
                Op::Unary(Unary::Smoothstep, _) => true,
                Op::Binary(Binary::Subtract, a, b)
                    if g.constant_value(a) == Some(&donder_language::values::Value::Float(1.0)) =>
                {
                    matches!(g.op(b), Op::Unary(Unary::Smoothstep, _))
                }
                Op::Binary(Binary::Multiply, a, b) => {
                    ramp(g, a, left - 1) || (a != b && ramp(g, b, left - 1))
                }
                Op::Ternary(Ternary::Clamp, _, lo, _) => {
                    g.constant_value(lo) == Some(&donder_language::values::Value::Float(0.0))
                }
                _ => false,
            }
    }
    if !ramp(g, weight, 5) {
        return None;
    }
    let mut stack = vec![color];
    let mut seen = Vec::new();
    while let Some(n) = stack.pop() {
        if !g.domain(n).per_pixel() || g.loops_of(n).is_empty() || seen.contains(&n) {
            continue;
        }
        let term = Terms::of(g, n);
        let cost = Fact::MaskCost {
            ordered: term.ordered,
            expensive: term.expensive,
            large: seen.len() >= 16,
        };
        match cost.plan() {
            Plan::Keep => return None,
            Plan::Admit => {
                return Some(Mask {
                    weight,
                    checks: finite_when(g, color)?,
                });
            }
            Plan::Descend => {}
            _ => unreachable!("mask cost"),
        }
        seen.push(n);
        stack.extend(g.op(n).operands());
    }
    None
}
