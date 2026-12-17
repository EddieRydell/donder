//! The editor and project loader check against the same VM limits, even
//! for definitions that no show uses yet.
use crate::{Instance, lower::LowerError};
use donder_language::{
    analysis::ScriptAnalysis,
    script::{Body, CheckedDefinition, Diagnostic},
};

/// Compile one script library, retaining typed definitions for later specialization.
pub fn compile_script(source: &str) -> Result<Vec<CheckedDefinition>, Vec<Diagnostic>> {
    let definitions = donder_language::script::check_script(source)?;
    let errors = diagnostics(&definitions);
    if errors.is_empty() {
        Ok(definitions)
    } else {
        Err(errors)
    }
}

/// Check the same target while recording names and tokens for the editor.
pub fn analyze_script(source: &str) -> ScriptAnalysis {
    let (mut analysis, definitions) = donder_language::analysis::analyze_script(source);
    analysis.diagnostics.extend(diagnostics(&definitions));
    analysis
}

fn diagnostics(definitions: &[CheckedDefinition]) -> Vec<Diagnostic> {
    definitions
        .iter()
        .filter_map(|definition| {
            let message = check_limits(definition.body(), definition.name().as_str())?;
            Some(Diagnostic::new(definition.span(), message))
        })
        .collect()
}

fn table_limit(body: Body<'_>) -> Option<String> {
    use donder_language::ir::{Op, Reducer};
    use donder_runtime_types::bytecode::STRIP;
    let g = body.graph;
    for node in g.nodes() {
        let Op::Reduce(id) = *g.op(node) else {
            continue;
        };
        let data = g.loop_(id);
        let (keyword, limit) = match data.reducer {
            Reducer::Table => ("table", STRIP),
            Reducer::RunningSum => ("table sum", STRIP - 1),
            _ => continue,
        };
        let most = g
            .interval(data.start)
            .iterations_to(g.interval(data.end))
            .max;
        if !most.is_finite() || most > limit as f64 {
            return Some(format!(
                "cannot prove this `{keyword}` spans at most {limit} indices; bound its range with literals or parameter ranges"
            ));
        }
    }
    None
}

/// Compile a declaration without optional transformations. Supply all
/// binding values from `Invocation::params().values()` in slot order,
/// including mapped curves and audio. Parameters are
/// constant for this invocation (use normal instantiation for automation).
pub fn compile_baseline(
    definition: &CheckedDefinition,
) -> Result<donder_runtime_types::Program, Diagnostic> {
    let body = definition.body();
    let diagnostic = |message| Diagnostic::new(definition.span(), message);
    if let Some(message) = table_limit(body) {
        return Err(diagnostic(message));
    }
    crate::lower::baseline(body)
        .map_err(|error| diagnostic(limit_message(definition.name().as_str(), error)))
}

/// Leave every parameter to playback for the generic capacity check.
fn check_limits(body: Body<'_>, name: &str) -> Option<String> {
    if let Some(message) = table_limit(body) {
        return Some(message);
    }
    Instance::generic(body)
        .check_limits()
        .err()
        .map(|error| limit_message(name, error))
}

fn limit_message(name: &str, error: LowerError) -> String {
    match error {
        LowerError::Rows(bytes) => format!(
            "`{name}` needs {bytes} bytes of per-pixel values; a program has at most {}",
            donder_runtime_types::bytecode::MAX_ROW_BYTES
        ),
        LowerError::Depth(depth) => format!(
            "`{name}` nests {depth} per-pixel choices and reductions; a program has at most {}",
            donder_runtime_types::bytecode::MAX_DEPTH
        ),
        LowerError::Scans => format!(
            "`{name}` runs more than {} scans; a program runs at most {0}",
            usize::from(u8::MAX) + 1
        ),
        LowerError::Slots | LowerError::Code => format!("`{name}` is too large"),
        LowerError::Loops => format!("`{name}` exceeds the reduction limit"),
    }
}
