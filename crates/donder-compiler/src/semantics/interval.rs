//! Value ranges of numeric nodes, from literals, declared parameter ranges and
//! array lengths. They prove reduction bounds and nonzero divisors, and fold
//! operations whose result they decide.
//!
//! One rule table serves two drivers: every graph node records its interval
//! from its operands' as it is built, with the parameter ranges its graph
//! declares, and [`interval`] recomputes a node's with ranges and lengths an
//! instance supplies.
use super::Graph;
use donder_language::ir::{Binary, Context, Node, Op, Ternary, Unary};
use donder_language::{values::Type, values::Value};
use std::collections::HashMap;

/// An inclusive range of a numeric value, and whether it may be missing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Interval {
    pub min: f64,
    pub max: f64,
    missing: bool,
}

impl Interval {
    pub(crate) const ANY: Self = Self {
        min: -(f32::MAX as f64),
        max: f32::MAX as f64,
        missing: true,
    };

    fn exact(value: f64) -> Self {
        Self {
            min: value,
            max: value,
            missing: value.is_nan(),
        }
        .normalized()
    }

    pub(crate) fn new(min: f64, max: f64, missing: bool) -> Self {
        Self { min, max, missing }.normalized()
    }

    /// Bounds describe present values only. Overflow adds the missing
    /// alternative, even when a later operation narrows the numeric range.
    fn normalized(self) -> Self {
        if self.min.is_nan() || self.max.is_nan() {
            return Self::ANY;
        }
        let limit = f64::from(f32::MAX);
        Self {
            min: self.min.clamp(-limit, limit),
            max: self.max.clamp(-limit, limit),
            missing: self.missing || self.min < -limit || self.max > limit,
        }
    }

    /// Cardinality of a half-open integer range. Endpoint arithmetic
    /// wraps in the language, but counting the iterations never wraps.
    pub(crate) fn iterations_to(self, end: Self) -> Self {
        Self::new(
            (end.min - self.max).max(0.0),
            (end.max - self.min).max(0.0),
            false,
        )
    }

    fn union(self, other: Self) -> Self {
        Self::new(
            self.min.min(other.min),
            self.max.max(other.max),
            self.missing || other.missing,
        )
    }

    fn excludes_zero(self) -> bool {
        self.min > 0.0 || self.max < 0.0
    }

    /// Restrict to a branch where this value is present.
    pub(crate) fn present(self) -> Self {
        Self {
            missing: false,
            ..self
        }
    }

    /// A present real. Missing is the only other inhabitant.
    pub(crate) fn is_finite(self) -> bool {
        !self.missing
    }

    /// The one finite value the range holds, if it holds one.
    pub(crate) fn single(self) -> Option<f64> {
        (!self.missing && self.min == self.max && self.min.is_finite()).then_some(self.min)
    }

    /// Wider by more than 32-bit rounding over a few operations.
    pub(crate) fn widened(self) -> Self {
        let margin = |bound: f64| 1e-5 * bound.abs().max(1.0);
        Self::new(
            self.min - margin(self.min),
            self.max + margin(self.max),
            self.missing,
        )
    }

    fn corners(self, other: Self, op: impl Fn(f64, f64) -> f64) -> Self {
        let values = [
            op(self.min, other.min),
            op(self.min, other.max),
            op(self.max, other.min),
            op(self.max, other.max),
        ];
        if values.iter().any(|value| value.is_nan()) {
            return Self::ANY;
        }
        Self::new(
            values.iter().copied().fold(f64::INFINITY, f64::min),
            values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            self.missing || other.missing,
        )
    }

    fn monotonic(self, op: impl Fn(f64) -> f64) -> Self {
        Self::new(op(self.min), op(self.max), self.missing)
    }

    /// An int result: ints wrap, so a range past the int range may hold any int.
    fn wrapped(self) -> Self {
        let (min, max) = (f64::from(i32::MIN), f64::from(i32::MAX));
        if self.min < min || self.max > max {
            Self::new(min, max, false)
        } else {
            self
        }
    }
}

