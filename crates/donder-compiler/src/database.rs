//! Checked declarations introduce lexical scopes. Closed calling conventions
//! are native vectors of formals stored directly in [`crate::store::TermStore`].
use crate::TargetProfile;
use crate::compose::show::{CachedSignalGraph, SignalDagKey};
use crate::optimize::search::{self, CompileBodyJob};
use crate::show::Binding;
use crate::store::{
    TermStore,
    bind::{self, BindCache, BoundCall},
};
use crate::vm::{Choice, candidates::place_one};
use donder_esat::{
    engine::{Env, Term},
    runtime::Applied,
};
use donder_language::{
    Shared,
    ir::{Constant, Param},
    surface::CheckedDefinition,
};
#[cfg(any(test, feature = "tooling"))]
use indexmap::IndexSet;
use std::collections::HashMap;

#[cfg(any(test, feature = "tooling"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PatternId(pub(crate) usize);

#[cfg(any(test, feature = "tooling"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Body {
    pub(crate) root: Applied<Term>,
    pub(crate) env: Env,
    pub(crate) inputs: u32,
}

pub(crate) type BakedScalars = Box<[(usize, Constant)]>;
pub(crate) type CompiledKey = (Applied<Term>, bool, Env, u32, bool, BakedScalars);
pub(crate) type CompiledBody = Shared<[(Shared<[usize]>, Shared<Choice>)]>;

#[derive(Default)]
pub(crate) struct Database {
    pub(crate) profile: TargetProfile,
    pub(crate) store: TermStore,
    pub(crate) bind_cache: BindCache,
    store_defs: HashMap<CheckedDefinition, (Applied<Term>, Env, u32)>,
    compiled: HashMap<(TargetProfile, CompiledKey), CompiledBody>,
    pub(crate) signal_cache: HashMap<SignalDagKey, CachedSignalGraph>,
    pub(crate) wgsl_cache: HashMap<u128, crate::gpu::BuiltGpuProgram>,
    pub(crate) search_state: Option<
        Box<(
            donder_esat::engine::Theory,
            donder_esat::engine::SearchInterner,
        )>,
    >,
    #[cfg(any(test, feature = "tooling"))]
    patterns: IndexSet<Vec<(usize, donder_language::ir::Constant)>>,
}

impl Database {
    /// Release reusable saturation scratch tables after a compile finishes so
    /// idle compilers do not retain large e-graph allocations while keeping
    /// memoized `compiled` caches intact.
    pub(crate) fn release_scratch(&mut self) {
        self.search_state = None;
    }

    /// Run batched equality saturation and direct `Theory -> Slots -> Choice`
    /// compilation for any uncached `(root, finite_nonneg, env, inputs, keep_all, bake)`
    /// entries.
    pub(crate) fn compile_bodies(&mut self, keys: &[CompiledKey]) -> Vec<CompiledBody> {
        self.compile_bodies_inner(keys, None).0
    }

    /// Compile generic whole-show bodies while seeding `ClipExposure` facts into
    /// `self.store.theory` so `BodyExposure` / `HotBody` aggregates automatically
    /// pool exposures whenever two bodies unify during saturation.
    pub(crate) fn compile_bodies_with_exposure(
        &mut self,
        keys: &[CompiledKey],
        exposures: &[(Applied<Term>, i64)],
    ) -> (Vec<CompiledBody>, Vec<i64>) {
        self.compile_bodies_inner(keys, Some(exposures))
    }

