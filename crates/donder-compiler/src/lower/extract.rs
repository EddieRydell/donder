//! Local scheduling before register allocation. Price the shared DAG
//! terms once in their exclusive region. A region can subsequently run
//! once, once per strip or once per iteration. These are structural
//! tie-breaks for schedules whose work vectors are incomparable.
use crate::work::{Bounds, Work};
use donder_language::ir::{Binary, Graph, Node, Op, Ternary, Unary};
use donder_runtime_types::{Type, bytecode::STRIP};

#[derive(Clone, Copy, Default)]
pub(super) struct Terms {
    scalar: u32,
    row: u32,
    channels: u32,
    scalar_math: u32,
    row_math: u32,
    ordered: bool,
    expensive: bool,
}

impl std::ops::AddAssign for Terms {
    fn add_assign(&mut self, rhs: Self) {
        self.scalar += rhs.scalar;
        self.row += rhs.row;
        self.channels += rhs.channels;
        self.row_math += rhs.row_math;
        self.scalar_math += rhs.scalar_math;
        self.ordered |= rhs.ordered;
        self.expensive |= rhs.expensive
    }
}

impl Terms {
    pub(super) fn of(g: &Graph, n: Node) -> Self {
        let op = g.op(n);
        let row = g.domain(n).per_pixel();
        let math = matches!(
            op,
            Op::Unary(
                Unary::Exp | Unary::Log | Unary::Sin | Unary::Cos | Unary::Tan | Unary::Sqrt,
                ..
            ) | Op::Binary(Binary::Power | Binary::Atan2, ..)
        );
        let channels = if g.ty(n) == &Type::Color
            && matches!(
                op,
                Op::Binary(
                    Binary::Add
                        | Binary::Subtract
                        | Binary::Multiply
                        | Binary::Divide
                        | Binary::Entry,
                    ..
                ) | Op::Select(..)
                    | Op::Ternary(Ternary::Mix, ..)
            ) {
            3
        } else {
            1
        };
        Self {
            scalar: u32::from(!row),
            row: u32::from(row),
            channels: if row { channels } else { 0 },
            scalar_math: u32::from(math && !row),
            row_math: u32::from(math && row),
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
    fn work(self, lanes: u64) -> Work {
        Work {
            dispatches: u64::from(self.scalar + self.row),
            scalar_ops: self.scalar.into(),
            lane_ops: u64::from(self.channels) * lanes,
            runs: self.channels.into(),
            transcendentals: u64::from(self.scalar_math) + u64::from(self.row_math) * lanes,
            ..Work::default()
        }
    }
    pub(super) fn eager(self, per_pixel: bool) -> bool {
        // A varying branch walks the selection twice. Admit at most
        // that much speculative pointwise work. Never speculate effects.
        let full = self.work(STRIP as u64);
        !self.ordered
            && !self.expensive
            && if per_pixel {
                full.lane_ops + full.scalar_ops * STRIP as u64 <= 2 * STRIP as u64
            } else {
                full.dispatches == 0
            }
    }
}

/// A batch replaces span scalar dispatches per term with one dispatch
/// plus setup of the index sequence and its result.
pub(super) fn batch(g: &Graph, terms: &[Node], span: usize) -> bool {
    let mut body = Terms::default();
    for &n in terms {
        body += Terms::of(g, n)
    }
    let scalar = body.work(1);
    !body.ordered && scalar.repeated(span as u64).dispatches > scalar.dispatches + 2
}

/// Price a complete shared expression, including uses outside the matched
/// region. A tree extractor would charge a square's argument twice, and
/// could never discover the benefit of sharing one exponential.
struct Dag {
    args: Vec<Vec<Node>>,
    terms: Vec<Terms>,
    state: Vec<u8>,
    picks: Vec<Option<Node>>,
    uses: Vec<u8>,
    covers: Vec<Option<Node>>,
}

impl Dag {
    fn pick(&mut self, class: &[Node], choice: Option<Node>) {
        for &n in class {
            self.picks[n.index()] = choice.filter(|&x| x != n);
        }
    }

    fn visit(&mut self, n: Node, total: &mut Terms) -> Option<()> {
        let i = self.picks[n.index()].unwrap_or(n).index();
        self.uses[i] = self.uses[i].saturating_add(1);
        match self.state[i] {
            2 => return Some(()),
            1 => return None, // Cyclic representative.
            _ => {}
        }
        self.state[i] = 1;
        *total += self.terms[i];
        for j in 0..self.args[i].len() {
            self.visit(self.args[i][j], total)?;
        }
        self.state[i] = 2;
        Some(())
    }

    fn price(&mut self, root: Node) -> Option<Price> {
        self.state.fill(0);
        self.uses.fill(0);
        let mut terms = Terms::default();
        self.visit(root, &mut terms)?;
        // A covered product vanishes only with an exclusive producer.
        for (i, &sample) in self.covers.iter().enumerate() {
            if self.uses[i] > 0
                && let Some(s) = sample
                && self.uses[s.index()] == 1
                && self.picks[s.index()].is_none()
            {
                let term = self.terms[i];
                terms.scalar -= term.scalar;
                terms.row -= term.row;
                terms.channels -= term.channels;
            }
        }
        let w = terms.work(STRIP as u64);
        Some(price(w))
    }
}

/// Bounded coordinate descent. Start with the legal source DAG and keep it
/// on ties. A second sweep allows a parent choice to release a shared child.
pub(super) fn choose(
    g: &Graph,
    root: Node,
    classes: &[Vec<Node>],
) -> Option<super::saturate::Picks> {
    let mut dag = Dag {
        args: g
            .nodes()
            .map(|n| super::structural_operands(g, n))
            .collect(),
        terms: g
            .nodes()
            .map(|n| {
                let mut term = Terms::of(g, n);
                if matches!(g.op(n), Op::Ternary(Ternary::Mix, ..)) {
                    term.channels *= 3;
                }
                term
            })
            .collect(),
        covers: g
            .nodes()
            .map(|n| {
                let Op::Binary(Binary::Multiply, sample, _) = *g.op(n) else {
                    return None;
                };
                (g.domain(n).stage() == g.domain(sample).stage()
                    && super::kernel::gradient(g, n).is_some())
                .then_some(sample)
            })
            .collect(),
        uses: vec![0; g.nodes().len()],
        state: vec![0; g.nodes().len()],
        picks: vec![None; g.nodes().len()],
    };
    let mut best = dag.price(root)?;
    let source = best;
    let mut chosen = vec![None; classes.len()];
    for _ in 0..2 {
        let before = best;
        for (class, choice) in classes.iter().zip(&mut chosen).rev() {
            for &n in class {
                dag.pick(class, Some(n));
                if let Some(score) = dag.price(root)
                    && score < best
                {
                    best = score;
                    *choice = Some(n);
                }
            }
            dag.pick(class, *choice);
        }
        if best == before {
            break;
        }
    }
    (best < source).then_some(super::saturate::Picks(dag.picks))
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

fn visits(w: Work) -> u64 {
    [
        w.dispatches,
        w.scalar_ops,
        w.lane_ops,
        w.filter_lanes,
        w.runs,
        w.iterations,
        w.combines,
        w.search_probes,
        w.geometry,
        w.output,
    ]
    .into_iter()
    .fold(0, u64::saturating_add)
}

/// Comparable VM work, never wall time. Keep math calls separate so a
/// product chain can replace a transcendental. Memory is a feasibility
/// condition followed by a tie-break on equally costly schedules.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Price(u64, u64, u64);

fn price(w: Work) -> Price {
    Price(
        w.transcendentals,
        visits(w),
        w.row_reads.saturating_add(w.row_writes),
    )
}

/// Only used before any concrete geometry exists. Binding uses the exact
/// retained strips instead. Unknown control keeps both endpoints.
pub(super) fn estimate(schedule: crate::work::Schedule<'_>) -> (Price, Price) {
    let strip = crate::work::Strip {
        lanes: STRIP,
        ..Default::default()
    };
    let bounds = schedule.infer(&[], [strip; 4]);
    (price(bounds.upper), price(bounds.lower))
}

/// Selection policy only. Count visits to instruction, kernel and control
/// loops. Slot traffic and math/resource subclasses overlap those events.
/// Unknown control is compared at both endpoints, without probabilities.
pub(crate) fn savings(base: Bounds, other: Bounds) -> u64 {
    if base.dominates(other) {
        return 0;
    }
    if other.dominates(base) {
        return visits(base.lower).saturating_sub(visits(other.upper));
    }
    let lo = visits(base.lower).checked_sub(visits(other.lower));
    let hi = visits(base.upper).checked_sub(visits(other.upper));
    lo.zip(hi).map_or(0, |(a, b)| a.saturating_add(b) / 2)
}
