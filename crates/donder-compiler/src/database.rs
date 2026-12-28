//! Checked declarations introduce lexical scopes. Closed calling conventions
//! are native vectors of formals stored directly in [`crate::ir::Arena`].
use crate::ir::{
    Arena, EnvId, TermId,
    bind::{self, BindCache, BoundCall},
    lower as ir_lower,
};
use crate::optimize::search;
use crate::show::Binding;
use crate::vm::{Choice, candidates::place_arena};
use donder_language::{Shared, ir::Param, surface::CheckedDefinition};
#[cfg(any(test, feature = "tooling"))]
use indexmap::IndexSet;
use std::collections::HashMap;

#[cfg(any(test, feature = "tooling"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PatternId(pub(crate) usize);

#[cfg(any(test, feature = "tooling"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Body {
    pub(crate) root: TermId,
    pub(crate) env: EnvId,
    pub(crate) inputs: u32,
}

type PlacedKey = (Box<[TermId]>, EnvId, u32, Box<[usize]>);

#[derive(Default)]
pub(crate) struct Database {
    pub(crate) arena: Arena,
    pub(crate) bind_cache: BindCache,
    arena_defs: HashMap<CheckedDefinition, (TermId, EnvId, u32)>,
    selected: HashMap<(TermId, bool), Box<[TermId]>>,
    black_port_cache: HashMap<(TermId, bool), TermId>,
    placed: HashMap<PlacedKey, Vec<Shared<Choice>>>,
    search_state: Option<(
        donder_esat::engine::Theory,
        donder_esat::engine::SearchInterner,
    )>,
    #[cfg(any(test, feature = "tooling"))]
    patterns: IndexSet<Vec<(usize, donder_language::ir::Constant)>>,
}

impl Database {
    /// Release reusable saturation scratch tables after a compile finishes so
    /// idle compilers do not retain large e-graph allocations while keeping
    /// memoized `selected` and `placed` caches intact.
    pub(crate) fn release_scratch(&mut self) {
        self.search_state = None;
    }

    /// Run batched equality saturation on any uncached `(ArenaTermId, finite_nonneg)`
    /// roots and return the memoized candidate root slices `[guarded?, base, packed?]`
    /// in the same order.
    pub(crate) fn optimize_bodies(&mut self, roots: &[(TermId, bool)]) -> Vec<Box<[TermId]>> {
        let mut missing: Vec<(TermId, bool)> = Vec::new();
        for &r in roots {
            if !self.selected.contains_key(&r) {
                missing.push(r);
            }
        }
        if !missing.is_empty() {
            let solved =
                search::optimize_bodies_with(&mut self.arena, &mut self.search_state, &missing);
            for (orig, sel) in missing.into_iter().zip(solved) {
                self.selected.insert(orig, sel);
            }
        }
        roots.iter().map(|r| self.selected[r].clone()).collect()
    }

    /// Batch-probe whether specialized operator bodies collapse to black or a
    /// direct pass-through port without running stage-1 guard specialization or
    /// polluting `selected` with single-port probe bodies.
    pub(crate) fn probe_black_ports(&mut self, roots: &[(TermId, bool)]) -> Vec<TermId> {
        let mut missing: Vec<(TermId, bool)> = Vec::new();
        for &r in roots {
            if !self.black_port_cache.contains_key(&r) {
                missing.push(r);
            }
        }
        if !missing.is_empty() {
            let solved = search::optimize_bodies_no_spec_with(
                &mut self.arena,
                &mut self.search_state,
                &missing,
            );
            for (orig, cands) in missing.into_iter().zip(solved) {
                self.black_port_cache.insert(orig, cands[0]);
            }
        }
        roots.iter().map(|r| self.black_port_cache[r]).collect()
    }

    /// Generate and memoize VM placement choices for selected candidate `Arena` roots.
    pub(crate) fn place_selected(
        &mut self,
        cand_roots: &[TermId],
        env: EnvId,
        inputs: u32,
        keep: &[usize],
    ) -> Vec<Shared<Choice>> {
        let key: PlacedKey = (cand_roots.into(), env, inputs, keep.into());
        if let Some(cached) = self.placed.get(&key) {
            return cached.clone();
        }
        let params = self.params(env);
        let choices = place_arena(&self.arena, cand_roots, &params, inputs, keep);
        self.placed.insert(key, choices.clone());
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

    pub(crate) fn arena_definition(&mut self, d: &CheckedDefinition) -> (TermId, EnvId, u32) {
        if let Some(&entry) = self.arena_defs.get(d) {
            return entry;
        }
        let scope = self.arena_defs.len() as u32;
        let entry = ir_lower::lower(&mut self.arena, scope, d);
        self.arena_defs.insert(d.clone(), entry);
        entry
    }

    /// Lower an open declaration directly into `Arena`.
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
            &mut self.arena,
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
    /// or materializing `NormalizeCtx` on cache hits.
    pub(crate) fn package_effect(&mut self, call: Binding<'_>) -> bind::CachedEffectCall {
        let def = call.invocation.definition();
        let (root, _, arity) = self.arena_definition(&def);
        if let Some(cached) = self.bind_cache.get_packaged_effect(root, &call) {
            return cached;
        }
        let params = def.body().graph.params();
        let bound = bind::bind_invocation(
            &mut self.arena,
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
        let mut packaged = bind::package(&mut self.arena, &bound, &mut self.bind_cache);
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
    pub(crate) fn source(&self, env: EnvId) -> Option<&CheckedDefinition> {
        self.arena_defs
            .iter()
            .find_map(|(d, &(_, e, _))| (e == env).then_some(d))
    }

    /// The VM needs parameter types and physical slot ranges only for
    /// an implementation it is asked to schedule.
    pub(crate) fn params(&self, env: EnvId) -> Vec<Param> {
        self.arena
            .env_params(env)
            .iter()
            .map(|pk| {
                let b = pk.bounds.whole();
                Param {
                    ty: pk.ty.clone(),
                    domain: pk.domain,
                    range: b.is_finite().then_some((b.min, b.max)),
                }
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn local(&mut self, params: &[Param]) -> EnvId {
        let scope = self.arena_defs.len() as u32 + 10_000;
        self.arena.intern_env(crate::ir::EnvSpec::Local {
            scope,
            params: ir_lower::param_keys(params),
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
        let packaged = bind::package(&mut self.arena, &call, &mut self.bind_cache);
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
