//! Substitute into a fresh lexical environment. Instantiation, fusion,
//! constant signals and extraction use the same traversal. Demand each
//! source term once and normalize it under the target bindings.
use super::directed::{Fact, Kind, Plan};
use crate::optimize::Scope;
use crate::semantics::Graph;
use donder_language::ir::{
    Binary, Context, Domain, LoopId, Node, Op, Ternary, TooManyLoops, Unary,
};
use donder_language::{Edges, SignalPixel};
use donder_language::{values::Color, values::Type, values::Value};

/// A query of a curve, with its other operands, as built in the target.
#[derive(Clone, Copy)]
pub(crate) enum CurveQuery {
    Sample(Node),
    Integral(Node),
    /// A value, and the position it is reached at or after.
    FirstCrossing(Node, Node),
    /// A value, and the position it is reached at or before.
    LastCrossing(Node, Node),
}

impl CurveQuery {
    pub(crate) fn kind(self) -> Kind {
        match self {
            Self::Sample(_) => Kind::CurveSample,
            Self::Integral(_) => Kind::CurveIntegral,
            Self::FirstCrossing(..) => Kind::FirstCrossing,
            Self::LastCrossing(..) => Kind::LastCrossing,
        }
    }

    pub(crate) fn position(self) -> Node {
        match self {
            Self::Sample(x)
            | Self::Integral(x)
            | Self::FirstCrossing(_, x)
            | Self::LastCrossing(_, x) => x,
        }
    }

    pub(crate) fn at(self, x: Node) -> Self {
        match self {
            Self::Sample(_) => Self::Sample(x),
            Self::Integral(_) => Self::Integral(x),
            Self::FirstCrossing(v, _) => Self::FirstCrossing(v, x),
            Self::LastCrossing(v, _) => Self::LastCrossing(v, x),
        }
    }

    /// The query of `curve`.
    pub(crate) fn of(self, target: &mut Scope, curve: Node) -> Node {
        match self {
            Self::Sample(at) => target.binary(Binary::CurveSample, curve, at),
            Self::Integral(at) => target.binary(Binary::CurveIntegral, curve, at),
            Self::FirstCrossing(value, after) => {
                target.ternary(Ternary::CurveFirstCrossing, curve, value, after)
            }
            Self::LastCrossing(value, before) => {
                target.ternary(Ternary::CurveLastCrossing, curve, value, before)
            }
        }
    }
}

// These are the only observations a substitution makes of an index span.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub(super) small: bool,
    pub(super) singleton: bool,
}

pub(crate) trait Substitute {
    /// A shared term keeps its original position even under a skipped arm.
    fn shared(&mut self, _source: &Graph, _node: Node) -> bool {
        true
    }
    fn prune_choices(&self) -> bool {
        true
    }
    /// Bind a whole term before demanding any of its operands.
    fn replace(&mut self, _target: &mut Scope, _node: Node) -> Option<Node> {
        None
    }
    /// Follow an equivalent source term in place of `node`.
    fn redirect(&mut self, _node: Node) -> Option<Node> {
        None
    }
    fn param(&mut self, target: &mut Scope, index: u32) -> Node {
        target.add(Op::Param(index))
    }
    fn param_integral(&mut self, target: &mut Scope, index: u32) -> Node {
        target.add(Op::ParamIntegral(index))
    }
    fn context(&mut self, target: &mut Scope, context: Context) -> Node {
        target.add(Op::Context(context))
    }
    fn read(
        &mut self,
        target: &mut Scope,
        input: u32,
        pixel: SignalPixel<Node>,
    ) -> Result<Node, TooManyLoops> {
        Ok(target.add(Op::Read { input, pixel }))
    }
    /// A replacement for a query of `curve`, both already built in the target.
    fn curve_query(
        &mut self,
        _target: &mut Scope,
        _curve: Node,
        _query: CurveQuery,
    ) -> Option<Node> {
        None
    }
    /// A replacement for a sample of `gradient` at `at`, both already built
    /// in the target.
    fn gradient_sample(&mut self, _target: &mut Scope, _gradient: Node, _at: Node) -> Option<Node> {
        None
    }
    /// Exclusive integral endpoint for i < bound, if fixed.
    fn upper_limit(&mut self, _graph: &Graph, _bound: Node) -> Option<i32> {
        None
    }

