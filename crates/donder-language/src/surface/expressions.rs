use crate::scalar::{self, binary_type, ternary_type, unary_type, value_type};
pub use crate::scalar::{
    Binary, Constant, Context, Domain, Param, Quaternary, Reducer, Ternary, Unary,
};
use crate::{Color, Direction, SignalPixel, Type, Value};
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

/// A checked value: one typed expression, or a tuple of values.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Product {
    One(Node),
    Tuple(Vec<Product>),
}

impl Product {
    /// Its nodes, in order.
    pub fn leaves(&self) -> Vec<Node> {
        let mut leaves = Vec::new();
        self.collect(&mut leaves);
        leaves
    }

    fn collect(&self, leaves: &mut Vec<Node>) {
        match self {
            Self::One(node) => leaves.push(*node),
            Self::Tuple(items) => items.iter().for_each(|item| item.collect(leaves)),
        }
    }

    /// A value of the same shape with `leaves` in order.
    pub fn rebuilt(&self, leaves: &mut impl Iterator<Item = Node>) -> Self {
        match self {
            Self::One(_) => Self::One(
                leaves
                    .next()
                    .unwrap_or_else(|| unreachable!("a leaf for every leaf")),
            ),
            Self::Tuple(items) => {
                Self::Tuple(items.iter().map(|item| item.rebuilt(leaves)).collect())
            }
        }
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
        function: crate::Identifier,
        arguments: std::sync::Arc<[Product]>,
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
    /// A trail along each fixture: the
    /// previous state times decay plus a color in the scope of Neighbor.
    Scan {
        direction: Direction,
        input: u32,
        decay: Node,
        contribution: Node,
    },
}
impl Op {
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
            Self::Switch { index, ref arms } => {
                let mut operands = vec![index];
                operands.extend_from_slice(arms);
                operands
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reduction {
    pub reducer: Reducer,
    pub start: Node,
    pub end: Node,
    pub body: Node,
    pub filter: Option<Node>,
    pub default: Option<Node>,
}
impl Reduction {
    fn parts(&self) -> impl Iterator<Item = Node> {
        [Some(self.body), self.filter, self.default]
            .into_iter()
            .flatten()
    }
}
#[derive(Clone, Debug, PartialEq)]
struct Term {
    op: Op,
    ty: Type,
    domain: Domain,
    loops: std::collections::BTreeSet<LoopId>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Expressions {
    terms: Vec<Term>,
    locals: Vec<(crate::Identifier, Product)>,
    params: Vec<Param>,
    inputs: u32,
    reductions: Vec<Reduction>,
    interned: std::collections::HashMap<Op, Node>,
}
impl Expressions {
    pub fn new(params: Vec<Param>, inputs: u32) -> Self {
        Self {
            terms: vec![],
            locals: vec![],
            params,
            inputs,
            reductions: vec![],
            interned: Default::default(),
        }
    }
    /// Local declarations in lexical order. Uses share their resolved nodes.
    pub fn bind(&mut self, name: crate::Identifier, value: Product) {
        self.locals.push((name, value))
    }
    pub fn locals(&self) -> &[(crate::Identifier, Product)] {
        &self.locals
    }
    pub fn add_param(&mut self, param: Param) -> u32 {
        self.params.push(param);
        self.params.len() as u32 - 1
    }
    pub fn ty(&self, n: Node) -> &Type {
        &self.terms[n.index()].ty
    }
    pub fn op(&self, n: Node) -> &Op {
        &self.terms[n.index()].op
    }
    pub fn domain(&self, n: Node) -> Domain {
        self.terms[n.index()].domain
    }
    pub fn loops_of(&self, n: Node) -> &std::collections::BTreeSet<LoopId> {
        &self.terms[n.index()].loops
    }
    pub fn loop_(&self, id: LoopId) -> &Reduction {
        &self.reductions[id.index()]
    }
    pub fn params(&self) -> &[Param] {
        &self.params
    }
    pub fn inputs(&self) -> u32 {
        self.inputs
    }
    pub fn begin_loop(&mut self, start: Node, end: Node) -> (LoopId, Node) {
        let id = LoopId(self.reductions.len() as u32);
        self.reductions.push(Reduction {
            start,
            end,
            reducer: Reducer::Max,
            body: start,
            filter: None,
            default: None,
        });
        (id, self.add(Op::LoopIndex(id)))
    }
    pub fn add(&mut self, op: Op) -> Node {
        if let Some(&found) = self.interned.get(&op) {
            return found;
        }
        let mut domain = Domain::CONSTANT;
        let mut loops = std::collections::BTreeSet::new();
        let mut children = op.operands();
        let ty = match &op {
            Op::Constant(c) => c.ty.clone(),
            Op::Context(c) => {
                domain = c.domain();
                c.ty()
            }
            Op::Param(i) => {
                domain = Domain::PARAM;
                self.params[*i as usize].ty.clone()
            }
            Op::ParamIntegral(_) => {
                domain = Domain::TIME;
                Type::Float
            }
            Op::LoopIndex(id) => {
                let r = self.loop_(*id);
                children.extend([r.start, r.end]);
                loops.insert(*id);
                Type::Int
            }
            Op::Reduce(id) => {
                let r = self.loop_(*id);
                children.extend([r.start, r.end]);
                children.extend(r.parts());
                let body = self.ty(r.body).clone();
                if r.reducer.tabulates() {
                    Type::array(body)
                } else {
                    body
                }
            }
            Op::Read { .. } | Op::Scan { .. } => {
                domain = Domain::SIGNAL.union(Domain::PIXEL);
                Type::Color
            }
            Op::Neighbor => {
                domain = Domain::SIGNAL;
                Type::Color
            }
            Op::Call { body, .. } | Op::Select(_, body, _) => self.ty(*body).clone(),
            Op::Switch { arms, .. } => self.ty(arms[0]).clone(),
            Op::Items(items) => Type::array(self.ty(items[0]).clone()),
            Op::Unary(op, a) => unary_type(*op, self.ty(*a)),
            Op::Binary(op, a, _) => binary_type(*op, self.ty(*a)),
            Op::Ternary(op, a, ..) => ternary_type(*op, self.ty(*a)),
            Op::Quaternary(Quaternary::GlyphCoverage, ..) => Type::Float,
            Op::Quaternary(Quaternary::ImageColor, ..) => Type::Color,
        };
        for n in children {
            domain = domain.union(self.domain(n));
            loops.extend(self.loops_of(n))
        }
        if let Op::Reduce(id) = op {
            loops.remove(&id);
        }
        let n = Node(self.terms.len() as u32);
        self.interned.insert(op.clone(), n);
        self.terms.push(Term {
            op,
            ty,
            domain,
            loops,
        });
        n
    }

    pub(super) fn freeze(&mut self) {
        self.interned = Default::default()
    }
    pub(super) fn valid(&self, root: Node) -> bool {
        if self
            .locals
            .iter()
            .flat_map(|(_, v)| v.leaves())
            .any(|n| n.index() >= self.terms.len())
        {
            return false;
        }
        let mut neighbor = vec![false; self.terms.len()];
        let mut active = Vec::new();
        for n in self.nodes() {
            let ty = |x| self.ty(x);
            let children = structural_operands(self, n);
            if children.iter().any(|child| child.index() >= n.index()) {
                return false;
            }
            neighbor[n.index()] = match self.op(n) {
                Op::Neighbor => true,
                Op::Scan { decay, .. } => neighbor[decay.index()],
                _ => children.iter().any(|arg| neighbor[arg.index()]),
            };
            let ok = match self.op(n) {
                Op::ParamIntegral(i) => self
                    .params
                    .get(*i as usize)
                    .is_some_and(|p| p.ty == Type::Float),
                Op::Read { input, pixel } => {
                    *input < self.inputs && pixel.index().is_none_or(|i| ty(*i) == &Type::Int)
                }
                Op::Scan {
                    input,
                    decay,
                    contribution,
                    ..
                } => {
                    *input < self.inputs
                        && ty(*decay) == &Type::Float
                        && ty(*contribution) == &Type::Color
                }
                Op::LoopIndex(id) => {
                    active.push(*id);
                    let r = self.loop_(*id);
                    ty(r.start) == &Type::Int && ty(r.end) == &Type::Int
                }
                Op::Reduce(id) => {
                    let r = self.loop_(*id);
                    active.pop() == Some(*id)
                        && match r.reducer {
                            Reducer::Any | Reducer::All => ty(r.body) == &Type::Bool,
                            Reducer::First | Reducer::Last => {
                                r.default.is_some() && !matches!(ty(r.body), Type::Array(_))
                            }
                            Reducer::Table => matches!(
                                ty(r.body),
                                Type::Int | Type::Float | Type::Bool | Type::Color
                            ),
                            _ => matches!(ty(r.body), Type::Int | Type::Float | Type::Color),
                        }
                        && r.filter.is_none_or(|v| ty(v) == &Type::Bool)
                        && r.default.is_none_or(|v| ty(v) == ty(r.body))
                }
                Op::Select(c, a, b) => ty(*c) == &Type::Bool && ty(*a) == ty(*b),
                Op::Switch { index, arms } => {
                    matches!(ty(*index),Type::Enum(options) if options.len()==arms.len())
                        && arms.iter().all(|&a| ty(a) == ty(arms[0]))
                }
                Op::Items(items) => items.iter().all(|&a| ty(a) == ty(items[0])),
                Op::Call { arguments, .. } => arguments
                    .iter()
                    .flat_map(Product::leaves)
                    .all(|a| a.index() < n.index()),
                Op::Context(Context::Origin) => false,
                Op::Constant(c) => c.ty.accepts_value(&c.value),
                Op::Unary(op, v) => {
                    use Type::*;
                    use Unary::*;
                    let a = ty(*v);
                    match op {
                        Negate | Abs => matches!(a, Int | Float),
                        Not => a == &Bool,
                        IntToFloat => a == &Int,
                        Hue | Saturation | Intensity | Red | Green | Blue | Invert => a == &Color,
                        Len => matches!(a, Text | Array(_) | Marks),
                        FontHeight => a == &Font,
                        ImageWidth | ImageHeight | ImageRate | ImageFrames => a == &Image,
                        Live | GroupMin | GroupMax => false,
                        Sin | Cos | Tan | Exp | Log | Floor | Ceil | Round | Sqrt | FloatToInt
                        | Smoothstep | Rand => a == &Float,
                    }
                }
                Op::Binary(op, x, y) => {
                    use Binary::*;
                    use Type::*;
                    let (a, b) = (ty(*x), ty(*y));
                    let numbers = a == b && matches!(a, Int | Float);
                    let colors = a == &Color && b == &Color;
                    let scaled = a == &Color && b == &Float;
                    match op {
                        Add | Subtract | Min | Max => numbers || colors,
                        Multiply => numbers || colors || scaled,
                        Divide => numbers || scaled,
                        Remainder | Less | LessEqual | Greater | GreaterEqual => numbers,
                        Equal | NotEqual => {
                            numbers || colors || matches!((a, b), (Bool, Bool) | (Enum(_), Enum(_)))
                        }
                        ValueOr => colors || (a == &Float && b == &Float),
                        Power | Atan2 => a == &Float && b == &Float,
                        CurveSample | CurveIntegral => a == &Curve && b == &Float,
                        GradientSample => a == &Gradient && b == &Float,
                        Index => matches!(a, Array(_) | Text) && b == &Int,
                        Entry => false,
                        GlyphAdvance => a == &Font && b == &Int,
                        MarkAt | MarkDuration => a == &Marks && b == &Int,
                        MarkLastIndex => a == &Marks && b == &Float,
                    }
                }
                Op::Ternary(op, x, y, z) => {
                    use Ternary::*;
                    use Type::*;
                    let (a, b, c) = (ty(*x), ty(*y), ty(*z));
                    match op {
                        Mix => a == b && matches!(a, Color | Float) && c == &Float,
                        Clamp | Rgb | Hsv => a == &Float && b == &Float && c == &Float,
                        CurveFirstCrossing | CurveLastCrossing => {
                            a == &Curve && b == &Float && c == &Float
                        }
                        TrackAt => a == &Track && b == &Int && c == &Float,
                        MarkText => a == &Marks && b == &Int && c == &Int,
                        Partition => matches!(a,Array(t) if **t==Float) && b == &Int && c == &Float,
                    }
                }
                Op::Quaternary(op, x, y, z, w) => {
                    let resource = match op {
                        Quaternary::ImageColor => Type::Image,
                        Quaternary::GlyphCoverage => Type::Font,
                    };
                    ty(*x) == &resource
                        && ty(*y) == &Type::Int
                        && ty(*z) == &Type::Float
                        && ty(*w) == &Type::Float
                }
                Op::Param(_) | Op::Neighbor | Op::Context(_) => true,
            };
            if !ok {
                return false;
            }
        }
        active.is_empty() && !neighbor[root.index()]
    }
    pub fn finish_loop(
        &mut self,
        id: LoopId,
        reducer: Reducer,
        body: Node,
        filter: Option<Node>,
        default: Option<Node>,
    ) -> Node {
        let data = &mut self.reductions[id.index()];
        data.reducer = reducer;
        data.body = body;
        data.filter = filter;
        data.default = default;
        self.add(Op::Reduce(id))
    }
    /// Every node, operands before their users.
    pub fn nodes(&self) -> impl ExactSizeIterator<Item = Node> + DoubleEndedIterator + use<> {
        (0..self.terms.len() as u32).map(Node)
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
            value: scalar::numeric(value),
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
}
/// Nodes reachable from `root`, through reductions, in node order.
pub fn reachable(graph: &Expressions, root: Node) -> Vec<Node> {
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
pub fn structural_operands(graph: &Expressions, node: Node) -> Vec<Node> {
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
