//! Recoverable, source-oriented syntax. All offsets are UTF-8 bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub span: Span,
    pub message: String,
    pub fix: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Name {
    pub text: String,
    pub span: Span,
}
#[derive(Clone, Debug)]
pub struct Document {
    pub declarations: Vec<Declaration>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Clone, Debug)]
pub struct Declaration {
    pub name: Name,
    pub description: Option<String>,
    pub kind: Decl,
    pub span: Span,
}
#[derive(Clone, Debug)]
pub enum Decl {
    Enum(Vec<Variant>),
    Function {
        args: Vec<Argument>,
        result: Type,
        body: Block,
    },
    Sample {
        operator: bool,
        inputs: Vec<Name>,
        params: Vec<Parameter>,
        body: Block,
    },
}
#[derive(Clone, Debug)]
pub struct Argument {
    pub name: Name,
    pub ty: Type,
}
#[derive(Clone, Debug)]
pub struct Parameter {
    pub name: Name,
    pub ty: Type,
    pub range: Option<(Expr, Expr)>,
    pub default: Option<Expr>,
    pub description: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Variant {
    pub name: Name,
    pub fields: Vec<Parameter>,
}
#[derive(Clone, Debug)]
pub enum Type {
    Named(Name),
    Tuple(Vec<Type>),
    Array(Box<Type>),
    Enum(Vec<Variant>),
}
#[derive(Clone, Debug)]
pub struct Block {
    pub statements: Vec<Statement>,
    pub result: Box<Expr>,
    pub span: Span,
}
#[derive(Clone, Debug)]
pub enum Statement {
    Let {
        pattern: Pattern,
        annotation: Option<Type>,
        value: Expr,
    },
    Guard {
        condition: Expr,
        otherwise: Option<Expr>,
    },
}
#[derive(Clone, Debug)]
pub enum Pattern {
    Name(Name),
    Tuple(Vec<Pattern>),
}
#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: Kind,
    pub span: Span,
}
#[derive(Clone, Debug)]
pub enum Kind {
    Error,
    Int(i32),
    Float(f32),
    Color([u8; 3]),
    Bool(bool),
    Text(String),
    Name(Name),
    Tuple(Vec<Expr>),
    Array(Vec<Expr>),
    Block(Block),
    Call(Name, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Member(Box<Expr>, Name),
    Project(Box<Expr>, usize),
    Unary(Unary, Box<Expr>),
    Binary(Binary, Box<Expr>, Box<Expr>),
    If(Box<Expr>, Block, Box<Expr>),
    Match(Box<Expr>, Vec<Arm>),
    Reduce(Box<Reduction>),
    Scan(Box<Scan>),
}
#[derive(Clone, Debug)]
pub struct Arm {
    pub option: Name,
    pub fields: Vec<Name>,
    pub value: Expr,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unary {
    Neg,
    Not,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Binary {
    Or,
    And,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Rem,
    Pow,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reducer {
    Sum,
    Min,
    Max,
    Any,
    All,
    First,
    Last,
    Table,
    TableSum,
}
#[derive(Clone, Debug)]
pub struct Reduction {
    pub op: Reducer,
    pub index: Name,
    pub lo: Expr,
    pub hi: Expr,
    pub inclusive: bool,
    pub around: Option<Around>,
    pub body: Block,
    pub otherwise: Option<Block>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Boundary {
    Skip,
    Extended,
    Mirrored,
}
#[derive(Clone, Debug)]
pub struct Around {
    pub boundary: Boundary,
    pub input: Name,
    pub neighbor: Option<Name>,
}
#[derive(Clone, Debug)]
pub struct Scan {
    pub backward: bool,
    pub input: Name,
    pub decay: Expr,
    pub contribution: Option<(Name, Block)>,
}

mod lexer;
mod parser;
pub use lexer::{Lexed, Mode, Token, TokenKind, lex};
pub use parser::parse;
#[cfg(test)]
mod tests;
