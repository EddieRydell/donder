//! The editor and project loader check against the same VM limits, even
//! for definitions that no show uses yet.
use crate::{Instance, lower::LowerError};
use donder_language::{
    analysis::ScriptAnalysis,
    script::{Body, CheckedDefinition, Diagnostic},
};

/// Compile one script library, retaining typed definitions for later specialization.
pub fn compile_script(source: &str) -> Result<Vec<CheckedDefinition>, Vec<Diagnostic>> {
    donder_language::script::check_script(source, check_limits)
}

/// Check the same target while recording names and tokens for the editor.
pub fn analyze_script(source: &str) -> ScriptAnalysis {
    donder_language::analysis::analyze_script(source, check_limits)
}

/// Leave every parameter to playback for the generic capacity check.
fn check_limits(body: Body<'_>, name: &str) -> Option<String> {
    match Instance::generic(body).check_limits() {
        Err(LowerError::Rows(bytes)) => Some(format!(
            "`{name}` needs {bytes} bytes of per-pixel values; a program has at most {}",
            donder_runtime_types::bytecode::MAX_ROW_BYTES
        )),
        Err(LowerError::Depth(depth)) => Some(format!(
            "`{name}` nests {depth} per-pixel choices and reductions; a program has at most {}",
            donder_runtime_types::bytecode::MAX_DEPTH
        )),
        Err(LowerError::Scans) => Some(format!(
            "`{name}` runs more than {} scans; a program runs at most {0}",
            usize::from(u8::MAX) + 1
        )),
        Err(LowerError::Slots | LowerError::Code) => Some(format!("`{name}` is too large")),
        Err(LowerError::Loops) | Ok(_) => None,
    }
}
