//! Resolve and type-check a script into reusable, open IR definitions.
mod analysis;
mod builtins;
mod check;
pub use analysis::{
    ScriptAnalysis, ScriptReference, ScriptTarget, analyze_script, script_completions,
    script_signature,
};
pub use builtins::{
    ArgType, BUILTINS, Builtin, CONTEXT, ContextValue, Signature, builtin_reference,
};
use donder_language::checked::{CheckedDefinition, definitions};
use donder_language::script::{Diagnostic, syntax};
/// Which analysis an audio builtin reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioKind {
    Level,
    Band,
    Wave,
}

/// Elaborate once. Both consumers use the same immutable, unsimplified terms.
pub fn check_script(source: &str) -> Result<Vec<CheckedDefinition>, Vec<Diagnostic>> {
    let module = syntax::parse(source)?;
    check::check_recording(module, source, false)
        .0
        .map(definitions)
}
