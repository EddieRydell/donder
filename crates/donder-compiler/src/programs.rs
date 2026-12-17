//! Incremental compilation of the programs in one show.
use crate::Instantiate;
use crate::{Instance, LiveWords, ProgramConstants};
use donder_language::script::Invocation;
use donder_runtime_types::{BoundProgram, Shared};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

/// A show compiler retaining lowered programs across edits. A clip's program depends
/// only on its invocation and program constants, so an unchanged clip reuses
/// its lowering, and so do clips that repeat one invocation. Entries a
/// preparation did not use are dropped when it finishes.
#[derive(Default)]
pub struct Compiler {
    clips: HashMap<u64, Vec<CachedClip>>,
    hasher: std::hash::RandomState,
}

struct CachedClip {
    invocation: Invocation,
    constants: ProgramConstants,
    live: Vec<LiveWords>,
    program: BoundProgram,
    used: bool,
}

impl Compiler {
    fn finish(&mut self) {
        self.clips.retain(|_, entries| {
            entries.retain_mut(|entry| std::mem::take(&mut entry.used));
            !entries.is_empty()
        });
    }
}

pub(crate) struct Programs<'cache> {
    cache: &'cache mut Compiler,
}

impl Drop for Programs<'_> {
    fn drop(&mut self) {
        self.cache.finish();
    }
}

impl<'cache> Programs<'cache> {
    pub(crate) fn new(cache: &'cache mut Compiler) -> Self {
        Self { cache }
    }

    /// The program of `invocation` with `constants` and `live` words,
    /// lowered once per distinct invocation.
    pub(crate) fn clip(
        &mut self,
        invocation: &Invocation,
        constants: ProgramConstants,
        live: &[LiveWords],
    ) -> BoundProgram {
        let mut hasher = self.cache.hasher.build_hasher();
        invocation.hash_same(&mut hasher);
        constants.hash_same(&mut hasher);
        std::hash::Hash::hash(live, &mut hasher);
        let key = hasher.finish();
        if let Some(entry) = self.cache.clips.get_mut(&key).and_then(|entries| {
            entries.iter_mut().find(|entry| {
                entry.constants.same(&constants)
                    && entry.live == live
                    && entry.invocation.same(invocation)
            })
        }) {
            entry.used = true;
            return entry.program.clone();
        }
        let program = invocation.instance(constants, live).bind();
        self.cache.clips.entry(key).or_default().push(CachedClip {
            invocation: invocation.clone(),
            constants,
            live: live.to_vec(),
            program: program.clone(),
            used: true,
        });
        program
    }
}

impl Instance {
    /// Finalize both clip and operator programs through the same backend.
    pub(crate) fn bind(&self) -> BoundProgram {
        let lowered = self.lower();
        BoundProgram::new(Shared::new(lowered.program), lowered.values)
    }
}
