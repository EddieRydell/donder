//! The typed, pure term language of one lexical body. An interner owns
//! the ground terms. Each term is bound once to its normal form. Graph
//! indexes the immutable results for inspection, evaluation and scheduling.
use crate::Color;
use crate::{Direction, Edges, SignalPixel};
use crate::{Type, Value};
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Node(u32);

impl Node {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LoopId(u32);

impl LoopId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// The reductions whose index a value depends on. Reductions nest by
/// creation order, so the innermost is the highest identifier.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct LoopSet(std::collections::BTreeSet<LoopId>);
impl LoopSet {
    fn single(id: LoopId) -> Self {
        Self([id].into())
    }
    fn include(&mut self, other: &Self) {
        self.0.extend(&other.0);
    }
    fn without(mut self, id: LoopId) -> Self {
        self.0.remove(&id);
        self
    }
    pub fn contains(&self, id: LoopId) -> bool {
        self.0.contains(&id)
    }
    pub fn covers(&self, other: &Self) -> bool {
        self.0.is_superset(&other.0)
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn only(&self) -> Option<LoopId> {
        self.0.first().copied().filter(|_| self.0.len() == 1)
    }
    pub fn innermost(&self) -> Option<LoopId> {
        self.0.last().copied()
    }
}

pub use crate::scalar::{
    Binary, Constant, Context, Domain, Param, Quaternary, Reducer, Ternary, Unary,
};
use crate::scalar::{binary_type, ternary_type, unary_type};
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Unary(Unary, Node),
    Binary(Binary, Node, Node),
    Ternary(Ternary, Node, Node, Node),
    Quaternary(Quaternary, Node, Node, Node, Node),
    Select(Node, Node, Node),
    Neighbor,
    Constant(Constant),
    Param(u32),
    /// A float parameter integrated over the definition's time. Instantiation
    /// replaces it, so it never reaches preparation.
    ParamIntegral(u32),
    Context(Context),
    LoopIndex(LoopId),
    /// Pure multi-way choice by an enum value: arm `k` is option `k`'s.
    /// Options sharing an arm repeat it.
    Switch {
        index: Node,
        arms: Box<[Node]>,
    },
    Reduce(LoopId),
    /// An operator input at this frame and a pixel.
    Read {
        input: u32,
        pixel: SignalPixel<Node>,
    },
    /// An array literal. It exists only while it is indexed: playback never
    /// holds it as a value.
    Items(Box<[Node]>),
    /// The item at a clamped index.
    Pick {
        index: Node,
        items: Box<[Node]>,
    },

    /// A trail along each fixture: the
    /// previous state times decay plus a color in the scope of Neighbor.
    Scan {
        direction: Direction,
        input: u32,
        decay: Node,
        contribution: Node,
    },
    /// The contribution of a neighborhood reduction: the input at the loop's
    /// offset along the pixel's fixture, scaled by the product of the
    /// present factors. `weight` depends on that sample, as [`Op::Neighbor`],
    /// alone; `scale` on the offset but not the pixel; `pixel` not on the
    /// offset.
    Tap {
        id: LoopId,
        input: u32,
        edges: Edges,
        weight: Option<Node>,
        scale: Option<Node>,
        pixel: Option<Node>,
    },
}

impl Op {
    /// Which constructors are defined on source observations. Implementation
    /// terms can only be introduced after the immutable Core is complete.
    pub fn is_core(&self) -> bool {
        match self {
            Self::Tap { .. }
            | Self::Pick { .. }
            | Self::Unary(Unary::GroupMin | Unary::GroupMax | Unary::Live, _)
            | Self::Binary(Binary::Entry, ..) => false,
            Self::Read { .. }
            | Self::Neighbor
            | Self::Scan { .. }
            | Self::Items(_)
            | Self::Constant(_)
            | Self::Param(_)
            | Self::ParamIntegral(_)
            | Self::Context(_)
            | Self::LoopIndex(_)
            | Self::Reduce(_)
            | Self::Unary(..)
            | Self::Binary(..)
            | Self::Ternary(..)
            | Self::Quaternary(..)
            | Self::Select(..)
            | Self::Switch { .. } => true,
        }
    }

