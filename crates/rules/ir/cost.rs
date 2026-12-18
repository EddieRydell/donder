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
    pub(crate) fn primary(self) -> u64 {
        self.0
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
        let limit = end.map_or(f64::from(data.max_span), |e| {
            (f64::from(e) - start.min).min(f64::from(data.max_span))
        });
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

/// The synthesized attributes of one scheduled IR root. No VM code or
/// assigned locations are retained by alternatives.
pub(crate) struct Cost {
    pub(super) demand: super::interpret::ResultOf<crate::work::Measure>,
    pub(super) lifetimes: super::lifetimes::Lifetimes,
    pub(super) scratch: [donder_runtime_types::bytecode::Scratch; 2],
    words: u16,
}
impl Cost {
    pub(super) fn infer(
        g: &Graph,
        root: Node,
        facts: &super::facts::Facts,
    ) -> Result<Self, super::LowerError> {
        use super::LowerError;
        use crate::work::Algebra;
        use donder_runtime_types::bytecode::{MAX_DEPTH, MAX_ROW_BYTES};
        let mut demand = super::interpret::fold::<crate::work::Measure>(g, root, facts)?;
        demand.head.append(&mut demand.query);
        std::mem::swap(&mut demand.head, &mut demand.query);
        let words =
            u16::try_from(demand.query.words() + demand.target.words() + demand.body.words())
                .map_err(|_| LowerError::Code)?;
        let lifetimes = super::lifetimes::Lifetimes::of(
            [&mut demand.query, &mut demand.target, &mut demand.body],
            demand.counts,
            demand.result,
        );
        let scratch = lifetimes.extent()?;
        crate::work::Measure::project([&mut demand.query, &mut demand.target, &mut demand.body]);
        if scratch[1].row_bytes() > MAX_ROW_BYTES {
            return Err(LowerError::Rows(scratch[1].row_bytes()));
        }
        if demand.depth > MAX_DEPTH {
            return Err(LowerError::Depth(demand.depth));
        }
        Ok(Self {
            demand,
            lifetimes,
            scratch,
            words,
        })
    }
    pub(crate) fn estimate(
        &self,
        strips: impl IntoIterator<Item = crate::work::Strip>,
    ) -> crate::work::Work {
        let d = &self.demand;
        crate::work::Sections::new(&d.query, &d.target, &d.body, &d.repetitions).estimate(strips)
    }
    pub(crate) fn storage(&self) -> crate::work::Storage {
        crate::work::Storage {
            arena_words: self.scratch[0].arena_words(self.scratch[1]),
            depth: self.demand.depth,
            scans: self.demand.scans,
        }
    }
    pub(super) fn footprint(&self) -> usize {
        self.storage().arena_words * 4
            + usize::from(self.words) * size_of::<donder_runtime_types::InstructionWord>()
    }
    pub(super) fn bytes(&self) -> usize {
        crate::PreparedShow::program_bytes(usize::from(self.words), self.demand.resources.len())
    }
    pub(crate) fn program(&self, inputs: usize) -> donder_runtime::ProgramDemand<'_> {
        let d = &self.demand;
        donder_runtime::ProgramDemand {
            words: self.words.into(),
            scratch: self.scratch,
            scans: d.scans,
            depth: d.depth,
            inputs,
            resources: &d.resources,
            enums: &d.enums,
            spatial: d.query.spatial || d.target.spatial || d.body.spatial,
            structure: d.query.structure || d.target.structure || d.body.structure,
            stencil: d.body.stencil,
        }
    }
    /// Compare the virtual-name derivation with the independently decoded,
    /// physically aliased program. Supply identical range proofs to both.
    #[cfg(test)]
    pub(super) fn check(&self, program: &donder_runtime_types::bytecode::BytecodeProgram) {
        use crate::work::{Schedule, Sections, Storage};
        assert_eq!(self.storage(), Storage::of(program));
        assert_eq!(
            self.bytes(),
            crate::PreparedShow::program_bytes(program.code.len(), program.resources.len())
        );
        let [q, t, b] = Schedule::from(program).measures();
        let decoded = Sections::new(&q, &t, &b, &self.demand.repetitions);
        let tail = Strip {
            lanes: 73,
            first: Some(0),
            count: Some(73),
            new_target: true,
            ..Strip::default()
        };
        assert_eq!(self.estimate(REFERENCE), decoded.estimate(REFERENCE));
        assert_eq!(self.estimate([tail]), decoded.estimate([tail]));
    }
}