    /// A representation for the whole contribution, consuming its mask.
    fn contribution(
        &mut self,
        _target: &mut Scope,
        _id: LoopId,
        _reducer: donder_language::ir::Reducer,
        _body: Node,
        _filter: Option<Node>,
    ) -> Option<Node> {
        None
    }
    /// The filter to use with the rebuilt contribution while its loop is open.
    fn loop_filter(
        &mut self,
        _target: &mut Scope,
        _reducer: donder_language::ir::Reducer,
        _body: Node,
        filter: Option<Node>,
    ) -> Option<Node> {
        filter
    }
    /// An available prepared reciprocal slot.
    fn reciprocal(&self, _divisor: Node) -> Option<u32> {
        None
    }
    /// A value known before playback, for a condition or reduction bound.
    fn decide(&mut self, _target: &Graph, _node: Node) -> Option<Value> {
        None
    }
    /// Upper bound on the size of the interval covering all lanes.
    fn index_span(&mut self, _target: &Graph, _start: Node, _end: Node) -> Span {
        Span::default()
    }
}

fn selected(
    g: &Graph,
    index: Node,
    arms: &[Node],
    enabled: bool,
    value: Option<&Value>,
) -> Option<Node> {
    let fact = match g.ty(index) {
        Type::Bool => Fact::Prune {
            enabled,
            value: Kind::literal(value),
        },
        Type::Enum(_) => Fact::PruneSwitch {
            enabled,
            known: value.is_some(),
        },
        _ => unreachable!("choice index"),
    };
    match fact.plan() {
        Plan::B => Some(arms[0]),
        Plan::C => Some(arms[1]),
        Plan::Chosen => Some(donder_language::ir::chosen(g, index, arms, value?)),
        Plan::Keep => None,
        _ => unreachable!("selected arm"),
    }
}

fn control(g: &Graph, substitute: &mut impl Substitute, node: Node, defer: bool) -> Option<Value> {
    let fact = Fact::Control {
        defer,
        fixed: g.domain(node).is_instance_fixed(),
        closed: g.loops_of(node).is_empty(),
    };
    match fact.plan() {
        Plan::Evaluate => substitute.decide(g, node),
        Plan::Keep => None,
        _ => unreachable!("control evaluation"),
    }
}

pub(crate) struct Rebuild<'a> {
    from: &'a Graph,
    memo: Vec<Option<Node>>,
    neighbor: Option<Node>,
}

impl<'a> Rebuild<'a> {
    /// Reuse an existing target node for every occurrence of a source node.
    pub(crate) fn bind(&mut self, source: Node, target: Node) {
        self.memo[source.index()] = Some(target);
    }
    pub(crate) fn has_bindings(&self) -> bool {
        self.memo.iter().any(Option::is_some)
    }

    pub(crate) fn new(from: &'a Graph) -> Self {
        Self {
            from,
            memo: vec![None; from.nodes().len()],
            neighbor: None,
        }
    }

