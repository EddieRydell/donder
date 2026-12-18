//! Candidate formation thresholds. These decide which implementations
//! exist. Ranking uses only the event semantics in crate::work.
use crate::work::{Strip, Work};
use donder_language::ir::{Binary, Graph, Node, Op, Ternary, Unary};
use donder_runtime_types::{Type, bytecode::STRIP};

#[derive(Clone, Copy, Default)]
pub(super) struct Terms {
    width: u32,
    ordered: bool,
    expensive: bool,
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
    pub(super) fn of(g: &Graph, n: Node) -> Self {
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
fn finite_when(g: &Graph, color: Node) -> Option<Vec<Check>> {
    use donder_language::ir::interval::{Interval, assuming};
    if g.interval(color).is_finite() {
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
            let r = g.interval(input);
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
            Check::Positive(n) => (n, Interval::new(limit.recip(), g.interval(n).max, false)),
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
                    if g.constant_value(a) == Some(&donder_runtime_types::Value::Float(1.0)) =>
                {
                    matches!(g.op(b), Op::Unary(Unary::Smoothstep, _))
                }
                Op::Binary(Binary::Multiply, a, b) => {
                    ramp(g, a, left - 1) || (a != b && ramp(g, b, left - 1))
                }
                Op::Ternary(Ternary::Clamp, _, lo, _) => {
                    g.constant_value(lo) == Some(&donder_runtime_types::Value::Float(0.0))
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

/// Target policy. Keep all traffic and arithmetic separate until a complete
/// derivation is available. See docs/cost_semantics.md for units and ties.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Loss(u64, u64);

impl Work {
    pub(crate) fn loss(self) -> Loss {
        let sum = |events: &[u64]| events.iter().copied().fold(0, u64::saturating_add);
        Loss(
            sum(&[
                self.dispatches,
                self.scalar_ops,
                self.lane_ops,
                self.runs,
                self.filter_lanes,
                self.iterations,
                self.combines,
                self.search_probes,
                self.transcendentals.saturating_mul(16),
                self.resource_queries,
                self.gradient_samples,
                self.signal_reads,
                self.geometry,
                self.output,
                self.composed,
            ]),
            sum(&[
                self.scalar_reads,
                self.scalar_writes,
                self.row_reads,
                self.row_writes,
                self.input_reads,
            ]),
        )
    }
}

impl Loss {
    pub(crate) fn saving(self, other: Self) -> u64 {
        self.0.saturating_sub(other.0)
    }
}

pub(super) const REFERENCE: [Strip; 4] = [Strip {
    lanes: STRIP,
    first: None,
    count: None,
    new_target: false,
    geometry: 0,
    composed: 0,
}; 4];

impl crate::work::LoopCost {
    /// A placement keeps the range proof and the depth of the accepting
    /// path. A joined boolean by itself would lose short-circuit structure.
    pub(super) fn of(
        graph: &Graph,
        data: &donder_language::ir::Loop,
        end: Option<i32>,
        mut filter: Option<Node>,
    ) -> Self {
        use donder_runtime_types::{Value, bytecode::MAX_ITERATIONS};
        let start = graph.interval(data.start);
        let limit = end.map_or_else(
            || start.iterations_to(graph.interval(data.end)).max,
            |e| f64::from(e) - start.min,
        );
        let mut tests = 0;
        while let Some(node) = filter {
            if graph.constant_value(node).is_some() || tests >= 32 {
                break;
            }
            tests += 1;
            let Op::Select(_, yes, no) = *graph.op(node) else {
                break;
            };
            filter = match (graph.constant_value(yes), graph.constant_value(no)) {
                (Some(Value::Bool(false)), _) => Some(no),
                (_, Some(Value::Bool(false))) => Some(yes),
                _ => None,
            };
        }
        Self {
            extent: (limit as u16).min(MAX_ITERATIONS as u16),
            tests,
        }
    }
}
