//! Untyped syntax tree with source spans. Names are resolved and types
//! checked while the tree is lowered to IR.
use super::lexer::TextSpan;
use donder_language::values::Color;
use donder_language::values::Identifier;

#[derive(Clone, Debug)]
pub(crate) struct Module {
    pub declarations: Vec<Declaration>,
    pub functions: Vec<Function>,
    pub enums: Vec<EnumDeclaration>,
}

/// `enum Name { Option, ... }`: an enum type parameters, arguments and
/// `let`s name instead of listing its options.
#[derive(Clone, Debug)]
pub(crate) struct EnumDeclaration {
    pub name: Name,
    pub description: Option<String>,
    pub options: Vec<EnumOption>,
    pub span: TextSpan,
}

/// `fn name(arg: type, ...) -> type { body }`, inlined where it is called.
#[derive(Clone, Debug)]
pub(crate) struct Function {
    pub name: Name,
    pub description: Option<String>,
    pub args: Vec<(Name, TypeExpr)>,
    pub result: TypeExpr,
    pub body: Block,
    pub span: TextSpan,
}

pub(crate) use donder_language::surface::DeclarationKind;

/// A top-level declaration's kind, name and source range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeclarationSpan {
    pub kind: DeclarationKind,
    pub name: Identifier,
    pub name_span: TextSpan,
    pub span: TextSpan,
}

#[derive(Clone, Debug)]
pub(crate) struct Declaration {
    pub kind: DeclarationKind,
    pub name: Name,
    pub description: Option<String>,
    pub params: Vec<Param>,
    pub inputs: Vec<Name>,
    pub sample: Option<Block>,
    pub span: TextSpan,
}

#[derive(Clone, Debug)]
pub(crate) struct Name {
    pub name: Identifier,
    pub span: TextSpan,
}

#[derive(Clone, Debug)]
pub(crate) struct Param {
    pub name: Name,
    pub ty: TypeExpr,
    pub range: Option<(Literal, Literal)>,
    pub default: Option<Literal>,
    pub description: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct TypeExpr {
    pub kind: TypeKind,
    pub span: TextSpan,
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
    pub name: Name,
    pub fields: Vec<Param>,
}

#[derive(Clone, Debug)]
pub(crate) struct Literal {
    pub kind: LiteralKind,
    pub span: TextSpan,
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
    pub statements: Vec<Statement>,
    pub result: Box<Expr>,
    pub span: TextSpan,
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
    pub kind: ExprKind,
    pub span: TextSpan,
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
    pub value: Expr,
    pub arms: Vec<Arm>,
}

#[derive(Clone, Debug)]
pub(crate) struct Arm {
    /// `None` for `_`.
    pub option: Option<Name>,
    pub pattern: TextSpan,
    /// The option's fields the arm binds, each by its own name.
    pub fields: Vec<Name>,
    pub result: Expr,
}

#[derive(Clone, Debug)]
pub(crate) struct Reduction {
    pub reducer: donder_language::Reducer,
    pub index: Name,
    pub start: Expr,
    pub end: Expr,
    pub inclusive: bool,
    pub body: Block,
    pub otherwise: Option<Block>,
    /// `around [extended | mirrored] input [as neighbor]`.
    pub around: Option<Around>,
}

/// `scan forward input decay d [as light { body }]`: a trail along each
/// fixture's pixels.
#[derive(Clone, Debug)]
pub(crate) struct Scan {
    pub direction: donder_language::Direction,
    pub input: Name,
    /// What the trail so far is multiplied by at each pixel.
    pub decay: Expr,
    /// The light added at each pixel, computed from the input's, which the
    /// name binds; without it the input's light itself.
    pub light: Option<(Name, Block)>,
}

/// A neighborhood reduction's input, read at each offset along the pixel's
/// fixture.
#[derive(Clone, Debug)]
pub(crate) struct Around {
    pub edges: donder_language::Edges,
    pub input: Name,
    pub neighbor: Option<Name>,
}
