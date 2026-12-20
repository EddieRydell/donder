//! Resolve and type-check a script into reusable, open definitions.
mod syntax;
pub use syntax::{ast::DeclarationSpan, partial_declaration_spans};
mod analysis;
mod builtins;
mod check;
pub mod data;
mod facts;
pub mod symbols;
use analysis::ScriptReference;
pub use analysis::{ScriptAnalysis, ScriptTarget, analyze_script};
pub use builtins::{ArgType, BUILTINS, Builtin, ContextValue, Signature, builtin_reference};
mod diagnostic;
pub use diagnostic::{Diagnostic, TextSpan};
use donder_language::surface::CheckedScript;

/// Which analysis an audio builtin reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioKind {
    Level,
    Band,
    Wave,
}

/// Source positions are kept separately so scripts can be shared across documents.
#[derive(Debug, Clone)]
pub struct CheckedDocument {
    pub script: CheckedScript,
    pub declarations: std::sync::Arc<[DeclarationSpan]>,
}
pub fn check_script(source: &str) -> Result<CheckedDocument, Vec<Diagnostic>> {
    let module = syntax::parse(source)?;
    let declarations: Vec<_> = module
        .declarations
        .iter()
        .map(|d| DeclarationSpan {
            kind: d.kind,
            name: d.name.name.clone(),
            name_span: d.name.span,
            span: d.span,
        })
        .collect();
    let builder = check::check_recording(module, source, false).0?;
    let script = builder.finish().map_err(|_| {
        let mut names = std::collections::HashSet::new();
        let mut errors = declarations
            .iter()
            .filter(|d| !names.insert(&d.name))
            .map(|d| {
                Diagnostic::new(
                    d.name_span,
                    format!("`{}` is declared twice", d.name.as_str()),
                )
            })
            .collect::<Vec<_>>();
        if errors.is_empty() {
            errors.push(Diagnostic::new(
                TextSpan {
                    start: 0,
                    end: source.len(),
                },
                "invalid checked helper",
            ));
        }
        errors
    })?;
    Ok(CheckedDocument {
        script,
        declarations: declarations.into(),
    })
}
