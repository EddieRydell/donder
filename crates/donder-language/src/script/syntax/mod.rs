//! Source text to syntax tree.
pub mod ast;
pub mod lexer;
mod parser;

pub use parser::{parse, parse_partial, partial_declaration_spans};
