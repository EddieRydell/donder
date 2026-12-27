//! Batched, subsumption-driven native equality saturation on `Term`.
//!
//! Pending searched bodies are imported into [`crate::ir::Arena`], analyzed for
//! finite affine regions, and solved in batches inside AOT-compiled `oatlog`
//! theories (`search_engine`). Precomputed `ir::Arena` lattice facts (`ty`,
//! `stage`, `bounds`) seed each batch on import, and post-extraction
//! normalization runs directly on `ir::Arena`.
use super::{
    Name,
    affine::collect_affine_candidates,
    code,
    dag_extract::{DagScratch, OpaqueNode, env_of, prepare_extraction, term_of},
};
use crate::ir::{Arena, EnvId, Op, ReadMode, TermId as ArenaTermId, normalize::normalize};
use donder_esat::{
    engine::{self as esat_engine, Eclass, Enode, Env, InternerScope, Term, Theory},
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
pub(crate) fn optimize_bodies(arena: &mut Arena, roots: &[ArenaTermId]) -> Vec<ArenaTermId> {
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
        results.extend(optimize_batch_arena(arena, chunk));
    }

    roots.iter().map(|r| results[seen[r]]).collect()
}

fn optimize_batch_arena(arena: &mut Arena, batch: &[ArenaTermId]) -> Vec<ArenaTermId> {
    let _interner = InternerScope::enter();
    let mut theory = Theory::new();

    // Collect finite linear affine candidates purely on `Arena` before opening the batch.
    let mut affine_candidates: Vec<(ArenaTermId, ArenaTermId, i64)> = Vec::new();
    for &arena_root in batch {
        collect_affine_candidates(arena, arena_root, &mut affine_candidates);
    }

    let none_term = theory.make();
    theory.insert_absent((none_term,));
    seed_builtin_constants(&mut theory, none_term);

    let mut env_to_dst: HashMap<EnvId, Env> = HashMap::new();
    let mut env_rev: Vec<EnvId> = Vec::new();
    let mut copied_params: HashSet<(EnvId, u32)> = HashSet::new();
    let mut arena_to_dst: HashMap<ArenaTermId, Term> = HashMap::new();
    let mut opaque_nodes: Vec<OpaqueNode> = Vec::new();
    let mut batch_roots: Vec<Term> = Vec::with_capacity(batch.len());

    for &arena_root in batch {
        let dst_root = export_seeded_to_search(
            arena,
            arena_root,
            none_term,
            &mut theory,
            &mut arena_to_dst,
            &mut env_to_dst,
            &mut env_rev,
            &mut copied_params,
            &mut opaque_nodes,
        );
        batch_roots.push(dst_root);
    }

    for &(orig, dist, pref) in &affine_candidates {
        let dst_orig = export_seeded_to_search(
            arena,
            orig,
            none_term,
            &mut theory,
            &mut arena_to_dst,
            &mut env_to_dst,
            &mut env_rev,
            &mut copied_params,
            &mut opaque_nodes,
        );
        let dst_dist = export_seeded_to_search(
            arena,
            dist,
            none_term,
            &mut theory,
            &mut arena_to_dst,
            &mut env_to_dst,
            &mut env_rev,
            &mut copied_params,
            &mut opaque_nodes,
        );
        theory.insert_check_affine((dst_orig, dst_dist, pref));
    }

    theory.canonicalize();
    let initial_term_count = theory.uf.term_.len() as u32;

    // All imported terms and the 10 built-in constants already have exact `ty`,
    // `min-stage`, `bounds`, `under`, type predicates, and `FloatLiteral` seeded.
    if !affine_candidates.is_empty() {
        theory.step_validate();
    }

    let initial_terms = count_term_enodes(&theory);
    let growth_cap = initial_terms.saturating_add(MAX_GROWTH_PER_BODY.saturating_mul(batch.len()));
    let mut fuel = MAX_UNIONS_PER_BODY.saturating_mul(batch.len());

    if admit_candidates(&mut theory, &mut fuel, growth_cap) {
        settle_analyses(&mut theory);
    }

    for _ in 0..MAX_ROUNDS {
        theory.step_analyze();
        theory.step_shapes();
        let explored = theory.step_explore();
        let mut derived = false;
        while theory.step_derive() {
            derived = true;
        }
        let mut changed = explored | derived;
        if explored || derived {
            changed |= settle_analyses(&mut theory);
        }
        let validated = theory.step_validate();
        changed |= validated;

        let admitted = admit_candidates(&mut theory, &mut fuel, growth_cap);
        changed |= admitted;
        if admitted || validated {
            changed |= settle_analyses(&mut theory);
        }
        if !changed || fuel == 0 {
            break;
        }
    }

    // Canonicalize opaque child references before extraction.
    for node in &mut opaque_nodes {
        match node {
            OpaqueNode::Switch(x, xs) | OpaqueNode::Pick(x, xs) => {
                *x = theory.find(*x);
                for c in xs.iter_mut() {
                    *c = theory.find(*c);
                }
            }
            OpaqueNode::Items(xs) => {
                for c in xs.iter_mut() {
                    *c = theory.find(*c);
                }
            }
        }
    }

    let extraction = prepare_extraction(&theory, &opaque_nodes, initial_term_count);

    let mut env_idx = vec![0usize; theory.uf.env_.len()];
    for (idx, env) in theory.body_env_.iter_all() {
        env_idx[env.0 as usize] = idx as usize;
    }

    let mut base_recon_cache: Vec<Option<ArenaTermId>> = vec![None; theory.uf.term_.len()];
    let mut dag_scratch = DagScratch::new(&extraction.best);
    let mut out = Vec::with_capacity(batch.len());
    for root in batch_roots {
        let canon = theory.find(root);
        let overrides = extraction.refine_root_dag(canon, &opaque_nodes, &mut dag_scratch);
        let ctx = ReconstructCtx {
            best: &extraction.best,
            overrides: &overrides,
            opaque_nodes: &opaque_nodes,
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
    use esat_engine::{
        DATUM_BLACK, DATUM_IO, DATUM_IZ, DATUM_MISSING, DATUM_NEG_ONE, DATUM_NO, DATUM_ONE,
        DATUM_YES, DATUM_ZERO, TY_BOOL, TY_COLOR, TY_FLOAT, TY_INT, TY_VOID,
    };

    theory.insert_ty((none_term, TY_VOID));
    theory.insert_min_stage((none_term, 0));
    theory.insert_bounds((none_term, Band::ANY));
    theory.insert_under((none_term, none_term, Band::ANY));

    let builtins = [
        (DATUM_IZ, TY_INT, Band::datum(&Lit::Int(0)), None),
        (DATUM_IO, TY_INT, Band::datum(&Lit::Int(1)), None),
        (
            DATUM_ZERO,
            TY_FLOAT,
            Band::datum(&Lit::Float(0.0)),
            Some(0.0),
        ),
        (
            DATUM_ONE,
            TY_FLOAT,
            Band::datum(&Lit::Float(1.0)),
            Some(1.0),
        ),
        (
            DATUM_BLACK,
            TY_COLOR,
            Band::datum(&Lit::Color(donder_language::values::Color::BLACK)),
            None,
        ),
        (DATUM_MISSING, TY_FLOAT, Band::ANY, None),
        (DATUM_YES, TY_BOOL, Band::ANY, None),
        (DATUM_NO, TY_BOOL, Band::ANY, None),
        (
            DATUM_NEG_ONE,
            TY_FLOAT,
            Band::datum(&Lit::Float(-1.0)),
            Some(-1.0),
        ),
    ];

    for (datum, ty_id, bounds, flit) in builtins {
        let t = theory.make();
        theory.insert_const((datum, t));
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
    memo: &mut HashMap<ArenaTermId, Term>,
    envs: &mut HashMap<EnvId, Env>,
    env_rev: &mut Vec<EnvId>,
    copied_params: &mut HashSet<(EnvId, u32)>,
    opaque_nodes: &mut Vec<OpaqueNode>,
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
                      env_id: EnvId,
                      dst_env: Env,
                      slot: u32,
                      copied_params: &mut HashSet<(EnvId, u32)>| {
        if !copied_params.insert((env_id, slot)) {
            return;
        }
        let pk = arena.param_key(env_id, slot);
        let slot_i = i64::from(slot);
        theory.insert_param_type((dst_env, slot_i, esat_engine::intern_ty(&pk.ty)));
        theory.insert_param_domain((dst_env, slot_i, i64::from(pk.domain.bits())));
        theory.insert_param_bounds((dst_env, slot_i, pk.bounds));
    };

    let out = match arena.op(id) {
        Op::Absent => {
            let t = theory.make();
            theory.insert_absent((t,));
            t
        }
        Op::Const(c) => {
            let v = esat_engine::intern_datum(c);
            let t = theory.make();
            theory.insert_const((v, t));
            t
        }
        Op::Param(env_id, slot) => {
            let dst_env = get_env(theory, *env_id, envs, env_rev);
            copy_param(theory, *env_id, dst_env, *slot, copied_params);
            let t = theory.make();
            theory.insert_param((dst_env, i64::from(*slot), t));
            t
        }
        Op::Integral(env_id, slot) => {
            let dst_env = get_env(theory, *env_id, envs, env_rev);
            copy_param(theory, *env_id, dst_env, *slot, copied_params);
            let t = theory.make();
            theory.insert_integral((dst_env, i64::from(*slot), t));
            t
        }
        Op::Context(k) => {
            let t = theory.make();
            theory.insert_context((code(*k), t));
            t
        }
        Op::Unary(k, a) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let t = theory.make();
            theory.insert_unary((code(*k), ea, t));
            t
        }
        Op::Binary(k, a, b) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let t = theory.make();
            theory.insert_binary((code(*k), ea, eb, t));
            t
        }
        Op::Ternary(k, a, b, c) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let ec = export_seeded_to_search(
                arena,
                *c,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let t = theory.make();
            theory.insert_ternary((code(*k), ea, eb, ec, t));
            t
        }
        Op::Quaternary(k, a, b, c, d) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let ec = export_seeded_to_search(
                arena,
                *c,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let ed = export_seeded_to_search(
                arena,
                *d,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let t = theory.make();
            theory.insert_quaternary((code(*k), ea, eb, ec, ed, t));
            t
        }
        Op::Choose(a, b, c) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let eb = export_seeded_to_search(
                arena,
                *b,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let ec = export_seeded_to_search(
                arena,
                *c,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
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
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let mut exs = Vec::with_capacity(xs.len());
            for &c in xs.iter() {
                exs.push(export_seeded_to_search(
                    arena,
                    c,
                    none_term,
                    theory,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                    opaque_nodes,
                ));
            }
            let idx = opaque_nodes.len() as i64;
            opaque_nodes.push(OpaqueNode::Switch(ex, exs));
            let t = theory.make();
            theory.insert_opaque((idx, t));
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
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                    opaque_nodes,
                ));
            }
            let idx = opaque_nodes.len() as i64;
            opaque_nodes.push(OpaqueNode::Items(exs));
            let t = theory.make();
            theory.insert_opaque((idx, t));
            t
        }
        Op::Pick(x, xs) => {
            let ex = export_seeded_to_search(
                arena,
                *x,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let mut exs = Vec::with_capacity(xs.len());
            for &c in xs.iter() {
                exs.push(export_seeded_to_search(
                    arena,
                    c,
                    none_term,
                    theory,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                    opaque_nodes,
                ));
            }
            let idx = opaque_nodes.len() as i64;
            opaque_nodes.push(OpaqueNode::Pick(ex, exs));
            let t = theory.make();
            theory.insert_opaque((idx, t));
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
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let hi = export_seeded_to_search(
                arena,
                *end,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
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
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let eb = export_seeded_to_search(
                arena,
                *body,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let ef = export_seeded_to_search(
                arena,
                *filter,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let ed = export_seeded_to_search(
                arena,
                *default,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let t = theory.make();
            theory.insert_fold((code(*reducer), ej, eb, ef, ed, t));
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
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let t = theory.make();
            theory.insert_read((
                dst_env,
                i64::from(*port),
                code(read_mode_to_name(*mode)),
                ei,
                t,
            ));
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
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let eb = export_seeded_to_search(
                arena,
                *body,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let t = theory.make();
            theory.insert_scan((dst_env, i64::from(*port), code(*direction), ed, eb, t));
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
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let ew = export_seeded_to_search(
                arena,
                *weight,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let es = export_seeded_to_search(
                arena,
                *shift,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let ev = export_seeded_to_search(
                arena,
                *value,
                none_term,
                theory,
                memo,
                envs,
                env_rev,
                copied_params,
                opaque_nodes,
            );
            let t = theory.make();
            theory.insert_tap((
                dst_env,
                i64::from(*port),
                code(read_mode_to_name(*mode)),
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
    let ty_id = esat_engine::intern_ty(node_ty);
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

fn settle_analyses(theory: &mut Theory) -> bool {
    let mut any = false;
    loop {
        let mut t = false;
        while theory.step_types() {
            t = true;
        }
        let mut r = false;
        while theory.step_ranges() {
            r = true;
        }
        let mut s = false;
        while theory.step_simplify() {
            s = true;
        }
        any |= t | r | s;
        if !s {
            break;
        }
    }
    any
}

fn count_term_enodes(theory: &Theory) -> usize {
    theory.const_.len()
        + theory.param_.len()
        + theory.integral_.len()
        + theory.context_.len()
        + theory.unary_.len()
        + theory.binary_.len()
        + theory.ternary_.len()
        + theory.quaternary_.len()
        + theory.choose_.len()
        + theory.opaque_.len()
        + theory.absent_.len()
        + theory.index_.len()
        + theory.fold_.len()
        + theory.read_.len()
        + theory.neighbor_.len()
        + theory.scan_.len()
        + theory.tap_.len()
}

fn admit_candidates(theory: &mut Theory, fuel: &mut usize, growth_cap: usize) -> bool {
    if *fuel == 0 {
        return false;
    }
    let current_terms = count_term_enodes(theory);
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
    if any { theory.canonicalize() } else { false }
}

struct ReconstructCtx<'a> {
    best: &'a [Option<(u128, Enode)>],
    overrides: &'a HashMap<Term, Enode>,
    opaque_nodes: &'a [OpaqueNode],
    env_idx: &'a [usize],
    env_rev: &'a [EnvId],
}

impl ReconstructCtx<'_> {
    fn resolve_env(&self, e: Eclass) -> EnvId {
        self.env_rev[self.env_idx[env_of(e).0 as usize]]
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
            Enode::Absent() => Op::Absent,
            Enode::Const(d) => Op::Const(esat_engine::datum_value(d)),
            Enode::Param(e, slot) => Op::Param(self.resolve_env(e), slot as u32),
            Enode::Integral(e, slot) => Op::Integral(self.resolve_env(e), slot as u32),
            Enode::Context(k) => Op::Context(Context::from(Name::at(k))),
            Enode::Unary(k, a) => {
                let a = self.reconstruct(arena, term_of(a), cache);
                Op::Unary(Unary::from(Name::at(k)), a)
            }
            Enode::Binary(k, a, b) => {
                let a = self.reconstruct(arena, term_of(a), cache);
                let b = self.reconstruct(arena, term_of(b), cache);
                Op::Binary(Binary::from(Name::at(k)), a, b)
            }
            Enode::Ternary(k, a, b, c) => {
                let a = self.reconstruct(arena, term_of(a), cache);
                let b = self.reconstruct(arena, term_of(b), cache);
                let c = self.reconstruct(arena, term_of(c), cache);
                Op::Ternary(Ternary::from(Name::at(k)), a, b, c)
            }
            Enode::Quaternary(k, a, b, c, d) => {
                let a = self.reconstruct(arena, term_of(a), cache);
                let b = self.reconstruct(arena, term_of(b), cache);
                let c = self.reconstruct(arena, term_of(c), cache);
                let d = self.reconstruct(arena, term_of(d), cache);
                Op::Quaternary(Quaternary::from(Name::at(k)), a, b, c, d)
            }
            Enode::Choose(a, b, c) => {
                let a = self.reconstruct(arena, term_of(a), cache);
                let b = self.reconstruct(arena, term_of(b), cache);
                let c = self.reconstruct(arena, term_of(c), cache);
                Op::Choose(a, b, c)
            }
            Enode::Opaque(idx) => match &self.opaque_nodes[idx as usize] {
                OpaqueNode::Switch(x, xs) => {
                    let rx = self.reconstruct(arena, *x, cache);
                    let rxs: Box<[ArenaTermId]> = xs
                        .iter()
                        .map(|&c| self.reconstruct(arena, c, cache))
                        .collect();
                    Op::Switch(rx, rxs)
                }
                OpaqueNode::Items(xs) => {
                    let rxs: Box<[ArenaTermId]> = xs
                        .iter()
                        .map(|&c| self.reconstruct(arena, c, cache))
                        .collect();
                    Op::Items(rxs)
                }
                OpaqueNode::Pick(x, xs) => {
                    let rx = self.reconstruct(arena, *x, cache);
                    let rxs: Box<[ArenaTermId]> = xs
                        .iter()
                        .map(|&c| self.reconstruct(arena, c, cache))
                        .collect();
                    Op::Pick(rx, rxs)
                }
            },
            Enode::Index(scope, binder, lo, hi, shared, limit) => {
                let start = self.reconstruct(arena, term_of(lo), cache);
                let end = self.reconstruct(arena, term_of(hi), cache);
                Op::Index {
                    scope: scope as u32,
                    binder: binder as u32,
                    start,
                    end,
                    shared,
                    limit: limit as u32,
                }
            }
            Enode::Fold(reducer, idx, body, filter, default) => {
                let index = self.reconstruct(arena, term_of(idx), cache);
                let body = self.reconstruct(arena, term_of(body), cache);
                let filter = self.reconstruct(arena, term_of(filter), cache);
                let default = self.reconstruct(arena, term_of(default), cache);
                Op::Fold {
                    reducer: Reducer::from(Name::at(reducer)),
                    index,
                    body,
                    filter,
                    default,
                }
            }
            Enode::Read(env, port, mode, index) => {
                let index = self.reconstruct(arena, term_of(index), cache);
                Op::Read {
                    env: self.resolve_env(env),
                    port: port as u32,
                    mode: name_to_read_mode(Name::at(mode)),
                    index,
                }
            }
            Enode::Neighbor(env) => Op::Neighbor(self.resolve_env(env)),
            Enode::Scan(env, port, dir, decay, body) => {
                let decay = self.reconstruct(arena, term_of(decay), cache);
                let body = self.reconstruct(arena, term_of(body), cache);
                Op::Scan {
                    env: self.resolve_env(env),
                    port: port as u32,
                    direction: Direction::from(Name::at(dir)),
                    decay,
                    body,
                }
            }
            Enode::Tap(env, port, mode, index, weight, shift, value) => {
                let index = self.reconstruct(arena, term_of(index), cache);
                let weight = self.reconstruct(arena, term_of(weight), cache);
                let shift = self.reconstruct(arena, term_of(shift), cache);
                let value = self.reconstruct(arena, term_of(value), cache);
                Op::Tap {
                    env: self.resolve_env(env),
                    port: port as u32,
                    mode: name_to_read_mode(Name::at(mode)),
                    index,
                    weight,
                    shift,
                    value,
                }
            }
            _ => {
                unreachable!("unexpected non-term enode in extraction")
            }
        };
        let out = arena.intern(op);
        cache[t.0 as usize] = Some(out);
        out
    }
}
