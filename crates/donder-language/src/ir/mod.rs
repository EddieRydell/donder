//! Typed, pure dataflow graph of one effect or operator body.
//!
//! Nodes are hash-consed: building an operation that already exists returns
//! the existing node, so equal subexpressions are shared by construction.
//! Every node records its type, the domain it varies in and the reductions
//! whose index it depends on. Elaboration interns Core exactly. Rebuilding
//! applies either mandatory representation rules or optimizing rewrites.
pub mod eval;

pub mod interval;

pub use eval::{Evaluator, Observation, evaluate, reduce_identity};

use crate::Color;
use crate::{Direction, Edges, SignalPixel};
use crate::{Type, Value};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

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

/// What a value varies with. Domains join by union; an empty domain is a
/// compile-time constant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Domain(u8);

impl Domain {
    const CONSTANT: Self = Self(0);
    /// Fixed for one instance: bound parameters, the clip duration.
    pub const PARAM: Self = Self(1);
    /// The query time: `time`, `progress`, automated parameters.
    pub const TIME: Self = Self(2);
    /// The target run: pixel count of mixed fixtures and target bounds.
    pub const TARGET: Self = Self(4);
    /// The current pixel.
    pub const PIXEL: Self = Self(8);
    /// An upstream signal sample, which only playback can provide.
    pub const SIGNAL: Self = Self(16);
    /// The set of pixels under observation. Bounds are uniform over this set.
    pub const GROUP: Self = Self(32);
    /// An opaque live input identity. It cannot be specialized as an integer.
    pub const INPUT: Self = Self(64);

    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    /// Fixed once an instance is bound: evaluable before playback.
    pub fn is_instance_fixed(self) -> bool {
        self.0 & !Self::PARAM.0 == 0
    }

    /// Varies by pixel.
    pub fn per_pixel(self) -> bool {
        self.intersects(Self::PIXEL.union(Self::SIGNAL))
    }

    /// Order from least to most variable. Fixed (0), once a
    /// query (1), once a target run (2), per observed set (3), or per pixel (4).
    pub fn stage(self) -> u8 {
        if self.per_pixel() {
            4
        } else if self.intersects(Self::GROUP) {
            3
        } else if self.intersects(Self::TARGET) {
            2
        } else if self.intersects(Self::TIME.union(Self::INPUT)) {
            1
        } else {
            0
        }
    }
}

/// The reductions whose index a value depends on. Reductions nest by
/// creation order, so the innermost is the highest identifier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LoopSet(u64);

impl LoopSet {
    pub const LIMIT: usize = 64;

