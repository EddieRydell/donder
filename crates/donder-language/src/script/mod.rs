mod audio;
pub mod words;
pub use crate::Reducer;
mod declarations;
#[cfg(feature = "ir")]
pub(crate) use declarations::{check_ranges, map_curves};
mod diagnostic;
pub mod syntax;

pub use audio::{AudioSpec, Setting};
pub use declarations::{OperatorInputDecl, ParamDecl, ParamRange, program_params, program_values};
pub use diagnostic::Diagnostic;
pub use syntax::ast::{DeclarationKind, DeclarationSpan};
pub use syntax::lexer::TextSpan;

/// The declarations that parse, ignoring syntax errors elsewhere.
pub fn partial_declaration_spans(source: &str) -> Vec<DeclarationSpan> {
    syntax::partial_declaration_spans(source)
}
