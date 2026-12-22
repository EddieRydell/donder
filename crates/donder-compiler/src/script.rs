//! Checking is target independent. Only requests for executable roots
//! are subject to VM admission.
#[cfg(any(test, feature = "tooling"))]
use crate::{LiveWords, ProgramConstants, Residual, vm::candidates, vm::cost::standalone};
use donder_language::ir::TooManyLoops;
use donder_language::surface::CheckedDefinition;
#[cfg(any(test, feature = "tooling"))]
use donder_language::surface::Invocation;
use donder_language::vm::Slot;

#[cfg(any(test, feature = "tooling"))]
use donder_language::{values::Value, vm::Program};

/// An unrepresentable use of a valid definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetError {
    Capacity {
        image_limit: Option<usize>,
        workspace_limit: Option<usize>,
    },
    Arguments,
    Target {
        definition: String,
        clip: Option<u32>,
        limit: LowerError,
    },
}
impl TargetError {
    pub(crate) fn capacity(target: &crate::vm::cost::Target) -> Self {
        Self::Capacity {
            image_limit: target.image.limit,
            workspace_limit: target.workspace.limit,
        }
    }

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
impl std::fmt::Display for TargetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Capacity {
                image_limit,
                workspace_limit,
            } => {
                f.write_str("no generated implementation fits the target memory limits")?;
                if let Some(n) = image_limit {
                    write!(f, ", image limit {n} bytes")?;
                }
                if let Some(n) = workspace_limit {
                    write!(f, ", workspace limit {n} bytes")?;
                }
                Ok(())
            }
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
impl std::error::Error for TargetError {}

/// Generic bytecode with symbolic parameters in declaration order.
#[cfg(any(test, feature = "tooling"))]
pub fn compile_definition(
    d: &CheckedDefinition,
) -> Result<donder_language::vm::Program, TargetError> {
    open(crate::lower::lower(d).body(), false).map_err(|e| TargetError::limit(d, e))
}

#[cfg(any(test, feature = "tooling"))]
impl crate::Compiler {
    fn standalone_error(&self, d: &CheckedDefinition, error: LowerError) -> TargetError {
        match error {
            LowerError::Capacity => TargetError::capacity(&self.target),
            other => TargetError::limit(d, other),
        }
    }

    pub fn compile_definition(&self, d: &CheckedDefinition) -> Result<Program, TargetError> {
        let choices = candidates::open(crate::lower::lower(d).body(), false)
            .map_err(|e| TargetError::limit(d, e))?;
        standalone::minimum_for(&choices, &self.target)
            .map(|c| c.encode())
            .map_err(|e| self.standalone_error(d, e))
    }

    pub fn compile_application(
        &self,
        call: &Invocation,
        constants: ProgramConstants,
        live: &[LiveWords],
    ) -> Result<Lowered, TargetError> {
        Residual::apply(call, constants, live)?
            .lower_for(&self.target)
            .map_err(|e| self.standalone_error(&call.definition(), e))
    }
}

/// Compile a single use with open signal inputs, without constructing a show.
#[cfg(any(test, feature = "tooling"))]
pub fn compile_application(
    call: &Invocation,
    constants: ProgramConstants,
    live: &[LiveWords],
) -> Result<Lowered, TargetError> {
    crate::Compiler::default().compile_application(call, constants, live)
}

/// Compile a declaration without optional transformations. Supply all
/// binding values from `Invocation::params().values()` in slot order,
/// including mapped curves and audio. Parameters are
/// constant for this invocation (use normal instantiation for automation).
#[cfg(any(test, feature = "tooling"))]
pub fn compile_baseline(
    definition: &CheckedDefinition,
) -> Result<donder_language::vm::Program, TargetError> {
    open(crate::lower::lower(definition).body(), true)
        .map_err(|error| TargetError::limit(definition, error))
}

fn limit_message(name: &str, error: LowerError) -> String {
    match error {
        LowerError::Capacity => {
            format!("no implementation of `{name}` fits the target memory limits")
        }
        LowerError::Table(limit) => {
            format!("`{name}` cannot prove that the table spans at most {limit} indices")
        }
        LowerError::Rows(bytes) => format!(
            "`{name}` needs {bytes} bytes of per-pixel values; a program has at most {}",
            donder_language::vm::MAX_ROW_BYTES
        ),
        LowerError::Depth(depth) => format!(
            "`{name}` nests {depth} per-pixel choices and reductions; a program has at most {}",
            donder_language::vm::MAX_DEPTH
        ),
        LowerError::Scans => format!(
            "`{name}` runs more than {} scans; a program runs at most {0}",
            usize::from(u8::MAX) + 1
        ),
        LowerError::ScalarSlots => format!(
            "`{name}` exceeds the limit of {} scalar slots in one address space",
            Slot::SCALARS
        ),
        LowerError::RowSlots => format!(
            "`{name}` exceeds the limit of {} per-pixel row slots in one address space",
            Slot::ROWS
        ),
        LowerError::VirtualSlots => format!(
            "`{name}` exceeds the compiler limit of {} virtual slots in one address space",
            Slot::VIRTUAL
        ),
        LowerError::Code => format!("`{name}` exceeds a VM code length or case count limit"),
        LowerError::Loops => format!("`{name}` exceeds the reduction limit"),
    }
}

/// A lowered program and the parameter values it reads, not yet bound: preparation shares equal programs before binding them.
#[cfg(any(test, feature = "tooling"))]
#[derive(Clone, Debug)]
pub struct Lowered {
    pub program: Program,
    pub values: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LowerError {
    Capacity,
    Table(u32),
    /// Bytes of per-pixel rows the program needs, beyond the limit.
    Rows(u32),
    /// Selections the program holds open at once, beyond the limit.
    Depth(u16),
    /// More whole-frame scans than an instruction names.
    Scans,
    /// Live values exceed the addresses an instruction can name.
    ScalarSlots,
    RowSlots,
    /// The compiler exhausted logical names before lifetime allocation.
    VirtualSlots,
    Code,
    Loops,
}

impl From<TooManyLoops> for LowerError {
    fn from(_: TooManyLoops) -> Self {
        Self::Loops
    }
}

#[cfg(any(test, feature = "tooling"))]
fn open(body: crate::lower::Body<'_>, baseline: bool) -> Result<Program, LowerError> {
    Ok(standalone::minimum(&candidates::open(body, baseline)?)?.encode())
}

#[cfg(any(test, feature = "tooling"))]
impl Residual {
    /// Compile one application with no surrounding show. Closed definitions
    /// and applications use exactly the same extraction and emission.
    pub fn lower(&self) -> Result<Lowered, LowerError> {
        self.lower_for(&crate::vm::cost::Target::default())
    }
    fn lower_for(&self, target: &crate::vm::cost::Target) -> Result<Lowered, LowerError> {
        let Residual {
            graph,
            root,
            values,
        } = crate::vm::frontier(self)?;
        let choices = candidates::implementations(graph, root);
        Ok(Lowered {
            program: standalone::minimum_for(&choices, target)?.encode(),
            values,
        })
    }
}
