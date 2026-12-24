//! Semantic constructors for egglog and the immutable dependency view
//! of a selected implementation. The view contains the facts supplied by
//! extraction. It has no interner, equivalence classes or rewrite API.

/// Egglog constructors of the semantic language. The compiler registers
/// external data sorts and supplies the analysis and optimization rules.
pub const TERMS: &str = include_str!("terms.egg");

use crate::{Direction, Edges, SignalPixel};
use crate::{Type, Value};
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Node(pub u32);

impl Node {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LoopId(pub u32);

impl LoopId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// The reductions whose index a value depends on. Reductions nest by
/// creation order, so the innermost is the highest identifier.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct LoopSet(std::collections::BTreeSet<LoopId>);
impl FromIterator<LoopId> for LoopSet {
    fn from_iter<I: IntoIterator<Item = LoopId>>(ids: I) -> Self {
        Self(ids.into_iter().collect())
    }
}
impl LoopSet {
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
}

impl Loop {
    /// The loop's parts, which its index may reach.
    pub fn parts(&self) -> impl Iterator<Item = Node> + '_ {
        [Some(self.body), self.filter, self.default]
            .into_iter()
            .flatten()
    }
}

/// One entry in dependency order. All semantic facts come from egglog.
#[derive(Clone, Debug)]
pub struct Dependency<A> {
    pub op: Op,
    pub ty: Type,
    pub domain: Domain,
    pub loops: LoopSet,
    pub annotation: A,
}

#[derive(Clone, Debug)]
pub struct Selection<A> {
    nodes: Box<[Dependency<A>]>,
    loops: Box<[Loop]>,
    params: Box<[Param]>,
    inputs: u32,
}

impl<A> Selection<A> {
    pub fn new(
        nodes: Vec<Dependency<A>>,
        loops: Vec<Loop>,
        params: Vec<Param>,
        inputs: u32,
    ) -> Self {
        Self {
            nodes: nodes.into(),
            loops: loops.into(),
            params: params.into(),
            inputs,
        }
    }
    pub fn op(&self, node: Node) -> &Op {
        &self.nodes[node.index()].op
    }
    pub fn annotation(&self, node: Node) -> A
    where
        A: Copy,
    {
        self.nodes[node.index()].annotation
    }
    pub fn ty(&self, node: Node) -> &Type {
        &self.nodes[node.index()].ty
    }
    pub fn domain(&self, node: Node) -> Domain {
        self.nodes[node.index()].domain
    }
    pub fn loops_of(&self, node: Node) -> &LoopSet {
        &self.nodes[node.index()].loops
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
    /// Exact typed dependency equality for sharing a lowering after a digest match.
    pub fn same_structure(&self, other: &Self) -> bool {
        self.inputs == other.inputs
            && self.params == other.params
            && self.loops == other.loops
            && self.nodes.len() == other.nodes.len()
            && self
                .nodes
                .iter()
                .zip(&other.nodes)
                .all(|(a, b)| a.op == b.op && a.ty == b.ty)
    }

    /// Digest of the dependencies and chosen result. Always compare on a hit.
    pub fn fingerprint(&self, root: Node) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for data in &self.nodes {
            data.op.hash(&mut hasher);
            data.ty.hash(&mut hasher);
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
pub fn chosen<A>(graph: &Selection<A>, index: Node, arms: &[Node], value: &Value) -> Node {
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
pub fn reachable<A>(graph: &Selection<A>, root: Node) -> Vec<Node> {
    crate::expression::reachable(graph.nodes(), root, Node::index, |n| {
        structural_operands(graph, n)
    })
}

/// A node's operands, including a reduction's bounds and parts and a loop
/// index's bounds.
pub fn structural_operands<A>(graph: &Selection<A>, node: Node) -> Vec<Node> {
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
