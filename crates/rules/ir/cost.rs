//! Structural extraction before scratch placement. Price the shared DAG
//! terms once in their exclusive region. A region can subsequently run
//! once, once per strip or once per iteration. These are structural
//! tie-breaks for schedules whose work vectors are incomparable.
use crate::work::{Strip, Work};
use donder_language::ir::{Binary, Graph, Node, Op, Ternary, Unary};
use donder_runtime_types::{Type, Value, bytecode::STRIP};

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
        let row = g.domain(n).per_pixel();
        let math = matches!(
            op,
            Op::Unary(
                Unary::Exp | Unary::Log | Unary::Sin | Unary::Cos | Unary::Tan | Unary::Sqrt,
                ..
            ) | Op::Binary(Binary::Power | Binary::Atan2, ..)
        );
        let channels = channels(g, n);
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
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Price(u64, u64, u64);

fn price(w: Work) -> Price {
    Price(
        w.transcendentals,
        visits(w),
        w.row_reads.saturating_add(w.row_writes),
    )
}

impl Price {
    fn charge(&mut self, p: Self, count: u64) {
        self.0 = self.0.saturating_add(p.0.saturating_mul(count));
        self.1 = self.1.saturating_add(p.1.saturating_mul(count));
        self.2 = self.2.saturating_add(p.2.saturating_mul(count));
    }
    pub(crate) fn plus(mut self, other: Self) -> Self {
        self.charge(other, 1);
        self
    }
    pub(crate) fn saving(self, other: Self) -> u64 {
        if other.0 > self.0 {
            return 0;
        }
        self.1.saturating_sub(other.1)
    }
}

/// Linear coefficients of a scheduled IR graph. All rates are structural
/// estimates. Only work::Schedule computes bounds for installed bytecode.
#[derive(Default, Clone, Copy)]
pub(crate) struct Cost {
    query: Price,
    target: Price,
    strip: Price,
    lane: Price,
}

impl Cost {
    pub(crate) fn at(self, strips: impl IntoIterator<Item = Strip>) -> Price {
        let mut result = Price::default();
        for (i, s) in strips.into_iter().enumerate() {
            if i == 0 {
                result = self.query;
            }
            if i == 0 || s.new_target {
                result.charge(self.target, 1);
            }
            result.charge(self.strip, 1);
            result.charge(self.lane, s.lanes as u64);
            result.1 = result.1.saturating_add(s.geometry as u64);
        }
        result
    }

    pub(super) fn typical(self) -> Price {
        self.at([Strip {
            lanes: STRIP,
            ..Default::default()
        }; 4])
    }
}

use super::{
    facts::{Facts, Fold, Stage},
    kernel::Kernel,
};
use donder_runtime_types::bytecode::MAX_ITERATIONS;

fn count(g: &Graph, id: donder_language::ir::LoopId, end: Option<i32>) -> u64 {
    let data = g.loop_(id);
    let a = g.interval(data.start);
    let span = end.map_or_else(
        || a.iterations_to(g.interval(data.end)).max,
        |b| f64::from(b) - a.min,
    );
    (span as u64).min(MAX_ITERATIONS as u64)
}

/// A short-circuit conjunction can reject a lane at each step. Only
/// follow the arm that can still accept. These estimates never authorize
/// erasing a test, reducing scratch, or changing evaluation order.
fn accepted(g: &Graph, mut filter: Node, mut rate: u64) -> u64 {
    while rate > 1 {
        if let Some(Value::Bool(holds)) = g.constant_value(filter) {
            return if *holds { rate } else { 0 };
        }
        rate = rate.div_ceil(2);
        let Op::Select(_, yes, no) = *g.op(filter) else {
            break;
        };
        filter = match (g.constant_value(yes), g.constant_value(no)) {
            (Some(Value::Bool(false)), _) => no,
            (_, Some(Value::Bool(false))) => yes,
            _ => break,
        };
    }
    rate
}

