//! Pure-Rust WGSL compute shader emission for the GPU compilation target.
//!
//! `donder-compiler` stays free of any `wgpu` dependency: it emits cached
//! per-program WGSL shaders paired with the compiled [`PreparedShow`] into a
//! [`PreparedGpuShow`] consumed by `donder-gpu`.
mod emit;

pub use emit::GpuProgram;

use crate::{Compiler, TargetError, TargetProfile};
use donder_language::surface::show::CheckedShow;
use donder_runtime::PreparedShow;

/// A show compiled for the GPU compute target: the shared [`PreparedShow`]
/// (carrying geometry, resources, timeline, and CPU stage-0..3 scalar code)
/// paired with one WGSL [`GpuProgram`] per deduplicated program.
#[derive(Clone)]
pub struct PreparedGpuShow {
    pub prepared: PreparedShow,
    pub programs: Box<[GpuProgram]>,
}

impl PreparedGpuShow {
    pub fn program_tables(&self) -> Vec<donder_runtime::gpu::GpuProgramTables> {
        self.programs.iter().map(|p| p.tables.clone()).collect()
    }
}

/// Emit WGSL [`GpuProgram`]s directly from an already-compiled [`PreparedShow`]
/// (e.g. one decoded over IPC by the Preview host).
pub fn emit_gpu_programs(prepared: &PreparedShow) -> Box<[GpuProgram]> {
    let count = prepared.gpu_program_count();
    let mut programs = Vec::with_capacity(count);
    for i in 0..count {
        let desc = prepared.gpu_program(i);
        let tables = emit::collect_program_tables(&desc);
        let fp = emit::program_fingerprint(&desc, &tables);
        programs.push(emit::emit_gpu_program(&desc, fp, tables));
    }
    programs.into_boxed_slice()
}

impl Compiler {
    /// Compile a show using GPU extraction cost weights (`TargetProfile::GpuWgsl`)
    /// and emit per-program WGSL compute shaders cached by program fingerprint.
    pub fn compile_gpu(&mut self, show: CheckedShow<'_>) -> Result<PreparedGpuShow, TargetError> {
        let prepared = self.compile_for_profile(show, TargetProfile::GpuWgsl)?;
        let count = prepared.gpu_program_count();
        let mut programs = Vec::with_capacity(count);
        for i in 0..count {
            let desc = prepared.gpu_program(i);
            let tables = emit::collect_program_tables(&desc);
            let fp = emit::program_fingerprint(&desc, &tables);
            let prog = if let Some(cached) = self.db.wgsl_cache.get(&fp) {
                cached.clone()
            } else {
                // SAFETY/lifetime: `emit_gpu_program` only stores owned strings and scalars.
                let built = emit::emit_gpu_program(&desc, fp, tables);
                self.db.wgsl_cache.insert(fp, built.clone());
                built
            };
            programs.push(prog);
        }
        Ok(PreparedGpuShow {
            prepared,
            programs: programs.into_boxed_slice(),
        })
    }
}
