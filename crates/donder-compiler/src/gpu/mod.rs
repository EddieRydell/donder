//! Pure-Rust direct DAG -> WGSL compute shader emission for the GPU compilation
//! target.
//!
//! `donder-compiler` stays free of any `wgpu` dependency: it lowers extracted
//! [`crate::vm::Slots`] DAGs directly into typed-SSA WGSL compute shaders paired
//! with a bytecode-free [`PreparedShow`] inside [`PreparedGpuShow`].
mod emit;

pub use emit::GpuProgram;
pub(crate) use emit::{BuiltGpuProgram, emit_gpu_program};

use crate::{Compiler, TargetError};
use donder_language::surface::show::CheckedShow;
use donder_runtime::PreparedShow;

/// A show compiled directly for the GPU compute target: the [`PreparedShow`]
/// (carrying geometry, resources, parameter bindings, and timeline with zero
/// VM bytecode) paired with one WGSL [`GpuProgram`] per deduplicated program.
#[derive(Clone)]
pub struct PreparedGpuShow {
    pub prepared: PreparedShow,
    pub programs: Box<[GpuProgram]>,
}

impl PreparedGpuShow {
    pub fn program_info(&self) -> Vec<donder_runtime::gpu::GpuProgramInfo> {
        self.programs
            .iter()
            .map(|p| donder_runtime::gpu::GpuProgramInfo {
                has_scans: p.has_scans,
                group_slots: p.group_slots,
            })
            .collect()
    }
}

impl Compiler {
    /// Compile a show directly from extracted `Slots` DAGs into WGSL compute
    /// shaders (`TargetProfile::GpuWgsl`), bypassing VM register allocation and
    /// VM bytecode emission completely.
    pub fn compile_gpu(&mut self, show: CheckedShow<'_>) -> Result<PreparedGpuShow, TargetError> {
        self.build_gpu(show)
    }
}