    pub(crate) fn node(
        &mut self,
        target: &mut Scope,
        node: Node,
        substitute: &mut impl Substitute,
    ) -> Result<Node, TooManyLoops> {
        if let Some(built) = self.memo[node.index()] {
            return Ok(built);
        }
        if let Some(built) = substitute.replace(target, node) {
            self.bind(node, built);
            return Ok(built);
        }
        if let Some(other) = substitute.redirect(node) {
            let built = self.node(target, other, substitute)?;
            self.bind(node, built);
            return Ok(built);
        }
        let built = match self.from.op(node).clone() {
            // Beta reduction. The lexical edges already point at the
            // actuals. Rebuilding the body demands each used argument once.
            Op::Constant(constant) => target.add(Op::Constant(constant)),
            Op::Param(index) => substitute.param(target, index),
            Op::ParamIntegral(index) => substitute.param_integral(target, index),
            Op::Context(context) => substitute.context(target, context),
            Op::LoopIndex(_) => unreachable!("a loop index is mapped with its reduction"),
            Op::Unary(op, a) => {
                let a = self.node(target, a, substitute)?;
                target.unary(op, a)
            }
            Op::Binary(op @ (Binary::CurveSample | Binary::CurveIntegral), curve, at) => {
                let curve = self.node(target, curve, substitute)?;
                let at = self.node(target, at, substitute)?;
                let query = match op {
                    Binary::CurveSample => CurveQuery::Sample(at),
                    _ => CurveQuery::Integral(at),
                };
                substitute
                    .curve_query(target, curve, query)
                    .unwrap_or_else(|| query.of(target, curve))
            }
            Op::Ternary(
                op @ (Ternary::CurveFirstCrossing | Ternary::CurveLastCrossing),
                curve,
                value,
                bound,
            ) => {
                let curve = self.node(target, curve, substitute)?;
                let value = self.node(target, value, substitute)?;
                let bound = self.node(target, bound, substitute)?;
                let query = match op {
                    Ternary::CurveFirstCrossing => CurveQuery::FirstCrossing(value, bound),
                    _ => CurveQuery::LastCrossing(value, bound),
                };
                substitute
                    .curve_query(target, curve, query)
                    .unwrap_or_else(|| query.of(target, curve))
            }
            Op::Binary(Binary::GradientSample, gradient, at) => {
                let gradient = self.node(target, gradient, substitute)?;
                let at = self.node(target, at, substitute)?;
                substitute
                    .gradient_sample(target, gradient, at)
                    .unwrap_or_else(|| target.binary(Binary::GradientSample, gradient, at))
            }
            Op::Binary(op, a, b) => {
                let a = self.node(target, a, substitute)?;
                let prepared = substitute
                    .reciprocal(b)
                    .map(|slot| (slot, Fact::UseReciprocal { op: op.into() }.plan()));
                match prepared {
                    None | Some((_, Plan::Keep)) => {
                        let b = self.node(target, b, substitute)?;
                        target.binary(op, a, b)
                    }
                    Some((slot, expr)) => {
                        let inverse = target.add(Op::Param(slot));
                        expr.build(target, &[a, inverse])
                    }
                }
            }
            Op::Quaternary(op, a, b, c, d) => {
                let a = self.node(target, a, substitute)?;
                let b = self.node(target, b, substitute)?;
                let c = self.node(target, c, substitute)?;
                let d = self.node(target, d, substitute)?;
                target.quaternary(op, a, b, c, d)
            }
            Op::Ternary(op, a, b, c) => {
                let a = self.node(target, a, substitute)?;
                let b = self.node(target, b, substitute)?;
                let c = self.node(target, c, substitute)?;
                target.ternary(op, a, b, c)
            }
            Op::Select(condition, yes, no) => {
                self.choice(target, condition, &mut [yes, no], substitute)?
            }
            Op::Switch { index, mut arms } => self.choice(target, index, &mut arms, substitute)?,
            Op::Reduce(id) => {
                let mut data = self.from.loop_(id).clone();
                let mut bound = |rebuild: &mut Self, target: &mut Scope, node| {
                    let node = rebuild.node(target, node, substitute)?;
                    Ok(match control(target, substitute, node, false) {
                        Some(value) => target.constant(value),
                        None => node,
                    })
                };
                let start = bound(self, target, data.start)?;
                let mut end = bound(self, target, data.end)?;
                if let Some(filter) = data.filter
                    && let Op::Binary(op, lhs, rhs) = *self.from.op(filter)
                    && let (Some(Value::Int(lo)), Some(Value::Int(hi))) =
                        (target.constant_value(start), target.constant_value(end))
                {
                    let limit = substitute.upper_limit(self.from, rhs);
                    let fact = Fact::LoopGuard {
                        op: op.into(),
                        index: lhs == data.index,
                        cast: matches!(*self.from.op(lhs),Op::Unary(Unary::IntToFloat,i) if i==data.index),
                        exact: *lo >= -(1 << 24) && *hi <= 1 << 24,
                        independent: self.from.loops_of(rhs).is_empty(),
                        known: limit.is_some(),
                    };
                    if let (Plan::Intersect, Some(limit)) = (fact.plan(), limit) {
                        end = target.int((*hi).min(limit));
                        data.filter = None;
                    }
                }
                let span = substitute.index_span(target, start, end);
                let shared = Fact::ShareIndex {
                    shared: data.shared,
                    small: span.small,
                    pixels: target
                        .domain(start)
                        .union(target.domain(end))
                        .contains(Domain::PIXEL),
                }
                .admitted();
                let (id, index) = target.begin_loop(start, end, shared)?;
                // Substitution respects the source domain. Intersecting a
                // guard can only shrink it. Expanding e.g. a bounded parameter
                // into arithmetic on a live curve can hide the earlier proof.
                target.bound_loop(id, target.loop_(id).max_span.min(data.max_span));
                let binding = Fact::BindIndex {
                    singleton: span.singleton,
                    table: data.reducer.tabulates(),
                    tap: matches!(self.from.op(data.body), Op::Tap { .. }),
                };
                self.bind(data.index, binding.plan().build(target, &[start, index]));
                let body = match *self.from.op(data.body) {
                    Op::Tap { .. } => self.tap(target, data.body, id, substitute)?,
                    _ => self.node(target, data.body, substitute)?,
                };
                let filter = data
                    .filter
                    .map(|filter| self.node(target, filter, substitute))
                    .transpose()?;
                let filter = substitute.loop_filter(target, data.reducer, body, filter);
                let default = data
                    .default
                    .map(|default| self.node(target, default, substitute))
                    .transpose()?;
                if let Some(term) = substitute.contribution(target, id, data.reducer, body, filter)
                {
                    target.finish_loop(id, data.reducer, term, None, default)
                } else {
                    target.finish_loop(id, data.reducer, body, filter, default)
                }
            }
            Op::Items(items) => {
                let items = items
                    .iter()
                    .map(|&item| self.node(target, item, substitute))
                    .collect::<Result<_, _>>()?;
                target.add(Op::Items(items))
            }
            Op::Pick { index, items } => {
                let index = self.node(target, index, substitute)?;
                let items = items
                    .iter()
                    .map(|&item| self.node(target, item, substitute))
                    .collect::<Result<_, _>>()?;
                target.add(Op::Pick { index, items })
            }
            Op::Neighbor => self.neighbor.unwrap_or_else(|| target.add(Op::Neighbor)),
            Op::Tap { .. } => unreachable!("a tap is copied with its reduction"),
            Op::Scan {
                direction,
                input,
                decay,
                contribution,
            } => {
                let decay = self.node(target, decay, substitute)?;
                let input = self.input(target, input, substitute)?;
                let fact = Fact::ScanInput {
                    black: input.is_none(),
                };
                match (fact.plan(), input) {
                    (Plan::Keep, Some(input)) => {
                        let contribution = self.node(target, contribution, substitute)?;
                        target.add(Op::Scan {
                            direction,
                            input,
                            decay,
                            contribution,
                        })
                    }
                    (Plan::OnBlack(previous, neighbor, result), None) => {
                        let previous = previous.build(target, &[decay]);
                        let neighbor = neighbor.build(target, &[]);
                        let light =
                            self.with_neighbor(target, contribution, neighbor, substitute)?;
                        result.build(target, &[previous, light])
                    }
                    _ => unreachable!("scan input"),
                }
            }
            Op::Read { input, pixel } => {
                let pixel = match pixel {
                    SignalPixel::Current => SignalPixel::Current,
                    SignalPixel::Local(index) => {
                        SignalPixel::Local(self.node(target, index, substitute)?)
                    }
                    SignalPixel::Shifted(offset, edges) => {
                        SignalPixel::Shifted(self.node(target, offset, substitute)?, edges)
                    }
                };
                substitute.read(target, input, pixel)?
            }
        };
        self.bind(node, built);
        Ok(built)
    }

