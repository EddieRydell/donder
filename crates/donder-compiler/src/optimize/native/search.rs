//! Batched, subsumption-driven native equality saturation on `Term`.
//!
//! Pending searched bodies are imported into [`crate::ir::Arena`], analyzed for
//! finite affine regions, and solved in batches inside transient `EGraph`s cloned
//! from a compiled template. Precomputed `ir::Arena` lattice facts (`ty`, `stage`,
//! `bounds`) seed each batch on import, and post-extraction normalization runs
//! directly on `ir::Arena` without invoking multi-round Datalog `run_map`.
use super::{Datum, Name, Term, Ty, bounds, code, data, symbol};
#[cfg(test)]
use crate::ir::bridge::{self, EnvBridge};
use crate::{
    equations::{self, Native, checked},
    ir::{Arena, EnvId, Op, ReadMode, TermId as ArenaTermId, normalize::normalize},
};
use donder_language::{
    Direction, Edges,
    ir::{Binary, Context, Quaternary, Reducer, Ternary, Unary},
    values::{Type, Value as Lit},
};
use egglog::{
    EGraph, Function, Term as DagTerm, TermDag, TermId, Value,
    ast::Literal,
    extract::{Cost, CostModel, Extractor},
    prelude::*,
    scheduler::{Matches, Scheduler, SchedulerId},
    sort::VecContainer,
};
use indexmap::IndexMap;
use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

const BATCH_SIZE: usize = 32;
const MAX_ROUNDS: usize = 20;
const MAX_UNIONS_PER_BODY: usize = 64;
const MAX_GROWTH_PER_BODY: usize = 512;

/// Lossless `Datum` base sort for `Extractor`: records each extracted `Datum`
/// in a per-run table and writes its index as an integer literal in `TermDag`.
#[derive(Debug)]
struct SearchDatumSort {
    extracted: Arc<Mutex<Vec<Datum>>>,
}

impl BaseSort for SearchDatumSort {
    type Base = Datum;
    fn name(&self) -> &str {
        "Datum"
    }
    fn reconstruct_termdag(
        &self,
        values: &egglog::sort::BaseValues,
        value: Value,
        dag: &mut TermDag,
    ) -> TermId {
        let datum = values.unwrap::<Datum>(value);
        let mut table = self.extracted.lock().unwrap_or_else(|e| e.into_inner());
        let id = table.len() as i64;
        table.push(datum);
        dag.lit(Literal::Int(id))
    }
}

struct SearchTemplate {
    eg: EGraph,
    extracted_datums: Arc<Mutex<Vec<Datum>>>,
    priorities: Arc<Vec<(Value, i64)>>,
    empty_facts: Value,
}

