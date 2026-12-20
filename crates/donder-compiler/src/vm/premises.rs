//! Candidate formation thresholds. These decide which implementations
//! exist. Ranking uses only the event semantics in crate::work.
use crate::semantics::Graph;
use donder_language::ir::{Binary, Node, Op, Ternary, Unary};
use donder_language::values::Type;

#[derive(Clone, Copy, Default)]
pub(crate) struct Terms {
    width: u32,
    ordered: bool,
    pub(crate) expensive: bool,
}

impl std::ops::AddAssign for Terms {
    fn add_assign(&mut self, rhs: Self) {
        self.width += rhs.width;
        self.ordered |= rhs.ordered;
        self.expensive |= rhs.expensive
    }
}

fn channels(g: &Graph, n: Node) -> u32 {
    if *g.ty(n) == Type::Color
        && matches!(
            g.op(n),
            Op::Binary(
                Binary::Add
                    | Binary::Subtract
                    | Binary::Multiply
                    | Binary::Divide
                    | Binary::ValueOr
                    | Binary::Entry,
                ..
            ) | Op::Select(..)
                | Op::Ternary(Ternary::Mix, ..)
        )
    {
        3
    } else {
        1
    }
}

impl Terms {
    pub(crate) fn of(g: &Graph, n: Node) -> Self {
        let op = g.op(n);
        Self {
            width: if g.domain(n).per_pixel() {
                channels(g, n)
            } else {
                1
            },
            ordered: matches!(
                op,
                Op::Reduce(_) | Op::Read { .. } | Op::Scan { .. } | Op::Tap { .. }
            ),
            expensive: matches!(
                op,
                Op::Unary(Unary::Exp | Unary::Log | Unary::Tan, ..)
                    | Op::Binary(
                        Binary::Atan2
                            | Binary::Power
                            | Binary::GradientSample
                            | Binary::CurveIntegral,
                        ..
                    )
                    | Op::Ternary(
                        Ternary::Hsv
                            | Ternary::CurveFirstCrossing
                            | Ternary::CurveLastCrossing
                            | Ternary::TrackAt,
                        ..
                    )
                    | Op::Quaternary(..)
            ),
        }
    }
    pub(super) fn eager(self, per_pixel: bool) -> bool {
        !self.ordered && !self.expensive && self.width <= if per_pixel { 2 } else { 0 }
    }
}

pub(super) fn batch(g: &Graph, terms: &[Node], span: usize) -> bool {
    terms.len() * span > terms.len() + 2 && !terms.iter().any(|&n| Terms::of(g, n).ordered)
}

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
    let Op::Binary(Binary::Multiply, color, weight) = *g.op(body) else {
        return None;
    };
    if reducer != donder_language::ir::Reducer::Sum
        || *g.ty(color) != Type::Color
        || *g.ty(weight) != Type::Float
        || g.loops_of(weight).is_empty()
    {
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
        if term.ordered {
            return None;
        }
        if term.expensive || seen.len() >= 16 {
            return Some(Mask {
                weight,
                checks: finite_when(g, color)?,
            });
        }
        seen.push(n);
        stack.extend(g.op(n).operands());
    }
    None
}
