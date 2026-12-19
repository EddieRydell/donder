//! Copy a graph into another with its leaves replaced. Instantiation, fusion
//! and constant signals are rebuilds. Building in the target refolds every
//! node, so a substituted constant simplifies everything that depends on it,
//! and a decided condition copies only the arm it selects.
use donder_language::ir::{Binary, Context, Graph, LoopId, Node, Op, Ternary, TooManyLoops};
use donder_language::{Color, Value};
use donder_language::{Edges, SignalPixel};
use std::collections::HashMap;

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
    /// The query of `curve`.
    pub(crate) fn of(self, target: &mut Graph, curve: Node) -> Node {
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

pub(crate) trait Substitute {
    fn prune_choices(&self) -> bool {
        true
    }
    /// A replacement for a whole node of the graph being rebuilt, before its operands are copied.
    fn replace(&mut self, _target: &mut Graph, _node: Node) -> Option<Node> {
        None
    }
    /// Another node of the graph being rebuilt to copy in place of `node`.
    fn redirect(&mut self, _node: Node) -> Option<Node> {
        None
    }
    fn param(&mut self, target: &mut Graph, index: u32) -> Node {
        target.add(Op::Param(index))
    }
    fn param_integral(&mut self, target: &mut Graph, index: u32) -> Node {
        target.add(Op::ParamIntegral(index))
    }
    fn context(&mut self, target: &mut Graph, context: Context) -> Node {
        target.add(Op::Context(context))
    }
    fn read(
        &mut self,
        target: &mut Graph,
        input: u32,
        pixel: SignalPixel<Node>,
    ) -> Result<Node, TooManyLoops> {
        Ok(target.add(Op::Read { input, pixel }))
    }
    /// A replacement for a query of `curve`, both already built in the target.
    fn curve_query(
        &mut self,
        _target: &mut Graph,
        _curve: Node,
        _query: CurveQuery,
    ) -> Option<Node> {
        None
    }
    /// A replacement for a sample of `gradient` at `at`, both already built
    /// in the target.
    fn gradient_sample(&mut self, _target: &mut Graph, _gradient: Node, _at: Node) -> Option<Node> {
        None
    }
    /// Exclusive integral endpoint for i < bound, if fixed.
    fn upper_limit(&self, _graph: &Graph, _bound: Node) -> Option<i32> {
        None
    }

    /// A representation for the whole contribution, consuming its mask.
    fn contribution(
        &mut self,
        _target: &mut Graph,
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
        _target: &mut Graph,
        _reducer: donder_language::ir::Reducer,
        _body: Node,
        filter: Option<Node>,
    ) -> Option<Node> {
        filter
    }
    /// A node to multiply by instead of dividing by `divisor`.
    fn reciprocal(&mut self, _target: &mut Graph, _divisor: Node) -> Option<Node> {
        None
    }
    /// A value known before playback, for a condition or reduction bound.
    fn decide(&mut self, _target: &Graph, _node: Node) -> Option<Value> {
        None
    }
    /// Upper bound on the size of the interval covering all lanes.
    fn index_plan(&self, _target: &Graph, _start: Node, _end: Node) -> IndexPlan {
        IndexPlan::default()
    }
}

#[derive(Default)]
pub(crate) struct IndexPlan {
    pub(crate) singleton: bool,
    pub(crate) shared: bool,
}

pub(crate) struct Rebuild<'a> {
    from: &'a Graph,
    memo: HashMap<Node, Node>,
}

impl<'a> Rebuild<'a> {
    /// Reuse an existing target node for every occurrence of a source node.
    pub(crate) fn bind(&mut self, source: Node, target: Node) {
        self.memo.insert(source, target);
    }
    pub(crate) fn has_bindings(&self) -> bool {
        !self.memo.is_empty()
    }

    pub(crate) fn new(from: &'a Graph) -> Self {
        Self {
            from,
            memo: HashMap::new(),
        }
    }