    /// Congruence preserves every case position, including repeated arms.
    pub fn children<A: Binding>(&self, graph: &Graph<A>) -> Vec<Node> {
        match self {
            Self::Switch { index, arms } => std::iter::once(*index)
                .chain(arms.iter().copied())
                .collect(),
            Self::Reduce(id) => {
                let data = graph.loop_(*id);
                let mut children = vec![data.start, data.end];
                children.extend(data.parts());
                children
            }
            _ => self.operands(),
        }
    }

    /// The operator input that a sample, scan or stencil reads.
    pub fn input(&self) -> Option<u32> {
        match *self {
            Self::Read { input, .. } | Self::Scan { input, .. } | Self::Tap { input, .. } => {
                Some(input)
            }
            _ => None,
        }
    }

    /// Direct operands, in a stable order. A reduction's parts live in its loop.
    pub fn operands(&self) -> Vec<Node> {
        let mut operands = Vec::new();
        self.visit_operands(|n| operands.push(n));
        operands
    }

    // Intrinsic term analysis needs only one pass over these operands.
    fn visit_operands(&self, mut visit: impl FnMut(Node)) {
        match *self {
            Self::Constant(_)
            | Self::Param(_)
            | Self::ParamIntegral(_)
            | Self::Context(_)
            | Self::LoopIndex(_)
            | Self::Reduce(_)
            | Self::Neighbor => (),
            Self::Scan {
                decay,
                contribution,
                ..
            } => [decay, contribution].into_iter().for_each(visit),
            Self::Unary(_, a) => visit(a),
            Self::Binary(_, a, b) => [a, b].into_iter().for_each(visit),
            Self::Ternary(_, a, b, c) | Self::Select(a, b, c) => {
                [a, b, c].into_iter().for_each(visit)
            }
            Self::Quaternary(_, a, b, c, d) => [a, b, c, d].into_iter().for_each(visit),
            Self::Read { pixel, .. } => {
                if let Some(&index) = pixel.index() {
                    visit(index);
                }
            }
            Self::Items(ref items) => items.iter().copied().for_each(visit),
            Self::Pick { index, ref items } => {
                visit(index);
                items.iter().copied().for_each(visit);
            }
            Self::Switch { index, ref arms } => {
                visit(index);
                distinct(arms).into_iter().for_each(visit);
            }
            Self::Tap {
                weight,
                scale,
                pixel,
                ..
            } => [weight, scale, pixel].into_iter().flatten().for_each(visit),
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Loop {
    pub reducer: Reducer,
    /// Upper bound on the union of iteration domains, including evidence
    /// from equivalent forms whose range information was more precise.
    pub max_span: u32,
    pub start: Node,
    /// Exclusive.
    pub end: Node,
    pub index: Node,
    /// The contribution; a predicate for `any` and `all`.
    pub body: Node,
    /// Iterations whose filter is false contribute nothing.
    pub filter: Option<Node>,
    /// Result of `first` and `last` when no iteration matches.
    pub default: Option<Node>,
    /// Every pixel shares the index: the loop runs the union of the pixels'
    /// ranges, each pixel taking part in its own, so work that depends only
    /// on the index runs once per iteration rather than once per pixel.
    pub shared: bool,
    /// The neighborhood check alone cannot reject offset zero.
    pub keeps_center: bool,
}

impl Loop {
    /// The loop's parts, which its index may reach.
    pub fn parts(&self) -> impl Iterator<Item = Node> + '_ {
        [Some(self.body), self.filter, self.default]
            .into_iter()
            .flatten()
    }
}

#[derive(Debug)]
struct Facts<A> {
    ty: Type,
    domain: Domain,
    loops: LoopSet,
    annotation: A,
}

/// A ground expression in one lexical environment. A spelling binds to
/// its normal form once. Only the terms retained by the view must outlive
/// construction.
#[derive(Debug)]
pub struct Term<A> {
    op: Op,
    normal: OnceLock<Node>,
    facts: OnceLock<Facts<A>>,
}

impl<A> Term<A> {
    pub fn new(op: Op) -> Self {
        Self {
            op,
            normal: OnceLock::new(),
            facts: OnceLock::new(),
        }
    }
    pub fn op(&self) -> &Op {
        &self.op
    }
    pub fn ty(&self) -> &Type {
        &self.facts().ty
    }
    pub fn domain(&self) -> Domain {
        self.facts().domain
    }
    pub fn annotation(&self) -> &A {
        &self.facts().annotation
    }
    fn facts(&self) -> &Facts<A> {
        self.facts
            .get()
            .unwrap_or_else(|| unreachable!("untyped term"))
    }
}

/// The host's native value and its lexical store. Both open and closed
/// views contain these values directly. They never copy the operations.
pub trait Binding: Clone + std::ops::Deref<Target = Term<Self::Annotation>> {
    type Store: Default;
    type Annotation: Copy;
    fn intern(store: &Self::Store, op: Op) -> Self;
    fn record(graph: &Graph<Self>, op: &Op) -> Self::Annotation;
    fn max_span(start: Self::Annotation, end: Self::Annotation) -> u32;
}

#[derive(Clone, Debug)]
pub struct Graph<A> {
    nodes: Vec<A>,
    loops: Vec<Loop>,
    params: Vec<Param>,
    inputs: u32,
}

impl<A: Binding> Graph<A> {
    pub fn term(&self, node: Node) -> &A {
        &self.nodes[node.index()]
    }
    /// Every indexed term is fully defined and typed.
    pub fn is_closed(&self) -> bool {
        self.nodes
            .iter()
            .all(|term| term.normal.get().is_some() && term.facts.get().is_some())
    }

    pub fn op(&self, node: Node) -> &Op {
        &self.term(node).op
    }

    /// The range `node`'s value lies in, from the declared parameter ranges.
    pub fn annotation(&self, node: Node) -> A::Annotation {
        *self.term(node).annotation()
    }
    pub fn ty(&self, node: Node) -> &Type {
        self.term(node).ty()
    }
    pub fn domain(&self, node: Node) -> Domain {
        self.term(node).domain()
    }
    pub fn loops_of(&self, node: Node) -> &LoopSet {
        &self.term(node).facts().loops
    }
    pub fn loop_(&self, id: LoopId) -> &Loop {
        &self.loops[id.index()]
    }
    pub fn loop_count(&self) -> usize {
        self.loops.len()
    }
    pub fn params(&self) -> &[Param] {
        &self.params
    }
    pub fn inputs(&self) -> u32 {
        self.inputs
    }
    /// Exact typed graph equality for sharing a lowering after a digest match.
    pub fn same_structure(&self, other: &Self) -> bool {
        self.inputs == other.inputs
            && self.params == other.params
            && self.loops == other.loops
            && self.nodes.len() == other.nodes.len()
            && self
                .nodes
                .iter()
                .zip(&other.nodes)
                .all(|(a, b)| a.op == b.op && a.facts().ty == b.facts().ty)
    }

    /// Digest of the graph and chosen result. Always compare on a hit.
    pub fn fingerprint(&self, root: Node) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for data in &self.nodes {
            data.op.hash(&mut hasher);
            data.facts().ty.hash(&mut hasher);
        }
        self.loops.hash(&mut hasher);
        for param in &self.params {
            param.ty.hash(&mut hasher);
            param.domain.hash(&mut hasher);
        }
        (self.inputs, root).hash(&mut hasher);
        hasher.finish()
    }
    /// Every node, operands before their users.
    pub fn nodes(&self) -> impl ExactSizeIterator<Item = Node> + DoubleEndedIterator + use<A> {
        (0..self.nodes.len() as u32).map(Node)
    }

    pub fn constant_value(&self, node: Node) -> Option<&Value> {
        match self.op(node) {
            Op::Constant(constant) => Some(&constant.value),
            _ => None,
        }
    }

    /// Type, intrinsic domain and loops of an operation, before its operands.
    fn describe(&self, op: &Op) -> (Type, Domain, LoopSet) {
        let none = (Domain::CONSTANT, LoopSet::default());
        let (ty, (domain, loops)) = match op {
            Op::Constant(constant) => (constant.ty.clone(), none),
            Op::Param(index) => {
                let param = &self.params[*index as usize];
                (param.ty.clone(), (param.domain, LoopSet::default()))
            }
            Op::ParamIntegral(_) => (Type::Float, (Domain::TIME, LoopSet::default())),
            Op::Context(context) => (context.ty(), (context.domain(), LoopSet::default())),
            Op::LoopIndex(id) => {
                let data = self.loop_(*id);
                let bounds = if data.shared {
                    Domain::CONSTANT
                } else {
                    self.domain(data.start).union(self.domain(data.end))
                };
                let mut loops = LoopSet::single(*id);
                loops.include(self.loops_of(data.start));
                loops.include(self.loops_of(data.end));
                (Type::Int, (bounds, loops))
            }
            Op::Reduce(id) => {
                let data = &self.loops[id.index()];
                let mut domain = self.domain(data.start).union(self.domain(data.end));
                let mut loops = self.loops_of(data.start).clone();
                loops.include(self.loops_of(data.end));
                for part in data.parts() {
                    domain = domain.union(self.domain(part));
                    loops.include(self.loops_of(part));
                }
                let body = self.ty(data.body).clone();
                let ty = if data.reducer.tabulates() {
                    Type::array(body)
                } else {
                    body
                };
                (ty, (domain, loops.without(*id)))
            }
            Op::Unary(Unary::Live, _) => (Type::Float, (Domain::TIME, LoopSet::default())),
            Op::Unary(Unary::GroupMin | Unary::GroupMax, a) => {
                (self.ty(*a).clone(), (Domain::GROUP, LoopSet::default()))
            }
            Op::Unary(op, a) => (unary_type(*op, self.ty(*a)), none),
            Op::Binary(op, a, _) => (binary_type(*op, self.ty(*a)), none),
            Op::Ternary(op, a, ..) => (ternary_type(*op, self.ty(*a)), none),
            Op::Quaternary(Quaternary::GlyphCoverage, ..) => (Type::Float, none),
            Op::Quaternary(Quaternary::ImageColor, ..) => (Type::Color, none),
            Op::Select(_, a, _) => (self.ty(*a).clone(), none),
            Op::Switch { arms, .. } => (self.ty(arms[0]).clone(), none),
            Op::Items(items) => (Type::array(self.ty(items[0]).clone()), none),
            Op::Pick { items, .. } => (self.ty(items[0]).clone(), none),
            Op::Read { .. } => (
                Type::Color,
                (Domain::SIGNAL.union(Domain::PIXEL), LoopSet::default()),
            ),
            Op::Neighbor => (Type::Color, (Domain::SIGNAL, LoopSet::default())),
            Op::Scan { .. } => (
                Type::Color,
                (Domain::SIGNAL.union(Domain::PIXEL), LoopSet::default()),
            ),
            Op::Tap { id, .. } => (
                Type::Color,
                (Domain::SIGNAL.union(Domain::PIXEL), LoopSet::single(*id)),
            ),
        };
        (ty, domain, loops)
    }
}

/// Exhausted the graph identifier space.
#[derive(Debug)]
pub struct TooManyLoops;

pub struct Builder<I: Binding> {
    view: Graph<I>,
    terms: I::Store,
    rewrite: Option<fn(&mut Self, &I) -> Option<Node>>,
}

impl<I: Binding> std::ops::Deref for Builder<I> {
    type Target = Graph<I>;
    fn deref(&self) -> &Self::Target {
        &self.view
    }
}

impl<I: Binding> Builder<I> {
    pub fn new(params: Vec<Param>, inputs: u32) -> Self {
        Self {
            view: Graph {
                nodes: Vec::new(),
                loops: Vec::new(),
                params,
                inputs,
            },
            terms: I::Store::default(),
            rewrite: None,
        }
    }