    fn single(id: LoopId) -> Self {
        Self(1 << id.0)
    }
    fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    fn without(self, id: LoopId) -> Self {
        Self(self.0 & !(1 << id.0))
    }
    pub fn contains(self, id: LoopId) -> bool {
        self.0 & (1 << id.0) != 0
    }
    /// Whether every reduction of `other` is one of these.
    pub fn covers(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
    /// Its loop, when it holds exactly one.
    pub fn only(self) -> Option<LoopId> {
        (self.0.count_ones() == 1).then(|| LoopId(self.0.trailing_zeros()))
    }
    pub fn innermost(self) -> Option<LoopId> {
        (self.0 != 0).then(|| LoopId(63 - self.0.leading_zeros()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Context {
    Time,
    Duration,
    FrameRate,
    PixelIndex,
    PixelX,
    PixelY,
    PixelZ,
    PixelMember,
    PixelStrand,
    PixelAlong,
    TargetCount,
    TargetMinX,
    TargetMinY,
    TargetMaxX,
    TargetMaxY,
    TargetMinZ,
    TargetMaxZ,
    TargetMembers,
    TargetStrands,
    TargetStrandLength,
    /// The show's seconds at which `time` is zero: an invocation's start.
    /// Automation reads it; no script names it.
    Origin,
}

impl Context {
    fn ty(self) -> Type {
        match self {
            Self::PixelIndex
            | Self::PixelMember
            | Self::PixelStrand
            | Self::PixelAlong
            | Self::TargetCount
            | Self::TargetMembers
            | Self::TargetStrands
            | Self::TargetStrandLength => Type::Int,
            Self::Time
            | Self::Duration
            | Self::FrameRate
            | Self::PixelX
            | Self::PixelY
            | Self::PixelZ
            | Self::TargetMinX
            | Self::TargetMinY
            | Self::TargetMaxX
            | Self::TargetMaxY
            | Self::TargetMinZ
            | Self::TargetMaxZ
            | Self::Origin => Type::Float,
        }
    }

    fn domain(self) -> Domain {
        match self {
            Self::Time | Self::Origin => Domain::TIME,
            Self::Duration | Self::FrameRate => Domain::PARAM,
            Self::PixelIndex
            | Self::PixelX
            | Self::PixelY
            | Self::PixelZ
            | Self::PixelMember
            | Self::PixelStrand
            | Self::PixelAlong => Domain::PIXEL,
            Self::TargetCount
            | Self::TargetMinX
            | Self::TargetMinY
            | Self::TargetMaxX
            | Self::TargetMaxY
            | Self::TargetMinZ
            | Self::TargetMaxZ
            | Self::TargetMembers
            | Self::TargetStrands
            | Self::TargetStrandLength => Domain::TARGET,
        }
    }
}

/// Operations of one operand. The operand's type chooses the semantics: `Negate`
/// and `Abs` of an int wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Unary {
    Negate,
    Not,
    Sin,
    Cos,
    Tan,
    Exp,
    /// Natural logarithm; NaN below zero.
    Log,
    Abs,
    Floor,
    Ceil,
    Round,
    Sqrt,
    IntToFloat,
    FloatToInt,
    /// Clamped cubic of an already normalized position.
    Smoothstep,
    Rand,
    Hue,
    Saturation,
    Intensity,
    Red,
    Green,
    Blue,
    Invert,
    Len,
    /// A font's line height.
    FontHeight,
    /// An image's width, height and frames a second.
    ImageWidth,
    ImageHeight,
    ImageRate,
    ImageFrames,
    /// Observe the live scalar named by an input parameter.
    Live,
    /// The least or greatest value over the observed pixels. A single-pixel observation is its own bound.
    GroupMin,
    GroupMax,
}

/// Operations of two operands. The operands' types choose the semantics:
/// int arithmetic wraps, an int `Divide` is the floored quotient with
/// division by zero giving zero, color arithmetic works per channel, and a
/// color `Multiply` by a float scales it. `Power` raises a float to a float
/// exponent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Binary {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Min,
    Max,
    ValueOr,
    Atan2,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    /// Same-typed scalar equality; floats compare by IEEE rules.
    Equal,
    NotEqual,
    CurveSample,
    CurveIntegral,
    GradientSample,
    Index,
    /// A table's entry at an index within its length.
    Entry,
    /// How far a character moves the pen in a font.
    GlyphAdvance,
    MarkAt,
    MarkDuration,
    MarkLastIndex,
    Power,
}

impl Binary {
    pub fn commutative(self) -> bool {
        matches!(
            self,
            Self::Add | Self::Multiply | Self::Min | Self::Max | Self::Equal | Self::NotEqual
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Ternary {
    Clamp,
    /// Of floats, or of colors by a float.
    Mix,
    Rgb,
    Hsv,
    /// The first position at or after a position where a curve reaches a value.
    CurveFirstCrossing,
    CurveLastCrossing,
    /// A track's channel at a time.
    TrackAt,
    /// A character of a mark's label.
    MarkText,
    /// How many of an ascending table's first entries are at most a value.
    Partition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Quaternary {
    /// A character's coverage in a font at a point.
    GlyphCoverage,
    /// An image frame's color at a point.
    ImageColor,
}

pub use crate::Reducer;
/// A typed constant compared and hashed by bit pattern, so NaN and signed zero
/// are distinct values. The type names an enum's options or an empty array's item.
#[derive(Clone, Debug)]
pub struct Constant {
    pub value: Value,
    pub ty: Type,
}

impl PartialEq for Constant {
    fn eq(&self, other: &Self) -> bool {
        self.ty == other.ty && self.value.same(&other.value)
    }
}

impl Eq for Constant {}

impl Hash for Constant {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_value(&self.value, state);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Unary(Unary, Node),
    Binary(Binary, Node, Node),
    Ternary(Ternary, Node, Node, Node),
    Quaternary(Quaternary, Node, Node, Node, Node),
    Select(Node, Node, Node),
    Neighbor,
    /// Explicit application in a lexical environment. Arguments share
    /// caller nodes. Each result projects one component of the checked body
    /// in that environment. Only demanded arguments affect its domain.
    Call {
        function: usize,
        arguments: Box<[Node]>,
        body: Node,
    },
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
            Self::Call { .. }
            | Self::Read { .. }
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
    pub fn children(&self, graph: &Graph) -> Vec<Node> {
        match self {
            Self::Call {
                arguments, body, ..
            } => arguments.iter().copied().chain([*body]).collect(),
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
        match *self {
            Self::Constant(_)
            | Self::Param(_)
            | Self::ParamIntegral(_)
            | Self::Context(_)
            | Self::LoopIndex(_)
            | Self::Reduce(_)
            | Self::Neighbor => Vec::new(),
            Self::Scan {
                decay,
                contribution,
                ..
            } => vec![decay, contribution],
            Self::Call { body, .. } => vec![body],
            Self::Unary(_, a) => vec![a],
            Self::Binary(_, a, b) => vec![a, b],
            Self::Ternary(_, a, b, c) | Self::Select(a, b, c) => vec![a, b, c],
            Self::Quaternary(_, a, b, c, d) => vec![a, b, c, d],
            Self::Read { pixel, .. } => pixel.index().copied().into_iter().collect(),
            Self::Items(ref items) => items.to_vec(),
            Self::Pick { index, ref items } => {
                let mut operands = vec![index];
                operands.extend_from_slice(items);
                operands
            }
            Self::Switch { index, ref arms } => {
                let mut operands = vec![index];
                operands.extend(distinct(arms));
                operands
            }
            Self::Tap {
                weight,
                scale,
                pixel,
                ..
            } => [weight, scale, pixel].into_iter().flatten().collect(),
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
    keeps_center: bool,
}

impl Loop {
    /// The loop's parts, which its index may reach.
    pub fn parts(&self) -> impl Iterator<Item = Node> + '_ {
        [Some(self.body), self.filter, self.default]
            .into_iter()
            .flatten()
    }
}

#[derive(Clone, Debug)]
struct Data {
    op: Op,
    ty: Type,
    domain: Domain,
    loops: LoopSet,
    interval: interval::Interval,
}

/// A parameter leaf: its type, the domain its value varies in, and the range
/// its declaration promises every value lies in.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub ty: Type,
    pub domain: Domain,
    pub range: Option<(f64, f64)>,
}

#[derive(Clone, Debug)]
pub struct Graph {
    construction: Construction,
    nodes: Vec<Data>,
    interned: HashMap<Op, Node>,
    loops: Vec<Loop>,
    params: Vec<Param>,
    inputs: u32,
}

/// More than [`LoopSet::LIMIT`] reductions in one graph.
#[derive(Debug)]
pub struct TooManyLoops;

#[derive(Clone, Debug)]
enum Construction {
    Core,
    Rebuild(fn(&mut Graph, &Op) -> Option<Node>),
    Closed,
}

impl Graph {
    /// Construct a graph with a client-supplied rule on each new expression.
    /// The rule sees interned operands and may return an equivalent node.
    pub fn with_rewrite(
        params: Vec<Param>,
        inputs: u32,
        rule: fn(&mut Graph, &Op) -> Option<Node>,
    ) -> Self {
        Self {
            construction: Construction::Rebuild(rule),
            ..Self::new(params, inputs)
        }
    }
    pub fn lookup(&self, op: &Op) -> Option<Node> {
        self.interned.get(op).copied()
    }
    pub fn is_closed(&self) -> bool {
        matches!(self.construction, Construction::Closed)
    }
    pub fn result_type(&self, op: &Op) -> Type {
        self.describe(op).0
    }
    /// Close an immutable RHS. Witness nodes keep their order and identity.
    /// Discard the construction index, including noncanonical spellings.
    pub fn close(mut self) -> Self {
        self.construction = Construction::Closed;
        self.interned = HashMap::new();
        self
    }

    /// Keep the input of a partially applied function for later substitutions,
    /// without cloning the mutable interner used to generate its alternatives.
    pub fn snapshot(&self) -> Self {
        Self {
            construction: Construction::Closed,
            nodes: self.nodes.clone(),
            interned: HashMap::new(),
            loops: self.loops.clone(),
            params: self.params.clone(),
            inputs: self.inputs,
        }
    }

    pub fn new(params: Vec<Param>, inputs: u32) -> Self {
        Self {
            construction: Construction::Core,
            nodes: Vec::new(),
            interned: HashMap::new(),
            loops: Vec::new(),
            params,
            inputs,
        }
    }

    /// A parameter slot after the declared ones, its index.
    pub fn add_param(&mut self, param: Param) -> u32 {
        self.params.push(param);
        self.params.len() as u32 - 1
    }

    pub fn op(&self, node: Node) -> &Op {
        &self.nodes[node.index()].op
    }

    /// The range `node`'s value lies in, from the declared parameter ranges.
    pub fn interval(&self, node: Node) -> interval::Interval {
        self.nodes[node.index()].interval
    }
    pub fn ty(&self, node: Node) -> &Type {
        &self.nodes[node.index()].ty
    }
    pub fn domain(&self, node: Node) -> Domain {
        self.nodes[node.index()].domain
    }
    pub fn loops_of(&self, node: Node) -> LoopSet {
        self.nodes[node.index()].loops
    }
    /// Record a proof that a filtered sum includes its center sample.
    pub fn mark_center(&mut self, id: LoopId) {
        self.loops[id.index()].keeps_center = true;
    }
    /// Record a proven upper bound for a dynamically sized reduction.
    pub fn bound_loop(&mut self, id: LoopId, span: u32) {
        self.loops[id.index()].max_span = span;
    }
    pub fn loop_(&self, id: LoopId) -> &Loop {
        &self.loops[id.index()]
    }
    fn loop_count(&self) -> usize {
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
                .all(|(a, b)| a.op == b.op && a.ty == b.ty)
    }

    /// Digest of the graph and chosen result. Always compare on a hit.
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
    pub fn nodes(&self) -> impl ExactSizeIterator<Item = Node> + DoubleEndedIterator + use<> {
        (0..self.nodes.len() as u32).map(Node)
    }

    /// Inspect the result through explicit applications without changing
    /// the expression being checked (e.g. a scan's admissible weight).
    pub fn result_op(&self, node: Node) -> &Op {
        self.op(self.result_node(node))
    }

    pub fn result_node(&self, mut node: Node) -> Node {
        while let Op::Call { body, .. } = self.op(node) {
            node = *body;
        }
        node
    }

    pub fn constant_value(&self, node: Node) -> Option<&Value> {
        match self.result_op(node) {
            Op::Constant(constant) => Some(&constant.value),
            _ => None,
        }
    }

    pub fn constant(&mut self, value: Value) -> Node {
        let ty = value_type(&value);
        self.typed_constant(value, ty)
    }
    pub fn typed_constant(&mut self, value: Value, ty: Type) -> Node {
        self.add(Op::Constant(Constant {
            value: eval::numeric(value),
            ty,
        }))
    }
    pub fn float(&mut self, value: f32) -> Node {
        self.constant(Value::Float(value))
    }
    pub fn int(&mut self, value: i32) -> Node {
        self.constant(Value::Int(value))
    }
    pub fn bool(&mut self, value: bool) -> Node {
        self.constant(Value::Bool(value))
    }
    pub fn color(&mut self, value: Color) -> Node {
        self.constant(Value::Color(value))
    }
    pub fn unary(&mut self, op: Unary, a: Node) -> Node {
        self.add(Op::Unary(op, a))
    }
    pub fn binary(&mut self, op: Binary, a: Node, b: Node) -> Node {
        self.add(Op::Binary(op, a, b))
    }
    pub fn ternary(&mut self, op: Ternary, a: Node, b: Node, c: Node) -> Node {
        self.add(Op::Ternary(op, a, b, c))
    }
    pub fn quaternary(&mut self, op: Quaternary, a: Node, b: Node, c: Node, d: Node) -> Node {
        self.add(Op::Quaternary(op, a, b, c, d))
    }
    pub fn select(&mut self, condition: Node, yes: Node, no: Node) -> Node {
        self.add(Op::Select(condition, yes, no))
    }
    pub fn switch(&mut self, index: Node, arms: Box<[Node]>) -> Node {
        self.add(Op::Switch { index, arms })
    }
    /// Whether the pixel `offset` pixels along the fixture exists.
    pub fn present(&mut self, offset: Node) -> Node {
        let index = self.add(Op::Context(Context::PixelIndex));
        let at = self.binary(Binary::Add, index, offset);
        let zero = self.int(0);
        let count = self.add(Op::Context(Context::TargetCount));
        let low = self.binary(Binary::GreaterEqual, at, zero);
        let high = self.binary(Binary::Less, at, count);
        self.and(low, high)
    }

    /// `a && b`: a choice, so `b` stays lazy where scheduling branches.
    pub fn and(&mut self, a: Node, b: Node) -> Node {
        let no = self.bool(false);
        self.select(a, b, no)
    }
    /// `a || b`.
    pub fn or(&mut self, a: Node, b: Node) -> Node {
        let yes = self.bool(true);
        self.select(a, yes, b)
    }

    /// Intern a typed term. The lexical rule builder is the only mode
    /// that normalizes a right hand side.
    pub fn add(&mut self, op: Op) -> Node {
        match self.construction {
            Construction::Core => self.intern(op),
            Construction::Rebuild(rule) => {
                if let Some(n) = self.lookup(&op) {
                    return n;
                }
                if let Some(n) = rule(self, &op) {
                    self.interned.insert(op, n);
                    n
                } else {
                    self.intern(op)
                }
            }
            Construction::Closed => unreachable!("immutable execution witness"),
        }
    }

    fn intern(&mut self, op: Op) -> Node {
        assert!(
            !matches!(self.construction, Construction::Core) || op.is_core(),
            "implementation term in Core"
        );
        if let Some(&node) = self.interned.get(&op) {
            return node;
        }
        let node = self.record(op.clone());
        self.interned.insert(op, node);
        node
    }

    fn record(&mut self, op: Op) -> Node {
        let (ty, mut domain, mut loops) = self.describe(&op);
        // A bound summarizes all pixels in the observation.
        let summarizes = matches!(op, Op::Unary(Unary::GroupMin | Unary::GroupMax, _));
        for operand in op.operands().into_iter().filter(|_| !summarizes) {
            domain = domain.union(self.domain(operand));
            loops = loops.union(self.loops_of(operand));
        }
        let interval = interval::recorded(self, &op);
        let node = Node(self.nodes.len() as u32);
        self.nodes.push(Data {
            op,
            ty,
            domain,
            loops,
            interval,
        });
        node
    }

    /// Type, intrinsic domain and loops of an operation, before its operands.
    fn describe(&self, op: &Op) -> (Type, Domain, LoopSet) {
        let none = (Domain::CONSTANT, LoopSet::default());
        let (ty, (domain, loops)) = match op {
            Op::Call { body, .. } => (self.ty(*body).clone(), none),
            Op::Constant(constant) => (constant.ty.clone(), none),
            Op::Param(index) => {
                let param = &self.params[*index as usize];
                (param.ty.clone(), (param.domain, LoopSet::default()))
            }
            Op::ParamIntegral(_) => (Type::Float, (Domain::TIME, LoopSet::default())),
            Op::Context(context) => (context.ty(), (context.domain(), LoopSet::default())),
            Op::LoopIndex(id) => (Type::Int, (Domain::CONSTANT, LoopSet::single(*id))),
            Op::Reduce(id) => {
                let data = &self.loops[id.index()];
                let mut domain = self.domain(data.start).union(self.domain(data.end));
                let mut loops = self.loops_of(data.start).union(self.loops_of(data.end));
                for part in data.parts() {
                    domain = domain.union(self.domain(part));
                    loops = loops.union(self.loops_of(part));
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

    /// Start a reduction over `start..end`; its index is in scope for the body.
    /// A `shared` index varies only with the loop, wherever the bounds vary.
    pub fn begin_loop(
        &mut self,
        start: Node,
        end: Node,
        shared: bool,
    ) -> Result<(LoopId, Node), TooManyLoops> {
        if self.loops.len() >= LoopSet::LIMIT {
            return Err(TooManyLoops);
        }
        let id = LoopId(self.loops.len() as u32);
        // A placeholder until the body exists; only `finish_loop` reads it.
        self.loops.push(Loop {
            reducer: Reducer::Max,
            max_span: self
                .interval(start)
                .iterations_to(self.interval(end))
                .max
                .ceil() as u32,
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
        // The index ranges over the bounds, so it varies wherever they do,
        // unless every pixel shares it.
        let bounds = if shared {
            Domain::CONSTANT
        } else {
            self.domain(start).union(self.domain(end))
        };
        let bound_loops = self.loops_of(start).union(self.loops_of(end));
        let data = &mut self.nodes[index.index()];
        data.domain = data.domain.union(bounds);
        data.loops = data.loops.union(bound_loops);
        self.loops[id.index()].index = index;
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
        let data = &mut self.loops[id.index()];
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
pub fn chosen(graph: &Graph, index: Node, arms: &[Node], value: &Value) -> Node {
    let (Type::Enum(options), Value::Enum(name)) = (graph.ty(index), value) else {
        unreachable!("switches choose by an enum option")
    };
    let option = options
        .iter()
        .position(|option| option == name)
        .unwrap_or_else(|| unreachable!("an enum value is one of its options"));
    arms[option]
}

fn value_type(value: &Value) -> Type {
    match value {
        Value::Void => Type::Void,
        Value::Int(_) => Type::Int,
        Value::Float(_) => Type::Float,
        Value::Bool(_) => Type::Bool,
        Value::Color(_) => Type::Color,
        Value::Marks(_) => Type::Marks,
        Value::Track(_) => Type::Track,
        Value::Font(_) => Type::Font,
        Value::Image(_) => Type::Image,
        Value::Curve(_) => Type::Curve,
        Value::Gradient(_) => Type::Gradient,
        Value::Array(items) => Type::array(items.first().map_or(Type::Void, value_type)),
        Value::Enum(name) => Type::Enum(vec![name.clone()]),
    }
}

fn unary_type(op: Unary, operand: &Type) -> Type {
    match op {
        Unary::Negate | Unary::Abs | Unary::GroupMin | Unary::GroupMax => operand.clone(),
        Unary::FloatToInt | Unary::Len | Unary::ImageFrames => Type::Int,
        Unary::Not => Type::Bool,
        Unary::FontHeight | Unary::ImageWidth | Unary::ImageHeight | Unary::ImageRate => {
            Type::Float
        }
        Unary::Invert => Type::Color,
        Unary::Sin
        | Unary::Cos
        | Unary::Tan
        | Unary::Exp
        | Unary::Log
        | Unary::Floor
        | Unary::Ceil
        | Unary::Round
        | Unary::Sqrt
        | Unary::IntToFloat
        | Unary::Smoothstep
        | Unary::Rand
        | Unary::Hue
        | Unary::Red
        | Unary::Green
        | Unary::Blue
        | Unary::Saturation
        | Unary::Intensity
        | Unary::Live => Type::Float,
    }
}

fn binary_type(op: Binary, left: &Type) -> Type {
    match op {
        Binary::Add
        | Binary::Subtract
        | Binary::Multiply
        | Binary::Divide
        | Binary::Remainder
        | Binary::Min
        | Binary::Max
        | Binary::ValueOr => left.clone(),
        Binary::Atan2
        | Binary::CurveSample
        | Binary::CurveIntegral
        | Binary::MarkAt
        | Binary::MarkDuration
        | Binary::GlyphAdvance
        | Binary::Power => Type::Float,
        Binary::MarkLastIndex => Type::Int,
        Binary::Less
        | Binary::LessEqual
        | Binary::Greater
        | Binary::GreaterEqual
        | Binary::Equal
        | Binary::NotEqual => Type::Bool,
        Binary::GradientSample => Type::Color,
        Binary::Index | Binary::Entry => match left {
            Type::Array(item) => item.as_ref().clone(),
            Type::Text => Type::Int,
            _ => Type::Void,
        },
    }
}

fn ternary_type(op: Ternary, first: &Type) -> Type {
    match op {
        Ternary::Mix => first.clone(),
        Ternary::Clamp
        | Ternary::CurveFirstCrossing
        | Ternary::CurveLastCrossing
        | Ternary::TrackAt => Type::Float,
        Ternary::MarkText | Ternary::Partition => Type::Int,
        Ternary::Rgb | Ternary::Hsv => Type::Color,
    }
}

fn hash_value<H: Hasher>(value: &Value, state: &mut H) {
    core::mem::discriminant(value).hash(state);
    match value {
        Value::Void => {}
        Value::Int(value) => value.hash(state),
        Value::Float(value) => value.to_bits().hash(state),
        Value::Bool(value) => value.hash(state),
        Value::Color(value) => value.hash(state),
        Value::Enum(value) => value.hash(state),
        Value::Marks(value) => value.hash(state),
        Value::Track(value) => value.hash(state),
        Value::Font(value) => value.hash(state),
        Value::Image(value) => value.hash(state),
        Value::Curve(value) => {
            for point in &value.points {
                point.position.to_bits().hash(state);
                point.value.to_bits().hash(state);
            }
        }
        Value::Gradient(value) => {
            for stop in &value.stops {
                stop.position.to_bits().hash(state);
                stop.color.hash(state);
            }
        }
        Value::Array(items) => {
            items.len().hash(state);
            for item in items.iter() {
                hash_value(item, state);
            }
        }
    }
}

/// Nodes reachable from `root`, through reductions, in node order.
pub fn reachable(graph: &Graph, root: Node) -> Vec<Node> {
    let mut live = vec![false; graph.nodes().len()];
    live[root.index()] = true;
    let mut nodes = Vec::new();
    for node in graph.nodes().rev() {
        if live[node.index()] {
            nodes.push(node);
            for arg in structural_operands(graph, node) {
                live[arg.index()] = true;
            }
        }
    }
    nodes.reverse();
    nodes
}

/// A node's operands, including a reduction's bounds and parts and a loop
/// index's bounds.
pub fn structural_operands(graph: &Graph, node: Node) -> Vec<Node> {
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
