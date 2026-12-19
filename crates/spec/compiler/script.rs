//! Checking is target independent. Only requests for executable roots
//! are subject to VM admission.
use crate::{LiveWords, ProgramConstants, Residual, ir_to_ir, work::standalone};
use donder_language::ir::TooManyLoops;
use donder_language::script::{CheckedDefinition, Diagnostic, Invocation};
use donder_runtime_types::{Program, Value};

/// A failed selection or an unrepresentable use of a valid definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileError {
    Selection,
    Arguments,
    Target {
        definition: String,
        clip: Option<u32>,
        limit: LowerError,
    },
}
impl CompileError {
    pub(crate) fn limit(d: &CheckedDefinition, limit: LowerError) -> Self {
        Self::Target {
            definition: d.name().as_str().to_owned(),
            clip: None,
            limit,
        }
    }
    pub(crate) fn at(mut self, id: Option<u32>) -> Self {
        if let Self::Target { clip, .. } = &mut self {
            *clip = id;
        }
        self
    }
}
impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Selection => f.write_str("show or selected output could not be resolved"),
            Self::Arguments => f.write_str("missing live input or invalid dynamic parameter"),
            Self::Target {
                definition,
                clip,
                limit,
            } => {
                if let Some(id) = clip {
                    write!(f, "clip {id}: ")?;
                }
                f.write_str(&limit_message(definition, *limit))
            }
        }
    }
}
impl std::error::Error for CompileError {}

/// Generic bytecode with symbolic parameters in declaration order.
pub fn compile_definition(
    d: &CheckedDefinition,
) -> Result<donder_runtime_types::Program, CompileError> {
    open(d.body(), false).map_err(|e| CompileError::limit(d, e))
}

/// Compile a single use with open signal inputs, without constructing a show.
pub fn compile_application(
    call: &Invocation,
    constants: ProgramConstants,
    live: &[LiveWords],
) -> Result<Lowered, CompileError> {
    Residual::apply(call, constants, live)?
        .lower()
        .map_err(|e| CompileError::limit(&call.definition(), e))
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
    open(body, true).map_err(|error| diagnostic(limit_message(definition.name().as_str(), error)))
}

fn limit_message(name: &str, error: LowerError) -> String {
    match error {
        LowerError::Table(limit) => {
            format!("`{name}` cannot prove that the table spans at most {limit} indices")
        }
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

/// A lowered program and the parameter values it reads, not yet bound: preparation shares equal programs before binding them.
#[derive(Clone, Debug)]
pub struct Lowered {
    pub program: Program,
    pub values: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LowerError {
    Table(u32),
    /// Bytes of per-pixel rows the program needs, beyond the limit.
    Rows(u32),
    /// Selections the program holds open at once, beyond the limit.
    Depth(u16),
    /// More whole-frame scans than an instruction names.
    Scans,
    /// More slots of one bank, or more code, than the format addresses.
    Slots,
    Code,
    Loops,
}

impl From<TooManyLoops> for LowerError {
    fn from(_: TooManyLoops) -> Self {
        Self::Loops
    }
}

fn open(body: donder_language::script::Body<'_>, baseline: bool) -> Result<Program, LowerError> {
    Ok(standalone::minimum(&ir_to_ir::open(body, baseline)?)?.encode())
}

impl Residual {
    /// Compile one application with no surrounding show. Closed definitions
    /// and applications use exactly the same extraction and emission.
    pub fn lower(&self) -> Result<Lowered, LowerError> {
        let Residual {
            graph,
            root,
            values,
        } = self.fixed()?;
        let choices = ir_to_ir::implementations(graph, root);
        Ok(Lowered {
            program: standalone::minimum(&choices)?.encode(),
            values,
        })
    }
}