    pub fn with_rewrite(
        params: Vec<Param>,
        inputs: u32,
        rewrite: fn(&mut Self, &I) -> Option<Node>,
    ) -> Self {
        Self {
            rewrite: Some(rewrite),
            ..Self::new(params, inputs)
        }
    }

    pub fn close(self) -> Graph<I> {
        self.view
    }

    pub fn lookup(&self, op: &Op) -> Option<Node> {
        I::intern(&self.terms, op.clone()).normal.get().copied()
    }

    /// A parameter slot after the declared ones, its index.
    pub fn add_param(&mut self, param: Param) -> u32 {
        self.view.params.push(param);
        self.view.params.len() as u32 - 1
    }

    /// Record a proof that a filtered sum includes its center sample.
    pub fn mark_center(&mut self, id: LoopId) {
        self.view.loops[id.index()].keeps_center = true;
    }
    /// Record a proven upper bound for a dynamically sized reduction.
    pub fn bound_loop(&mut self, id: LoopId, span: u32) {
        self.view.loops[id.index()].max_span = span;
    }

    crate::expression::constructors!();

    /// Derive intrinsic and inherited facts only on demand, once per
    /// ground term. A directed rule can use them before choosing a result.
    pub fn analyze(&self, term: &I) {
        term.facts.get_or_init(|| {
            let op = term.op();
            let (ty, mut domain, mut loops) = self.describe(op);
            if !matches!(op, Op::Unary(Unary::GroupMin | Unary::GroupMax, _)) {
                op.visit_operands(|operand| {
                    domain = domain.union(self.domain(operand));
                    loops.include(self.loops_of(operand));
                });
            }
            Facts {
                ty,
                domain,
                loops,
                annotation: I::record(self, op),
            }
        });
    }

