//! Source text to syntax tree.
pub(crate) mod ast;
pub(crate) mod lexer;
mod parser;

pub use parser::partial_declaration_spans;
pub(crate) use parser::{parse, parse_partial};
