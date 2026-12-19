//! Egg sees the same constructors in an open binder and at a show root.
//! The owner of the e-graph supplies the lexical meaning of literal IDs.
use crate::backend::Execution;
use donder_language::ir::{
    Binary, Context, Graph, LoopId, Node, Op, Quaternary, Reducer, Ternary, Unary,
};
use donder_language::{Direction, Edges, SignalPixel};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Head {
    Unary(Unary),
    Binary(Binary),
    Ternary(Ternary),
    Quaternary(Quaternary),
    Select,
    Neighbor,
    Call(usize),
    Constant(Node),
    Param(u32),
    ParamIntegral(u32),
    Context(Context),
    LoopIndex(LoopId),
    Switch,
    Reduce(LoopId, Reducer),
    Read(u32, SignalPixel<()>),
    Items,
    Pick,
    Scan(Direction, u32),
    Tap(LoopId, u32, Edges, [bool; 3]),
    // Lexical scope and the arities of the argument and signal packs.
    Function(usize, u32, u32),
    Port(u32),
    // Literal IDs refer to the module's immutable constant pool.
    Literal(usize),
    BoundArguments(usize, u32),
    // Target relocation, known pixel count, duration in f32 bits.
    Domain(Option<u32>, Option<i32>, Option<u32>),
    Arguments,
    Slots(bool),
    At(u32, u32),
    Snapshot(usize),
    Apply,
    // A tuple of calls to the same function. One rewrite can choose a
    // shared specialization for the entire tuple. Each projection keeps
    // the caller's own arguments, target, placement and timing.
    Calls,
    CallAt(usize),
    Execute(Execution),
    Clip(usize, Option<u32>, bool),
    Layer(usize, bool),
    Mix,
    Black,
    Show,
}
impl Head {
    pub(crate) fn of(graph: &Graph, n: Node) -> Self {
        match *graph.op(n) {
            Op::Unary(f, ..) => Head::Unary(f),
            Op::Binary(f, ..) => Head::Binary(f),
            Op::Ternary(f, ..) => Head::Ternary(f),
            Op::Quaternary(f, ..) => Head::Quaternary(f),
            Op::Select(..) => Head::Select,
            Op::Call { function, .. } => Head::Call(function),
            Op::Constant(_) => Head::Constant(n),
            Op::Param(p) => Head::Param(p),
            Op::ParamIntegral(p) => Head::ParamIntegral(p),
            Op::Context(c) => Head::Context(c),
            Op::LoopIndex(id) => Head::LoopIndex(id),
            Op::Reduce(id) => Head::Reduce(id, graph.loop_(id).reducer),
            Op::Switch { .. } => Head::Switch,
            Op::Read { input, pixel } => Head::Read(
                input,
                match pixel {
                    SignalPixel::Current => SignalPixel::Current,
                    SignalPixel::Local(_) => SignalPixel::Local(()),
                    SignalPixel::Shifted(_, edges) => SignalPixel::Shifted((), edges),
                },
            ),
            Op::Items(_) => Head::Items,
            Op::Pick { .. } => Head::Pick,
            Op::Neighbor => Head::Neighbor,
            Op::Scan {
                direction, input, ..
            } => Head::Scan(direction, input),
            Op::Tap {
                id,
                input,
                edges,
                weight,
                scale,
                pixel,
            } => Head::Tap(
                id,
                input,
                edges,
                [weight.is_some(), scale.is_some(), pixel.is_some()],
            ),
        }
    }
}

use egg::{Id, Language};
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Expr {
    pub(crate) head: Head,
    pub(crate) children: Box<[Id]>,
}

impl Language for Expr {
    type Discriminant = Head;
    fn discriminant(&self) -> Head {
        self.head
    }
    fn matches(&self, other: &Self) -> bool {
        self.head == other.head && self.children.len() == other.children.len()
    }
    fn children(&self) -> &[Id] {
        &self.children
    }
    fn children_mut(&mut self) -> &mut [Id] {
        &mut self.children
    }
}

impl Expr {
    pub(crate) fn new(head: Head, children: impl Into<Box<[Id]>>) -> Self {
        Self {
            head,
            children: children.into(),
        }
    }
}

impl Expr {
    pub(crate) fn signals(&self) -> &[Id] {
        match self.head {
            Head::Apply => &self.children[2..],
            Head::Mix => &self.children,
            _ => &[],
        }
    }
}