    pub fn add(&mut self, op: Op) -> Node {
        let term = I::intern(&self.terms, op);
        if let Some(&node) = term.normal.get() {
            return node;
        }
        if let Some(rewrite) = self.rewrite {
            if let Some(n) = rewrite(self, &term) {
                assert_eq!(*term.normal.get_or_init(|| n), n);
                return n;
            }
        } else {
            assert!(term.op.is_core(), "implementation term in Core");
        }
        self.analyze(&term);
        let node = Node(self.view.nodes.len() as u32);
        assert!(term.normal.set(node).is_ok());
        self.view.nodes.push(term);
        node
    }

    /// Start a reduction over `start..end`; its index is in scope for the body.
    /// A `shared` index varies only with the loop, wherever the bounds vary.
    pub fn begin_loop(
        &mut self,
        start: Node,
        end: Node,
        shared: bool,
    ) -> Result<(LoopId, Node), TooManyLoops> {
        let id = LoopId(u32::try_from(self.view.loops.len()).map_err(|_| TooManyLoops)?);
        // A placeholder until the body exists; only `finish_loop` reads it.
        self.view.loops.push(Loop {
            reducer: Reducer::Max,
            max_span: I::max_span(self.annotation(start), self.annotation(end)),
            start,
            end,
            index: start,
            body: start,
            filter: None,
            default: None,
            keeps_center: false,
            shared,
        });
        let index = self.add(Op::LoopIndex(id));
        self.view.loops[id.index()].index = index;
        Ok((id, index))
    }

