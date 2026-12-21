//! Temporary source values used only while admitting or printing a document.
use donder_frontend::syntax::Span;

mod parser;
mod printer;
pub(crate) use parser::{deferred, parse, recover};
pub(crate) use printer::{print, print_indexed};

#[derive(Clone, Debug)]
pub(crate) struct Value {
    pub kind: Kind,
    pub span: Span,
}
#[derive(Clone, Debug)]
pub(crate) enum Kind {
    Integer(i64),
    Float(f32),
    Duration(u64),
    Distance(i64),
    Color([u8; 3]),
    Bool(bool),
    Text(String),
    Path(String),
    Ref(Vec<String>),
    None,
    List(Vec<Value>),
    Tuple(Vec<Value>),
    Record(String, Vec<(String, Value)>),
    Map(Vec<(String, Value)>),
}

#[derive(Clone, Debug)]
pub(crate) struct Document {
    pub imports: Vec<Import>,
    pub declarations: Vec<Declaration>,
}
#[derive(Clone, Debug)]
pub(crate) struct Import {
    pub alias: String,
    pub paths: Vec<String>,
    pub span: Span,
}
#[derive(Clone, Debug)]
pub(crate) struct Declaration {
    pub name: String,
    pub value: Value,
    pub span: Span,
}
/// A deferred sequence has no printable value before admission.
#[derive(Clone, Debug)]
pub(crate) struct Index {
    pub imports: Vec<Import>,
    pub name: String,
    pub span: Span,
}

#[cfg(test)]
mod tests;
