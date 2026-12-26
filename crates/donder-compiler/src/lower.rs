//! Checked declarations introduce lexical scopes. Closed calling conventions
//! are native vectors of formals stored directly in [`crate::ir::Arena`].
use crate::ir::{
    Arena, EnvId, TermId,
    bind::{self, BindCache, BoundCall},
    bridge::EnvBridge,
    lower as ir_lower, strip,
};
use crate::optimize::native::{self, Term, search};
use crate::show::Binding;
use crate::vm::{Choice, candidates::place_arena};
use donder_language::{Shared, ir::Param, surface::CheckedDefinition};
use egglog::EGraph;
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

type PlacedKey = (TermId, EnvId, u32, Box<[usize]>);

pub(crate) struct Database {
    pub(crate) eg: EGraph,
    pub(crate) arena: Arena,
    pub(crate) envs: EnvBridge,
    pub(crate) bind_cache: BindCache,
    arena_defs: HashMap<CheckedDefinition, (TermId, EnvId, u32)>,
    local_envs: HashMap<CheckedDefinition, (Term, u32)>,
    selected: HashMap<TermId, TermId>,
    placed: HashMap<PlacedKey, Vec<Shared<Choice>>>,
    #[cfg(any(test, feature = "tooling"))]
    patterns: IndexSet<Vec<(usize, donder_language::ir::Constant)>>,
}

impl Default for Database {
    fn default() -> Self {
        Self::from_egraph(crate::equations::fresh_show().0)
    }
}

impl Database {
    pub(crate) fn from_egraph(eg: EGraph) -> Self {
        Self {
            eg,
            arena: Arena::new(),
            envs: EnvBridge::default(),
            bind_cache: BindCache::default(),
            arena_defs: HashMap::new(),
            local_envs: HashMap::new(),
            selected: HashMap::new(),
            placed: HashMap::new(),
            #[cfg(any(test, feature = "tooling"))]
            patterns: IndexSet::new(),
        }
    }

    /// Run batched equality saturation on any uncached `Arena` roots and
    /// return the memoized selected roots in the same order.
    pub(crate) fn optimize_bodies(&mut self, roots: &[TermId]) -> Vec<TermId> {
        let mut missing: Vec<TermId> = Vec::new();
        for &r in roots {
            if !self.selected.contains_key(&r) {
                missing.push(r);
            }
        }
        if !missing.is_empty() {
            let solved = search::optimize_bodies(&mut self.arena, &missing);
            for (orig, sel) in missing.into_iter().zip(solved) {
                self.selected.insert(orig, sel);
            }
        }
        roots.iter().map(|r| self.selected[r]).collect()
    }

    /// Generate and memoize VM placement choices for a selected `Arena` body.
    pub(crate) fn place_selected(
        &mut self,
        selected: TermId,
        env: EnvId,
        inputs: u32,
        keep: &[usize],
    ) -> Vec<Shared<Choice>> {
        let key: PlacedKey = (selected, env, inputs, keep.into());
        if let Some(cached) = self.placed.get(&key) {
            return cached.clone();
        }
        let cand_roots = strip::candidates(&mut self.arena, selected);
        let params = self.params(env);
        let choices = place_arena(&self.arena, &cand_roots, &params, inputs, keep);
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

    /// Ensure the declaration's `Local` env exists in `egglog` without lowering its
    /// raw surface expression into `egglog`.
    pub(crate) fn local_env_for(&mut self, d: &CheckedDefinition) -> (Term, u32) {
        if let Some(&entry) = self.local_envs.get(d) {
            return entry;
        }
        let (_, env_id, inputs) = self.arena_definition(d);
        let env = crate::equations::checked(
            self.eg
                .update(|mut db| self.envs.export_env(&self.arena, env_id, &mut db)),
        );
        self.local_envs.insert(d.clone(), (env, inputs));
        (env, inputs)
    }

    /// Lower an open declaration directly into `Arena`.
    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn definition(&mut self, d: &CheckedDefinition) -> Body {
        let (root, env, inputs) = self.arena_definition(d);
        Body { root, env, inputs }
    }

    pub(crate) fn bind_call(&mut self, call: Binding<'_>, dynamic: &[usize]) -> BoundCall {
        let def = call.invocation.definition();
        let (def_root, _, def_arity) = self.arena_definition(&def);
        let params = def.body().graph.params();
        bind::bind_invocation(
            &mut self.arena,
            def_root,
            def_arity,
            params,
            call,
            dynamic,
            &mut self.bind_cache,
        )
    }

    /// Only diagnostics and listings need a source name. A closed
    /// interface has no unique source declaration.
    pub(crate) fn source(&self, env: Term) -> Option<&CheckedDefinition> {
        self.local_envs
            .iter()
            .find_map(|(d, &(e, _))| (e == env).then_some(d))
    }

    pub(crate) fn values(&self, args: Term) -> Vec<donder_language::values::Value> {
        self.eg
            .value_to_container::<egglog::sort::VecContainer>(args)
            .unwrap_or_else(|| unreachable!("expected arguments"))
            .data
            .iter()
            .map(|&x| {
                let v = self.eg.value_to_base::<native::Datum>(x).0;
                v.ty.bind_value(v.value)
                    .unwrap_or_else(|| unreachable!("invalid prepared argument"))
            })
            .collect()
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