/// Bound a loop under the actual fixed values. The first slots are
/// automated, so neither their values nor their lengths are known.
pub(crate) fn index_span(
    graph: &Graph,
    start: Node,
    end: Node,
    values: &[Value],
    automated: usize,
) -> f64 {
    let mut analysis = Analysis {
        graph,
        bindings: Some((values, automated)),
        memo: HashMap::new(),
    };
    let first = analysis.of(start).min;
    analysis.of(end).max - first
}

/// Reuse the transfer functions under local hypotheses. The result is
/// valid only where the caller can establish every supplied fact.
pub(crate) fn assuming(
    graph: &Graph,
    node: Node,
    facts: impl IntoIterator<Item = (Node, Interval)>,
) -> Interval {
    Analysis {
        graph,
        bindings: None,
        memo: facts.into_iter().collect(),
    }
    .of(node)
}

/// The interval of a node about to join `graph` as `op`, from its operands'
/// recorded intervals and the graph's declared parameter ranges.
pub(crate) fn recorded(graph: &Graph, op: &Op) -> Interval {
    compute(graph, op, &mut Recorded(graph))
}

/// Intervals of a node's operands, and what is known about its leaves.
trait Known {
    fn of(&mut self, node: Node) -> Interval;
    fn param(&self, index: u32) -> Interval;
    /// The length of an array or marks parameter, when known.
    fn param_length(&self, index: u32) -> Option<usize>;
}

struct Recorded<'a>(&'a Graph);

impl Known for Recorded<'_> {
    fn of(&mut self, node: Node) -> Interval {
        self.0.annotation(node)
    }

    fn param(&self, index: u32) -> Interval {
        match self.0.params()[index as usize].range {
            Some((min, max)) => Interval::new(min, max, false),
            None => Interval::ANY,
        }
    }

    fn param_length(&self, _: u32) -> Option<usize> {
        None
    }
}

struct Analysis<'a> {
    graph: &'a Graph,
    bindings: Option<(&'a [Value], usize)>,
    memo: HashMap<Node, Interval>,
}

impl Analysis<'_> {
    fn fixed(&self, index: u32) -> Option<&Value> {
        let (values, automated) = self.bindings?;
        let i = index as usize;
        (i >= automated).then(|| &values[i])
    }
}

impl Known for Analysis<'_> {
    fn of(&mut self, node: Node) -> Interval {
        if let Some(&interval) = self.memo.get(&node) {
            return interval;
        }
        let graph = self.graph;
        let interval = compute(graph, graph.op(node), self);
        self.memo.insert(node, interval);
        interval
    }

    fn param(&self, index: u32) -> Interval {
        if self.bindings.is_none() {
            return Recorded(self.graph).param(index);
        }
        match self.fixed(index) {
            Some(Value::Int(n)) => Interval::exact(f64::from(*n)),
            Some(Value::Float(x)) if x.is_finite() => Interval::exact(f64::from(*x)),
            _ => Interval::ANY,
        }
    }

    fn param_length(&self, index: u32) -> Option<usize> {
        match self.fixed(index)? {
            Value::Array(items) => Some(items.len()),
            Value::Marks(marks) => Some(marks.len()),
            _ => None,
        }
    }
}

