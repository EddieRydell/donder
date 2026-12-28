//! Whole-show, subsumption-driven native equality saturation on `Term`.
//!
//! Pending searched bodies are imported into [`crate::ir::Arena`], analyzed for
//! finite affine regions, and solved together inside AOT-compiled `oatlog`
//! theories (`donder-esat`). Precomputed `ir::Arena` lattice facts (`ty`,
//! `stage`, `bounds`) seed each saturation pass on import.
use super::{
    Name,
    affine::collect_affine_candidates,
    cull::{CullStep, run_cull_and_stencil},
    dag_extract::{DagScratch, prepare_extraction},
};
use crate::ir::{
    Arena, EnvId, Op, ReadMode, TermId as ArenaTermId,
    normalize::{normalize, substitute},
};
use donder_esat::{
    engine::{
        Env, META_FREE_OVERFLOW, META_HAS_ORDERED, META_HAS_VARYING, SearchInterner, Term,
        TermEnode, TermMeta, Theory, is_varying_domain,
    },
    runtime::{EclassProvider, Relation},
    stage,
};
use donder_language::{
    Direction, Edges,
    ir::{Binary, Context, Quaternary, Reducer, Ternary, Unary},
    scalar,
    values::Value,
};
use std::collections::{HashMap, HashSet};

const MAX_ROUNDS: usize = 20;
const MAX_UNIONS_PER_BODY: usize = 64;
const MAX_GROWTH_PER_BODY: usize = 512;

/// Reusable scratch maps for exporting `Arena` terms and environments into a `Theory`.
#[derive(Default)]
pub(crate) struct ExportMaps {
    pub(crate) env_to_dst: HashMap<(EnvId, bool), Env>,
    pub(crate) env_rev: Vec<EnvId>,
    pub(crate) copied_params: HashSet<(Env, u32)>,
    pub(crate) arena_to_dst: HashMap<(ArenaTermId, bool), Term>,
    affine_buf: Vec<(ArenaTermId, ArenaTermId, i64)>,
}

/// Reset or allocate the reusable `(Theory, SearchInterner)` pair.
pub(crate) fn open_theory(
    state: &mut Option<(Theory, SearchInterner)>,
) -> (&mut Theory, &mut SearchInterner) {
    match state {
        Some(pair) => {
            pair.1.reset();
            pair.0.reset(&mut pair.1);
            (&mut pair.0, &mut pair.1)
        }
        None => {
            let mut interner = SearchInterner::new();
            let theory = Theory::new(&mut interner);
            let pair = state.insert((theory, interner));
            (&mut pair.0, &mut pair.1)
        }
    }
}

/// Export an `Arena` term into `theory` with a dedicated scoped `Env` (used by
/// `Signal` e-sat so per-operator identity parameter bindings stay isolated).
pub(crate) fn export_term_scoped(
    arena: &Arena,
    arena_root: ArenaTermId,
    scope_env: (EnvId, Env),
    finite_nonneg: bool,
    theory: &mut Theory,
    interner: &mut SearchInterner,
    maps: &mut ExportMaps,
) -> Term {
    let none_term = theory.global_none();
    interner.set_env_finite_nonneg(scope_env.1.0, finite_nonneg);
    let mut local_memo: HashMap<(ArenaTermId, bool), Term> = HashMap::new();
    export_seeded_to_search(
        arena,
        arena_root,
        none_term,
        finite_nonneg,
        Some(scope_env),
        theory,
        interner,
        &mut local_memo,
        &mut maps.env_to_dst,
        &mut maps.env_rev,
        &mut maps.copied_params,
    )
}

/// Export an `Arena` root (and its finite linear affine candidates) into `theory`.
/// Returns `(dst_root, has_affine)`.
fn export_term_with_affine(
    arena: &mut Arena,
    arena_root: ArenaTermId,
    finite_nonneg: bool,
    theory: &mut Theory,
    interner: &mut SearchInterner,
    maps: &mut ExportMaps,
) -> (Term, bool) {
    let none_term = theory.global_none();
    maps.affine_buf.clear();
    collect_affine_candidates(arena, arena_root, &mut maps.affine_buf);
    let dst_root = export_seeded_to_search(
        arena,
        arena_root,
        none_term,
        finite_nonneg,
        None,
        theory,
        interner,
        &mut maps.arena_to_dst,
        &mut maps.env_to_dst,
        &mut maps.env_rev,
        &mut maps.copied_params,
    );
    let has_affine = !maps.affine_buf.is_empty();
    for i in 0..maps.affine_buf.len() {
        let (orig, dist, pref) = maps.affine_buf[i];
        let dst_orig = export_seeded_to_search(
            arena,
            orig,
            none_term,
            finite_nonneg,
            None,
            theory,
            interner,
            &mut maps.arena_to_dst,
            &mut maps.env_to_dst,
            &mut maps.env_rev,
            &mut maps.copied_params,
        );
        let dst_dist = export_seeded_to_search(
            arena,
            dist,
            none_term,
            finite_nonneg,
            None,
            theory,
            interner,
            &mut maps.arena_to_dst,
            &mut maps.env_to_dst,
            &mut maps.env_rev,
            &mut maps.copied_params,
        );
        theory.insert_check_affine((dst_orig, dst_dist, pref));
    }
    (dst_root, has_affine)
}