    fn choice(
        &mut self,
        target: &mut Scope,
        index: Node,
        arms: &mut [Node],
        substitute: &mut impl Substitute,
    ) -> Result<Node, TooManyLoops> {
        let index = self.node(target, index, substitute)?;
        if let Some(arm) = selected(
            target,
            index,
            arms,
            substitute.prune_choices(),
            target.constant_value(index),
        ) {
            return self.node(target, arm, substitute);
        }
        // A choice of fixed values can be prepared as a whole. As soon
        // as that is impossible, visit only shared dependencies of the
        // remaining inactive arms, in their original lexical order.
        if target.domain(index).is_instance_fixed() {
            for (i, &arm) in arms.iter().enumerate() {
                let child = self.node(target, arm, substitute)?;
                let fixed = target.domain(child).is_instance_fixed();
                if let Some(value) = control(target, substitute, index, fixed)
                    && let Some(chosen) = selected(target, index, arms, true, Some(&value))
                {
                    for &other in &arms[i + 1..] {
                        if other == chosen {
                            self.node(target, other, substitute)?;
                        } else {
                            self.inactive_arm(target, other, substitute)?;
                        }
                    }
                    return self.node(target, chosen, substitute);
                }
                if !fixed {
                    break;
                }
            }
        }
        for arm in arms.iter_mut() {
            *arm = self.node(target, *arm, substitute)?;
        }
        Ok(match target.ty(index) {
            Type::Bool => target.select(index, arms[0], arms[1]),
            Type::Enum(_) => target.switch(index, Box::from(&*arms)),
            _ => unreachable!("choice index"),
        })
    }

    fn inactive_arm(
        &mut self,
        target: &mut Scope,
        node: Node,
        substitute: &mut impl Substitute,
    ) -> Result<(), TooManyLoops> {
        if self.memo[node.index()].is_some() {
            return Ok(());
        }
        let op = self.from.op(node);
        let demand = Fact::Inactive {
            shared: substitute.shared(self.from, node),
            binder: matches!(op, Op::Reduce(_) | Op::Scan { .. }),
        };
        match demand.plan() {
            Plan::Keep => {
                self.node(target, node, substitute)?;
            }
            Plan::Descend => {
                for child in op.children(self.from) {
                    self.inactive_arm(target, child, substitute)?;
                }
            }
            _ => unreachable!("inactive arm"),
        }
        Ok(())
    }