fn compute(graph: &Graph, op: &Op, known: &mut impl Known) -> Interval {
    match op {
        Op::Constant(constant) => match constant.value {
            Value::Int(value) => Interval::exact(f64::from(value)),
            Value::Float(value) => Interval::exact(f64::from(value)),
            Value::Color(c) => Interval::exact(c.red.into())
                .union(Interval::exact(c.green.into()))
                .union(Interval::exact(c.blue.into())),
            _ => Interval::ANY,
        },
        Op::Param(index) => known.param(*index),
        Op::LoopIndex(id) => {
            let data = graph.loop_(*id);
            let (start, end) = (known.of(data.start), known.of(data.end));
            Interval::new(start.min, end.max - 1.0, false)
        }
        // Authored coordinates and their extrema are finite. In particular
        // a projection with a zero coefficient does not depend on that axis.
        Op::Context(
            Context::PixelX
            | Context::PixelY
            | Context::PixelZ
            | Context::TargetMinX
            | Context::TargetMaxX
            | Context::TargetMinY
            | Context::TargetMaxY
            | Context::TargetMinZ
            | Context::TargetMaxZ,
        ) => Interval::new(-f64::from(f32::MAX), f64::from(f32::MAX), false),
        // Time observations originate in Durations, whose seconds fit u64.
        Op::Context(Context::Time | Context::Origin) => {
            Interval::new(-(u64::MAX as f64), u64::MAX as f64, false)
        }
        Op::Context(Context::Duration) => Interval::new(0.0, u64::MAX as f64, false),
        Op::Context(
            Context::PixelIndex
            | Context::PixelMember
            | Context::PixelStrand
            | Context::PixelAlong
            | Context::TargetCount
            | Context::TargetMembers
            | Context::TargetStrands
            | Context::TargetStrandLength,
        ) => Interval::new(0.0, f64::from(i32::MAX), false),
        Op::Reduce(id)
            if matches!(
                graph.loop_(*id).reducer,
                super::Reducer::Min | super::Reducer::Max
            ) && *graph.ty(graph.loop_(*id).body) == Type::Float =>
        {
            let data = graph.loop_(*id);
            let body = known.of(data.body);
            let may_skip =
                data.filter.is_some() || known.of(data.start).max >= known.of(data.end).min;
            Interval::new(body.min, body.max, body.missing || may_skip)
        }
        Op::Reduce(id)
            if graph.loop_(*id).reducer == super::Reducer::Sum
                && *graph.ty(graph.loop_(*id).body) == Type::Int =>
        {
            let data = graph.loop_(*id);
            let (lo, hi) = (known.of(data.start), known.of(data.end));
            let term = known.of(data.body);
            let capacity = (hi.max - lo.min).max(0.0);
            if !capacity.is_finite() || !term.is_finite() {
                return Interval::ANY;
            }
            let least = match data.filter {
                None => (hi.min - lo.max).max(0.0),
                Some(_) if lo.max <= 0.0 && hi.min > 0.0 && data.keeps_center => 1.0,
                Some(_) => 0.0,
            };
            term.corners(Interval::new(least, capacity, false), |x, n| x * n)
                .wrapped()
        }
        Op::ParamIntegral(_)
        | Op::Context(_)
        | Op::Read { .. }
        | Op::Reduce(_)
        | Op::Items(_)
        | Op::Neighbor
        | Op::Tap { .. }
        | Op::Scan { .. } => Interval::ANY,
        Op::Pick { items, .. } => items
            .iter()
            .map(|&item| known.of(item))
            .reduce(Interval::union)
            .unwrap_or(Interval::ANY),
        Op::Unary(op, a) => unary(graph, *op, *a, known),
        Op::Binary(op, a, b) => binary(graph, *op, *a, *b, known),
        Op::Ternary(Ternary::Rgb, r, g, b) => known.of(*r).union(known.of(*g)).union(known.of(*b)),
        Op::Ternary(Ternary::Mix, a, b, t) => {
            let (x, y, t) = (known.of(*a), known.of(*b), known.of(*t));
            let delta = y.corners(x, |a, b| a - b);
            x.corners(delta.corners(t, |a, b| a * b), |a, b| a + b)
        }
        Op::Ternary(Ternary::Clamp, value, min, max) => {
            let (value, min, max) = (known.of(*value), known.of(*min), known.of(*max));
            // Both endpoints follow min(max(x, lo), hi), even for inverted bounds.
            Interval::new(
                value.min.max(min.min).min(max.min),
                value.max.max(min.max).min(max.max),
                value.missing || min.missing || max.missing,
            )
        }
        Op::Ternary(..) | Op::Quaternary(..) => Interval::ANY,
        Op::Select(_, yes, no) => known.of(*yes).union(known.of(*no)),
        Op::Switch { arms, .. } => arms
            .iter()
            .map(|&arm| known.of(arm))
            .reduce(Interval::union)
            .unwrap_or(Interval::ANY),
    }
}

/// Project through componentwise operations on demand. In particular
/// green(rgb(missing, x, y) * t) depends only on x and t. Reuse the
/// scalar transfer rules without tripling every node's stored range.
struct Channel<'a> {
    graph: &'a Graph,
    projection: Unary,
    whole: &'a mut dyn Known,
    memo: HashMap<Node, Interval>,
}