impl Facts {
    /// Interpret the scheduled DAG without creating virtual instructions.
    /// A region is charged once, including all non-eager arms in the
    /// pessimistic case. A field producer and its lookups have separate rates.
    pub(super) fn cost(&self, g: &Graph) -> Cost {
        let batch = self.execution.vector;
        let fuse = self.execution.fuse;
        let mut cost = Cost::default();
        let mut visits = vec![1u64; self.regions.len()];
        for &n in self.nodes.iter().rev() {
            let term = &self[n];
            let rate = term.region.map_or(1, |r| visits[r]);
            let mut child_rate = rate;
            if let Op::Reduce(id) = *g.op(n)
                && matches!(
                    term.fold,
                    Some(Fold::Ordered { .. } | Fold::Stencil | Fold::Search)
                )
            {
                let span = count(g, id, None);
                child_rate = rate.saturating_mul(span);
                if matches!(term.fold, Some(Fold::Search)) {
                    // One ordered point producer per tile. Queries probe
                    // buckets rather than executing the source predicate.
                    cost.strip.charge(Price(0, 1, 1), child_rate);
                    child_rate = rate.saturating_mul(span.div_ceil(STRIP as u64));
                }
                cost.strip.charge(Price(0, 1, 0), child_rate);
                cost.lane.charge(Price(0, 1, 1), child_rate);
            }
            for &r in &term.children {
                visits[r] = child_rate;
            }
            if let Op::Reduce(id) = *g.op(n)
                && let [_, contribution, suffixes @ ..] = &term.children[..]
                && let Some(mut filter) = g.loop_(id).filter
            {
                // A failed guard skips every later guard and the contribution.
                // Use the midpoint of each unknown conditional interval.
                if let Some(guard) = &term.guard {
                    for (i, &region) in suffixes.iter().enumerate() {
                        if !guard.conditions[..i].contains(&guard.conditions[i]) {
                            child_rate = child_rate.div_ceil(2);
                        }
                        visits[region] = child_rate;
                    }
                    filter = guard.rest;
                }
                if matches!(term.fold, Some(Fold::Ordered { .. })) {
                    child_rate = accepted(g, filter, child_rate);
                }
                visits[*contribution] = child_rate;
            }
            if self.products.values().any(|p| p.aliases.contains_key(&n)) {
                continue;
            }
            if matches!(g.op(n), Op::Context(c) if super::emit::pixel_input(*c).is_some())
                || matches!(term.kernel, Kernel::Covered)
                || (fuse && term.consumed)
                || matches!(
                    g.op(n),
                    Op::LoopIndex(_) | Op::Unary(Unary::Red | Unary::Green | Unary::Blue, _)
                )
            {
                continue;
            }
            // A covered clamp supplies the raw value. Its two bounds
            // disappear if no other use needs them as constants.
            if matches!(g.op(n), Op::Constant(_))
                && !term.users.is_empty()
                && term.users.iter().all(|&user| {
                    matches!(self[user].kernel, Kernel::Covered)
                        && matches!(*g.op(user),Op::Ternary(Ternary::Clamp,x,_,_) if x!=n)
                })
            {
                continue;
            }
            let mut t = if term.lookup {
                Terms {
                    scalar: 1,
                    ..Terms::default()
                }
            } else {
                Terms::of(g, n)
            };
            let mut fixed = t.work(0);
            if matches!(term.kernel, Kernel::Gradient { .. }) {
                // A scaled sample is one color kernel.
                t.channels = t.row;
                fixed.runs = t.row.into();
            } else if !term.lookup
                && (matches!(g.op(n), Op::Ternary(Ternary::Rgb, ..))
                    || (*g.ty(n) == Type::Color && matches!(g.op(n), Op::Constant(_))))
            {
                // RGB construction writes three individual components.
                fixed = fixed.repeated(3);
                t.channels *= 3;
                t.row *= 3;
            } else if t.scalar != 0 {
                fixed.scalar_ops = channels(g, n).into();
            }
            let fixed = price(fixed);
            match term.stage {
                Stage::Query => cost.query.charge(fixed, 1),
                Stage::Target => cost.target.charge(fixed, 1),
                Stage::Field if !term.lookup => (),
                Stage::Body if term.region.is_none() => (),
                _ => {
                    cost.strip.charge(fixed, rate);
                    cost.lane.charge(
                        Price(t.row_math.into(), t.channels.into(), t.row.into()),
                        rate,
                    );
                }
            }
        }
        for group in self.fields.chunk_by(|a, b| a.index == b.index) {
            let shared = batch && group.len() > 1 && group.iter().all(|f| f.batch);
            for (i, field) in group.iter().enumerate() {
                let at = if field.at(Stage::Target)
                    || (!field.at(Stage::Query) && self[field.owner].stage == Stage::Target)
                {
                    &mut cost.target
                } else {
                    &mut cost.query
                };
                let span = count(g, field.index, field.end);
                let vector = batch && field.batch;
                if !shared || i == 0 {
                    at.charge(Price(0, 1, 0), 1);
                }
                for &n in &field.terms {
                    if shared && group[..i].iter().any(|f| f.terms.contains(&n)) {
                        continue;
                    }
                    let t = Terms::of(g, n);
                    let dispatch = if vector { u64::from(span > 0) } else { span };
                    at.charge(Price(0, 1, 0), dispatch);
                    at.charge(Price(u64::from(t.scalar_math + t.row_math), 1, 0), span);
                }
            }
        }
        cost
    }
}
