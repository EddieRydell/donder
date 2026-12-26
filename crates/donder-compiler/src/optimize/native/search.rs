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

    let best = compute_best_enodes(&theory, &opaque_nodes, initial_term_count);

    let mut env_idx = vec![0usize; theory.uf.env_.len()];
    for (idx, env) in theory.body_env_.iter_all() {
        env_idx[env.0 as usize] = idx as usize;
    }

    let mut recon_cache: Vec<Option<ArenaTermId>> = vec![None; theory.uf.term_.len()];
    let mut out = Vec::with_capacity(batch.len());
    for root in batch_roots {
        let canon = theory.find(root);
        let extracted_id = reconstruct_into_arena(
            arena,
            canon,
            &best,
            &opaque_nodes,
            &env_idx,
            &env_rev,
            &mut recon_cache,
        );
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

fn stage_weight(stage: i64) -> u64 {
    match stage {
        0 | 1 => 1,
        2 | 3 => 4,
        _ => 128,
    }
}

fn is_expensive_op(op_code: i64) -> bool {
    matches!(
        Name::at(op_code),
        Name::Sin
            | Name::Cos
            | Name::Tan
            | Name::Exp
            | Name::Log
            | Name::Sqrt
            | Name::Power
            | Name::Atan2
    )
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

/// Exact additive Bellman-Ford extraction matching `BodyCostModel` (stage
/// weights, 16x for transcendentals, zero for `Absent`/`Index`, `Tap` skips
/// index, and `Opaque` sums its child `Term` costs).
fn compute_best_enodes(
    theory: &Theory,
    opaque_nodes: &[OpaqueNode],
    initial_term_count: u32,
) -> Vec<Option<(u128, Enode)>> {
    let num_terms = theory.uf.term_.len();
    let mut min_stage = vec![0i64; num_terms];
    for (t, s) in theory.min_stage_.iter_all() {
        min_stage[t.0 as usize] = s;
    }

    let mut raw_enodes = Vec::new();
    theory.serialize(&mut raw_enodes);

    let mut enodes: Vec<(Enode, Term)> = Vec::with_capacity(raw_enodes.len());
    for (node, ec) in raw_enodes {
        let Eclass::Term(t) = ec else {
            continue;
        };
        if matches!(node, Enode::Raised(..)) {
            continue;
        }
        enodes.push((node, t));
    }

    let is_synthetic = |node: Enode| -> bool {
        let syn = |e: Eclass| term_of(e).0 >= initial_term_count;
        match node {
            Enode::Unary(_, a) | Enode::Read(_, _, _, a) => syn(a),
            Enode::Binary(_, a, b)
            | Enode::Index(_, _, a, b, _, _)
            | Enode::Scan(_, _, _, a, b) => syn(a) || syn(b),
            Enode::Ternary(_, a, b, c) | Enode::Choose(a, b, c) => syn(a) || syn(b) || syn(c),
            Enode::Quaternary(_, a, b, c, d)
            | Enode::Fold(_, a, b, c, d)
            | Enode::Tap(_, _, _, a, b, c, d) => syn(a) || syn(b) || syn(c) || syn(d),
            _ => false,
        }
    };

    let mut best: Vec<Option<(u128, bool, Enode)>> = vec![None; num_terms];

    loop {
        let mut changed = false;
        for &(node, t) in &enodes {
            let head_cost = match node {
                Enode::Absent() | Enode::Index(..) => 0u128,
                Enode::Unary(op, _) | Enode::Binary(op, _, _) => {
                    let w = u128::from(stage_weight(min_stage[t.0 as usize]));
                    if is_expensive_op(op) { w * 16 } else { w }
                }
                _ => u128::from(stage_weight(min_stage[t.0 as usize])),
            };

            let child_cost = |c: Term, best: &[Option<(u128, bool, Enode)>]| -> Option<u128> {
                best[c.0 as usize].map(|(cost, _, _)| cost)
            };

            let total: Option<u128> = match node {
                Enode::Absent()
                | Enode::Const(_)
                | Enode::Param(_, _)
                | Enode::Integral(_, _)
                | Enode::Context(_)
                | Enode::Neighbor(_) => Some(head_cost),
                Enode::Unary(_, a) | Enode::Read(_, _, _, a) => {
                    child_cost(term_of(a), &best).map(|ca| head_cost.saturating_add(ca))
                }
                Enode::Binary(_, a, b)
                | Enode::Index(_, _, a, b, _, _)
                | Enode::Scan(_, _, _, a, b) => child_cost(term_of(a), &best)
                    .zip(child_cost(term_of(b), &best))
                    .map(|(ca, cb)| head_cost.saturating_add(ca).saturating_add(cb)),
                Enode::Ternary(_, a, b, c) | Enode::Choose(a, b, c) => {
                    child_cost(term_of(a), &best)
                        .zip(child_cost(term_of(b), &best))
                        .zip(child_cost(term_of(c), &best))
                        .map(|((ca, cb), cc)| {
                            head_cost
                                .saturating_add(ca)
                                .saturating_add(cb)
                                .saturating_add(cc)
                        })
                }
                Enode::Quaternary(_, a, b, c, d) | Enode::Fold(_, a, b, c, d) => {
                    child_cost(term_of(a), &best)
                        .zip(child_cost(term_of(b), &best))
                        .zip(child_cost(term_of(c), &best))
                        .zip(child_cost(term_of(d), &best))
                        .map(|(((ca, cb), cc), cd)| {
                            head_cost
                                .saturating_add(ca)
                                .saturating_add(cb)
                                .saturating_add(cc)
                                .saturating_add(cd)
                        })
                }
                // Tap skips its index child in BodyCostModel.
                Enode::Tap(_, _, _, _idx, w, sh, val) => child_cost(term_of(w), &best)
                    .zip(child_cost(term_of(sh), &best))
                    .zip(child_cost(term_of(val), &best))
                    .map(|((cw, cs), cv)| {
                        head_cost
                            .saturating_add(cw)
                            .saturating_add(cs)
                            .saturating_add(cv)
                    }),
                Enode::Opaque(idx) => {
                    let mut sum = Some(head_cost);
                    match &opaque_nodes[idx as usize] {
                        OpaqueNode::Switch(x, xs) | OpaqueNode::Pick(x, xs) => {
                            sum = sum
                                .zip(child_cost(*x, &best))
                                .map(|(acc, c)| acc.saturating_add(c));
                            for &child in xs {
                                sum = sum
                                    .zip(child_cost(child, &best))
                                    .map(|(acc, c)| acc.saturating_add(c));
                            }
                        }
                        OpaqueNode::Items(xs) => {
                            for &child in xs {
                                sum = sum
                                    .zip(child_cost(child, &best))
                                    .map(|(acc, c)| acc.saturating_add(c));
                            }
                        }
                    }
                    sum
                }
                _ => None,
            };

            let Some(cost) = total else {
                continue;
            };
            let syn = is_synthetic(node);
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

    best.into_iter()
        .map(|slot| slot.map(|(cost, _, node)| (cost, node)))
        .collect()
}

fn reconstruct_into_arena(
    arena: &mut Arena,
    t: Term,
    best: &[Option<(u128, Enode)>],
    opaque_nodes: &[OpaqueNode],
    env_idx: &[usize],
    env_rev: &[EnvId],
    cache: &mut [Option<ArenaTermId>],
) -> ArenaTermId {
    if let Some(existing) = cache[t.0 as usize] {
        return existing;
    }
    let Some((_, node)) = best[t.0 as usize] else {
        unreachable!("body root must be extractable");
    };
    let resolve_env = |e: Eclass| env_rev[env_idx[env_of(e).0 as usize]];
    let op = match node {
        Enode::Absent() => Op::Absent,
        Enode::Const(d) => Op::Const(search_engine::datum_value(d)),
        Enode::Param(e, slot) => Op::Param(resolve_env(e), slot as u32),
        Enode::Integral(e, slot) => Op::Integral(resolve_env(e), slot as u32),
        Enode::Context(k) => Op::Context(Context::from(Name::at(k))),
        Enode::Unary(k, a) => {
            let a = reconstruct_into_arena(
                arena,
                term_of(a),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            Op::Unary(Unary::from(Name::at(k)), a)
        }
        Enode::Binary(k, a, b) => {
            let a = reconstruct_into_arena(
                arena,
                term_of(a),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let b = reconstruct_into_arena(
                arena,
                term_of(b),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            Op::Binary(Binary::from(Name::at(k)), a, b)
        }
        Enode::Ternary(k, a, b, c) => {
            let a = reconstruct_into_arena(
                arena,
                term_of(a),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let b = reconstruct_into_arena(
                arena,
                term_of(b),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let c = reconstruct_into_arena(
                arena,
                term_of(c),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            Op::Ternary(Ternary::from(Name::at(k)), a, b, c)
        }
        Enode::Quaternary(k, a, b, c, d) => {
            let a = reconstruct_into_arena(
                arena,
                term_of(a),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let b = reconstruct_into_arena(
                arena,
                term_of(b),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let c = reconstruct_into_arena(
                arena,
                term_of(c),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let d = reconstruct_into_arena(
                arena,
                term_of(d),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            Op::Quaternary(Quaternary::from(Name::at(k)), a, b, c, d)
        }
        Enode::Choose(a, b, c) => {
            let a = reconstruct_into_arena(
                arena,
                term_of(a),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let b = reconstruct_into_arena(
                arena,
                term_of(b),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let c = reconstruct_into_arena(
                arena,
                term_of(c),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            Op::Choose(a, b, c)
        }
        Enode::Opaque(idx) => match &opaque_nodes[idx as usize] {
            OpaqueNode::Switch(x, xs) => {
                let rx =
                    reconstruct_into_arena(arena, *x, best, opaque_nodes, env_idx, env_rev, cache);
                let rxs: Box<[ArenaTermId]> = xs
                    .iter()
                    .map(|&c| {
                        reconstruct_into_arena(
                            arena,
                            c,
                            best,
                            opaque_nodes,
                            env_idx,
                            env_rev,
                            cache,
                        )
                    })
                    .collect();
                Op::Switch(rx, rxs)
            }
            OpaqueNode::Items(xs) => {
                let rxs: Box<[ArenaTermId]> = xs
                    .iter()
                    .map(|&c| {
                        reconstruct_into_arena(
                            arena,
                            c,
                            best,
                            opaque_nodes,
                            env_idx,
                            env_rev,
                            cache,
                        )
                    })
                    .collect();
                Op::Items(rxs)
            }
            OpaqueNode::Pick(x, xs) => {
                let rx =
                    reconstruct_into_arena(arena, *x, best, opaque_nodes, env_idx, env_rev, cache);
                let rxs: Box<[ArenaTermId]> = xs
                    .iter()
                    .map(|&c| {
                        reconstruct_into_arena(
                            arena,
                            c,
                            best,
                            opaque_nodes,
                            env_idx,
                            env_rev,
                            cache,
                        )
                    })
                    .collect();
                Op::Pick(rx, rxs)
            }
        },
        Enode::Index(scope, binder, lo, hi, shared, limit) => {
            let start = reconstruct_into_arena(
                arena,
                term_of(lo),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let end = reconstruct_into_arena(
                arena,
                term_of(hi),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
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
            let index = reconstruct_into_arena(
                arena,
                term_of(idx),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let body = reconstruct_into_arena(
                arena,
                term_of(body),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let filter = reconstruct_into_arena(
                arena,
                term_of(filter),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let default = reconstruct_into_arena(
                arena,
                term_of(default),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            Op::Fold {
                reducer: Reducer::from(Name::at(reducer)),
                index,
                body,
                filter,
                default,
            }
        }
        Enode::Read(env, port, mode, index) => {
            let index = reconstruct_into_arena(
                arena,
                term_of(index),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            Op::Read {
                env: resolve_env(env),
                port: port as u32,
                mode: name_to_read_mode(Name::at(mode)),
                index,
            }
        }
        Enode::Neighbor(env) => Op::Neighbor(resolve_env(env)),
        Enode::Scan(env, port, dir, decay, body) => {
            let decay = reconstruct_into_arena(
                arena,
                term_of(decay),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let body = reconstruct_into_arena(
                arena,
                term_of(body),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            Op::Scan {
                env: resolve_env(env),
                port: port as u32,
                direction: Direction::from(Name::at(dir)),
                decay,
                body,
            }
        }
        Enode::Tap(env, port, mode, index, weight, shift, value) => {
            let index = reconstruct_into_arena(
                arena,
                term_of(index),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let weight = reconstruct_into_arena(
                arena,
                term_of(weight),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let shift = reconstruct_into_arena(
                arena,
                term_of(shift),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            let value = reconstruct_into_arena(
                arena,
                term_of(value),
                best,
                opaque_nodes,
                env_idx,
                env_rev,
                cache,
            );
            Op::Tap {
                env: resolve_env(env),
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
            || !arena.is_finite(region_root)
        {
            continue;
        }

        let mut coeffs: IndexMap<Option<ArenaTermId>, ArenaTermId> = IndexMap::new();
        let mut nodes_expanded = 0usize;
        let mut changed_shape = false;

        struct AffineWalk<'a> {
            arena: &'a mut Arena,
            links: &'a HashMap<ArenaTermId, LinkKind>,
            usage: &'a HashMap<ArenaTermId, u8>,
            one: ArenaTermId,
            coeffs: &'a mut IndexMap<Option<ArenaTermId>, ArenaTermId>,
            nodes_expanded: &'a mut usize,
            changed_shape: &'a mut bool,
        }

        impl AffineWalk<'_> {
            fn walk(&mut self, t: ArenaTermId, is_root: bool, neg: bool, scale: ArenaTermId) {
                let kind = self.links[&t];
                let expand = kind != LinkKind::None
                    && (is_root || self.usage.get(&t).copied().unwrap_or(0) == 1);
                if expand {
                    *self.nodes_expanded += 1;
                    match *self.arena.op(t) {
                        Op::Binary(op, a, b) if kind == LinkKind::AddSub => {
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
                    (None, prod)
                };

                if let Some(&prev) = self.coeffs.get(&key) {
                    let op = if neg { Binary::Subtract } else { Binary::Add };
                    let combined = self.arena.intern(Op::Binary(op, prev, piece_scale));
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
        };
        walker.walk(region_root, true, false, one);

        if !changed_shape || nodes_expanded <= 1 {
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