impl Known for Channel<'_> {
    fn of(&mut self, node: Node) -> Interval {
        let graph = self.graph;
        if *graph.ty(node) != Type::Color {
            return self.whole.of(node);
        }
        if let Some(&bound) = self.memo.get(&node) {
            return bound;
        }
        let i = match self.projection {
            Unary::Red => 0,
            Unary::Green => 1,
            _ => 2,
        };
        let op = graph.op(node);
        let bound = match *op {
            Op::Constant(ref c) if let Value::Color(color) = c.value => {
                Interval::exact([color.red, color.green, color.blue][i].into())
            }
            Op::Ternary(Ternary::Rgb, r, g, b) => self.whole.of([r, g, b][i]),
            Op::Binary(..)
            | Op::Ternary(Ternary::Mix, ..)
            | Op::Select(..)
            | Op::Switch { .. }
            | Op::Pick { .. } => compute(graph, op, self),
            _ => self.whole.of(node),
        };
        self.memo.insert(node, bound);
        bound
    }

    fn param(&self, index: u32) -> Interval {
        self.whole.param(index)
    }
    fn param_length(&self, index: u32) -> Option<usize> {
        self.whole.param_length(index)
    }
}

fn unary(graph: &Graph, op: Unary, a: Node, known: &mut impl Known) -> Interval {
    let value = known.of(a);
    let int = *graph.ty(a) == Type::Int;
    match op {
        Unary::Negate if int => Interval::new(-value.max, -value.min, false).wrapped(),
        Unary::Negate => Interval::new(-value.max, -value.min, value.missing),
        Unary::Abs => {
            let low = if value.min <= 0.0 && value.max >= 0.0 {
                0.0
            } else {
                value.min.abs().min(value.max.abs())
            };
            let abs = Interval::new(low, value.min.abs().max(value.max.abs()), value.missing);
            if int { abs.wrapped() } else { abs }
        }
        Unary::Floor => value.monotonic(f64::floor),
        Unary::Ceil => value.monotonic(f64::ceil),
        Unary::Round => value.monotonic(f64::round),
        Unary::Sqrt => Interval::new(
            value.min.max(0.0).sqrt(),
            value.max.max(0.0).sqrt(),
            value.missing || value.min < 0.0,
        ),
        Unary::IntToFloat => {
            let (min, max) = (f64::from(i32::MIN), f64::from(i32::MAX as f32));
            Interval::new(
                value.min.max(min) as f32 as f64,
                value.max.min(max) as f32 as f64,
                false,
            )
        }
        // Truncation saturates at the int range, and NaN becomes zero.
        Unary::FloatToInt => {
            let min = value
                .min
                .trunc()
                .clamp(f64::from(i32::MIN), f64::from(i32::MAX));
            let max = value
                .max
                .trunc()
                .clamp(f64::from(i32::MIN), f64::from(i32::MAX));
            let converted = Interval::new(min, max, false);
            if value.missing {
                converted.union(Interval::exact(0.0))
            } else {
                converted
            }
        }
        Unary::Len => field_length(graph, a, known),
        Unary::Smoothstep | Unary::Rand => Interval::new(0.0, 1.0, value.missing),
        Unary::Red | Unary::Green | Unary::Blue => Channel {
            graph,
            projection: op,
            whole: known,
            memo: HashMap::new(),
        }
        .of(a),
        Unary::Intensity => value,
        Unary::Exp => value.monotonic(f64::exp),
        Unary::Sin | Unary::Cos => Interval::new(-1.0, 1.0, !value.is_finite()),
        _ => Interval::ANY,
    }
}