/// Run bounded equality-saturation rounds on `Term`s inside `theory`.
fn run_term_saturation(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    fuel: &mut usize,
    growth_cap: usize,
    rounds_used: &mut usize,
    max_rounds: usize,
) -> bool {
    let mut any_changed = false;
    while *rounds_used < max_rounds && *fuel > 0 {
        *rounds_used += 1;
        theory.step_analyze(interner);
        theory.step_shapes(interner);
        let explored = theory.step_explore(interner);
        let mut derived = false;
        while theory.step_derive(interner) {
            derived = true;
        }
        let mut changed = explored | derived;
        if explored || derived {
            changed |= theory.run_settle(interner);
        }
        let validated = theory.step_validate(interner);
        changed |= validated;

        let admitted = admit_candidates(theory, interner, fuel, growth_cap);
        changed |= admitted;
        if admitted || validated {
            changed |= theory.run_settle(interner);
        }
        any_changed |= changed;
        if !changed {
            break;
        }
    }
    any_changed
}

/// Run batched equality saturation directly on [`Arena`] roots.
/// Deduplicates identical roots within the call and returns optimized,
/// locally-normalized candidate root slices `[guarded?, base, packed?]`
/// in the same order as `roots`.
#[cfg(test)]
pub(crate) fn optimize_bodies(arena: &mut Arena, roots: &[ArenaTermId]) -> Vec<Box<[ArenaTermId]>> {
    let mut state = None;
    let pairs: Vec<(ArenaTermId, bool)> = roots.iter().map(|&r| (r, false)).collect();
    optimize_bodies_with(arena, &mut state, &pairs)
}

/// Run batched equality saturation reusing an optional persistent `(Theory, SearchInterner)`
/// buffer pair across calls so internal table allocations are amortized across batches.
pub(crate) fn optimize_bodies_with(
    arena: &mut Arena,
    state: &mut Option<(Theory, SearchInterner)>,
    roots: &[(ArenaTermId, bool)],
) -> Vec<Box<[ArenaTermId]>> {
    optimize_bodies_impl(arena, state, roots, true)
}

/// Same as [`optimize_bodies_with`] without stage-1 conditional specialization
/// (used for `black_ports` probes that only check whether a body collapses to
/// black or a direct pass-through port).
pub(crate) fn optimize_bodies_no_spec_with(
    arena: &mut Arena,
    state: &mut Option<(Theory, SearchInterner)>,
    roots: &[(ArenaTermId, bool)],
) -> Vec<Box<[ArenaTermId]>> {
    optimize_bodies_impl(arena, state, roots, false)
}

fn optimize_bodies_impl(
    arena: &mut Arena,
    state: &mut Option<(Theory, SearchInterner)>,
    roots: &[(ArenaTermId, bool)],
    run_spec: bool,
) -> Vec<Box<[ArenaTermId]>> {
    if roots.is_empty() {
        return Vec::new();
    }
    let mut unique: Vec<(ArenaTermId, bool)> = Vec::new();
    let mut seen: HashMap<(ArenaTermId, bool), usize> = HashMap::new();
    for &r in roots {
        if let std::collections::hash_map::Entry::Vacant(e) = seen.entry(r) {
            e.insert(unique.len());
            unique.push(r);
        }
    }

    let results = optimize_batch_arena(arena, state, &unique, run_spec);

    roots.iter().map(|r| results[seen[r]].clone()).collect()
}

