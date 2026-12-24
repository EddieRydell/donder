//! The show language. Scalar terms stay in the lexical scope of their definition.
use donder_language::surface::DeclarationKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Head {
    // Lexical scope and the arities of the argument and signal packs.
    Function(usize, u32, u32),
    // Literal IDs refer to the module's immutable constant pool.
    Literal(usize),
    BoundArguments(usize, u32),
    // Target relocation, known pixel count, duration in f32 bits.
    // The original declaration kind survives removal of signal inputs.
    Domain(Option<u32>, Option<i32>, Option<u32>, DeclarationKind),
    Slots(bool),
    At(u32, u32),
    Snapshot(usize),
    Apply,
    // A tuple of calls to the same function. One rewrite can choose a
    // shared specialization for the entire tuple. Each projection keeps
    // the caller's own arguments, target, placement and timing.
    Calls,
    Candidate(usize),
    Clip(usize, Option<u32>, bool),
    Layer(usize, bool),
    Mix,
    Black,
    Show,
}
use super::Id;
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Expr {
    pub(crate) head: Head,
    pub(crate) children: Box<[Id]>,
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