fn binary(graph: &Graph, op: Binary, a: Node, b: Node, known: &mut impl Known) -> Interval {
    let (left, right) = (known.of(a), known.of(b));
    let ty = graph.ty(a);
    let int = *ty == Type::Int;
    match op {
        // Array observations have the same range before and after
        // legalization to a clamped Entry. Prefixes include the seed.
        Binary::Index | Binary::Entry => match graph.op(a) {
            Op::Items(items) => items
                .iter()
                .map(|&n| known.of(n))
                .reduce(Interval::union)
                .unwrap_or(Interval::ANY),
            Op::Reduce(id) => {
                let data = graph.loop_(*id);
                let item = known.of(data.body);
                match data.reducer {
                    super::Reducer::Table => item.union(Interval::exact(0.0)),
                    super::Reducer::RunningSum if *graph.ty(data.body) == Type::Int => {
                        let count = (known.of(data.end).max - known.of(data.start).min).max(0.0);
                        item.corners(Interval::new(0.0, count, false), |x, n| x * n)
                            .wrapped()
                    }
                    _ => Interval::ANY,
                }
            }
            _ => Interval::ANY,
        },
        Binary::Add if int => left.corners(right, |a, b| a + b).wrapped(),
        Binary::Subtract if int => left.corners(right, |a, b| a - b).wrapped(),
        Binary::Multiply if int => left.corners(right, |a, b| a * b).wrapped(),
        // A square is never negative.
        Binary::Multiply if a == b => {
            let (low, high) = (left.min * left.min, left.max * left.max);
            let least = if left.min <= 0.0 && left.max >= 0.0 {
                0.0
            } else {
                low.min(high)
            };
            Interval::new(least, low.max(high), left.missing)
        }
        Binary::Add => left.corners(right, |a, b| a + b),
        Binary::Subtract if matches!(*graph.op(b),Op::Unary(Unary::Floor,x) if x==a) => {
            Interval::new(0.0, 1.0, !left.is_finite())
        }
        Binary::Subtract => left.corners(right, |a, b| a - b),
        Binary::Multiply => left.corners(right, |a, b| a * b),
        Binary::Divide if !int && right.excludes_zero() => left.corners(right, |a, b| a / b),
        Binary::Min => Interval::new(
            left.min.min(right.min),
            left.max.min(right.max),
            left.missing || right.missing,
        ),
        Binary::Max => Interval::new(
            left.min.max(right.min),
            left.max.max(right.max),
            left.missing || right.missing,
        ),
        // The range of a fixed curve bounds its linear interpolation.
        // Position and degenerate segments can still produce missing.
        Binary::CurveSample if left.is_finite() => Interval::new(left.min, left.max, true),
        Binary::ValueOr => Interval::new(
            left.min.min(right.min),
            left.max.max(right.max),
            left.missing && right.missing,
        ),
        Binary::Remainder if !int && right.excludes_zero() => {
            let magnitude = right.min.abs().max(right.max.abs());
            Interval::new(-magnitude, magnitude, left.missing || right.missing)
        }
        Binary::Remainder if int && right.excludes_zero() => {
            let magnitude = right.min.abs().max(right.max.abs()) - 1.0;
            Interval::new(-magnitude, magnitude, false)
        }
        Binary::MarkLastIndex => match length(graph, a, known) {
            Some(length) => Interval::new(-1.0, length as f64 - 1.0, false),
            None => Interval::new(-1.0, f64::from(i32::MAX), false),
        },
        _ => Interval::ANY,
    }
}

/// Bounds must be provable before the target turns a table into rows.
fn field_length(graph: &Graph, node: Node, known: &mut impl Known) -> Interval {
    match *graph.op(node) {
        Op::Reduce(id) if graph.loop_(id).reducer.tabulates() => {
            let data = graph.loop_(id);
            let lo = known.of(data.start);
            let hi = known.of(data.end);
            let seed = if data.reducer == super::Reducer::RunningSum {
                1.0
            } else {
                0.0
            };
            let count = lo.iterations_to(hi);
            Interval::new(count.min + seed, count.max + seed, false)
        }
        Op::Select(_, yes, no) => {
            field_length(graph, yes, known).union(field_length(graph, no, known))
        }
        Op::Switch { ref arms, .. } => arms
            .iter()
            .map(|&a| field_length(graph, a, known))
            .reduce(Interval::union)
            .unwrap_or(Interval::ANY),
        _ => match length(graph, node, known) {
            Some(n) => Interval::exact(n as f64),
            None => Interval::new(0.0, f64::from(i32::MAX), false),
        },
    }
}

/// The length of an array or marks value, when known.
fn length(graph: &Graph, node: Node, known: &impl Known) -> Option<usize> {
    match graph.op(node) {
        Op::Items(items) => Some(items.len()),
        Op::Param(index) => known.param_length(*index),
        Op::Constant(constant) => match &constant.value {
            Value::Array(items) => Some(items.len()),
            Value::Marks(marks) => Some(marks.len()),
            _ => None,
        },
        _ => None,
    }
}