    pub fn finish_loop(
        &mut self,
        id: LoopId,
        reducer: Reducer,
        body: Node,
        filter: Option<Node>,
        default: Option<Node>,
    ) -> Node {
        let data = &mut self.view.loops[id.index()];
        data.reducer = reducer;
        data.body = body;
        data.filter = filter;
        data.default = default;
        self.add(Op::Reduce(id))
    }
}

/// A switch's arms, each once, in the order of their first option.
pub fn distinct(arms: &[Node]) -> Vec<Node> {
    let mut seen = Vec::new();
    for &arm in arms {
        if !seen.contains(&arm) {
            seen.push(arm);
        }
    }
    seen
}

/// The arm of a switch on `index` that the enum option `value` takes.
pub fn chosen<A: Binding>(graph: &Graph<A>, index: Node, arms: &[Node], value: &Value) -> Node {
    let (Type::Enum(options), Value::Enum(name)) = (graph.ty(index), value) else {
        unreachable!("switches choose by an enum option")
    };
    let option = options
        .iter()
        .position(|option| option == name)
        .unwrap_or_else(|| unreachable!("an enum value is one of its options"));
    arms[option]
}

/// Nodes reachable from `root`, through reductions, in node order.
pub fn reachable<A: Binding>(graph: &Graph<A>, root: Node) -> Vec<Node> {
    crate::expression::reachable(graph.nodes(), root, Node::index, |n| {
        structural_operands(graph, n)
    })
}

/// A node's operands, including a reduction's bounds and parts and a loop
/// index's bounds.
pub fn structural_operands<A: Binding>(graph: &Graph<A>, node: Node) -> Vec<Node> {
    match graph.op(node) {
        Op::Reduce(id) => {
            let data = graph.loop_(*id);
            let mut operands = vec![data.start, data.end];
            operands.extend(data.parts());
            operands
        }
        Op::LoopIndex(id) => {
            let data = graph.loop_(*id);
            vec![data.start, data.end]
        }
        op => op.operands(),
    }
}