    fn compile_bodies_inner(
        &mut self,
        keys: &[CompiledKey],
        exposures: Option<&[(Applied<Term>, i64)]>,
    ) -> (Vec<CompiledBody>, Vec<i64>) {
        let profile = self.profile;
        let mut missing: Vec<CompiledKey> = Vec::new();
        let mut seen: std::collections::HashSet<&CompiledKey> = std::collections::HashSet::new();
        for key in keys {
            if !self.compiled.contains_key(&(profile, key.clone())) && seen.insert(key) {
                missing.push(key.clone());
            }
        }
        let mut pooled = exposures
            .map(|exps| exps.iter().map(|&(_, w)| w).collect())
            .unwrap_or_default();
        if !missing.is_empty() {
            let env_params: HashMap<Env, Vec<Param>> = missing
                .iter()
                .map(|&(_, _, env, _, _, _)| env)
                .collect::<std::collections::HashSet<_>>()
                .into_iter()
                .map(|env| (env, self.params(env)))
                .collect();
            let jobs: Vec<CompileBodyJob<'_>> = missing
                .iter()
                .map(
                    |(root, finite_nonneg, env, inputs, keep_all, bake)| CompileBodyJob {
                        root: *root,
                        finite_nonneg: *finite_nonneg,
                        env: *env,
                        params: &env_params[env],
                        inputs: *inputs,
                        keep_all: *keep_all,
                        bake,
                    },
                )
                .collect();
            let (solved, got_pooled) = search::compile_bodies_to_slots_with_exposure(
                &mut self.store,
                &mut self.search_state,
                &jobs,
                exposures,
                self.profile,
            );
            if !got_pooled.is_empty() {
                pooled = got_pooled;
            }
            let baseline = self.profile == TargetProfile::GpuWgsl;
            for (key, slots_list) in missing.into_iter().zip(solved) {
                let mut choices = Vec::with_capacity(slots_list.len() * 2);
                for (keep, slots) in slots_list {
                    let keep_arc: Shared<[usize]> = Shared::from(keep);
                    for choice in place_one(slots, baseline) {
                        choices.push((keep_arc.clone(), choice));
                    }
                }
                self.compiled.insert((profile, key), Shared::from(choices));
            }
        }
        (
            keys.iter()
                .map(|k| self.compiled[&(profile, k.clone())].clone())
                .collect(),
            pooled,
        )
    }

    /// Compile a single body into fresh, uniquely-owned [`Choice`] values
    /// without storing them in `self.compiled` (used by tooling/tests that may
    /// mutate a returned [`Choice`] in place).
    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn compile_body_fresh(
        &mut self,
        root: Applied<Term>,
        finite_nonneg: bool,
        env: Env,
        inputs: u32,
        keep_all: bool,
        bake: &[(usize, Constant)],
    ) -> Vec<Shared<Choice>> {
        let params = self.params(env);
        let job = CompileBodyJob {
            root,
            finite_nonneg,
            env,
            params: &params,
            inputs,
            keep_all,
            bake,
        };
        let slots_list = search::compile_bodies_to_slots(
            &mut self.store,
            &mut self.search_state,
            &[job],
            self.profile,
        )
        .remove(0);
        let baseline = self.profile == TargetProfile::GpuWgsl;
        let mut choices = Vec::with_capacity(slots_list.len() * 2);
        for (_keep, slots) in slots_list {
            choices.extend(place_one(slots, baseline));
        }
        choices
    }

    #[cfg(test)]
    pub(crate) fn intern_test_pattern(
        &mut self,
        pat: Vec<(usize, donder_language::ir::Constant)>,
    ) -> PatternId {
        let (idx, _) = self.patterns.insert_full(pat);
        PatternId(idx)
    }

    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn pattern_entries(
        &self,
        id: PatternId,
    ) -> &[(usize, donder_language::ir::Constant)] {
        self.patterns
            .get_index(id.0)
            .unwrap_or_else(|| unreachable!("invalid PatternId"))
    }

    pub(crate) fn arena_definition(&mut self, d: &CheckedDefinition) -> (Applied<Term>, Env, u32) {
        if let Some(&(root, env, inputs)) = self.store_defs.get(d) {
            return (self.store.find(root), env, inputs);
        }
        let scope = self.store_defs.len() as u32;
        let entry = self.store.lower_definition(scope, d);
        self.store_defs.insert(d.clone(), entry);
        entry
    }

