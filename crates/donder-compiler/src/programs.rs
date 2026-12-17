//! Incremental compilation of the programs in one show.
use crate::Instantiate;
use crate::lower::{Alternative, Templates};
use crate::{Instance, LiveWords, ProgramConstants};
use donder_language::script::Invocation;
use donder_runtime_types::{BoundProgram, Program, Shared};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

/// A show compiler retaining lowered programs across edits. A clip's program depends
/// only on its invocation and program constants, so an unchanged clip reuses
/// its lowering, and so do clips that repeat one invocation. Entries a
/// compilation did not use are dropped when it finishes.
#[derive(Default)]
pub struct Compiler {
    specialization_bytes: Option<usize>,
    clips: HashMap<u64, Vec<CachedClip>>,
    hasher: std::hash::RandomState,
}

struct CachedClip {
    invocation: Invocation,
    constants: ProgramConstants,
    live: Vec<LiveWords>,
    program: BoundProgram,
    /// The previous choice stays bound until a new plan changes it.
    options: Option<(Shared<Program>, Alternative)>,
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

    fn finish(&mut self) {
        self.clips.retain(|_, entries| {
            entries.retain_mut(|entry| std::mem::take(&mut entry.used));
            !entries.is_empty()
        });
    }
}

pub(crate) struct Programs<'cache> {
    cache: &'cache mut Compiler,
    templates: Templates,
    offers: Vec<Offer>,
}

/// Same code can be profitable across many distinct invocations.
struct Offer {
    program: Shared<Program>,
    benefit: f64,
    selected: bool,
}

impl Offer {
    fn bytes(&self) -> usize {
        crate::PreparedShow::program_bytes(&self.program)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Request {
    key: u64,
    entry: usize,
    offer: Option<usize>,
}

impl Drop for Programs<'_> {
    fn drop(&mut self) {
        self.cache.finish();
    }
}

impl<'cache> Programs<'cache> {
    pub(crate) fn new(cache: &'cache mut Compiler) -> Self {
        Self {
            cache,
            templates: Templates::default(),
            offers: Vec::new(),
        }
    }

    pub(crate) fn request(
        &mut self,
        invocation: &Invocation,
        constants: ProgramConstants,
        live: &[LiveWords],
        weight: f64,
    ) -> Request {
        let mut hasher = self.cache.hasher.build_hasher();
        invocation.hash_same(&mut hasher);
        constants.hash_same(&mut hasher);
        std::hash::Hash::hash(live, &mut hasher);
        let key = hasher.finish();
        let entries = self.cache.clips.entry(key).or_default();
        let entry = entries
            .iter()
            .position(|entry| {
                entry.constants.same(&constants)
                    && entry.live == live
                    && entry.invocation.same(invocation)
            })
            .unwrap_or_else(|| {
                let instance = invocation.instance(constants, live);
                let (base, alternative, values) = self.templates.programs(
                    &instance,
                    weight > 0.0 && self.cache.specialization_bytes != Some(0),
                );
                entries.push(CachedClip {
                    invocation: invocation.clone(),
                    constants,
                    live: live.to_vec(),
                    program: BoundProgram::new(base.clone(), values),
                    options: alternative.map(|other| (base, other)),
                    used: false,
                });
                entries.len() - 1
            });
        let cached = &mut entries[entry];
        cached.used = true;
        let offer = cached
            .options
            .as_ref()
            .filter(|_| weight > 0.0)
            .map(|(_, other)| {
                let index = self
                    .offers
                    .iter()
                    .position(|o| Shared::ptr_eq(&o.program, &other.program))
                    .or_else(|| self.offers.iter().position(|o| o.program == other.program))
                    .unwrap_or_else(|| {
                        self.offers.push(Offer {
                            program: other.program.clone(),
                            benefit: 0.0,
                            selected: false,
                        });
                        self.offers.len() - 1
                    });
                self.offers[index].benefit += weight * other.saved as f64;
                index
            });
        Request { key, entry, offer }
    }

    /// Greedy benefit per byte, stable in first use order. Charge even a
    /// replacement that would retire the last copy of its base program.
    pub(crate) fn select(&mut self) {
        // The retained clip cache needs only executable alternatives.
        self.templates = Templates::default();
        let mut remaining = self.cache.specialization_bytes.unwrap_or(4096);
        let mut ranked = self.offers.iter_mut().collect::<Vec<_>>();
        ranked.sort_by(|a, b| {
            (b.benefit * a.bytes() as f64).total_cmp(&(a.benefit * b.bytes() as f64))
        });
        for offer in ranked {
            if offer.bytes() <= remaining {
                remaining -= offer.bytes();
                offer.selected = true;
            }
        }
    }

    pub(crate) fn resolve(&mut self, request: Request) -> &BoundProgram {
        let cached = &mut self
            .cache
            .clips
            .get_mut(&request.key)
            .unwrap_or_else(|| unreachable!("requested clip"))[request.entry];
        if let Some((base, other)) = &cached.options {
            let chosen = if request.offer.is_some_and(|i| self.offers[i].selected) {
                &other.program
            } else {
                base
            };
            if !Shared::ptr_eq(cached.program.program(), chosen) {
                cached.program =
                    BoundProgram::new(chosen.clone(), cached.program.params().values().to_vec());
            }
        }
        &cached.program
    }
}

impl Instance {
    /// Finalize both clip and operator programs through the same backend.
    pub(crate) fn bind(&self) -> BoundProgram {
        let lowered = self.lower();
        BoundProgram::new(Shared::new(lowered.program), lowered.values)
    }
}
