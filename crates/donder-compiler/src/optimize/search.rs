//! Batched, subsumption-driven native equality saturation on `Term`.
//!
//! Pending searched bodies are imported into [`crate::ir::Arena`], analyzed for
//! finite affine regions, and solved in batches inside AOT-compiled `oatlog`
//! theories (`donder-esat`). Precomputed `ir::Arena` lattice facts (`ty`,
//! `stage`, `bounds`) seed each batch on import, and post-extraction
//! normalization runs directly on `ir::Arena`.
use super::{
    Name,
    affine::collect_affine_candidates,
    dag_extract::{DagScratch, prepare_extraction},
};
use crate::ir::{Arena, EnvId, Op, ReadMode, TermId as ArenaTermId, normalize::normalize};
use donder_esat::{
    engine::{self as esat_engine, Env, SearchInterner, Term, TermEnode, Theory},
    runtime::{EclassProvider, OrdF64, Relation},
};
use donder_language::{
    Direction, Edges,
    ir::{Binary, Context, Quaternary, Reducer, Ternary, Unary},
    values::{Type, Value as Lit},
};
use std::collections::{HashMap, HashSet};

const BATCH_SIZE: usize = 32;
const MAX_ROUNDS: usize = 20;
const MAX_UNIONS_PER_BODY: usize = 64;
const MAX_GROWTH_PER_BODY: usize = 512;

/// Run batched equality saturation directly on [`Arena`] roots.
/// Deduplicates identical roots within the call and returns optimized,
/// locally-normalized [`ArenaTermId`]s in the same order as `roots`.
#[cfg(test)]
pub(crate) fn optimize_bodies(arena: &mut Arena, roots: &[ArenaTermId]) -> Vec<ArenaTermId> {
    let mut state = None;
    optimize_bodies_with(arena, &mut state, roots)
}

/// Run batched equality saturation reusing an optional persistent `(Theory, SearchInterner)`
/// buffer pair across calls so internal table allocations are amortized across batches.
pub(crate) fn optimize_bodies_with(
    arena: &mut Arena,
    state: &mut Option<(Theory, SearchInterner)>,
    roots: &[ArenaTermId],
) -> Vec<ArenaTermId> {
    if roots.is_empty() {
        return Vec::new();
    }
    let mut unique: Vec<ArenaTermId> = Vec::new();
    let mut seen: HashMap<ArenaTermId, usize> = HashMap::new();
    for &r in roots {
        if let std::collections::hash_map::Entry::Vacant(e) = seen.entry(r) {
            e.insert(unique.len());
            unique.push(r);
        }
    }

    let mut results: Vec<ArenaTermId> = Vec::with_capacity(unique.len());
    for chunk in unique.chunks(BATCH_SIZE) {
        results.extend(optimize_batch_arena(arena, state, chunk));
    }

    roots.iter().map(|r| results[seen[r]]).collect()
}