    pub(crate) fn node(
        &mut self,
        target: &mut Graph,
        node: Node,
        substitute: &mut impl Substitute,
    ) -> Result<Node, TooManyLoops> {
        if let Some(&built) = self.memo.get(&node) {
            return Ok(built);
        }
        if let Some(built) = substitute.replace(target, node) {
            self.memo.insert(node, built);
            return Ok(built);
        }
        if let Some(other) = substitute.redirect(node) {
            let built = self.node(target, other, substitute)?;
            self.memo.insert(node, built);
            return Ok(built);
        }
        let built = match self.from.op(node).clone() {
            // Beta reduction. The lexical edges already point at the
            // actuals. Rebuilding the body demands each used argument once.
            Op::Call { body, .. } => self.node(target, body, substitute)?,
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
                let inverse = match op {
                    Binary::Divide => substitute.reciprocal(target, b),
                    _ => None,
                };
                match inverse {
                    Some(inverse) => target.binary(Binary::Multiply, a, inverse),
                    None => {
                        let b = self.node(target, b, substitute)?;
                        target.binary(op, a, b)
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
                let condition = self.node(target, condition, substitute)?;
                match target
                    .constant_value(condition)
                    .filter(|_| substitute.prune_choices())
                {
                    Some(Value::Bool(true)) => self.node(target, yes, substitute)?,
                    Some(Value::Bool(false)) => self.node(target, no, substitute)?,
                    _ => {
                        let yes = self.node(target, yes, substitute)?;
                        let no = self.node(target, no, substitute)?;
                        // A choice that is fixed as a whole is evaluated before
                        // playback; deciding it would only multiply programs.
                        let fixed = target
                            .domain(condition)
                            .union(target.domain(yes))
                            .union(target.domain(no))
                            .is_instance_fixed();
                        match (!fixed)
                            .then(|| substitute.decide(target, condition))
                            .flatten()
                        {
                            Some(Value::Bool(true)) => yes,
                            Some(Value::Bool(false)) => no,
                            _ => target.select(condition, yes, no),
                        }
                    }
                }
            }
            Op::Switch { index, arms } => {
                let index = self.node(target, index, substitute)?;
                match target
                    .constant_value(index)
                    .filter(|_| substitute.prune_choices())
                    .cloned()
                {
                    Some(option) => {
                        let arm = donder_language::ir::chosen(target, index, &arms, &option);
                        self.node(target, arm, substitute)?
                    }
                    None => {
                        let arms: Box<[Node]> = arms
                            .iter()
                            .map(|&arm| self.node(target, arm, substitute))
                            .collect::<Result<_, _>>()?;
                        // As a choice: one fixed as a whole is evaluated
                        // before playback.
                        let fixed = arms
                            .iter()
                            .fold(target.domain(index), |domain, &arm| {
                                domain.union(target.domain(arm))
                            })
                            .is_instance_fixed();
                        match (!fixed).then(|| substitute.decide(target, index)).flatten() {
                            Some(option) => {
                                donder_language::ir::chosen(target, index, &arms, &option)
                            }
                            None => target.switch(index, arms),
                        }
                    }
                }
            }
            Op::Reduce(id) => {
                let mut data = self.from.loop_(id).clone();
                let mut bound = |rebuild: &mut Self, target: &mut Graph, node| {
                    let node = rebuild.node(target, node, substitute)?;
                    Ok(match decided(target, node, substitute) {
                        Some(value) => target.constant(value),
                        None => node,
                    })
                };
                let start = bound(self, target, data.start)?;
                let mut end = bound(self, target, data.end)?;
                // Intersect a strict upper guard with the iteration domain.
                // Preserve the original lower bound, empty seed and fold order.
                if let Some(filter) = data.filter
                    && let Op::Binary(Binary::Less, lhs, rhs) = *self.from.op(filter)
                    && (lhs == data.index
                        || matches!(*self.from.op(lhs),Op::Unary(donder_language::ir::Unary::IntToFloat,i) if i==data.index))
                    && self.from.loops_of(rhs).is_empty()
                    && let (Some(Value::Int(lo)), Some(Value::Int(hi))) =
                        (target.constant_value(start), target.constant_value(end))
                    && (lhs == data.index || (*lo >= -(1 << 24) && *hi <= 1 << 24))
                    && let Some(limit) = substitute.upper_limit(self.from, rhs)
                {
                    end = target.constant(Value::Int((*hi).min(limit)));
                    data.filter = None;
                }
                let plan = substitute.index_plan(target, start, end);
                let shared = data.shared || plan.shared;
                let (id, index) = target.begin_loop(start, end, shared)?;
                // Substitution respects the source domain. Intersecting a
                // guard can only shrink it. Expanding e.g. a bounded parameter
                // into arithmetic on a live curve can hide the earlier proof.
                target.bound_loop(id, target.loop_(id).max_span.min(data.max_span));
                // A field over an empty or singleton domain has no varying index.
                // Keep the original bounds: the empty case still returns the seed.
                let singleton = plan.singleton
                    && !data.reducer.tabulates()
                    && !matches!(self.from.op(data.body), Op::Tap { .. });
                self.memo
                    .insert(data.index, if singleton { start } else { index });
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
            Op::Neighbor => target.add(Op::Neighbor),
            Op::Tap { .. } => unreachable!("a tap is copied with its reduction"),
            Op::Scan {
                direction,
                input,
                decay,
                contribution,
            } => {
                let decay = self.node(target, decay, substitute)?;
                if let Some(input) = self.input(target, input, substitute)? {
                    let contribution = self.node(target, contribution, substitute)?;
                    target.add(Op::Scan {
                        direction,
                        input,
                        decay,
                        contribution,
                    })
                } else {
                    // A light term maps black to zero or missing per channel.
                    // Both states are stable after one recurrence step.
                    let black = target.color(Color::BLACK);
                    let previous = target.binary(Binary::Multiply, black, decay);
                    let light = self.on_black(target, contribution, substitute)?;
                    target.binary(Binary::Add, previous, light)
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
        self.memo.insert(node, built);
        Ok(built)
    }

    /// Evaluate a scan contribution or stencil weight on a black neighbor. The other
    /// terms may still read a real neighbor, so scope the substitution.
    fn on_black(
        &self,
        target: &mut Graph,
        weight: Node,
        substitute: &mut impl Substitute,
    ) -> Result<Node, TooManyLoops> {
        let mut step = Self::new(self.from);
        let black = target.color(Color::BLACK);
        for n in self
            .from
            .nodes()
            .filter(|&n| matches!(self.from.op(n), Op::Neighbor))
        {
            step.memo.insert(n, black);
        }
        step.node(target, weight, substitute)
    }

    fn tap(
        &mut self,
        target: &mut Graph,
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
        if let Some(input) = self.input(target, input, substitute)? {
            let weight = weight
                .map(|n| self.node(target, n, substitute))
                .transpose()?;
            return Ok(target.add(Op::Tap {
                id,
                input,
                edges,
                weight,
                scale,
                pixel,
            }));
        }
        // A missing factor can turn a black contribution into NaN, but
        // an absent neighbor contributes nothing even then.
        let weight = weight
            .map(|n| self.on_black(target, n, substitute))
            .transpose()?;
        let black = target.color(Color::BLACK);
        let Some(factor) = [weight, scale, pixel]
            .into_iter()
            .flatten()
            .reduce(|a, b| target.binary(Binary::Multiply, a, b))
        else {
            return Ok(black);
        };
        let term = target.binary(Binary::Multiply, black, factor);
        Ok(if edges == Edges::Skip && term != black {
            let present = target.present(target.loop_(id).index);
            target.select(present, term, black)
        } else {
            term
        })
    }

    /// The input a scan or stencil reads once `substitute` renumbers its
    /// inputs, or `None` when it is black. Fusion keeps such inputs.
    fn input(
        &mut self,
        target: &mut Graph,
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

fn decided(target: &Graph, node: Node, substitute: &mut impl Substitute) -> Option<Value> {
    match target.constant_value(node) {
        Some(value) => Some(value.clone()),
        None => substitute.decide(target, node),
    }
}