fn with_template<R>(f: impl FnOnce(&SearchTemplate) -> R) -> R {
    thread_local! {
        static TEMPLATE: OnceCell<SearchTemplate> = const { OnceCell::new() };
    }
    TEMPLATE.with(|cell| {
        let tmpl = cell.get_or_init(|| {
            let mut eg = EGraph::new(1);
            let extracted_datums = Arc::new(Mutex::new(Vec::new()));
            Native::<Ty>::new("Ty").register(&mut eg);
            add_base_sort(
                &mut eg,
                SearchDatumSort {
                    extracted: Arc::clone(&extracted_datums),
                },
                egglog::span!(),
            )
            .unwrap_or_else(|e| unreachable!("search datum sort: {e}"));
            data::install_primitives(&mut eg);
            bounds::install(&mut eg);
            symbol::load(&mut eg, donder_language::ir::TERMS);
            symbol::load(&mut eg, include_str!("search.egg"));
            data::signatures(&mut eg);
            equations::saturate(&mut eg, "types");
            equations::saturate(&mut eg, "ranges");

            let mut priorities = Vec::new();
            for p in -4_i64..=10_i64 {
                priorities.push((eg.base_to_value(p), p));
            }
            let mut empty_facts = None;
            checked(eg.function_entries("empty-facts", |row| {
                empty_facts = Some(row.output);
            }));
            let empty_facts =
                empty_facts.unwrap_or_else(|| unreachable!("missing empty-facts constant"));

            SearchTemplate {
                eg,
                extracted_datums,
                priorities: Arc::new(priorities),
                empty_facts,
            }
        });
        f(tmpl)
    })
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

/// Run batched equality saturation for every `(Search t)` row in `db` that does
/// not yet have `(selected t)` (used by legacy egglog unit tests).
#[cfg(test)]
pub(super) fn run_pending(db: &mut EGraph) {
    let mut pending = Vec::new();
    checked(db.constructor_enodes("Search", |row| {
        pending.push(row.children[0]);
    }));
    pending.sort_unstable();
    pending.dedup();

    let pending: Vec<Term> = pending
        .into_iter()
        .filter(|&root| checked(db.read(|s| s.lookup("selected", (root,)))).is_none())
        .collect();
    if pending.is_empty() {
        return;
    }

    let mut arena = Arena::new();
    let mut envs = EnvBridge::default();
    let mut import_memo = HashMap::new();
    let imported: Vec<ArenaTermId> = pending
        .iter()
        .map(|&db_root| bridge::import_term(db, db_root, &mut arena, &mut envs, &mut import_memo))
        .collect();

    let selected_arena = optimize_bodies(&mut arena, &imported);

    checked(db.update(|mut s| {
        let mut export_memo = HashMap::new();
        for (orig_db_root, norm_id) in pending.into_iter().zip(selected_arena) {
            let exported =
                bridge::export_term(&arena, norm_id, &mut envs, &mut s, &mut export_memo)?;
            s.set("selected", (orig_db_root,), exported)?;
        }
        Ok(())
    }));

    equations::saturate(db, "describe");
}

fn optimize_batch_arena(arena: &mut Arena, batch: &[ArenaTermId]) -> Vec<ArenaTermId> {
    let (mut body_eg, extracted_datums, priorities, empty_facts) = with_template(|tmpl| {
        (
            tmpl.eg.clone(),
            Arc::clone(&tmpl.extracted_datums),
            Arc::clone(&tmpl.priorities),
            tmpl.empty_facts,
        )
    });

    // Collect finite linear affine candidates purely on `Arena` before opening the batch EGraph.
    let mut affine_candidates: Vec<(ArenaTermId, ArenaTermId, i64)> = Vec::new();
    for &arena_root in batch {
        collect_affine_candidates(arena, arena_root, &mut affine_candidates);
    }

    let mut env_to_dst: HashMap<EnvId, Value> = HashMap::new();
    let mut env_rev: Vec<EnvId> = Vec::new();
    let mut copied_params: HashSet<(EnvId, u32)> = HashSet::new();
    let mut arena_to_dst: HashMap<ArenaTermId, Term> = HashMap::new();

    checked(body_eg.update(|mut s| {
        for (idx, &arena_root) in batch.iter().enumerate() {
            let dst_root = export_seeded_to_search(
                arena,
                arena_root,
                empty_facts,
                &mut s,
                &mut arena_to_dst,
                &mut env_to_dst,
                &mut env_rev,
                &mut copied_params,
            )?;
            s.add("RootOf", (idx as i64, dst_root))?;
        }

        for &(orig, dist, pref) in &affine_candidates {
            let dst_orig = export_seeded_to_search(
                arena,
                orig,
                empty_facts,
                &mut s,
                &mut arena_to_dst,
                &mut env_to_dst,
                &mut env_rev,
                &mut copied_params,
            )?;
            let dst_dist = export_seeded_to_search(
                arena,
                dist,
                empty_facts,
                &mut s,
                &mut arena_to_dst,
                &mut env_to_dst,
                &mut env_rev,
                &mut copied_params,
            )?;
            s.add("CheckAffine", (dst_orig, dst_dist, pref))?;
        }

        Ok(())
    }));

    // All imported terms already have exact `ty`, `min-stage`, `bounds`, `under`,
    // type predicates, and `FloatLiteral` seeded from `ir::Arena`.
    equations::step(&mut body_eg, "validate");

    let initial_terms = count_term_enodes(&body_eg);
    let growth_cap = initial_terms.saturating_add(MAX_GROWTH_PER_BODY.saturating_mul(batch.len()));
    let fuel = MAX_UNIONS_PER_BODY.saturating_mul(batch.len());

    let budget = Arc::new(Mutex::new(BudgetState {
        fuel,
        current_terms: initial_terms,
        growth_cap,
    }));
    let sched_id: SchedulerId = body_eg.add_scheduler(Box::new(BudgetScheduler {
        state: Arc::clone(&budget),
        priorities,
    }));

    if checked(body_eg.step_rules_with_scheduler(sched_id, "admit")).updated {
        settle_analyses(&mut body_eg);
    }

    for _ in 0..MAX_ROUNDS {
        let mut changed = false;
        changed |= equations::step(&mut body_eg, "analyze");
        changed |= equations::step(&mut body_eg, "shapes");
        let explored = equations::step(&mut body_eg, "explore");
        let derived = equations::saturate(&mut body_eg, "derive");
        changed |= explored | derived;
        if explored || derived {
            changed |= settle_analyses(&mut body_eg);
        }
        let validated = equations::step(&mut body_eg, "validate");
        changed |= validated;

        {
            let mut st = budget.lock().unwrap_or_else(|e| e.into_inner());
            st.current_terms = count_term_enodes(&body_eg);
        }
        let admitted = checked(body_eg.step_rules_with_scheduler(sched_id, "admit")).updated;
        changed |= admitted;
        if admitted || validated {
            changed |= settle_analyses(&mut body_eg);
        }
        let fuel_left = budget.lock().unwrap_or_else(|e| e.into_inner()).fuel;
        if !changed || fuel_left == 0 {
            break;
        }
    }

    // One Bellman-Ford cost pass for the entire batch.
    let term_sort = body_eg
        .get_sort_by_name("Term")
        .unwrap_or_else(|| unreachable!("Term sort"))
        .clone();
    let extractor =
        Extractor::compute_costs_from_rootsorts(Some(vec![term_sort]), &body_eg, BodyCostModel);

    let mut canonical_roots: Vec<Option<Term>> = vec![None; batch.len()];
    checked(body_eg.constructor_enodes("RootOf", |row| {
        let idx = body_eg.value_to_base::<i64>(row.children[0]) as usize;
        canonical_roots[idx] = Some(row.children[1]);
    }));

    let mut termdag = TermDag::default();
    let (extracted_ids, datums_snapshot) = {
        let mut lock = extracted_datums.lock().unwrap_or_else(|e| e.into_inner());
        lock.clear();
        drop(lock);

        let mut ids = Vec::with_capacity(batch.len());
        for root_opt in canonical_roots {
            let root = root_opt.unwrap_or_else(|| unreachable!("missing RootOf entry"));
            let (_cost, tid) = extractor
                .extract_best(&body_eg, &mut termdag, root)
                .unwrap_or_else(|| unreachable!("body root must be extractable"));
            ids.push(tid);
        }

        let mut lock = extracted_datums.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = std::mem::take(&mut *lock);
        (ids, snapshot)
    };

    // Reconstruct directly into `Arena` and normalize locally in Rust.
    let mut recon_cache = HashMap::new();
    let mut out = Vec::with_capacity(batch.len());
    for tid in extracted_ids {
        let extracted_id = reconstruct_into_arena(
            arena,
            &termdag,
            tid,
            &env_rev,
            &datums_snapshot,
            &mut recon_cache,
        );
        let normalized_id = normalize(arena, extracted_id, true);
        out.push(normalized_id);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn export_seeded_to_search(
    arena: &Arena,
    id: ArenaTermId,
    empty_facts: Value,
    s: &mut FullState<'_, '_>,
    memo: &mut HashMap<ArenaTermId, Term>,
    envs: &mut HashMap<EnvId, Value>,
    env_rev: &mut Vec<EnvId>,
    copied_params: &mut HashSet<(EnvId, u32)>,
) -> Result<Term, egglog::Error> {
    if let Some(&mapped) = memo.get(&id) {
        return Ok(mapped);
    }

    let get_env = |s: &mut FullState<'_, '_>,
                   env_id: EnvId,
                   envs: &mut HashMap<EnvId, Value>,
                   env_rev: &mut Vec<EnvId>|
     -> Result<Value, egglog::Error> {
        if let Some(&dst_env) = envs.get(&env_id) {
            return Ok(dst_env);
        }
        let idx = env_rev.len() as i64;
        env_rev.push(env_id);
        let dst_env = s.add("BodyEnv", (idx,))?;
        envs.insert(env_id, dst_env);
        Ok(dst_env)
    };

    let copy_param = |s: &mut FullState<'_, '_>,
                      env_id: EnvId,
                      dst_env: Value,
                      slot: u32,
                      copied_params: &mut HashSet<(EnvId, u32)>|
     -> Result<(), egglog::Error> {
        if !copied_params.insert((env_id, slot)) {
            return Ok(());
        }
        let pk = arena.param_key(env_id, slot);
        let slot_i = i64::from(slot);
        let pt = s.base_to_value(Ty(pk.ty.clone()));
        let pd = s.base_to_value(i64::from(pk.domain.bits()));
        let pb = s.base_to_value(pk.bounds);
        let ps = s.base_to_value(i64::from(crate::ir::stage(pk.domain)));
        s.set("param-type", (dst_env, slot_i), pt)?;
        s.set("param-domain", (dst_env, slot_i), pd)?;
        s.set("param-bounds", (dst_env, slot_i), pb)?;
        s.set("stage-of", (pd,), ps)?;
        Ok(())
    };

    let out = match arena.op(id) {
        Op::Absent => s.add("Absent", egglog::RawValues(vec![]))?,
        Op::Const(c) => {
            let v = s.base_to_value(Datum(c.clone()));
            s.add("Const", (v,))?
        }
        Op::Param(env_id, slot) => {
            let dst_env = get_env(s, *env_id, envs, env_rev)?;
            copy_param(s, *env_id, dst_env, *slot, copied_params)?;
            s.add("Param", (dst_env, i64::from(*slot)))?
        }
        Op::Integral(env_id, slot) => {
            let dst_env = get_env(s, *env_id, envs, env_rev)?;
            copy_param(s, *env_id, dst_env, *slot, copied_params)?;
            s.add("Integral", (dst_env, i64::from(*slot)))?
        }
        Op::Context(k) => s.add("Context", (code(*k),))?,
        Op::Unary(k, a) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            s.add("Unary", (code(*k), ea))?
        }
        Op::Binary(k, a, b) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let eb = export_seeded_to_search(
                arena,
                *b,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            s.add("Binary", (code(*k), ea, eb))?
        }
        Op::Ternary(k, a, b, c) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let eb = export_seeded_to_search(
                arena,
                *b,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let ec = export_seeded_to_search(
                arena,
                *c,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            s.add("Ternary", (code(*k), ea, eb, ec))?
        }
        Op::Quaternary(k, a, b, c, d) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let eb = export_seeded_to_search(
                arena,
                *b,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let ec = export_seeded_to_search(
                arena,
                *c,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let ed = export_seeded_to_search(
                arena,
                *d,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            s.add("Quaternary", (code(*k), ea, eb, ec, ed))?
        }
        Op::Choose(a, b, c) => {
            let ea = export_seeded_to_search(
                arena,
                *a,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let eb = export_seeded_to_search(
                arena,
                *b,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let ec = export_seeded_to_search(
                arena,
                *c,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            s.add("Choose", (ea, eb, ec))?
        }
        Op::Switch(x, xs) => {
            let ex = export_seeded_to_search(
                arena,
                *x,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let mut exs = Vec::with_capacity(xs.len());
            for &c in xs.iter() {
                exs.push(export_seeded_to_search(
                    arena,
                    c,
                    empty_facts,
                    s,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                )?);
            }
            let vec = s.container_to_value(VecContainer {
                do_rebuild: true,
                data: exs,
            });
            s.add("Switch", (ex, vec))?
        }
        Op::Items(xs) => {
            let mut exs = Vec::with_capacity(xs.len());
            for &c in xs.iter() {
                exs.push(export_seeded_to_search(
                    arena,
                    c,
                    empty_facts,
                    s,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                )?);
            }
            let vec = s.container_to_value(VecContainer {
                do_rebuild: true,
                data: exs,
            });
            s.add("Items", (vec,))?
        }
        Op::Pick(x, xs) => {
            let ex = export_seeded_to_search(
                arena,
                *x,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let mut exs = Vec::with_capacity(xs.len());
            for &c in xs.iter() {
                exs.push(export_seeded_to_search(
                    arena,
                    c,
                    empty_facts,
                    s,
                    memo,
                    envs,
                    env_rev,
                    copied_params,
                )?);
            }
            let vec = s.container_to_value(VecContainer {
                do_rebuild: true,
                data: exs,
            });
            s.add("Pick", (ex, vec))?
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
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let hi = export_seeded_to_search(
                arena,
                *end,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            s.add(
                "Index",
                (
                    i64::from(*scope),
                    i64::from(*binder),
                    lo,
                    hi,
                    *shared,
                    i64::from(*limit),
                ),
            )?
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
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let eb = export_seeded_to_search(
                arena,
                *body,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let ef = export_seeded_to_search(
                arena,
                *filter,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let ed = export_seeded_to_search(
                arena,
                *default,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            s.add("Fold", (code(*reducer), ej, eb, ef, ed))?
        }
        Op::Read {
            env,
            port,
            mode,
            index,
        } => {
            let dst_env = get_env(s, *env, envs, env_rev)?;
            let ei = export_seeded_to_search(
                arena,
                *index,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            s.add(
                "Read",
                (
                    dst_env,
                    i64::from(*port),
                    code(read_mode_to_name(*mode)),
                    ei,
                ),
            )?
        }
        Op::Neighbor(env) => {
            let dst_env = get_env(s, *env, envs, env_rev)?;
            s.add("Neighbor", (dst_env,))?
        }
        Op::Scan {
            env,
            port,
            direction,
            decay,
            body,
        } => {
            let dst_env = get_env(s, *env, envs, env_rev)?;
            let ed = export_seeded_to_search(
                arena,
                *decay,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let eb = export_seeded_to_search(
                arena,
                *body,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            s.add(
                "Scan",
                (dst_env, i64::from(*port), code(*direction), ed, eb),
            )?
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
            let dst_env = get_env(s, *env, envs, env_rev)?;
            let ej = export_seeded_to_search(
                arena,
                *index,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let ew = export_seeded_to_search(
                arena,
                *weight,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let es = export_seeded_to_search(
                arena,
                *shift,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            let ev = export_seeded_to_search(
                arena,
                *value,
                empty_facts,
                s,
                memo,
                envs,
                env_rev,
                copied_params,
            )?;
            s.add(
                "Tap",
                (
                    dst_env,
                    i64::from(*port),
                    code(read_mode_to_name(*mode)),
                    ej,
                    ew,
                    es,
                    ev,
                ),
            )?
        }
    };

    // Seed precomputed lattice facts from `ir::Arena` directly onto the e-class.
    let node_ty = arena.ty(id);
    let ty_val = s.base_to_value(Ty(node_ty.clone()));
    let stage_val = s.base_to_value(i64::from(arena.stage(id)));
    let band_val = s.base_to_value(arena.bounds(id));
    s.set("ty", (out,), ty_val)?;
    s.set("min-stage", (out,), stage_val)?;
    s.set("bounds", (out,), band_val)?;
    s.set("under", (empty_facts, out), band_val)?;
    match node_ty {
        Type::Float => {
            s.add("FloatTerm", (out,))?;
            s.add("RealTerm", (out,))?;
            s.add("Numeric", (out,))?;
            s.add("Scalar", (out,))?;
        }
        Type::Color => {
            s.add("ColorTerm", (out,))?;
            s.add("RealTerm", (out,))?;
            s.add("Numeric", (out,))?;
            s.add("Scalar", (out,))?;
        }
        Type::Int => {
            s.add("Numeric", (out,))?;
            s.add("Scalar", (out,))?;
        }
        Type::Bool => {
            s.add("Scalar", (out,))?;
        }
        _ => {}
    }
    if let Op::Const(c) = arena.op(id)
        && let Lit::Float(x) = c.value
        && !x.is_nan()
    {
        s.add("FloatLiteral", (out, f64::from(x)))?;
    }

    memo.insert(id, out);
    Ok(out)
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

fn settle_analyses(eg: &mut EGraph) -> bool {
    let mut any = false;
    loop {
        let t = equations::saturate(eg, "types");
        let r = equations::saturate(eg, "ranges");
        let s = equations::saturate(eg, "simplify");
        any |= t | r | s;
        if !s {
            break;
        }
    }
    any
}

const TERM_CONSTRUCTORS: &[&str] = &[
    "Const",
    "Param",
    "Integral",
    "Context",
    "Unary",
    "Binary",
    "Ternary",
    "Quaternary",
    "Choose",
    "Switch",
    "Items",
    "Pick",
    "Absent",
    "Index",
    "Fold",
    "Read",
    "Neighbor",
    "Scan",
    "Tap",
];

fn count_term_enodes(eg: &EGraph) -> usize {
    TERM_CONSTRUCTORS.iter().map(|name| eg.get_size(name)).sum()
}

struct BudgetState {
    fuel: usize,
    current_terms: usize,
    growth_cap: usize,
}

#[derive(Clone)]
struct BudgetScheduler {
    state: Arc<Mutex<BudgetState>>,
    priorities: Arc<Vec<(Value, i64)>>,
}

impl BudgetScheduler {
    fn priority_of(&self, val: Value) -> i64 {
        self.priorities
            .iter()
            .find_map(|&(v, p)| (v == val).then_some(p))
            .unwrap_or(i64::MAX)
    }
}

impl Scheduler for BudgetScheduler {
    fn filter_matches(&mut self, _rule: &str, _ruleset: &str, matches: &mut Matches) -> bool {
        let n = matches.match_size();
        if n == 0 {
            return true;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.fuel == 0 {
            return false;
        }

        let mut order: Vec<(i64, Value, Value, usize)> = Vec::with_capacity(n);
        for i in 0..n {
            let m = matches.get_match(i);
            let a = m.get_value("a");
            let b = m.get_value("b");
            let pref = self.priority_of(m.get_value("pref"));
            order.push((pref, a, b, i));
        }
        order.sort_unstable_by_key(|&(pref, a, b, _)| (pref, a, b));

        for (pref, _a, _b, idx) in order {
            if st.fuel == 0 {
                break;
            }
            if pref >= -1 && st.current_terms >= st.growth_cap {
                break;
            }
            matches.choose(idx);
            st.fuel -= 1;
        }
        st.fuel > 0
    }
}

/// Exact additive cost model matching `prices.egg` (stage weights, 16x for
/// transcendentals, zero for `Absent`/`Index`/`BodyEnv`, `Tap` skips index).
struct BodyCostModel;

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

impl CostModel<u128> for BodyCostModel {
    fn base_value_cost(&self, _egraph: &EGraph, _sort: &egglog::ArcSort, _value: Value) -> u128 {
        0
    }

    fn fold(&self, head: &str, children_cost: &[u128], head_cost: u128) -> u128 {
        if head == "Tap" {
            return children_cost
                .iter()
                .skip(4)
                .fold(head_cost, |acc, c| acc.combine(c));
        }
        children_cost
            .iter()
            .fold(head_cost, |acc, c| acc.combine(c))
    }

    fn enode_cost(&self, egraph: &EGraph, func: &Function, enode: &egglog::Enode<'_>) -> u128 {
        let name = func.name();
        if matches!(name, "Absent" | "Index" | "BodyEnv") {
            return 0;
        }
        let stage = checked(egraph.read(|db| db.lookup("min-stage", (enode.eclass,))))
            .map_or(0, |v| egraph.value_to_base::<i64>(v));
        let mut w = u128::from(stage_weight(stage));
        if matches!(name, "Unary" | "Binary")
            && let Some(&op_val) = enode.children.first()
        {
            let op_code = egraph.value_to_base::<i64>(op_val);
            if is_expensive_op(op_code) {
                w *= 16;
            }
        }
        w
    }
}

fn lit_i64(dag: &TermDag, id: TermId) -> i64 {
    match dag.get(id) {
        DagTerm::Lit(Literal::Int(n)) => *n,
        other => unreachable!("expected i64 literal in TermDag, got {other:?}"),
    }
}

fn lit_bool(dag: &TermDag, id: TermId) -> bool {
    match dag.get(id) {
        DagTerm::Lit(Literal::Bool(b)) => *b,
        other => unreachable!("expected bool literal in TermDag, got {other:?}"),
    }
}

fn reconstruct_env(dag: &TermDag, id: TermId, env_rev: &[EnvId]) -> EnvId {
    match dag.get(id) {
        DagTerm::App(head, children) if head == "BodyEnv" => {
            let idx = lit_i64(dag, children[0]) as usize;
            env_rev[idx]
        }
        other => unreachable!("expected BodyEnv in TermDag, got {other:?}"),
    }
}

fn reconstruct_vec_arena(
    arena: &mut Arena,
    dag: &TermDag,
    id: TermId,
    env_rev: &[EnvId],
    datums: &[Datum],
    cache: &mut HashMap<TermId, ArenaTermId>,
) -> Box<[ArenaTermId]> {
    match dag.get(id) {
        DagTerm::App(head, _) if head == "vec-empty" => Box::new([]),
        DagTerm::App(head, children) if head == "vec-of" => children
            .iter()
            .map(|&c| reconstruct_into_arena(arena, dag, c, env_rev, datums, cache))
            .collect(),
        other => unreachable!("expected vec term in TermDag, got {other:?}"),
    }
}

fn reconstruct_into_arena(
    arena: &mut Arena,
    dag: &TermDag,
    id: TermId,
    env_rev: &[EnvId],
    datums: &[Datum],
    cache: &mut HashMap<TermId, ArenaTermId>,
) -> ArenaTermId {
    if let Some(&existing) = cache.get(&id) {
        return existing;
    }
    let DagTerm::App(head, ch) = dag.get(id) else {
        unreachable!("expected constructor Term in TermDag")
    };
    let op = match head.as_str() {
        "Absent" => Op::Absent,
        "Const" => Op::Const(datums[lit_i64(dag, ch[0]) as usize].0.clone()),
        "Param" => Op::Param(
            reconstruct_env(dag, ch[0], env_rev),
            lit_i64(dag, ch[1]) as u32,
        ),
        "Integral" => Op::Integral(
            reconstruct_env(dag, ch[0], env_rev),
            lit_i64(dag, ch[1]) as u32,
        ),
        "Context" => Op::Context(Context::from(Name::at(lit_i64(dag, ch[0])))),
        "Unary" => {
            let a = reconstruct_into_arena(arena, dag, ch[1], env_rev, datums, cache);
            Op::Unary(Unary::from(Name::at(lit_i64(dag, ch[0]))), a)
        }
        "Binary" => {
            let a = reconstruct_into_arena(arena, dag, ch[1], env_rev, datums, cache);
            let b = reconstruct_into_arena(arena, dag, ch[2], env_rev, datums, cache);
            Op::Binary(Binary::from(Name::at(lit_i64(dag, ch[0]))), a, b)
        }
        "Ternary" => {
            let a = reconstruct_into_arena(arena, dag, ch[1], env_rev, datums, cache);
            let b = reconstruct_into_arena(arena, dag, ch[2], env_rev, datums, cache);
            let c = reconstruct_into_arena(arena, dag, ch[3], env_rev, datums, cache);
            Op::Ternary(Ternary::from(Name::at(lit_i64(dag, ch[0]))), a, b, c)
        }
        "Quaternary" => {
            let a = reconstruct_into_arena(arena, dag, ch[1], env_rev, datums, cache);
            let b = reconstruct_into_arena(arena, dag, ch[2], env_rev, datums, cache);
            let c = reconstruct_into_arena(arena, dag, ch[3], env_rev, datums, cache);
            let d = reconstruct_into_arena(arena, dag, ch[4], env_rev, datums, cache);
            Op::Quaternary(Quaternary::from(Name::at(lit_i64(dag, ch[0]))), a, b, c, d)
        }
        "Choose" => {
            let a = reconstruct_into_arena(arena, dag, ch[0], env_rev, datums, cache);
            let b = reconstruct_into_arena(arena, dag, ch[1], env_rev, datums, cache);
            let c = reconstruct_into_arena(arena, dag, ch[2], env_rev, datums, cache);
            Op::Choose(a, b, c)
        }
        "Switch" => {
            let x = reconstruct_into_arena(arena, dag, ch[0], env_rev, datums, cache);
            let xs = reconstruct_vec_arena(arena, dag, ch[1], env_rev, datums, cache);
            Op::Switch(x, xs)
        }
        "Items" => {
            let xs = reconstruct_vec_arena(arena, dag, ch[0], env_rev, datums, cache);
            Op::Items(xs)
        }
        "Pick" => {
            let x = reconstruct_into_arena(arena, dag, ch[0], env_rev, datums, cache);
            let xs = reconstruct_vec_arena(arena, dag, ch[1], env_rev, datums, cache);
            Op::Pick(x, xs)
        }
        "Index" => {
            let start = reconstruct_into_arena(arena, dag, ch[2], env_rev, datums, cache);
            let end = reconstruct_into_arena(arena, dag, ch[3], env_rev, datums, cache);
            Op::Index {
                scope: lit_i64(dag, ch[0]) as u32,
                binder: lit_i64(dag, ch[1]) as u32,
                start,
                end,
                shared: lit_bool(dag, ch[4]),
                limit: lit_i64(dag, ch[5]) as u32,
            }
        }
        "Fold" => {
            let index = reconstruct_into_arena(arena, dag, ch[1], env_rev, datums, cache);
            let body = reconstruct_into_arena(arena, dag, ch[2], env_rev, datums, cache);
            let filter = reconstruct_into_arena(arena, dag, ch[3], env_rev, datums, cache);
            let default = reconstruct_into_arena(arena, dag, ch[4], env_rev, datums, cache);
            Op::Fold {
                reducer: Reducer::from(Name::at(lit_i64(dag, ch[0]))),
                index,
                body,
                filter,
                default,
            }
        }
        "Read" => {
            let index = reconstruct_into_arena(arena, dag, ch[3], env_rev, datums, cache);
            Op::Read {
                env: reconstruct_env(dag, ch[0], env_rev),
                port: lit_i64(dag, ch[1]) as u32,
                mode: name_to_read_mode(Name::at(lit_i64(dag, ch[2]))),
                index,
            }
        }
        "Neighbor" => Op::Neighbor(reconstruct_env(dag, ch[0], env_rev)),
        "Scan" => {
            let decay = reconstruct_into_arena(arena, dag, ch[3], env_rev, datums, cache);
            let body = reconstruct_into_arena(arena, dag, ch[4], env_rev, datums, cache);
            Op::Scan {
                env: reconstruct_env(dag, ch[0], env_rev),
                port: lit_i64(dag, ch[1]) as u32,
                direction: Direction::from(Name::at(lit_i64(dag, ch[2]))),
                decay,
                body,
            }
        }
        "Tap" => {
            let index = reconstruct_into_arena(arena, dag, ch[3], env_rev, datums, cache);
            let weight = reconstruct_into_arena(arena, dag, ch[4], env_rev, datums, cache);
            let shift = reconstruct_into_arena(arena, dag, ch[5], env_rev, datums, cache);
            let value = reconstruct_into_arena(arena, dag, ch[6], env_rev, datums, cache);
            Op::Tap {
                env: reconstruct_env(dag, ch[0], env_rev),
                port: lit_i64(dag, ch[1]) as u32,
                mode: name_to_read_mode(Name::at(lit_i64(dag, ch[2]))),
                index,
                weight,
                shift,
                value,
            }
        }
        other => unreachable!("unexpected TermDag constructor {other}"),
    };
    let out = arena.intern(op);
    cache.insert(id, out);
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