fn optimize_batch_arena(
    arena: &mut Arena,
    state: &mut Option<(Theory, SearchInterner)>,
    batch: &[ArenaTermId],
) -> Vec<ArenaTermId> {
    let (theory, interner) = match state {
        Some(pair) => {
            pair.1.reset();
            pair.0.reset(&mut pair.1);
            pair
        }
        None => {
            let mut interner = SearchInterner::new();
            let theory = Theory::new(&mut interner);
            state.insert((theory, interner))
        }
    };

    // Collect finite linear affine candidates purely on `Arena` before opening the batch.
    let mut affine_candidates: Vec<(ArenaTermId, ArenaTermId, i64)> = Vec::new();
    for &arena_root in batch {
        collect_affine_candidates(arena, arena_root, &mut affine_candidates);
    }

    let none_term = theory.global_none();
    seed_builtin_constants(theory, none_term);

    let mut env_to_dst: HashMap<EnvId, Env> = HashMap::new();
    let mut env_rev: Vec<EnvId> = Vec::new();
    let mut copied_params: HashSet<(EnvId, u32)> = HashSet::new();
    let mut arena_to_dst: HashMap<ArenaTermId, Term> = HashMap::new();
    let mut batch_roots: Vec<Term> = Vec::with_capacity(batch.len());

    for &arena_root in batch {
        let dst_root = export_seeded_to_search(
            arena,
            arena_root,
            none_term,
            theory,
            interner,
            &mut arena_to_dst,
            &mut env_to_dst,
            &mut env_rev,
            &mut copied_params,
        );
        batch_roots.push(dst_root);
    }

    for &(orig, dist, pref) in &affine_candidates {
        let dst_orig = export_seeded_to_search(
            arena,
            orig,
            none_term,
            theory,
            interner,
            &mut arena_to_dst,
            &mut env_to_dst,
            &mut env_rev,
            &mut copied_params,
        );
        let dst_dist = export_seeded_to_search(
            arena,
            dist,
            none_term,
            theory,
            interner,
            &mut arena_to_dst,
            &mut env_to_dst,
            &mut env_rev,
            &mut copied_params,
        );
        theory.insert_check_affine((dst_orig, dst_dist, pref));
    }

    theory.canonicalize(interner);
    let initial_term_count = theory.uf.term_.len() as u32;

    // All imported terms and the built-in constants already have exact `ty`,
    // `min-stage`, `bounds`, `under`, type predicates, and `FloatLiteral` seeded,
    // so advance `types`/`ranges`/`simplify` cursors past the seeded tick.
    theory.sync_types();
    theory.sync_ranges();
    theory.sync_simplify();

    if !affine_candidates.is_empty() {
        theory.step_validate(interner);
    }

    let initial_terms = theory.term_enode_count();
    let growth_cap = initial_terms.saturating_add(MAX_GROWTH_PER_BODY.saturating_mul(batch.len()));
    let mut fuel = MAX_UNIONS_PER_BODY.saturating_mul(batch.len());

    if admit_candidates(theory, interner, &mut fuel, growth_cap) {
        theory.run_settle(interner);
    }

    for _ in 0..MAX_ROUNDS {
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

        let admitted = admit_candidates(theory, interner, &mut fuel, growth_cap);
        changed |= admitted;
        if admitted || validated {
            changed |= theory.run_settle(interner);
        }
        if !changed || fuel == 0 {
            break;
        }
    }

    let extraction = prepare_extraction(theory, initial_term_count);

    let mut env_idx = vec![0usize; theory.uf.env_.len()];
    for (idx, env) in theory.body_env_.iter_all() {
        env_idx[env.0 as usize] = idx as usize;
    }

    let mut base_recon_cache: Vec<Option<ArenaTermId>> = vec![None; theory.uf.term_.len()];
    let mut dag_scratch = DagScratch::new(&extraction.best);
    let mut out = Vec::with_capacity(batch.len());
    for root in batch_roots {
        let canon = theory.find(root);
        let overrides = extraction.refine_root_dag(theory, canon, &mut dag_scratch);
        let ctx = ReconstructCtx {
            theory,
            interner,
            best: &extraction.best,
            overrides: &overrides,
            env_idx: &env_idx,
            env_rev: &env_rev,
        };
        let extracted_id = if overrides.is_empty() {
            ctx.reconstruct(arena, canon, &mut base_recon_cache)
        } else {
            let mut local_cache: Vec<Option<ArenaTermId>> = vec![None; theory.uf.term_.len()];
            ctx.reconstruct(arena, canon, &mut local_cache)
        };
        let normalized_id = normalize(arena, extracted_id, true);
        out.push(normalized_id);
    }
    out
}

