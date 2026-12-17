//! Incremental compilation of the programs in one show.
use crate::Instantiate;
use crate::lower::{Templates, Variant};
use crate::work::{Bounds, Schedule, Work};
use crate::{Instance, LiveWords, ProgramConstants};
use donder_language::script::Invocation;
use donder_runtime::{ShowBuilder, TargetHandle};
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
    options: Option<(Shared<Program>, Shared<Variant>)>,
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

pub(crate) struct Programs<'cache, 'id> {
    cache: &'cache mut Compiler,
    templates: Templates,
    offers: Vec<Offer>,
    prices: HashMap<TargetHandle<'id>, Vec<Price>>,
}

/// Same code can be profitable across many distinct invocations.
struct Offer {
    program: Shared<Program>,
    benefit: u128,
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

impl Drop for Programs<'_, '_> {
    fn drop(&mut self) {
        self.cache.finish();
    }
}

impl<'cache, 'id> Programs<'cache, 'id> {
    pub(crate) fn new(cache: &'cache mut Compiler) -> Self {
        Self {
            cache,
            templates: Templates::default(),
            offers: Vec::new(),
            prices: HashMap::new(),
        }
    }

    pub(crate) fn request(
        &mut self,
        invocation: &Invocation,
        constants: ProgramConstants,
        live: &[LiveWords],
        usage: Option<(&ShowBuilder<'id>, TargetHandle<'id>, u32)>,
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
                    usage.is_some() && self.cache.specialization_bytes != Some(0),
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
        let offer = cached.options.as_ref().zip(usage).and_then(
            |((base, other), (builder, target, ticks))| {
                let prices = self.prices.entry(target).or_default();
                let price = if let Some(price) = prices
                    .iter()
                    .find(|p| Shared::ptr_eq(&p.base, base) && Shared::ptr_eq(&p.other, other))
                {
                    price
                } else {
                    let price = Price::new(builder, target, base, other, &mut self.offers);
                    prices.push(price);
                    &prices[prices.len() - 1]
                };
                let i = price.offer?;
                self.offers[i].benefit = self.offers[i]
                    .benefit
                    .saturating_add(u128::from(ticks) * u128::from(price.saved));
                Some(i)
            },
        );
        Request { key, entry, offer }
    }

    /// Sparse 0/1 knapsack. At each price keep only the highest benefit,
    /// discarding states dominated by a cheaper one. Never allocate by the
    /// caller's byte limit. Ties prefer lower storage, then earlier offers.
    pub(crate) fn select(&mut self) {
        self.templates = Templates::default();
        self.prices.clear();
        let limit = self.cache.specialization_bytes.unwrap_or(4096);
        if self.offers.iter().map(Offer::bytes).sum::<usize>() <= limit {
            for offer in &mut self.offers {
                offer.selected = true
            }
            return;
        }
        let mut frontier = vec![(0usize, 0u128, None)];
        let mut paths = Vec::new();
        for (id, offer) in self.offers.iter().enumerate() {
            let bytes = offer.bytes();
            if bytes > limit {
                continue;
            }
            let mut candidates = Vec::with_capacity(2 * frontier.len());
            for &(used, gain, path) in &frontier {
                candidates.push((used, gain, false, path));
                if used <= limit - bytes {
                    candidates.push((used + bytes, gain.saturating_add(offer.benefit), true, path))
                }
            }
            candidates.sort_unstable_by_key(|&(cost, gain, take, _)| {
                (cost, std::cmp::Reverse(gain), take)
            });
            frontier.clear();
            for (cost, gain, take, mut path) in candidates {
                if frontier.last().is_some_and(|&(_, best, _)| gain <= best) {
                    continue;
                }
                if take {
                    paths.push((id, path));
                    path = Some(paths.len() - 1)
                }
                frontier.push((cost, gain, path))
            }
        }
        let mut at = frontier.last().and_then(|x| x.2);
        while let Some(i) = at {
            let (id, prev) = paths[i];
            self.offers[id].selected = true;
            at = prev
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

/// Prices live only during this compilation. The same invocation can
/// play on different retained targets, including after a geometry edit.
struct Price {
    base: Shared<Program>,
    other: Shared<Variant>,
    saved: u64,
    offer: Option<usize>,
}
impl Price {
    fn new<'id>(
        builder: &ShowBuilder<'id>,
        target: TargetHandle<'id>,
        base: &Shared<Program>,
        other: &Shared<Variant>,
        offers: &mut Vec<Offer>,
    ) -> Self {
        // A template serves different bindings. Only use facts guaranteed
        // by its bytecode and layout. Unknown words stay abstract.
        let price = |p: &Program| {
            Schedule::from(&p.bytecode).infer(&other.facts, builder.clip_strips(target, p))
        };
        let saved = savings(price(base), price(&other.program));
        let offer = (saved > 0).then(|| {
            offers
                .iter()
                .position(|o| {
                    Shared::ptr_eq(&o.program, &other.program) || o.program == other.program
                })
                .unwrap_or_else(|| {
                    offers.push(Offer {
                        program: other.program.clone(),
                        benefit: 0,
                        selected: false,
                    });
                    offers.len() - 1
                })
        });
        Self {
            base: base.clone(),
            other: other.clone(),
            saved,
            offer,
        }
    }
}

/// Selection policy only. Count visits to instruction, kernel and control
/// loops. Slot traffic and math/resource subclasses overlap those events.
/// Unknown control is compared at both endpoints, without probabilities.
fn savings(base: Bounds, other: Bounds) -> u64 {
    fn visits(w: Work) -> u64 {
        [
            w.dispatches,
            w.scalar_ops,
            w.lane_ops,
            w.filter_lanes,
            w.runs,
            w.iterations,
            w.combines,
            w.swaps,
            w.search_probes,
            w.geometry,
            w.output,
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }
    if base.dominates(other) {
        return 0;
    }
    if other.dominates(base) {
        return visits(base.lower).saturating_sub(visits(other.upper));
    }
    let lo = visits(base.lower).checked_sub(visits(other.lower));
    let hi = visits(base.upper).checked_sub(visits(other.upper));
    lo.zip(hi).map_or(0, |(a, b)| a.saturating_add(b) / 2)
}