    /// The neighbor binding only applies inside this scan contribution
    /// or stencil weight. Other occurrences keep their own neighbor.
    fn with_neighbor(
        &self,
        target: &mut Scope,
        weight: Node,
        neighbor: Node,
        substitute: &mut impl Substitute,
    ) -> Result<Node, TooManyLoops> {
        let mut step = Self::new(self.from);
        step.neighbor = Some(neighbor);
        step.node(target, weight, substitute)
    }

    fn tap(
        &mut self,
        target: &mut Scope,
        tap: Node,
        id: LoopId,
        substitute: &mut impl Substitute,
    ) -> Result<Node, TooManyLoops> {
        let Op::Tap {
            input,
            edges,
            weight,
            scale,
            pixel,
            ..
        } = *self.from.op(tap)
        else {
            unreachable!("taps are tap nodes")
        };
        let scale = scale
            .map(|n| self.node(target, n, substitute))
            .transpose()?;
        let pixel = pixel
            .map(|n| self.node(target, n, substitute))
            .transpose()?;
        let input = self.input(target, input, substitute)?;
        let fact = Fact::TapInput {
            black: input.is_none(),
        };
        match (fact.plan(), input) {
            (Plan::Keep, Some(input)) => {
                let weight = weight
                    .map(|n| self.node(target, n, substitute))
                    .transpose()?;
                Ok(target.add(Op::Tap {
                    id,
                    input,
                    edges,
                    weight,
                    scale,
                    pixel,
                }))
            }
            (Plan::BlackNeighbor(value), None) => {
                let black = value.build(target, &[]);
                let weight = weight
                    .map(|n| self.with_neighbor(target, n, black, substitute))
                    .transpose()?;
                let tap = Fact::BlackTap {
                    weight: weight.is_some(),
                    scale: scale.is_some(),
                    pixel: pixel.is_some(),
                };
                let term = tap.plan().build(
                    target,
                    &[
                        weight.unwrap_or(black),
                        scale.unwrap_or(black),
                        pixel.unwrap_or(black),
                    ],
                );
                let mask = Fact::BlackMask {
                    skip: edges == Edges::Skip,
                    black: term == black,
                };
                Ok(match mask.plan() {
                    Plan::Keep => term,
                    expr => {
                        let present = target.present(target.loop_(id).index);
                        expr.build(target, &[present, term])
                    }
                })
            }
            _ => unreachable!("stencil input"),
        }
    }

    /// The input a scan or stencil reads once `substitute` renumbers its
    /// inputs, or `None` when it is black. Fusion keeps such inputs.
    fn input(
        &mut self,
        target: &mut Scope,
        input: u32,
        substitute: &mut impl Substitute,
    ) -> Result<Option<u32>, TooManyLoops> {
        let sample = substitute.read(target, input, SignalPixel::Current)?;
        Ok(match *target.op(sample) {
            Op::Read { input, .. } => Some(input),
            _ if target.constant_value(sample) == Some(&Value::Color(Color::BLACK)) => None,
            _ => unreachable!("fusion keeps the inputs of scans and stencils"),
        })
    }
}

/// Open applications retain all formals. The reference path only legalizes
/// representations that have no direct VM encoding.
#[cfg(any(test, feature = "tooling"))]
pub(crate) fn open(
    body: crate::lower::Body<'_>,
    baseline: bool,
) -> Result<(Scope, Node), TooManyLoops> {
    use super::normalize;
    use crate::compose::application;
    struct Generic {
        baseline: bool,
    }
    impl Substitute for Generic {
        fn prune_choices(&self) -> bool {
            !self.baseline
        }
        fn param_integral(&mut self, target: &mut Scope, index: u32) -> Node {
            application::constant_integral(target, index)
        }
    }
    let inputs = body.graph.inputs();
    let mut graph = if baseline {
        Scope::with_rewrite(body.graph.params().to_vec(), inputs, |g, t| {
            normalize::legalize(g, t.op())
        })
    } else {
        normalize::graph(body.graph.params().to_vec(), inputs)
    };
    let root = Rebuild::new(body.graph).node(&mut graph, body.root, &mut Generic { baseline })?;
    Ok((graph, root))
}
