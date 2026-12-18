//! Parse and type-check scripts into reusable definitions. The calling compiler
//! checks each body against its target before the model binds it.
mod audio;
#[path = "../../../rules/surface/builtins.rs"]
pub(crate) mod builtins;
pub use crate::ir::Reducer;
pub use builtins::{
    ArgType, BUILTINS, Builtin, CONTEXT, ContextValue, Signature, builtin_reference,
};
pub(crate) use definition::checked;
#[path = "../../../rules/surface/mod.rs"]
pub(crate) mod check;
mod declarations;
mod definition;
mod diagnostic;
pub(crate) mod syntax;

pub use audio::{AudioSpec, Setting};
pub use declarations::{OperatorInputDecl, ParamDecl, ParamRange, program_values};
pub use definition::{Body, CheckedDefinition, Invocation, Reference, check_script};
pub use diagnostic::Diagnostic;
pub use syntax::ast::{DeclarationKind, DeclarationSpan};
pub use syntax::lexer::TextSpan;

/// The declarations that parse, ignoring syntax errors elsewhere.
pub fn partial_declaration_spans(source: &str) -> Vec<DeclarationSpan> {
    syntax::partial_declaration_spans(source)
}