fn seed_builtin_constants(theory: &mut Theory, none_term: Term) {
    use super::Band;
    use esat_engine::{TY_BOOL, TY_COLOR, TY_FLOAT, TY_INT, TY_VOID};

    theory.insert_ty((none_term, TY_VOID));
    theory.insert_min_stage((none_term, 0));
    theory.insert_bounds((none_term, Band::ANY));
    theory.insert_under((none_term, none_term, Band::ANY));

    let builtins = [
        (theory.global_iz(), TY_INT, Band::datum(&Lit::Int(0)), None),
        (theory.global_io(), TY_INT, Band::datum(&Lit::Int(1)), None),
        (
            theory.global_zero(),
            TY_FLOAT,
            Band::datum(&Lit::Float(0.0)),
            Some(0.0),
        ),
        (
            theory.global_one(),
            TY_FLOAT,
            Band::datum(&Lit::Float(1.0)),
            Some(1.0),
        ),
        (
            theory.global_black(),
            TY_COLOR,
            Band::datum(&Lit::Color(donder_language::values::Color::BLACK)),
            None,
        ),
        (theory.global_missing(), TY_FLOAT, Band::ANY, None),
        (theory.global_yes(), TY_BOOL, Band::ANY, None),
        (theory.global_no(), TY_BOOL, Band::ANY, None),
        (
            theory.global_neg_one(),
            TY_FLOAT,
            Band::datum(&Lit::Float(-1.0)),
            Some(-1.0),
        ),
    ];

    for (t, ty_id, bounds, flit) in builtins {
        theory.insert_ty((t, ty_id));
        theory.insert_min_stage((t, 0));
        theory.insert_bounds((t, bounds));
        theory.insert_under((none_term, t, bounds));
        if ty_id == TY_FLOAT {
            theory.insert_float_term((t,));
            theory.insert_real_term((t,));
            theory.insert_numeric((t,));
            theory.insert_scalar((t,));
        } else if ty_id == TY_COLOR {
            theory.insert_color_term((t,));
            theory.insert_real_term((t,));
            theory.insert_numeric((t,));
            theory.insert_scalar((t,));
        } else if ty_id == TY_INT {
            theory.insert_numeric((t,));
            theory.insert_scalar((t,));
        } else if ty_id == TY_BOOL {
            theory.insert_scalar((t,));
        }
        if let Some(f) = flit {
            theory.insert_float_literal((t, OrdF64(f)));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn export_seeded_to_search(
    arena: &Arena,
    id: ArenaTermId,
    none_term: Term,
    theory: &mut Theory,
    interner: &mut SearchInterner,
    memo: &mut HashMap<ArenaTermId, Term>,
    envs: &mut HashMap<EnvId, Env>,
    env_rev: &mut Vec<EnvId>,
    copied_params: &mut HashSet<(EnvId, u32)>,
) -> Term {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }

    let get_env = |theory: &mut Theory,
                   env_id: EnvId,
                   envs: &mut HashMap<EnvId, Env>,
                   env_rev: &mut Vec<EnvId>|
     -> Env {
        if let Some(&dst_env) = envs.get(&env_id) {
            return dst_env;
        }
        let idx = env_rev.len() as i64;
        env_rev.push(env_id);
        let dst_env = theory.make();
        theory.insert_body_env((idx, dst_env));
        envs.insert(env_id, dst_env);
        dst_env
    };

    let copy_param = |theory: &mut Theory,
                      interner: &mut SearchInterner,
                      env_id: EnvId,
                      dst_env: Env,
                      slot: u32,
                      copied_params: &mut HashSet<(EnvId, u32)>| {
        if !copied_params.insert((env_id, slot)) {
            return;
        }
        let pk = arena.param_key(env_id, slot);
        let slot_i = i64::from(slot);
        theory.insert_param_type((dst_env, slot_i, interner.intern_ty(&pk.ty)));
        theory.insert_param_domain((dst_env, slot_i, i64::from(pk.domain.bits())));
        theory.insert_param_bounds((dst_env, slot_i, pk.bounds));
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
            let dst_env = get_env(theory, *env_id, envs, env_rev);
            copy_param(theory, interner, *env_id, dst_env, *slot, copied_params);
            let t = theory.make();
            theory.insert_param((dst_env, i64::from(*slot), t));
            t
        }
        Op::Integral(env_id, slot) => {
            let dst_env = get_env(theory, *env_id, envs, env_rev);
            copy_param(theory, interner, *env_id, dst_env, *slot, copied_params);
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
                    theory,
                    interner,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                ));
            }
            let v = theory.intern_term_vec(exs);
            let t = theory.make();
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
                    theory,
                    interner,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                ));
            }
            let v = theory.intern_term_vec(exs);
            let t = theory.make();
            theory.insert_items((v, t));
            t
        }
        Op::Pick(x, xs) => {
            let ex = export_seeded_to_search(
                arena,
                *x,
                none_term,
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
                    theory,
                    interner,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                ));
            }
            let v = theory.intern_term_vec(exs);
            let t = theory.make();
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
                seed_fold_invariants(arena, *body, *index, ej, memo, theory);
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
            let dst_env = get_env(theory, *env, envs, env_rev);
            let ei = export_seeded_to_search(
                arena,
                *index,
                none_term,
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
            let dst_env = get_env(theory, *env, envs, env_rev);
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
            let dst_env = get_env(theory, *env, envs, env_rev);
            let ed = export_seeded_to_search(
                arena,
                *decay,
                none_term,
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
            let dst_env = get_env(theory, *env, envs, env_rev);
            let ej = export_seeded_to_search(
                arena,
                *index,
                none_term,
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

    // Seed precomputed lattice facts from `ir::Arena` directly onto the e-class.
    let node_ty = arena.ty(id);
    let ty_id = interner.intern_ty(node_ty);
    let stage_val = i64::from(arena.stage(id));
    let band_val = arena.bounds(id);
    theory.insert_ty((out, ty_id));
    theory.insert_min_stage((out, stage_val));
    theory.insert_bounds((out, band_val));
    theory.insert_under((none_term, out, band_val));
    match node_ty {
        Type::Float => {
            theory.insert_float_term((out,));
            theory.insert_real_term((out,));
            theory.insert_numeric((out,));
            theory.insert_scalar((out,));
        }
        Type::Color => {
            theory.insert_color_term((out,));
            theory.insert_real_term((out,));
            theory.insert_numeric((out,));
            theory.insert_scalar((out,));
        }
        Type::Int => {
            theory.insert_numeric((out,));
            theory.insert_scalar((out,));
        }
        Type::Bool => {
            theory.insert_scalar((out,));
        }
        _ => {}
    }
    if let Op::Const(c) = arena.op(id)
        && let Lit::Float(x) = c.value
        && !x.is_nan()
    {
        theory.insert_float_literal((out, OrdF64(f64::from(x))));
    }

    memo.insert(id, out);
    out
}

fn seed_fold_invariants(
    arena: &Arena,
    body: ArenaTermId,
    index: ArenaTermId,
    dst_index: Term,
    memo: &HashMap<ArenaTermId, Term>,
    theory: &mut Theory,
) {
    let mut visited = HashSet::new();
    let mut stack = vec![body];
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        if !arena.free(id).contains(&index) {
            if let Some(&dst) = memo.get(&id) {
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

    fn reconstruct(
        &self,
        arena: &mut Arena,
        t: Term,
        cache: &mut [Option<ArenaTermId>],
    ) -> ArenaTermId {
        if let Some(existing) = cache[t.0 as usize] {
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
            TermEnode::Fold(reducer, idx, body, filter, default) => {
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
        cache[t.0 as usize] = Some(out);
        out
    }
}