    /// Lower an open declaration directly into `TermStore`.
    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn definition(&mut self, d: &CheckedDefinition) -> Body {
        let (root, env, inputs) = self.arena_definition(d);
        Body { root, env, inputs }
    }

    pub(crate) fn bind_call(&mut self, call: Binding<'_>, dynamic: &[usize]) -> BoundCall {
        let def = call.invocation.definition();
        let (root, _, arity) = self.arena_definition(&def);
        let params = def.body().graph.params();
        bind::bind_invocation(
            &mut self.store,
            bind::DefSig {
                root,
                arity,
                params,
            },
            call,
            dynamic,
            true,
            &mut self.bind_cache,
        )
    }

    /// Bind and immediately package an effect call without retaining its transient `BoundCall`
    /// or materializing `WindowCtx` on cache hits.
    pub(crate) fn package_effect(&mut self, call: Binding<'_>) -> bind::CachedEffectCall {
        let def = call.invocation.definition();
        let (root, _, arity) = self.arena_definition(&def);
        if let Some(cached) = self.bind_cache.get_packaged_effect(root, &call) {
            return bind::CachedEffectCall {
                root: self.store.find(cached.root),
                ..cached
            };
        }
        let params = def.body().graph.params();
        let bound = bind::bind_invocation(
            &mut self.store,
            bind::DefSig {
                root,
                arity,
                params,
            },
            Binding {
                invocation: call.invocation,
                constants: call.constants,
                live: call.live.clone(),
            },
            &[],
            false,
            &mut self.bind_cache,
        );
        let mut packaged = bind::package(&mut self.store, &bound, &mut self.bind_cache);
        for c in &mut packaged.values {
            let bound_val =
                c.ty.bind_value(std::mem::replace(
                    &mut c.value,
                    donder_language::values::Value::Void,
                ))
                .unwrap_or_else(|| unreachable!("invalid prepared argument"));
            c.value = bound_val;
        }
        let result = bind::CachedEffectCall {
            root: packaged.root,
            env: packaged.env,
            arity: packaged.arity,
            values: std::sync::Arc::from(packaged.values),
        };
        self.bind_cache
            .insert_packaged_effect(root, &call, result.clone());
        result
    }

    /// Only diagnostics and listings need a source name. A closed
    /// interface has no unique source declaration.
    pub(crate) fn source(&self, env: Env) -> Option<&CheckedDefinition> {
        self.store_defs
            .iter()
            .find_map(|(d, &(_, e, _))| (e == env).then_some(d))
    }

    /// The VM needs parameter types and physical slot ranges only for
    /// an implementation it is asked to schedule.
    pub(crate) fn params(&self, env: Env) -> Vec<Param> {
        self.store.params(env)
    }

    #[cfg(test)]
    pub(crate) fn local(&mut self, params: &[Param]) -> Env {
        let scope = self.store_defs.len() as u32 + 10_000;
        self.store.intern_env(crate::store::EnvSpec::Local {
            scope,
            params: crate::store::param_keys(params),
        })
    }

    #[cfg(test)]
    pub(crate) fn input(&mut self, call: Binding<'_>, dynamic: &[usize]) -> ((), BoundCall) {
        ((), self.bind_call(call, dynamic))
    }

    #[cfg(test)]
    pub(crate) fn bound(&mut self, call: BoundCall) -> BoundCall {
        call
    }

    #[cfg(test)]
    pub(crate) fn closed(
        &mut self,
        call: BoundCall,
    ) -> (Body, Vec<donder_language::values::Value>) {
        let packaged = bind::package(&mut self.store, &call, &mut self.bind_cache);
        let values = packaged
            .values
            .into_iter()
            .map(|c| {
                c.ty.bind_value(c.value)
                    .unwrap_or_else(|| unreachable!("invalid prepared argument"))
            })
            .collect();
        (
            Body {
                root: packaged.root,
                env: packaged.env,
                inputs: packaged.arity,
            },
            values,
        )
    }
}
