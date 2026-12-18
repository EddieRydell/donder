//! Incremental memoization. A cache entry retains the two IR witnesses,
//! never the decision for a particular geometry or specialization budget.
use crate::{
    LiveWords, ProgramConstants,
    ir::{Application, Binding},
    lower::{Choice, Templates},
};
use donder_language::script::Invocation;
use donder_runtime_types::{Shared, Value};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher};

/// A show compiler retaining lowered programs across edits. A clip's program depends
/// only on its invocation and program constants, so an unchanged clip reuses
/// its lowering, and so do clips that repeat one invocation. Entries a
/// compilation did not use are dropped when it finishes.
#[derive(Default)]
pub struct Compiler {
    pub(crate) specialization_bytes: Option<usize>,
    clips: HashMap<u64, Vec<CachedClip>>,
    hasher: std::hash::RandomState,
}

struct CachedClip {
    invocation: Invocation,
    constants: ProgramConstants,
    live: Vec<LiveWords>,
    base: Shared<Choice>,
    specialized: Option<Shared<Choice>>,
    values: Shared<Vec<Value>>,
    specialize: bool,
    used: bool,
}

impl Compiler {
    /// Limit the distinct specialized programs of timed sequence
    /// clips, in bytes. Zero keeps the generic templates. Does not constrain
    /// the base show, resources or playback workspace.
    pub fn with_specialization_budget(bytes: usize) -> Self {
        Self {
            specialization_bytes: Some(bytes),
            ..Self::default()
        }
    }

    pub(crate) fn finish(&mut self) {
        self.clips.retain(|_, entries| {
            entries.retain_mut(|entry| std::mem::take(&mut entry.used));
            !entries.is_empty()
        });
    }
}

impl Compiler {
    pub(crate) fn alternatives(
        &mut self,
        app: Application<'_>,
        templates: &mut Templates,
        specialize: bool,
    ) -> (Shared<Choice>, Option<Shared<Choice>>, Shared<Vec<Value>>) {
        let Binding {
            invocation,
            constants,
            live,
        } = app.binding;
        let specialize = specialize && self.specialization_bytes != Some(0);
        let mut hash = self.hasher.build_hasher();
        app.binding.hash(&mut hash);
        specialize.hash(&mut hash);
        let entries = self.clips.entry(hash.finish()).or_default();
        let i = entries
            .iter()
            .position(|e| {
                e.specialize == specialize
                    && e.constants.same(constants)
                    && e.live == *live
                    && e.invocation.same(invocation)
            })
            .unwrap_or_else(|| {
                let (base, specialized, values) = templates.programs(&app.instance(), specialize);
                entries.push(CachedClip {
                    invocation: (*invocation).clone(),
                    constants: *constants,
                    live: live.clone(),
                    base,
                    specialized,
                    values: Shared::new(values),
                    specialize,
                    used: false,
                });
                entries.len() - 1
            });
        let cached = &mut entries[i];
        cached.used = true;
        (
            cached.base.clone(),
            cached.specialized.clone(),
            cached.values.clone(),
        )
    }
}
