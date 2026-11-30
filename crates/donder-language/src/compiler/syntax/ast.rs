//! Untyped syntax tree with source spans. Names are resolved and types
//! checked while the tree is lowered to IR.
use super::lexer::TextSpan;
use donder_runtime_types::Color;
use donder_runtime_types::Identifier;

#[derive(Clone, Debug)]
pub(crate) struct Module {
    pub(crate) declarations: Vec<Declaration>,
    pub(crate) functions: Vec<Function>,
    pub(crate) enums: Vec<EnumDeclaration>,
}

/// `enum Name { Option, ... }`: an enum type parameters, arguments and
/// `let`s name instead of listing its options.
#[derive(Clone, Debug)]
pub(crate) struct EnumDeclaration {
    pub(crate) name: Name,
    pub(crate) description: Option<String>,
    pub(crate) options: Vec<EnumOption>,
    pub(crate) span: TextSpan,
}

/// `fn name(arg: type, ...) -> type { body }`, inlined where it is called.
#[derive(Clone, Debug)]
pub(crate) struct Function {
    pub(crate) name: Name,
    pub(crate) description: Option<String>,
    pub(crate) args: Vec<(Name, TypeExpr)>,
    pub(crate) result: TypeExpr,
    pub(crate) body: Block,
    pub(crate) span: TextSpan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeclarationKind {
    Effect,
    Operator,
}

/// A top-level declaration's kind, name and source range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeclarationSpan {
    pub kind: DeclarationKind,
    pub name: Identifier,
    pub name_span: TextSpan,
    pub(crate) span: TextSpan,
}

#[derive(Clone, Debug)]
pub(crate) struct Declaration {
    pub(crate) kind: DeclarationKind,
    pub(crate) name: Name,
    pub(crate) description: Option<String>,
    pub(crate) params: Vec<Param>,
    pub(crate) inputs: Vec<Name>,
    pub(crate) sample: Option<Block>,
    pub(crate) span: TextSpan,
}

#[derive(Clone, Debug)]
pub(crate) struct Name {
    pub(crate) name: Identifier,
    pub(crate) span: TextSpan,
}

#[derive(Clone, Debug)]
pub(crate) struct Param {
    pub(crate) name: Name,
    pub(crate) ty: TypeExpr,
    pub(crate) range: Option<(Literal, Literal)>,
    pub(crate) default: Option<Literal>,
    pub(crate) description: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct TypeExpr {
    pub(crate) kind: TypeKind,
    pub(crate) span: TextSpan,
}

#[derive(Clone, Debug)]
pub(crate) enum TypeKind {
    Named(Identifier),
    Enum(Vec<EnumOption>),
    Array(Box<TypeExpr>),
    /// `(float, float)`: two or more items.
    Tuple(Vec<TypeExpr>),
}

/// An enum option and, for a parameter's enum, the fields it carries:
/// `FixedTime { revolution_time_ms: float in 1.0..600000.0 = 500.0 }`.
#[derive(Clone, Debug)]
pub(crate) struct EnumOption {
    pub(crate) name: Name,
    pub(crate) fields: Vec<Param>,
}

#[derive(Clone, Debug)]
pub(crate) struct Literal {
    pub(crate) kind: LiteralKind,
    pub(crate) span: TextSpan,
}

#[derive(Clone, Debug)]
pub(crate) enum LiteralKind {
    Int(i64),
    Float(f32),
    Bool(bool),
    Color(Color),
    Name(Identifier),
    String(String),
}

#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub(crate) statements: Vec<Statement>,
    pub(crate) result: Box<Expr>,
    pub(crate) span: TextSpan,
}

#[derive(Clone, Debug)]
pub(crate) enum Statement {
    Let {
        pattern: Pattern,
        ty: Option<TypeExpr>,
        value: Expr,
    },
    /// Continue only when `condition` holds; otherwise produce `otherwise`, or
    /// nothing when it is absent.
    Guard {
        condition: Expr,
        otherwise: Option<Expr>,
        span: TextSpan,
    },
}

/// What a `let` binds: a name, a tuple's items, or nothing for `_`.
#[derive(Clone, Debug)]
pub(crate) enum Pattern {
    Name(Name),
    Tuple(Vec<Pattern>, TextSpan),
    Ignore,
}

#[derive(Clone, Debug)]
pub(crate) struct Expr {
    pub(crate) kind: ExprKind,
    pub(crate) span: TextSpan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UnaryOp {
    Negate,
    Not,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BinaryOp {
    Add,
    Subtract,
    Multiply,
    Power,
    Divide,
    FloorDivide,
    Remainder,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
    And,
    Or,
}

#[derive(Clone, Debug)]
pub(crate) enum ExprKind {
    Literal(LiteralKind),
    Name(Identifier),
    /// `pixel.index`, `target.count`.
    Field(Box<Expr>, Name),
    Call(Name, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    If(Box<Expr>, Block, Box<Expr>),
    /// `[a, b, c]`, which may only be indexed or measured.
    Array(Vec<Expr>),
    /// `(a, b)`: two or more items.
    Tuple(Vec<Expr>),
    /// `pair.0`: a tuple's item, counting from 0, and the number's span.
    Item(Box<Expr>, usize, TextSpan),
    /// Boxed to keep expressions, and the parser's frames, small.
    Reduce(Box<Reduction>),
    Scan(Box<Scan>),
    Match(Box<Match>),
    Block(Block),
}

/// `match value { Option { field, .. } => result, ... }`: one arm per option of
/// an enum, in any order, or `_` for every option no other arm names.
#[derive(Clone, Debug)]
pub(crate) struct Match {
    pub(crate) value: Expr,
    pub(crate) arms: Vec<Arm>,
}

#[derive(Clone, Debug)]
pub(crate) struct Arm {
    /// `None` for `_`.
    pub(crate) option: Option<Name>,
    pub(crate) pattern: TextSpan,
    /// The option's fields the arm binds, each by its own name.
    pub(crate) fields: Vec<Name>,
    pub(crate) result: Expr,
}

#[derive(Clone, Debug)]
pub(crate) struct Reduction {
    pub(crate) reducer: crate::compiler::ir::Reducer,
    pub(crate) index: Name,
    pub(crate) start: Expr,
    pub(crate) end: Expr,
    pub(crate) inclusive: bool,
    pub(crate) body: Block,
    pub(crate) otherwise: Option<Block>,
    /// `around [extended | mirrored] input [as neighbor]`.
    pub(crate) around: Option<Around>,
}

/// `scan forward input decay d [as light { body }]`: a trail along each
/// fixture's pixels.
#[derive(Clone, Debug)]
pub(crate) struct Scan {
    pub(crate) direction: donder_runtime_types::bytecode::Direction,
    pub(crate) input: Name,
    /// What the trail so far is multiplied by at each pixel.
    pub(crate) decay: Expr,
    /// The light added at each pixel, computed from the input's, which the
    /// name binds; without it the input's light itself.
    pub(crate) light: Option<(Name, Block)>,
}

/// A neighborhood reduction's input, read at each offset along the pixel's
/// fixture.
#[derive(Clone, Debug)]
pub(crate) struct Around {
    pub(crate) edges: donder_runtime_types::bytecode::Edges,
    pub(crate) input: Name,
    pub(crate) neighbor: Option<Name>,
}