fn optimize_batch_arena(
    arena: &mut Arena,
    state: &mut Option<(Theory, SearchInterner)>,
    batch: &[(ArenaTermId, bool)],
    run_spec: bool,
) -> Vec<Box<[ArenaTermId]>> {
    let (theory, interner) = open_theory(state);
    let mut maps = ExportMaps::default();
    let mut batch_roots: Vec<Term> = Vec::with_capacity(batch.len());
    let mut any_affine = false;

    for &(arena_root, finite_nonneg) in batch {
        let (dst_root, has_affine) = export_term_with_affine(
            arena,
            arena_root,
            finite_nonneg,
            theory,
            interner,
            &mut maps,
        );
        batch_roots.push(dst_root);
        any_affine |= has_affine;
    }

    theory.canonicalize(interner);

    // Pre-explore in-e-graph stage-1 conditional specialization: runs while
    // every e-class still has a single canonical enode (avoiding multi-enode
    // fanout and a second Bellman-Ford extraction), then immediately releases
    // all spec scratch tables before `explore` runs on both original and fast
    // path roots.
    let mut raw_specs: Vec<(Term, Term, Term, Term)> = Vec::new();
    if run_spec {
        let canon_roots: Vec<Term> = batch_roots.iter().map(|&r| theory.find(r)).collect();
        let canon_root_set: HashSet<Term> = canon_roots.iter().copied().collect();
        let mut root_metas: HashMap<Term, TermMeta> = HashMap::new();
        let mut stage_of: HashMap<Term, u8> = HashMap::new();
        for (t, m) in theory.term_meta_.iter_all() {
            let ct = theory.uf.term_.find_imm(t);
            if canon_root_set.contains(&ct) {
                root_metas.insert(ct, m);
            }
            stage_of.insert(ct, m.min_stage);
        }
        let mut guarded_roots: HashSet<Term> = HashSet::new();
        for (c, _, _, out) in theory.choose_.iter_all() {
            let out_c = theory.uf.term_.find_imm(out);
            if canon_root_set.contains(&out_c)
                && stage_of
                    .get(&theory.uf.term_.find_imm(c))
                    .copied()
                    .unwrap_or(4)
                    <= 1
            {
                guarded_roots.insert(out_c);
            }
        }
        let mut any_spec_root = false;
        for &canon in &canon_roots {
            let Some(&meta) = root_metas.get(&canon) else {
                continue;
            };
            if meta.ty != donder_esat::engine::TY_COLOR
                || meta.min_stage < 4
                || guarded_roots.contains(&canon)
            {
                continue;
            }
            theory.insert_body_root((canon,));
            any_spec_root = true;
        }
        if any_spec_root {
            theory.run_run_spec(interner);
            for (g, val, orig, fast) in theory.spec_val_.iter_all() {
                let orig_c = theory.uf.term_.find_imm(orig);
                let fast_c = theory.uf.term_.find_imm(fast);
                if canon_root_set.contains(&orig_c) && fast_c != orig_c {
                    raw_specs.push((
                        theory.uf.term_.find_imm(g),
                        theory.uf.term_.find_imm(val),
                        orig_c,
                        fast_c,
                    ));
                }
            }
            theory.release_spec_val();
        }
    }

    let initial_term_count = theory.uf.term_.len() as u32;

    // All imported (and pre-explore specialized) terms already have eager
    // `term-meta` and confluent `simplify` settled inside `canonicalize()`, so
    // advance `ranges` past the seeded tick.
    theory.sync_ranges();

    if any_affine {
        theory.step_validate(interner);
    }

    let initial_terms = theory.term_enode_count();
    let growth_cap = initial_terms.saturating_add(MAX_GROWTH_PER_BODY.saturating_mul(batch.len()));
    let mut fuel = MAX_UNIONS_PER_BODY.saturating_mul(batch.len());

    if admit_candidates(theory, interner, &mut fuel, growth_cap) {
        theory.run_settle(interner);
    }

    let mut rounds_used = 0usize;
    run_term_saturation(
        theory,
        interner,
        &mut fuel,
        growth_cap,
        &mut rounds_used,
        MAX_ROUNDS,
    );

    let (extraction, mut reused_overrides) =
        match run_cull_and_stencil(theory, interner, &batch_roots, initial_term_count) {
            CullStep::Unchanged(Some((ext, overrides))) => {
                theory.run_release_explore(interner);
                (ext, Some(overrides))
            }
            CullStep::Unchanged(None) => {
                theory.run_release_explore(interner);
                (prepare_extraction(theory, initial_term_count), None)
            }
            CullStep::Changed => {
                theory.run_settle(interner);
                run_term_saturation(
                    theory,
                    interner,
                    &mut fuel,
                    growth_cap,
                    &mut rounds_used,
                    MAX_ROUNDS,
                );
                theory.run_release_explore(interner);
                (prepare_extraction(theory, initial_term_count), None)
            }
        };

    // Score pre-explore stage-1 specializations against the single final
    // Bellman-Ford extraction (both original and fast paths have now been
    // saturated by `explore`).
    let mut stage1_guards: HashMap<Term, (Term, Term, Term)> = HashMap::new();
    if !raw_specs.is_empty() {
        let black_c = theory.find(theory.global_black());
        let mut best_cost_for: HashMap<Term, u128> = HashMap::new();
        for (g, val, orig, fast) in raw_specs {
            let orig_c = theory.find(orig);
            let fast_c = theory.find(fast);
            if fast_c == orig_c {
                continue;
            }
            let Some((orig_cost, _)) = extraction.best.get(orig_c.0 as usize).and_then(|s| *s)
            else {
                continue;
            };
            let Some((fast_cost, fast_node)) =
                extraction.best.get(fast_c.0 as usize).and_then(|s| *s)
            else {
                continue;
            };
            let total_collapse =
                fast_c == black_c || matches!(fast_node, TermEnode::Read(_, _, Name::Current, _));
            let major_win = fast_cost.saturating_mul(2) <= orig_cost
                && orig_cost.saturating_sub(fast_cost) >= 12 * 128;
            if !((total_collapse && orig_cost >= 4 * 128) || major_win) {
                continue;
            }
            if best_cost_for
                .get(&orig_c)
                .is_none_or(|&prev| fast_cost < prev)
            {
                best_cost_for.insert(orig_c, fast_cost);
                stage1_guards.insert(orig_c, (theory.find(g), theory.find(val), fast_c));
            }
        }
    }

    let mut env_idx = vec![0usize; theory.uf.env_.len()];
    for (idx, env) in theory.body_env_.iter_all() {
        env_idx[env.0 as usize] = idx as usize;
    }
    let env_rev = maps.env_rev;

    let num_terms = theory.uf.term_.len();
    let mut base_recon_cache = StampedCache::new(num_terms);
    let mut local_recon_cache = StampedCache::new(num_terms);
    let mut dag_scratch = DagScratch::new(&extraction.best);
    let mut out = Vec::with_capacity(batch.len());
    for (root_i, root) in batch_roots.into_iter().enumerate() {
        let canon = theory.find(root);
        let base_overrides = match reused_overrides.as_mut() {
            Some(list) => std::mem::take(&mut list[root_i]),
            None => extraction.refine_root_dag(theory, canon, &mut dag_scratch),
        };
        let mut base_id = {
            let ctx = ReconstructCtx {
                theory,
                interner,
                best: &extraction.best,
                overrides: &base_overrides,
                env_idx: &env_idx,
                env_rev: &env_rev,
            };
            if base_overrides.is_empty() {
                ctx.reconstruct(arena, canon, &mut base_recon_cache)
            } else {
                local_recon_cache.clear();
                ctx.reconstruct(arena, canon, &mut local_recon_cache)
            }
        };
        let guard_prefix = stage1_guards.get(&canon).map(|&(g, val, fast_c)| {
            let fast_overrides = extraction.refine_root_dag(theory, fast_c, &mut dag_scratch);
            let ctx = ReconstructCtx {
                theory,
                interner,
                best: &extraction.best,
                overrides: &fast_overrides,
                env_idx: &env_idx,
                env_rev: &env_rev,
            };
            local_recon_cache.clear();
            let g_id = ctx.reconstruct(arena, g, &mut local_recon_cache);
            let val_id = ctx.reconstruct(arena, val, &mut local_recon_cache);
            let fast_id = ctx.reconstruct(arena, fast_c, &mut local_recon_cache);
            let cond_id = arena.intern(Op::Binary(Binary::Equal, g_id, val_id));
            (cond_id, fast_id)
        });
        if let Some((cond_id, fast_id)) = guard_prefix {
            base_id = arena.intern(Op::Choose(cond_id, fast_id, base_id));
        }

        let mut witnesses: Vec<ArenaTermId> = Vec::with_capacity(3);
        if let Some(guarded_ov) =
            extraction.guarded_overrides(theory, canon, &base_overrides, &mut dag_scratch)
        {
            let ctx = ReconstructCtx {
                theory,
                interner,
                best: &extraction.best,
                overrides: &guarded_ov,
                env_idx: &env_idx,
                env_rev: &env_rev,
            };
            local_recon_cache.clear();
            let mut guarded_id = ctx.reconstruct(arena, canon, &mut local_recon_cache);
            if let Some((cond_id, fast_id)) = guard_prefix {
                guarded_id = arena.intern(Op::Choose(cond_id, fast_id, guarded_id));
            }
            if guarded_id != base_id {
                witnesses.push(guarded_id);
            }
        }
        witnesses.push(base_id);
        if let Some(packed_ov) =
            extraction.packed_overrides(theory, canon, &base_overrides, &mut dag_scratch)
        {
            let ctx = ReconstructCtx {
                theory,
                interner,
                best: &extraction.best,
                overrides: &packed_ov,
                env_idx: &env_idx,
                env_rev: &env_rev,
            };
            local_recon_cache.clear();
            let raw = ctx.reconstruct(arena, canon, &mut local_recon_cache);
            let mut packed_id = normalize(arena, raw, true);
            if let Some((cond_id, fast_id)) = guard_prefix {
                packed_id = arena.intern(Op::Choose(cond_id, fast_id, packed_id));
            }
            if !witnesses.contains(&packed_id) {
                witnesses.push(packed_id);
            }
        }
        out.push(witnesses.into_boxed_slice());
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn export_seeded_to_search(
    arena: &Arena,
    id: ArenaTermId,
    none_term: Term,
    finite_nonneg: bool,
    scope_env: Option<(EnvId, Env)>,
    theory: &mut Theory,
    interner: &mut SearchInterner,
    memo: &mut HashMap<(ArenaTermId, bool), Term>,
    envs: &mut HashMap<(EnvId, bool), Env>,
    env_rev: &mut Vec<EnvId>,
    copied_params: &mut HashSet<(Env, u32)>,
) -> Term {
    if let Some(&mapped) = memo.get(&(id, finite_nonneg)) {
        return mapped;
    }

    let get_env = |theory: &mut Theory,
                   interner: &mut SearchInterner,
                   env_id: EnvId,
                   envs: &mut HashMap<(EnvId, bool), Env>,
                   env_rev: &mut Vec<EnvId>|
     -> Env {
        if let Some((src, dst)) = scope_env
            && src == env_id
        {
            return dst;
        }
        if let Some(&dst_env) = envs.get(&(env_id, finite_nonneg)) {
            return dst_env;
        }
        let idx = env_rev.len() as i64;
        env_rev.push(env_id);
        let dst_env = theory.make();
        theory.insert_body_env((idx, dst_env));
        interner.set_env_finite_nonneg(dst_env.0, finite_nonneg);
        envs.insert((env_id, finite_nonneg), dst_env);
        dst_env
    };

    let copy_param = |interner: &mut SearchInterner,
                      env_id: EnvId,
                      dst_env: Env,
                      slot: u32,
                      copied_params: &mut HashSet<(Env, u32)>| {
        if !copied_params.insert((dst_env, slot)) {
            return;
        }
        let pk = arena.param_key(env_id, slot);
        let ty_id = interner.intern_ty(&pk.ty);
        interner.register_param(
            dst_env.0,
            slot,
            ty_id,
            stage(pk.domain),
            is_varying_domain(pk.domain),
            pk.bounds,
        );
    };

    let out = match arena.op(id) {
        Op::Absent => none_term,
        Op::Const(c) => {
            let v = interner.intern_datum(c);
            let t = theory.make();
            theory.insert_const((v, t));
            t
        }
        Op::Param(env_id, slot) => {
            let dst_env = get_env(theory, interner, *env_id, envs, env_rev);
            copy_param(interner, *env_id, dst_env, *slot, copied_params);
            let t = theory.make();
            theory.insert_param((dst_env, i64::from(*slot), t));
            t
        }
        Op::Integral(env_id, slot) => {
            let dst_env = get_env(theory, interner, *env_id, envs, env_rev);
            copy_param(interner, *env_id, dst_env, *slot, copied_params);
            let t = theory.make();
            theory.insert_integral((dst_env, i64::from(*slot), t));
            t
        }
        Op::Context(k) => {
            let t = theory.make();
            theory.insert_context((Name::from(*k), t));
            t
        }
        Op::Unary(k, a) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_unary((Name::from(*k), ea, t));
            t
        }
        Op::Binary(k, a, b) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_binary((Name::from(*k), ea, eb, t));
            t
        }
        Op::Ternary(k, a, b, c) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ec = export_seeded_to_search(
                arena,
                *c,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_ternary((Name::from(*k), ea, eb, ec, t));
            t
        }
        Op::Quaternary(k, a, b, c, d) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ec = export_seeded_to_search(
                arena,
                *c,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ed = export_seeded_to_search(
                arena,
                *d,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_quaternary((Name::from(*k), ea, eb, ec, ed, t));
            t
        }
        Op::Choose(a, b, c) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ec = export_seeded_to_search(
                arena,
                *c,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_choose((ea, eb, ec, t));
            t
        }
        Op::Switch(x, xs) => {
            let ex = export_seeded_to_search(
                arena,
                *x,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let mut exs = Vec::with_capacity(xs.len());
            for &c in xs.iter() {
                exs.push(export_seeded_to_search(
                    arena,
                    c,
                    none_term,
                    finite_nonneg,
                    scope_env,
                    theory,
                    interner,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                ));
            }
            let t = theory.make();
            for &elem in &exs {
                theory.insert_vec_child((t, elem));
            }
            let v = theory.intern_term_vec(exs);
            theory.insert_switch((ex, v, t));
            t
        }
        Op::Items(xs) => {
            let mut exs = Vec::with_capacity(xs.len());
            for &c in xs.iter() {
                exs.push(export_seeded_to_search(
                    arena,
                    c,
                    none_term,
                    finite_nonneg,
                    scope_env,
                    theory,
                    interner,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                ));
            }
            let t = theory.make();
            for &elem in &exs {
                theory.insert_vec_child((t, elem));
            }
            let v = theory.intern_term_vec(exs);
            theory.insert_items((v, t));
            t
        }
        Op::Pick(x, xs) => {
            let ex = export_seeded_to_search(
                arena,
                *x,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let mut exs = Vec::with_capacity(xs.len());
            for &c in xs.iter() {
                exs.push(export_seeded_to_search(
                    arena,
                    c,
                    none_term,
                    finite_nonneg,
                    scope_env,
                    theory,
                    interner,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                ));
            }
            let t = theory.make();
            for &elem in &exs {
                theory.insert_vec_child((t, elem));
            }
            let v = theory.intern_term_vec(exs);
            theory.insert_pick((ex, v, t));
            t
        }
        Op::Index {
            scope,
            binder,
            start,
            end,
            shared,
            limit,
        } => {
            let lo = export_seeded_to_search(
                arena,
                *start,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let hi = export_seeded_to_search(
                arena,
                *end,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_index((
                i64::from(*scope),
                i64::from(*binder),
                lo,
                hi,
                *shared,
                i64::from(*limit),
                t,
            ));
            t
        }
        Op::Fold {
            reducer,
            index,
            body,
            filter,
            default,
        } => {
            let ej = export_seeded_to_search(
                arena,
                *index,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *body,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ef = export_seeded_to_search(
                arena,
                *filter,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ed = export_seeded_to_search(
                arena,
                *default,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_fold((Name::from(*reducer), ej, eb, ef, ed, t));
            if *reducer == Reducer::Sum {
                seed_fold_invariants(arena, *body, *index, ej, finite_nonneg, memo, theory);
                let non_empty = crate::ir::analysis::includes_center(arena, *index, *filter)
                    || (*filter == arena.common.absent
                        && matches!(
                            *arena.op(*index),
                            Op::Index { start, end, .. }
                                if donder_esat::Band::scalar(1.0, 1.0, false).entirely_le(
                                    donder_esat::Band::cardinality(
                                        arena.bounds(start),
                                        arena.bounds(end),
                                    )
                                )
                        ));
                if non_empty {
                    theory.insert_non_empty_fold((t,));
                }
            }
            t
        }
        Op::Read {
            env,
            port,
            mode,
            index,
        } => {
            let dst_env = get_env(theory, interner, *env, envs, env_rev);
            let ei = export_seeded_to_search(
                arena,
                *index,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_read((dst_env, i64::from(*port), read_mode_to_name(*mode), ei, t));
            t
        }
        Op::Neighbor(env) => {
            let dst_env = get_env(theory, interner, *env, envs, env_rev);
            let t = theory.make();
            theory.insert_neighbor((dst_env, t));
            t
        }
        Op::Scan {
            env,
            port,
            direction,
            decay,
            body,
        } => {
            let dst_env = get_env(theory, interner, *env, envs, env_rev);
            let ed = export_seeded_to_search(
                arena,
                *decay,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let eb = export_seeded_to_search(
                arena,
                *body,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_scan((dst_env, i64::from(*port), Name::from(*direction), ed, eb, t));
            t
        }
        Op::Tap {
            env,
            port,
            mode,
            index,
            weight,
            shift,
            value,
        } => {
            let dst_env = get_env(theory, interner, *env, envs, env_rev);
            let ej = export_seeded_to_search(
                arena,
                *index,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ew = export_seeded_to_search(
                arena,
                *weight,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let es = export_seeded_to_search(
                arena,
                *shift,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let ev = export_seeded_to_search(
                arena,
                *value,
                none_term,
                finite_nonneg,
                scope_env,
                theory,
                interner,
                memo,
                envs,
                env_rev,
                copied_params,
            );
            let t = theory.make();
            theory.insert_tap((
                dst_env,
                i64::from(*port),
                read_mode_to_name(*mode),
                ej,
                ew,
                es,
                ev,
                t,
            ));
            t
        }
    };

    // Eager `oatlog` `(analysis term-meta ...)` populates all hooked constructors
    // automatically during `canonicalize()`. Seed `term-meta` explicitly only for
    // `TermVec` constructors (`Switch`, `Items`, `Pick`) and the two arena-only
    // bound tightenings (`a - floor(a)` and `includes_center` folds).
    let needs_explicit_meta = match arena.op(id) {
        Op::Switch(..) | Op::Items(..) | Op::Pick(..) => true,
        Op::Binary(Binary::Subtract, a, b) => {
            matches!(arena.op(*b), Op::Unary(Unary::Floor, inner) if inner == a)
        }
        Op::Fold {
            reducer: Reducer::Sum,
            index,
            filter,
            ..
        } => crate::ir::analysis::includes_center(arena, *index, *filter),
        _ => false,
    };
    if needs_explicit_meta {
        let ty_id = interner.intern_ty(arena.ty(id));
        let (flags, free_indices) = arena_meta_facts(arena, id, interner);
        theory.insert_term_meta((
            out,
            TermMeta::with_facts(
                ty_id,
                arena.stage(id),
                arena.bounds(id),
                flags,
                free_indices,
            ),
        ));
    }

    memo.insert((id, finite_nonneg), out);
    out
}

fn seed_fold_invariants(
    arena: &Arena,
    body: ArenaTermId,
    index: ArenaTermId,
    dst_index: Term,
    finite_nonneg: bool,
    memo: &HashMap<(ArenaTermId, bool), Term>,
    theory: &mut Theory,
) {
    let mut visited = HashSet::new();
    let mut stack = vec![body];
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        if !arena.free(id).contains(&index) {
            if let Some(&dst) = memo.get(&(id, finite_nonneg)) {
                theory.insert_fold_invariant((dst, dst_index));
            }
            continue;
        }
        match arena.op(id) {
            Op::Unary(_, a) | Op::Read { index: a, .. } => stack.push(*a),
            Op::Binary(_, a, b)
            | Op::Scan {
                decay: a, body: b, ..
            } => {
                stack.push(*a);
                stack.push(*b);
            }
            Op::Ternary(_, a, b, c) | Op::Choose(a, b, c) => {
                stack.push(*a);
                stack.push(*b);
                stack.push(*c);
            }
            Op::Quaternary(_, a, b, c, d) => {
                stack.push(*a);
                stack.push(*b);
                stack.push(*c);
                stack.push(*d);
            }
            _ => {}
        }
    }
}

fn arena_has_ordered(arena: &Arena, root: ArenaTermId) -> bool {
    let mut visited = HashSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        match arena.op(id) {
            Op::Fold { .. } | Op::Scan { .. } | Op::Tap { .. } => return true,
            Op::Unary(_, a) | Op::Read { index: a, .. } => stack.push(*a),
            Op::Binary(_, a, b)
            | Op::Index {
                start: a, end: b, ..
            } => {
                stack.push(*a);
                stack.push(*b);
            }
            Op::Ternary(_, a, b, c) | Op::Choose(a, b, c) => {
                stack.push(*a);
                stack.push(*b);
                stack.push(*c);
            }
            Op::Quaternary(_, a, b, c, d) => {
                stack.push(*a);
                stack.push(*b);
                stack.push(*c);
                stack.push(*d);
            }
            Op::Switch(i, xs) | Op::Pick(i, xs) => {
                stack.push(*i);
                stack.extend_from_slice(xs);
            }
            Op::Items(xs) => stack.extend_from_slice(xs),
            Op::Absent
            | Op::Const(_)
            | Op::Param(..)
            | Op::Integral(..)
            | Op::Context(_)
            | Op::Neighbor(_) => {}
        }
    }
    false
}

fn arena_meta_facts(arena: &Arena, id: ArenaTermId, interner: &mut SearchInterner) -> (u8, u64) {
    let mut flags = 0u8;
    if arena_has_ordered(arena, id) {
        flags |= META_HAS_ORDERED;
    }
    if is_varying_domain(arena.domain(id)) {
        flags |= META_HAS_VARYING;
    }
    let mut free_indices = 0u64;
    for &idx_id in arena.free(id) {
        if let Op::Index { scope, binder, .. } = *arena.op(idx_id) {
            let bit = interner.index_bit(i64::from(scope), i64::from(binder));
            if bit < 64 {
                free_indices |= 1u64 << bit;
            } else {
                flags |= META_FREE_OVERFLOW;
                free_indices = 0;
                break;
            }
        }
    }
    (flags, free_indices)
}

fn read_mode_to_name(m: ReadMode) -> Name {
    match m {
        ReadMode::Current => Name::Current,
        ReadMode::Local => Name::Local,
        ReadMode::Shifted(e) => e.into(),
    }
}

fn name_to_read_mode(n: Name) -> ReadMode {
    match n {
        Name::Current => ReadMode::Current,
        Name::Local => ReadMode::Local,
        Name::Skip => ReadMode::Shifted(Edges::Skip),
        Name::Extend => ReadMode::Shifted(Edges::Extend),
        Name::Mirror => ReadMode::Shifted(Edges::Mirror),
        _ => unreachable!("invalid read mode {n:?}"),
    }
}

fn admit_candidates(
    theory: &mut Theory,
    interner: &mut SearchInterner,
    fuel: &mut usize,
    growth_cap: usize,
) -> bool {
    if *fuel == 0 {
        return false;
    }
    let current_terms = theory.term_enode_count();
    let mut pending: Vec<(i64, Term, Term)> = Vec::new();
    for (a, b, pref) in theory.candidate_.iter_all() {
        let ra = theory.uf.term_.find(a);
        let rb = theory.uf.term_.find(b);
        if ra != rb {
            pending.push((pref, ra, rb));
        }
    }
    if pending.is_empty() {
        return false;
    }
    pending.sort_unstable();

    let mut any = false;
    for (pref, a, b) in pending {
        if *fuel == 0 {
            break;
        }
        if pref >= -1 && current_terms >= growth_cap {
            break;
        }
        let ra = theory.find(a);
        let rb = theory.find(b);
        if ra == rb {
            continue;
        }
        theory.union(ra, rb);
        *fuel -= 1;
        any = true;
    }
    let changed = if any {
        theory.canonicalize(interner)
    } else {
        false
    };
    if any {
        let uf = &theory.uf.term_;
        theory
            .candidate_
            .retain_rows(|(a, b, _)| uf.find_imm(a) != uf.find_imm(b));
    }
    changed
}

struct StampedCache {
    vals: Vec<ArenaTermId>,
    stamps: Vec<u32>,
    stamp: u32,
}

impl StampedCache {
    fn new(len: usize) -> Self {
        Self {
            vals: vec![ArenaTermId(0); len],
            stamps: vec![0; len],
            stamp: 1,
        }
    }

    #[inline]
    fn clear(&mut self) {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.stamps.fill(0);
            self.stamp = 1;
        }
    }

    #[inline]
    fn get(&self, idx: usize) -> Option<ArenaTermId> {
        (self.stamps[idx] == self.stamp).then(|| self.vals[idx])
    }

    #[inline]
    fn insert(&mut self, idx: usize, val: ArenaTermId) {
        self.stamps[idx] = self.stamp;
        self.vals[idx] = val;
    }
}

struct ReconstructCtx<'a> {
    theory: &'a Theory,
    interner: &'a SearchInterner,
    best: &'a [Option<(u128, TermEnode)>],
    overrides: &'a HashMap<Term, TermEnode>,
    env_idx: &'a [usize],
    env_rev: &'a [EnvId],
}

impl ReconstructCtx<'_> {
    fn resolve_env(&self, e: Env) -> EnvId {
        self.env_rev[self.env_idx[e.0 as usize]]
    }

    fn reconstruct(&self, arena: &mut Arena, t: Term, cache: &mut StampedCache) -> ArenaTermId {
        if let Some(existing) = cache.get(t.0 as usize) {
            return existing;
        }
        let Some(node) = self
            .overrides
            .get(&t)
            .copied()
            .or_else(|| self.best[t.0 as usize].map(|(_, n)| n))
        else {
            unreachable!("body root must be extractable");
        };
        let op = match node {
            TermEnode::Absent() => Op::Absent,
            TermEnode::Const(d) => Op::Const(self.interner.datum_value(d)),
            TermEnode::Param(e, slot) => Op::Param(self.resolve_env(e), slot as u32),
            TermEnode::Integral(e, slot) => Op::Integral(self.resolve_env(e), slot as u32),
            TermEnode::Context(k) => Op::Context(Context::from(k)),
            TermEnode::Unary(k, a) => {
                let a = self.reconstruct(arena, a, cache);
                Op::Unary(Unary::from(k), a)
            }
            TermEnode::Binary(k, a, b) => {
                let a = self.reconstruct(arena, a, cache);
                let b = self.reconstruct(arena, b, cache);
                Op::Binary(Binary::from(k), a, b)
            }
            TermEnode::Ternary(k, a, b, c) => {
                let a = self.reconstruct(arena, a, cache);
                let b = self.reconstruct(arena, b, cache);
                let c = self.reconstruct(arena, c, cache);
                Op::Ternary(Ternary::from(k), a, b, c)
            }
            TermEnode::Quaternary(k, a, b, c, d) => {
                let a = self.reconstruct(arena, a, cache);
                let b = self.reconstruct(arena, b, cache);
                let c = self.reconstruct(arena, c, cache);
                let d = self.reconstruct(arena, d, cache);
                Op::Quaternary(Quaternary::from(k), a, b, c, d)
            }
            TermEnode::Choose(a, b, c) => {
                let a = self.reconstruct(arena, a, cache);
                let b = self.reconstruct(arena, b, cache);
                let c = self.reconstruct(arena, c, cache);
                Op::Choose(a, b, c)
            }
            TermEnode::Switch(x, xs) => {
                let rx = self.reconstruct(arena, x, cache);
                let rxs: Box<[ArenaTermId]> = self
                    .theory
                    .get_term_vec(xs)
                    .iter()
                    .map(|&c| self.reconstruct(arena, c, cache))
                    .collect();
                Op::Switch(rx, rxs)
            }
            TermEnode::Items(xs) => {
                let rxs: Box<[ArenaTermId]> = self
                    .theory
                    .get_term_vec(xs)
                    .iter()
                    .map(|&c| self.reconstruct(arena, c, cache))
                    .collect();
                Op::Items(rxs)
            }
            TermEnode::Pick(x, xs) => {
                let rx = self.reconstruct(arena, x, cache);
                let rxs: Box<[ArenaTermId]> = self
                    .theory
                    .get_term_vec(xs)
                    .iter()
                    .map(|&c| self.reconstruct(arena, c, cache))
                    .collect();
                Op::Pick(rx, rxs)
            }
            TermEnode::Index(scope, binder, lo, hi, shared, limit) => {
                let start = self.reconstruct(arena, lo, cache);
                let end = self.reconstruct(arena, hi, cache);
                Op::Index {
                    scope: scope as u32,
                    binder: binder as u32,
                    start,
                    end,
                    shared,
                    limit: limit as u32,
                }
            }
            TermEnode::Fold(reducer, idx, body, filter, default)
            | TermEnode::GuardedFold(reducer, idx, body, filter, default, _) => {
                let index = self.reconstruct(arena, idx, cache);
                let body = self.reconstruct(arena, body, cache);
                let filter = self.reconstruct(arena, filter, cache);
                let default = self.reconstruct(arena, default, cache);
                Op::Fold {
                    reducer: Reducer::from(reducer),
                    index,
                    body,
                    filter,
                    default,
                }
            }
            TermEnode::PackedFold(reducer, idx, body, test, rest, negated) => {
                let old_index = self.reconstruct(arena, idx, cache);
                let body_id = self.reconstruct(arena, body, cache);
                let test_id = self.reconstruct(arena, test, cache);
                let rest_id = self.reconstruct(arena, rest, cache);
                let Op::Index {
                    scope,
                    binder,
                    start,
                    end,
                    ..
                } = *arena.op(old_index)
                else {
                    unreachable!("PackedFold index must be Index");
                };
                let lo = arena
                    .as_const(start)
                    .and_then(|c| scalar::as_int(&c.value))
                    .unwrap_or_else(|| unreachable!("PackedFold start must be int const"));
                let hi = arena
                    .as_const(end)
                    .and_then(|c| scalar::as_int(&c.value))
                    .unwrap_or_else(|| unreachable!("PackedFold end must be int const"));
                let n = (i64::from(hi) - i64::from(lo)) as u32;
                let cm = arena.common;
                let bit = if negated {
                    arena.intern(Op::Choose(test_id, cm.zero, cm.one))
                } else {
                    arena.intern(Op::Choose(test_id, cm.one, cm.zero))
                };
                let n_const = arena.const_val(Value::Int(n as i32));
                let prefix = arena.intern(Op::Fold {
                    reducer: Reducer::RunningSum,
                    index: old_index,
                    body: bit,
                    filter: cm.absent,
                    default: cm.absent,
                });
                let entry = arena.intern(Op::Binary(Binary::Entry, prefix, n_const));
                let count = arena.intern(Op::Unary(Unary::FloatToInt, entry));
                let accepted = arena.intern(Op::Index {
                    scope,
                    binder,
                    start: cm.iz,
                    end: count,
                    shared: false,
                    limit: n,
                });
                let acc_f = arena.intern(Op::Unary(Unary::IntToFloat, accepted));
                let position =
                    arena.intern(Op::Ternary(Ternary::Partition, prefix, n_const, acc_f));
                let pos_minus_1 = arena.intern(Op::Binary(Binary::Subtract, position, cm.io));
                let original = arena.intern(Op::Binary(Binary::Add, start, pos_minus_1));
                let mut sub = HashMap::new();
                sub.insert(old_index, original);
                let a = substitute(arena, body_id, &sub);
                let b = substitute(arena, rest_id, &sub);
                Op::Fold {
                    reducer: Reducer::from(reducer),
                    index: accepted,
                    body: a,
                    filter: b,
                    default: cm.absent,
                }
            }
            TermEnode::Read(env, port, mode, index) => {
                let index = self.reconstruct(arena, index, cache);
                Op::Read {
                    env: self.resolve_env(env),
                    port: port as u32,
                    mode: name_to_read_mode(mode),
                    index,
                }
            }
            TermEnode::Neighbor(env) => Op::Neighbor(self.resolve_env(env)),
            TermEnode::Scan(env, port, dir, decay, body) => {
                let decay = self.reconstruct(arena, decay, cache);
                let body = self.reconstruct(arena, body, cache);
                Op::Scan {
                    env: self.resolve_env(env),
                    port: port as u32,
                    direction: Direction::from(dir),
                    decay,
                    body,
                }
            }
            TermEnode::Tap(env, port, mode, index, weight, shift, value) => {
                let index = self.reconstruct(arena, index, cache);
                let weight = self.reconstruct(arena, weight, cache);
                let shift = self.reconstruct(arena, shift, cache);
                let value = self.reconstruct(arena, value, cache);
                Op::Tap {
                    env: self.resolve_env(env),
                    port: port as u32,
                    mode: name_to_read_mode(mode),
                    index,
                    weight,
                    shift,
                    value,
                }
            }
        };
        let out = arena.intern(op);
        cache.insert(t.0 as usize, out);
        out
    }
}
