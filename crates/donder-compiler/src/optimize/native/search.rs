//! Batched, subsumption-driven native equality saturation on `Term`.
//!
//! Pending searched bodies are imported into [`crate::ir::Arena`], analyzed for
//! finite affine regions, and solved in batches inside AOT-compiled `oatlog`
//! theories (`search_engine`). Precomputed `ir::Arena` lattice facts (`ty`,
//! `stage`, `bounds`) seed each batch on import, and post-extraction
//! normalization runs directly on `ir::Arena`.
use super::{Name, code};
use crate::ir::{Arena, EnvId, Op, ReadMode, TermId as ArenaTermId, normalize::normalize};
use donder_language::{
    Direction, Edges,
    ir::{Binary, Context, Quaternary, Reducer, Ternary, Unary},
    values::{Type, Value as Lit},
};
use donder_search_engine::{
    engine::{self as search_engine, Eclass, Enode, Env, InternerScope, Term, Theory},
    runtime::{EclassProvider, OrdF64, Relation},
};
use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};

const BATCH_SIZE: usize = 32;
const MAX_ROUNDS: usize = 20;
const MAX_UNIONS_PER_BODY: usize = 64;
const MAX_GROWTH_PER_BODY: usize = 512;

enum OpaqueNode {
    Switch(Term, Vec<Term>),
    Items(Vec<Term>),
    Pick(Term, Vec<Term>),
}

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

    // All imported terms and the 9 built-in constants already have exact `ty`,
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
    use search_engine::{
        DATUM_BLACK, DATUM_IO, DATUM_IZ, DATUM_MISSING, DATUM_NO, DATUM_ONE, DATUM_YES, DATUM_ZERO,
        TY_BOOL, TY_COLOR, TY_FLOAT, TY_INT, TY_VOID,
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
        theory.insert_param_type((dst_env, slot_i, search_engine::intern_ty(&pk.ty)));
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
            let v = search_engine::intern_datum(c);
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
                                if donder_search_engine::Band::scalar(1.0, 1.0, false).entirely_le(
                                    donder_search_engine::Band::cardinality(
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
    let ty_id = search_engine::intern_ty(node_ty);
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

fn term_of(e: Eclass) -> Term {
    match e {
        Eclass::Term(t) => t,
        Eclass::Env(_) => unreachable!("expected Term eclass"),
    }
}

fn env_of(e: Eclass) -> Env {
    match e {
        Eclass::Env(v) => v,
        Eclass::Term(_) => unreachable!("expected Env eclass"),
    }
}

fn enode_head_cost(node: Enode, stage: i64) -> u128 {
    let w = donder_search_engine::stage_weight(stage.clamp(0, 4) as u8);
    match node {
        Enode::Absent() | Enode::Index(..) => 0,
        Enode::Unary(op, _) | Enode::Binary(op, _, _) | Enode::Ternary(op, _, _, _) => {
            w * donder_search_engine::op_weight(Name::at(op))
        }
        _ => w,
    }
}

fn for_each_enode_child(node: Enode, opaque_nodes: &[OpaqueNode], mut f: impl FnMut(Term)) {
    match node {
        Enode::Absent()
        | Enode::Const(_)
        | Enode::Param(_, _)
        | Enode::Integral(_, _)
        | Enode::Context(_)
        | Enode::Neighbor(_) => {}
        Enode::Unary(_, a) | Enode::Read(_, _, _, a) => f(term_of(a)),
        Enode::Binary(_, a, b) | Enode::Index(_, _, a, b, _, _) | Enode::Scan(_, _, _, a, b) => {
            f(term_of(a));
            f(term_of(b));
        }
        Enode::Ternary(_, a, b, c) | Enode::Choose(a, b, c) => {
            f(term_of(a));
            f(term_of(b));
            f(term_of(c));
        }
        Enode::Quaternary(_, a, b, c, d) | Enode::Fold(_, a, b, c, d) => {
            f(term_of(a));
            f(term_of(b));
            f(term_of(c));
            f(term_of(d));
        }
        // Tap skips its index child in cost accounting.
        Enode::Tap(_, _, _, _idx, w, sh, val) => {
            f(term_of(w));
            f(term_of(sh));
            f(term_of(val));
        }
        Enode::Opaque(idx) => match &opaque_nodes[idx as usize] {
            OpaqueNode::Switch(x, xs) | OpaqueNode::Pick(x, xs) => {
                f(*x);
                for &child in xs {
                    f(child);
                }
            }
            OpaqueNode::Items(xs) => {
                for &child in xs {
                    f(child);
                }
            }
        },
        _ => {}
    }
}

fn enode_is_synthetic(node: Enode, initial_term_count: u32) -> bool {
    let syn = |e: Eclass| term_of(e).0 >= initial_term_count;
    match node {
        Enode::Unary(_, a) | Enode::Read(_, _, _, a) => syn(a),
        Enode::Binary(_, a, b) | Enode::Index(_, _, a, b, _, _) | Enode::Scan(_, _, _, a, b) => {
            syn(a) || syn(b)
        }
        Enode::Ternary(_, a, b, c) | Enode::Choose(a, b, c) => syn(a) || syn(b) || syn(c),
        Enode::Quaternary(_, a, b, c, d)
        | Enode::Fold(_, a, b, c, d)
        | Enode::Tap(_, _, _, a, b, c, d) => syn(a) || syn(b) || syn(c) || syn(d),
        _ => false,
    }
}

struct DagScratch {
    visited: Vec<bool>,
    use_count: Vec<u32>,
    credited: Vec<bool>,
    chosen: Vec<Option<Enode>>,
    touched: Vec<Term>,
    stack: Vec<Term>,
}

impl DagScratch {
    fn new(best: &[Option<(u128, Enode)>]) -> Self {
        let len = best.len();
        Self {
            visited: vec![false; len],
            use_count: vec![0; len],
            credited: vec![false; len],
            chosen: best.iter().map(|slot| slot.map(|(_, node)| node)).collect(),
            touched: Vec::new(),
            stack: Vec::new(),
        }
    }

    fn reset(&mut self) {
        for &t in &self.touched {
            let idx = t.0 as usize;
            self.visited[idx] = false;
            self.use_count[idx] = 0;
            self.credited[idx] = false;
        }
        self.touched.clear();
        self.stack.clear();
    }
}

struct ExtractionState {
    best: Vec<Option<(u128, Enode)>>,
    min_stage: Vec<i64>,
    is_float: Vec<bool>,
    candidates: Vec<Vec<Enode>>,
    has_multi_choice: bool,
    initial_term_count: u32,
}

impl ExtractionState {
    #[inline(always)]
    fn is_leaf_enode(node: Enode) -> bool {
        matches!(
            node,
            Enode::Absent()
                | Enode::Const(_)
                | Enode::Param(_, _)
                | Enode::Integral(_, _)
                | Enode::Context(_)
                | Enode::Neighbor(_)
        )
    }

    #[inline(always)]
    fn is_zero_const(chosen: &[Option<Enode>], t: Term) -> bool {
        matches!(chosen[t.0 as usize], Some(Enode::Const(d)) if d == search_engine::DATUM_ZERO)
    }

    #[inline(always)]
    fn is_one_const(chosen: &[Option<Enode>], t: Term) -> bool {
        matches!(chosen[t.0 as usize], Some(Enode::Const(d)) if d == search_engine::DATUM_ONE)
    }

    #[inline(always)]
    fn is_square_distance(chosen: &[Option<Enode>], min_stage: &[i64], t: Term) -> bool {
        let Some(Enode::Binary(op, l, r)) = chosen[t.0 as usize] else {
            return false;
        };
        if Name::at(op) != Name::Add {
            return false;
        }
        let is_sq_diff = |side: Term| -> bool {
            let Some(Enode::Binary(mop, a, b)) = chosen[side.0 as usize] else {
                return false;
            };
            if Name::at(mop) != Name::Multiply || a != b {
                return false;
            }
            let Some(Enode::Binary(sop, p, c)) = chosen[term_of(a).0 as usize] else {
                return false;
            };
            Name::at(sop) == Name::Subtract
                && min_stage[term_of(p).0 as usize] == 4
                && min_stage[term_of(c).0 as usize] < 4
        };
        is_sq_diff(term_of(l)) && is_sq_diff(term_of(r))
    }

    #[inline(always)]
    fn is_disk_predicate(&self, chosen: &[Option<Enode>], f: Term) -> bool {
        let Some(Enode::Binary(op, a, b)) = chosen[f.0 as usize] else {
            return false;
        };
        let (d, r) = match Name::at(op) {
            Name::Less | Name::LessEqual => (term_of(a), term_of(b)),
            Name::Greater | Name::GreaterEqual => (term_of(b), term_of(a)),
            _ => return false,
        };
        self.min_stage[r.0 as usize] < 4 && Self::is_square_distance(chosen, &self.min_stage, d)
    }

    #[inline(always)]
    fn is_disk_filter(&self, chosen: &[Option<Enode>], mut f: Term) -> bool {
        for _ in 0..4 {
            if self.is_disk_predicate(chosen, f) {
                return true;
            }
            if let Some(Enode::Choose(c, a, b)) = chosen[f.0 as usize]
                && matches!(chosen[term_of(b).0 as usize], Some(Enode::Const(d)) if d == search_engine::DATUM_NO)
            {
                let ct = term_of(c);
                if self.is_disk_predicate(chosen, ct) {
                    return true;
                }
                if self.min_stage[ct.0 as usize] < 4 {
                    f = term_of(a);
                    continue;
                }
            }
            break;
        }
        false
    }

    /// Credit single-use intermediates absorbed by compound VM kernels
    /// (`vm/kernel.rs`: `Pair` / `square_distance`, `ScaledSum`, `Gradient`,
    /// `Recolor` + `hue_shift`, broadcast `Mix`, and `I::Disk` spatial culling).
    fn fusion_credit(&self, scratch: &mut DagScratch) -> u128 {
        let mut credit = 0u128;
        let can_absorb = |scratch: &DagScratch, child: Term, stage: i64| -> bool {
            let ci = child.0 as usize;
            !scratch.credited[ci] && scratch.use_count[ci] == 1 && self.min_stage[ci] == stage
        };
        let uniform_mul = |node: Enode| -> bool {
            if let Enode::Binary(op, a, b) = node
                && Name::at(op) == Name::Multiply
            {
                let sa = self.min_stage[term_of(a).0 as usize];
                let sb = self.min_stage[term_of(b).0 as usize];
                (sa == 4 && sb < 4) || (sb == 4 && sa < 4)
            } else {
                false
            }
        };

        for idx_pos in 0..scratch.touched.len() {
            let t = scratch.touched[idx_pos];
            let ti = t.0 as usize;
            if scratch.credited[ti] {
                continue;
            }
            let Some(node) = scratch.chosen[ti] else {
                continue;
            };
            let st = self.min_stage[ti];

            match node {
                Enode::Binary(op, l, r) if st == 4 && self.is_float[ti] => {
                    let name = Name::at(op);
                    let lt = term_of(l);
                    let rt = term_of(r);
                    // 1. Pair / square_distance: Add(Mul(x, a), Mul(y, b)).
                    if name == Name::Add
                        && lt != rt
                        && can_absorb(scratch, lt, 4)
                        && can_absorb(scratch, rt, 4)
                        && let (
                            Some(ln @ Enode::Binary(lop, x, a)),
                            Some(rn @ Enode::Binary(rop, y, b)),
                        ) = (scratch.chosen[lt.0 as usize], scratch.chosen[rt.0 as usize])
                        && Name::at(lop) == Name::Multiply
                        && Name::at(rop) == Name::Multiply
                    {
                        scratch.credited[lt.0 as usize] = true;
                        scratch.credited[rt.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(ln, 4))
                            .saturating_add(enode_head_cost(rn, 4));
                        let xt = term_of(x);
                        let yt = term_of(y);
                        if xt == term_of(a)
                            && yt == term_of(b)
                            && xt != yt
                            && scratch.use_count[xt.0 as usize] == 2
                            && scratch.use_count[yt.0 as usize] == 2
                            && !scratch.credited[xt.0 as usize]
                            && !scratch.credited[yt.0 as usize]
                            && self.min_stage[xt.0 as usize] == 4
                            && self.min_stage[yt.0 as usize] == 4
                            && let (
                                Some(xn @ Enode::Binary(xop, _, _)),
                                Some(yn @ Enode::Binary(yop, _, _)),
                            ) = (scratch.chosen[xt.0 as usize], scratch.chosen[yt.0 as usize])
                            && Name::at(xop) == Name::Subtract
                            && Name::at(yop) == Name::Subtract
                        {
                            scratch.credited[xt.0 as usize] = true;
                            scratch.credited[yt.0 as usize] = true;
                            credit = credit
                                .saturating_add(enode_head_cost(xn, 4))
                                .saturating_add(enode_head_cost(yn, 4));
                        }
                        continue;
                    }
                    // 2. ScaledSum: Add(Mul(x, a), y), Sub(Mul(x, a), y), Add(y, Mul(x, a)).
                    if matches!(name, Name::Add | Name::Subtract)
                        && can_absorb(scratch, lt, 4)
                        && let Some(ln) = scratch.chosen[lt.0 as usize]
                        && uniform_mul(ln)
                    {
                        scratch.credited[lt.0 as usize] = true;
                        credit = credit.saturating_add(enode_head_cost(ln, 4));
                    } else if name == Name::Add
                        && can_absorb(scratch, rt, 4)
                        && let Some(rn) = scratch.chosen[rt.0 as usize]
                        && uniform_mul(rn)
                    {
                        scratch.credited[rt.0 as usize] = true;
                        credit = credit.saturating_add(enode_head_cost(rn, 4));
                    }
                }
                Enode::Binary(op, sample, w) if Name::at(op) == Name::Multiply => {
                    let st_t = term_of(sample);
                    let wt = term_of(w);
                    if can_absorb(scratch, st_t, st)
                        && can_absorb(scratch, wt, st)
                        && let Some(sn @ Enode::Binary(sop, _, _)) = scratch.chosen[st_t.0 as usize]
                        && Name::at(sop) == Name::GradientSample
                        && let Some(wn @ Enode::Ternary(wop, _, lo, hi)) =
                            scratch.chosen[wt.0 as usize]
                        && Name::at(wop) == Name::Clamp
                        && Self::is_zero_const(&scratch.chosen, term_of(lo))
                        && Self::is_one_const(&scratch.chosen, term_of(hi))
                    {
                        scratch.credited[st_t.0 as usize] = true;
                        scratch.credited[wt.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(sn, st))
                            .saturating_add(enode_head_cost(wn, st));
                    }
                }
                Enode::Ternary(op, h, s, v) if Name::at(op) == Name::Hsv => {
                    let ht = term_of(h);
                    let st_t = term_of(s);
                    let vt = term_of(v);
                    if can_absorb(scratch, st_t, st)
                        && can_absorb(scratch, vt, st)
                        && let (Some(sn @ Enode::Unary(sop, c1)), Some(vn @ Enode::Unary(vop, c2))) = (
                            scratch.chosen[st_t.0 as usize],
                            scratch.chosen[vt.0 as usize],
                        )
                        && Name::at(sop) == Name::Saturation
                        && Name::at(vop) == Name::Intensity
                        && c1 == c2
                    {
                        scratch.credited[st_t.0 as usize] = true;
                        scratch.credited[vt.0 as usize] = true;
                        credit = credit
                            .saturating_add(enode_head_cost(sn, st))
                            .saturating_add(enode_head_cost(vn, st));
                        if can_absorb(scratch, ht, st)
                            && let Some(hn @ Enode::Binary(hop, ha, hb)) =
                                scratch.chosen[ht.0 as usize]
                            && Name::at(hop) == Name::Add
                        {
                            for side in [term_of(ha), term_of(hb)] {
                                if can_absorb(scratch, side, st)
                                    && let Some(on @ Enode::Unary(oop, oc)) =
                                        scratch.chosen[side.0 as usize]
                                    && Name::at(oop) == Name::Hue
                                    && oc == c1
                                {
                                    scratch.credited[ht.0 as usize] = true;
                                    scratch.credited[side.0 as usize] = true;
                                    credit = credit
                                        .saturating_add(enode_head_cost(hn, st))
                                        .saturating_add(enode_head_cost(on, st));
                                    break;
                                }
                            }
                        }
                    }
                }
                Enode::Ternary(op, a, b, _) if Name::at(op) == Name::Mix => {
                    for side in [term_of(b), term_of(a)] {
                        if can_absorb(scratch, side, st)
                            && let Some(rn @ Enode::Ternary(rop, r, g, bl)) =
                                scratch.chosen[side.0 as usize]
                            && Name::at(rop) == Name::Rgb
                            && r == g
                            && g == bl
                        {
                            scratch.credited[side.0 as usize] = true;
                            credit = credit.saturating_add(enode_head_cost(rn, st));
                            break;
                        }
                    }
                }
                Enode::Fold(op, j, body, f, _)
                    if matches!(
                        Name::at(op),
                        Name::Sum | Name::Min | Name::Max | Name::First | Name::Last
                    ) =>
                {
                    if self.is_disk_filter(&scratch.chosen, term_of(f)) {
                        credit = credit.saturating_add(2048);
                    }
                    if matches!(Name::at(op), Name::Sum | Name::Max) {
                        let jt = term_of(j);
                        let bt = term_of(body);
                        let is_stencil_body = match scratch.chosen[bt.0 as usize] {
                            Some(Enode::Read(_, _, _, rj)) => term_of(rj) == jt,
                            Some(Enode::Binary(bop, x, y)) if Name::at(bop) == Name::Multiply => {
                                matches!(
                                    scratch.chosen[term_of(x).0 as usize],
                                    Some(Enode::Read(_, _, _, rj)) if term_of(rj) == jt
                                ) && self.min_stage[term_of(y).0 as usize] < 4
                            }
                            _ => false,
                        };
                        if is_stencil_body {
                            credit = credit.saturating_add(1024);
                        }
                    }
                }
                _ => {}
            }
        }
        credit
    }

    fn dag_cost(
        &self,
        root: Term,
        opaque_nodes: &[OpaqueNode],
        scratch: &mut DagScratch,
    ) -> Option<u128> {
        scratch.reset();
        let root_idx = root.0 as usize;
        scratch.visited[root_idx] = true;
        scratch.touched.push(root);
        scratch.stack.push(root);
        let mut total = 0u128;
        let mut ok = true;
        while let Some(t) = scratch.stack.pop() {
            let idx = t.0 as usize;
            let Some(node) = scratch.chosen[idx] else {
                ok = false;
                break;
            };
            total = total.saturating_add(enode_head_cost(node, self.min_stage[idx]));
            for_each_enode_child(node, opaque_nodes, |c| {
                let ci = c.0 as usize;
                scratch.use_count[ci] += 1;
                if !scratch.visited[ci] {
                    scratch.visited[ci] = true;
                    scratch.touched.push(c);
                    scratch.stack.push(c);
                }
            });
        }
        if ok {
            total = total.saturating_sub(self.fusion_credit(scratch));
        }
        scratch.reset();
        ok.then_some(total)
    }

    fn reaches(
        &self,
        start_node: Enode,
        target: Term,
        opaque_nodes: &[OpaqueNode],
        scratch: &mut DagScratch,
    ) -> bool {
        scratch.reset();
        for_each_enode_child(start_node, opaque_nodes, |c| scratch.stack.push(c));
        let mut found = false;
        while let Some(t) = scratch.stack.pop() {
            if t == target {
                found = true;
                break;
            }
            let idx = t.0 as usize;
            if scratch.visited[idx] {
                continue;
            }
            scratch.visited[idx] = true;
            scratch.touched.push(t);
            if let Some(node) = scratch.chosen[idx] {
                for_each_enode_child(node, opaque_nodes, |c| {
                    if !scratch.visited[c.0 as usize] {
                        scratch.stack.push(c);
                    }
                });
            }
        }
        scratch.reset();
        found
    }

    /// Refine a single body root independently using exact deduplicated DAG cost.
    /// Returns only the e-class overrides that strictly improve the root's DAG cost.
    fn refine_root_dag(
        &self,
        root: Term,
        opaque_nodes: &[OpaqueNode],
        scratch: &mut DagScratch,
    ) -> HashMap<Term, Enode> {
        let mut overrides: HashMap<Term, Enode> = HashMap::new();
        if !self.has_multi_choice {
            return overrides;
        }
        scratch.reset();

        // Check quickly if any reachable non-leaf e-class even has multiple candidate enodes.
        scratch.stack.push(root);
        let mut has_choice = false;
        while let Some(t) = scratch.stack.pop() {
            let idx = t.0 as usize;
            if scratch.visited[idx] {
                continue;
            }
            scratch.visited[idx] = true;
            scratch.touched.push(t);
            if let Some(node) = scratch.chosen[idx] {
                if self.candidates[idx].len() > 1 && !Self::is_leaf_enode(node) {
                    has_choice = true;
                }
                for_each_enode_child(node, opaque_nodes, |c| {
                    if !scratch.visited[c.0 as usize] {
                        scratch.stack.push(c);
                    }
                });
            }
        }
        scratch.reset();
        if !has_choice {
            return overrides;
        }

        let Some(mut cur_cost) = self.dag_cost(root, opaque_nodes, scratch) else {
            return overrides;
        };

        for _ in 0..2 {
            let mut improved = false;
            // Collect currently reachable multi-choice classes in deterministic order.
            scratch.stack.push(root);
            while let Some(t) = scratch.stack.pop() {
                let idx = t.0 as usize;
                if scratch.visited[idx] {
                    continue;
                }
                scratch.visited[idx] = true;
                scratch.touched.push(t);
                if let Some(node) = scratch.chosen[idx] {
                    for_each_enode_child(node, opaque_nodes, |c| {
                        if !scratch.visited[c.0 as usize] {
                            scratch.stack.push(c);
                        }
                    });
                }
            }
            let mut choice_classes: Vec<Term> = scratch
                .touched
                .iter()
                .copied()
                .filter(|&t| {
                    let ti = t.0 as usize;
                    self.candidates[ti].len() > 1
                        && scratch.chosen[ti].is_some_and(|n| !Self::is_leaf_enode(n))
                })
                .collect();
            scratch.reset();
            choice_classes.sort_unstable_by_key(|t| t.0);

            for t in choice_classes {
                let ti = t.0 as usize;
                let Some(prev_node) = scratch.chosen[ti] else {
                    continue;
                };
                let mut best_alt = prev_node;
                let mut best_key = (
                    cur_cost,
                    enode_is_synthetic(prev_node, self.initial_term_count),
                    prev_node,
                );

                for &alt in &self.candidates[ti] {
                    if alt == prev_node {
                        continue;
                    }
                    if self.reaches(alt, t, opaque_nodes, scratch) {
                        continue;
                    }
                    scratch.chosen[ti] = Some(alt);
                    if let Some(alt_cost) = self.dag_cost(root, opaque_nodes, scratch) {
                        let key = (
                            alt_cost,
                            enode_is_synthetic(alt, self.initial_term_count),
                            alt,
                        );
                        if key < best_key {
                            best_key = key;
                            best_alt = alt;
                        }
                    }
                }

                scratch.chosen[ti] = Some(best_alt);
                if best_alt != prev_node {
                    if self.best[ti].is_some_and(|(_, b)| b == best_alt) {
                        overrides.remove(&t);
                    } else {
                        overrides.insert(t, best_alt);
                    }
                    cur_cost = best_key.0;
                    improved = true;
                }
            }
            if !improved {
                break;
            }
        }

        // Restore `scratch.chosen` to baseline `self.best` for the next root.
        for &t in overrides.keys() {
            let ti = t.0 as usize;
            scratch.chosen[ti] = self.best[ti].map(|(_, node)| node);
        }

        overrides
    }
}

/// Bottom-up Bellman-Ford extraction (deduplicating identical child e-classes
/// within each enode) plus per-class candidate lists for per-root DAG refinement.
fn prepare_extraction(
    theory: &Theory,
    opaque_nodes: &[OpaqueNode],
    initial_term_count: u32,
) -> ExtractionState {
    let num_terms = theory.uf.term_.len();
    let mut min_stage = vec![0i64; num_terms];
    for (t, s) in theory.min_stage_.iter_all() {
        min_stage[t.0 as usize] = s;
    }
    let mut is_float = vec![false; num_terms];
    for (t, ty) in theory.ty_.iter_all() {
        if ty == search_engine::TY_FLOAT {
            is_float[t.0 as usize] = true;
        }
    }

    let mut raw_enodes = Vec::new();
    theory.serialize(&mut raw_enodes);

    let mut enodes: Vec<(Enode, Term)> = Vec::with_capacity(raw_enodes.len());
    let mut candidates: Vec<Vec<Enode>> = vec![Vec::new(); num_terms];
    for (node, ec) in raw_enodes {
        let Eclass::Term(t) = ec else {
            continue;
        };
        if matches!(node, Enode::Raised(..)) {
            continue;
        }
        candidates[t.0 as usize].push(node);
        enodes.push((node, t));
    }

    let mut best: Vec<Option<(u128, bool, Enode)>> = vec![None; num_terms];
    let mut seen_children: Vec<Term> = Vec::with_capacity(8);

    loop {
        let mut changed = false;
        for &(node, t) in &enodes {
            let head_cost = enode_head_cost(node, min_stage[t.0 as usize]);

            seen_children.clear();
            let mut sum = Some(head_cost);
            for_each_enode_child(node, opaque_nodes, |c| {
                if !seen_children.contains(&c) {
                    seen_children.push(c);
                    sum = sum
                        .zip(best[c.0 as usize].map(|(cost, _, _)| cost))
                        .map(|(acc, cc)| acc.saturating_add(cc));
                }
            });

            let Some(cost) = sum else {
                continue;
            };
            let syn = enode_is_synthetic(node, initial_term_count);
            let slot = &mut best[t.0 as usize];
            let better = match *slot {
                None => true,
                Some((cur_cost, cur_syn, cur_node)) => {
                    (cost, syn, node) < (cur_cost, cur_syn, cur_node)
                }
            };
            if better {
                *slot = Some((cost, syn, node));
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let best = best
        .into_iter()
        .map(|slot| slot.map(|(cost, _, node)| (cost, node)))
        .collect();

    let has_multi_choice = candidates.iter().any(|c| c.len() > 1);
    ExtractionState {
        best,
        min_stage,
        is_float,
        candidates,
        has_multi_choice,
        initial_term_count,
    }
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
            Enode::Const(d) => Op::Const(search_engine::datum_value(d)),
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

// --- Affine distribution over finite linear regions directly on `ir::Arena` ---

fn is_per_pixel(arena: &Arena, id: ArenaTermId) -> bool {
    arena.domain(id).per_pixel()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkKind {
    None,
    AddSub,
    Negate,
    ScaleRight,
    ScaleLeft,
}

fn link_kind(arena: &Arena, id: ArenaTermId) -> LinkKind {
    match *arena.op(id) {
        Op::Binary(op, a, b) => {
            if *arena.ty(a) != Type::Float || *arena.ty(b) != Type::Float {
                return LinkKind::None;
            }
            if matches!(op, Binary::Add | Binary::Subtract) && is_per_pixel(arena, id) {
                return LinkKind::AddSub;
            }
            if op == Binary::Multiply {
                if is_per_pixel(arena, a) && !is_per_pixel(arena, b) {
                    return LinkKind::ScaleRight;
                }
                if is_per_pixel(arena, b) && !is_per_pixel(arena, a) {
                    return LinkKind::ScaleLeft;
                }
            }
            LinkKind::None
        }
        Op::Unary(Unary::Negate, _) if is_per_pixel(arena, id) && *arena.ty(id) == Type::Float => {
            LinkKind::Negate
        }
        _ => LinkKind::None,
    }
}

fn children_of(arena: &Arena, id: ArenaTermId, out: &mut Vec<ArenaTermId>) {
    out.clear();
    match arena.op(id) {
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => {}
        Op::Unary(_, a) | Op::Read { index: a, .. } => out.push(*a),
        Op::Binary(_, a, b)
        | Op::Index {
            start: a, end: b, ..
        }
        | Op::Scan {
            decay: a, body: b, ..
        } => {
            out.push(*a);
            out.push(*b);
        }
        Op::Ternary(_, a, b, c) | Op::Choose(a, b, c) => {
            out.push(*a);
            out.push(*b);
            out.push(*c);
        }
        Op::Quaternary(_, a, b, c, d)
        | Op::Fold {
            index: a,
            body: b,
            filter: c,
            default: d,
            ..
        }
        | Op::Tap {
            index: a,
            weight: b,
            shift: c,
            value: d,
            ..
        } => {
            out.push(*a);
            out.push(*b);
            out.push(*c);
            out.push(*d);
        }
        Op::Switch(i, xs) | Op::Pick(i, xs) => {
            out.push(*i);
            out.extend_from_slice(xs);
        }
        Op::Items(xs) => out.extend_from_slice(xs),
    }
}

fn collect_affine_candidates(
    arena: &mut Arena,
    root: ArenaTermId,
    out: &mut Vec<(ArenaTermId, ArenaTermId, i64)>,
) {
    let mut visited = HashSet::new();
    let mut order = Vec::new();
    let mut stack = vec![root];
    let mut scratch = Vec::new();
    while let Some(t) = stack.pop() {
        if !visited.insert(t) {
            continue;
        }
        order.push(t);
        children_of(arena, t, &mut scratch);
        stack.extend_from_slice(&scratch);
    }

    let mut links = HashMap::with_capacity(order.len());
    for &t in &order {
        links.insert(t, link_kind(arena, t));
    }

    let mut usage: HashMap<ArenaTermId, u8> = HashMap::with_capacity(order.len());
    usage.insert(root, 2);
    for &t in &order {
        let non_linear = links[&t] == LinkKind::None;
        children_of(arena, t, &mut scratch);
        for (i, &c) in scratch.iter().enumerate() {
            let entry = usage.entry(c).or_insert(0);
            if non_linear {
                *entry = 2;
            } else {
                let dup_in_parent = scratch[i + 1..].contains(&c);
                *entry = if *entry == 0 && !dup_in_parent { 1 } else { 2 };
            }
        }
    }

    let one = arena.common.one;
    let zero = arena.common.zero;
    let neg_unit = arena.intern(Op::Unary(Unary::Negate, one));

    for &region_root in &order {
        if usage.get(&region_root).copied().unwrap_or(0) != 2
            || links[&region_root] == LinkKind::None
        {
            continue;
        }

        let mut coeffs: IndexMap<Option<ArenaTermId>, ArenaTermId> = IndexMap::new();
        let mut nodes_expanded = 0usize;
        let mut changed_shape = false;
        let mut unsafe_rewrite = false;

        struct AffineWalk<'a> {
            arena: &'a mut Arena,
            links: &'a HashMap<ArenaTermId, LinkKind>,
            usage: &'a HashMap<ArenaTermId, u8>,
            one: ArenaTermId,
            coeffs: &'a mut IndexMap<Option<ArenaTermId>, ArenaTermId>,
            nodes_expanded: &'a mut usize,
            changed_shape: &'a mut bool,
            unsafe_rewrite: &'a mut bool,
        }

        impl AffineWalk<'_> {
            fn walk(&mut self, t: ArenaTermId, is_root: bool, neg: bool, scale: ArenaTermId) {
                if *self.unsafe_rewrite {
                    return;
                }
                let kind = self.links[&t];
                let expand = kind != LinkKind::None
                    && (is_root || self.usage.get(&t).copied().unwrap_or(0) == 1);
                if expand {
                    *self.nodes_expanded += 1;
                    match *self.arena.op(t) {
                        Op::Binary(op, a, b) if kind == LinkKind::AddSub => {
                            if scale != self.one {
                                if !self.arena.is_finite(scale) {
                                    *self.unsafe_rewrite = true;
                                    return;
                                }
                                *self.changed_shape = true;
                            }
                            let sub = op == Binary::Subtract;
                            self.walk(a, false, neg, scale);
                            self.walk(b, false, neg ^ sub, scale);
                        }
                        Op::Unary(Unary::Negate, a) if kind == LinkKind::Negate => {
                            self.walk(a, false, !neg, scale);
                        }
                        Op::Binary(Binary::Multiply, a, b) if kind == LinkKind::ScaleRight => {
                            if scale != self.one {
                                *self.changed_shape = true;
                            }
                            let next = self.arena.intern(Op::Binary(Binary::Multiply, scale, b));
                            self.walk(a, false, neg, next);
                        }
                        Op::Binary(Binary::Multiply, a, b) if kind == LinkKind::ScaleLeft => {
                            if scale != self.one {
                                *self.changed_shape = true;
                            }
                            let next = self.arena.intern(Op::Binary(Binary::Multiply, scale, a));
                            self.walk(b, false, neg, next);
                        }
                        _ => unreachable!(),
                    }
                    return;
                }

                let (key, piece_scale) = if is_per_pixel(self.arena, t) {
                    (Some(t), scale)
                } else {
                    let prod = self.arena.intern(Op::Binary(Binary::Multiply, t, scale));
                    if !self.arena.is_finite(prod) {
                        *self.unsafe_rewrite = true;
                        return;
                    }
                    (None, prod)
                };

                if let Some(&prev) = self.coeffs.get(&key) {
                    if let Some(atom) = key
                        && !self.arena.is_finite(atom)
                    {
                        *self.unsafe_rewrite = true;
                        return;
                    }
                    let op = if neg { Binary::Subtract } else { Binary::Add };
                    let combined = self.arena.intern(Op::Binary(op, prev, piece_scale));
                    if !self.arena.is_finite(combined) {
                        *self.unsafe_rewrite = true;
                        return;
                    }
                    self.coeffs.insert(key, combined);
                    *self.changed_shape = true;
                } else {
                    let val = if neg {
                        if key.is_some() {
                            *self.changed_shape = true;
                        }
                        self.arena.intern(Op::Unary(Unary::Negate, piece_scale))
                    } else {
                        piece_scale
                    };
                    self.coeffs.insert(key, val);
                }
            }
        }

        let mut walker = AffineWalk {
            arena,
            links: &links,
            usage: &usage,
            one,
            coeffs: &mut coeffs,
            nodes_expanded: &mut nodes_expanded,
            changed_shape: &mut changed_shape,
            unsafe_rewrite: &mut unsafe_rewrite,
        };
        walker.walk(region_root, true, false, one);

        if unsafe_rewrite || !changed_shape || nodes_expanded <= 1 {
            continue;
        }

        let mut acc = zero;
        let mut scalar_offset = None;
        for (key, coeff) in coeffs {
            match key {
                Some(atom) => {
                    acc = if coeff == neg_unit {
                        arena.intern(Op::Binary(Binary::Subtract, acc, atom))
                    } else {
                        let prod = arena.intern(Op::Binary(Binary::Multiply, atom, coeff));
                        arena.intern(Op::Binary(Binary::Add, acc, prod))
                    };
                }
                None => scalar_offset = Some(coeff),
            }
        }
        if let Some(offset) = scalar_offset {
            acc = arena.intern(Op::Binary(Binary::Add, acc, offset));
        }

        let acc = normalize(arena, acc, true);
        if acc == region_root {
            continue;
        }

        let d = arena.free(region_root).len().min(1) as i64;
        let pref = -2 - d;
        out.push((region_root, acc, pref));
    }
}
