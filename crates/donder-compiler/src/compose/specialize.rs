//! Whole-show specialization budget, shortlist selection, and round-robin
//! candidate generation over `ir::Arena` and batched `search.egg`.
#[cfg(test)]
use crate::optimize::native;
use crate::{
    Compiler,
    equations::checked,
    ir::{EnvId, Op, TermId, facts, normalize},
    optimize::native::Datum,
    show::{Id, Table},
};
use donder_language::{
    ir::{Constant, Domain, Param},
    values::{Type, Value},
};
use egglog::{Value as Handle, prelude::*, sort::VecContainer};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const SHORTLIST_WIDTH: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ScalarVal {
    Int(i32),
    Float(u32),
}

impl ScalarVal {
    fn from_param_value(param: &Param, value: &Value) -> Option<Self> {
        if param.domain != Domain::PARAM {
            return None;
        }
        match (&param.ty, value) {
            (Type::Int, Value::Int(n)) => Some(Self::Int(*n)),
            (Type::Float, Value::Float(f)) if f.is_finite() => {
                let normalized = if *f == 0.0 { 0.0f32 } else { *f };
                Some(Self::Float(normalized.to_bits()))
            }
            _ => None,
        }
    }

    fn is_identity(self) -> bool {
        match self {
            Self::Int(0 | 1) => true,
            Self::Float(bits) => bits == 0.0f32.to_bits() || bits == 1.0f32.to_bits(),
            _ => false,
        }
    }

    fn to_value(self) -> Value {
        match self {
            Self::Int(n) => Value::Int(n),
            Self::Float(bits) => Value::Float(f32::from_bits(bits)),
        }
    }

    fn to_constant(self) -> Constant {
        match self {
            Self::Int(n) => Constant {
                ty: Type::Int,
                value: Value::Int(n),
            },
            Self::Float(bits) => Constant {
                ty: Type::Float,
                value: Value::Float(f32::from_bits(bits)),
            },
        }
    }
}

impl Ord for ScalarVal {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (*self, *other) {
            (Self::Int(a), Self::Int(b)) => a.cmp(&b),
            (Self::Float(a), Self::Float(b)) => f32::from_bits(a).total_cmp(&f32::from_bits(b)),
            (Self::Int(_), Self::Float(_)) => std::cmp::Ordering::Less,
            (Self::Float(_), Self::Int(_)) => std::cmp::Ordering::Greater,
        }
    }
}

impl PartialOrd for ScalarVal {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

type Pattern = Vec<(usize, ScalarVal)>;
type Merit = (u128, usize);

struct ShortlistEntry {
    pattern: Pattern,
    rows: Vec<usize>,
    #[cfg(test)]
    side: bool,
    index: usize,
}

struct SharedOption {
    mask: Option<Vec<usize>>,
    pattern: Pattern,
    rows: Vec<usize>,
    merit: Merit,
}

fn shortlist_patterns(
    params: &[Param],
    rows: &[Vec<Value>],
    ticks: &[u128],
    counts: &[usize],
) -> Vec<ShortlistEntry> {
    let mut joint_rows: HashMap<Pattern, BTreeSet<usize>> = HashMap::new();
    let mut tuple_rows: HashMap<Pattern, BTreeSet<usize>> = HashMap::new();
    let mut support: HashMap<(usize, ScalarVal), BTreeSet<usize>> = HashMap::new();

    for (row_idx, row) in rows.iter().enumerate() {
        let mut tuple_pat = Vec::new();
        let mut joint_pat = Vec::new();
        for (slot, (param, val)) in params.iter().zip(row.iter()).enumerate() {
            let Some(sv) = ScalarVal::from_param_value(param, val) else {
                continue;
            };
            tuple_pat.push((slot, sv));
            support.entry((slot, sv)).or_default().insert(row_idx);
            if sv.is_identity() {
                joint_pat.push((slot, sv));
            }
        }
        if !joint_pat.is_empty() {
            joint_rows.entry(joint_pat).or_default().insert(row_idx);
        }
        if !tuple_pat.is_empty() {
            tuple_rows.entry(tuple_pat).or_default().insert(row_idx);
        }
    }

    let mut common_by_rows: HashMap<Vec<usize>, Pattern> = HashMap::new();
    for (assignment, row_set) in support {
        let shared = row_set.len() > 1
            || (row_set.len() == 1
                && row_set
                    .first()
                    .is_some_and(|&r| counts.get(r).copied().unwrap_or(0) >= 2));
        if shared {
            let key: Vec<usize> = row_set.into_iter().collect();
            common_by_rows.entry(key).or_default().push(assignment);
        }
    }
    for pat in common_by_rows.values_mut() {
        pat.sort_unstable();
    }

    // Merge family-rank by (pattern, rows) with min rank: 0 = joint, 1 = common, 2 = tuple.
    let mut ranks: HashMap<(Pattern, Vec<usize>), u8> = HashMap::new();
    let mut record = |pat: Pattern, rs: Vec<usize>, rank: u8| {
        ranks
            .entry((pat, rs))
            .and_modify(|r| *r = (*r).min(rank))
            .or_insert(rank);
    };
    for (pat, row_set) in joint_rows {
        record(pat, row_set.into_iter().collect(), 0);
    }
    for (rs, pat) in common_by_rows {
        record(pat, rs, 1);
    }
    for (pat, row_set) in tuple_rows {
        record(pat, row_set.into_iter().collect(), 2);
    }

    let merit_of = |pat: &Pattern, rs: &[usize]| -> Merit {
        let exposure: u128 = rs
            .iter()
            .map(|&r| ticks.get(r).copied().unwrap_or(0))
            .fold(0u128, u128::saturating_add);
        (exposure, pat.len())
    };

    // Side false: rank 0 (joint identity patterns).
    let mut side_false: Vec<(Pattern, Vec<usize>, Merit)> = Vec::new();
    // Side true: rank 1 (common, grouped by mask) and rank 2 (tuple, ungrouped).
    let mut side_true_raw: Vec<SharedOption> = Vec::new();
    let mut group_priority: HashMap<Vec<usize>, Merit> = HashMap::new();

    for ((pat, rs), rank) in ranks {
        let merit = merit_of(&pat, &rs);
        match rank {
            0 => side_false.push((pat, rs, merit)),
            1 => {
                let mask: Vec<usize> = pat.iter().map(|&(k, _)| k).collect();
                group_priority
                    .entry(mask.clone())
                    .and_modify(|p| *p = (*p).max(merit))
                    .or_insert(merit);
                side_true_raw.push(SharedOption {
                    mask: Some(mask),
                    pattern: pat,
                    rows: rs,
                    merit,
                });
            }
            _ => side_true_raw.push(SharedOption {
                mask: None,
                pattern: pat,
                rows: rs,
                merit,
            }),
        }
    }

    side_false.sort_by(|a, b| Reverse(a.2).cmp(&Reverse(b.2)).then_with(|| a.0.cmp(&b.0)));

    side_true_raw.sort_by(|a, b| {
        let pa = a.mask.as_ref().and_then(|m| group_priority.get(m).copied());
        let pb = b.mask.as_ref().and_then(|m| group_priority.get(m).copied());
        // Some(merit) > None; higher priority first, then mask ascending, then merit descending, then pattern ascending.
        pb.cmp(&pa)
            .then_with(|| a.mask.cmp(&b.mask))
            .then_with(|| Reverse(a.merit).cmp(&Reverse(b.merit)))
            .then_with(|| a.pattern.cmp(&b.pattern))
    });

    let mut out = Vec::new();
    let mut taken_false: HashSet<Pattern> = HashSet::new();
    for (pat, rs, _) in side_false {
        if out.len() >= SHORTLIST_WIDTH {
            break;
        }
        if taken_false.insert(pat.clone()) {
            let idx = out.len();
            out.push(ShortlistEntry {
                pattern: pat,
                rows: rs,
                #[cfg(test)]
                side: false,
                index: idx,
            });
        }
    }

    let mut taken_true: HashSet<Pattern> = HashSet::new();
    let mut count_true = 0usize;
    for opt in side_true_raw {
        if count_true >= SHORTLIST_WIDTH {
            break;
        }
        if taken_true.insert(opt.pattern.clone()) {
            out.push(ShortlistEntry {
                pattern: opt.pattern,
                rows: opt.rows,
                #[cfg(test)]
                side: true,
                index: SHORTLIST_WIDTH + count_true,
            });
            count_true += 1;
        }
    }

    out
}

struct ClosedCall {
    handle: Handle,
    id: Id,
    slots: Handle,
    dark: Handle,
    site: Handle,
    vs: Handle,
    raw_args: Vec<Handle>,
    inputs: Handle,
    duration: u128,
    frequency: usize,
}

struct Family {
    key_id: Id,
    is_effect: bool,
    root: TermId,
    env: EnvId,
    env_h: Handle,
    arity: u32,
    calls: Vec<ClosedCall>,
    importance: (u128, Reverse<Id>),
}

#[derive(Clone)]
struct CompiledPattern {
    offers: Vec<Id>,
    keep: Vec<usize>,
}

struct MaskGroup {
    patterns: Vec<Pattern>,
    row_match: HashMap<usize, usize>,
    covered: BTreeSet<usize>,
    first_match: usize,
    compiled: Vec<Option<CompiledPattern>>,
}

enum Turn {
    Generic,
    Mask(MaskGroup),
}

impl Compiler {
    pub(crate) fn specialize(&mut self, fusion_count: u32, mut listing: Option<&mut String>) {
        // 1. Collect CloseCall -> Clip durations and frequencies.
        let mut closed_for_src: HashMap<Handle, Vec<Handle>> = HashMap::new();
        checked(self.db.eg.constructor_enodes("CloseCall", |row| {
            closed_for_src
                .entry(row.children[0])
                .or_default()
                .push(row.children[1]);
        }));

        let mut timing_dur: HashMap<Handle, u128> = HashMap::new();
        checked(self.db.eg.constructor_enodes("Timing", |row| {
            let dur = self.db.eg.value_to_base::<i64>(row.children[1]).max(0) as u128;
            timing_dur.insert(row.eclass, dur);
        }));
        let mut clip_ticks: HashMap<Handle, u128> = HashMap::new();
        let mut clip_counts: HashMap<Handle, usize> = HashMap::new();
        let mut clip_rows: Vec<(Handle, Handle)> = Vec::new();
        checked(self.db.eg.constructor_enodes("Clip", |row| {
            clip_rows.push((row.children[3], row.children[4]));
        }));
        for (src, timing) in clip_rows {
            let Some(closed_list) = closed_for_src.get(&src) else {
                continue;
            };
            let dur = timing_dur.get(&timing).copied().unwrap_or(0);
            for &closed in closed_list {
                *clip_ticks.entry(closed).or_insert(0) += dur;
                *clip_counts.entry(closed).or_insert(0) += 1;
            }
        }

        // 2. Collect all closed Invoke(Lambda, Slots, inputs) sites into families.
        let mut invoke_rows: Vec<(Handle, Handle, Handle, Handle)> = Vec::new();
        checked(self.db.eg.constructor_enodes("Invoke", |row| {
            invoke_rows.push((
                row.eclass,
                row.children[0],
                row.children[1],
                row.children[2],
            ));
        }));

        let mut slots_info: HashMap<Handle, (Handle, Handle, Handle)> = HashMap::new();
        checked(self.db.eg.constructor_enodes("Slots", |row| {
            slots_info.insert(
                row.eclass,
                (row.children[0], row.children[1], row.children[2]),
            );
        }));

        let mut placement_info: HashMap<Handle, (u128, bool)> = HashMap::new();
        checked(self.db.eg.constructor_enodes("Placement", |row| {
            let pixels = self.db.eg.value_to_base::<i64>(row.children[1]).max(1) as u128;
            let is_effect = self.db.eg.value_to_base::<bool>(row.children[3]);
            placement_info.insert(row.eclass, (pixels, is_effect));
        }));

        type FamilyEntry = (bool, TermId, EnvId, Handle, u32, Vec<ClosedCall>);
        let mut family_map: HashMap<Handle, FamilyEntry> = HashMap::new();
        let mut closed_sites_count = 0usize;

        for (invoke_h, func_h, argv_h, inputs_h) in invoke_rows {
            let Some(&(root, env, env_h, arity)) = self.show.lambda_bodies.get(&func_h) else {
                continue;
            };
            let Some(&(dark, site, vs)) = slots_info.get(&argv_h) else {
                continue;
            };
            let Some(&(pixels, is_effect)) = placement_info.get(&site) else {
                continue;
            };
            closed_sites_count += 1;
            let raw_args = self
                .db
                .eg
                .value_to_container::<VecContainer>(vs)
                .unwrap_or_else(|| unreachable!("closed call arguments"))
                .data
                .clone();
            let (duration, frequency) = if is_effect {
                (
                    clip_ticks
                        .get(&invoke_h)
                        .copied()
                        .unwrap_or(0)
                        .saturating_mul(pixels),
                    clip_counts.get(&invoke_h).copied().unwrap_or(0),
                )
            } else {
                (pixels, 1)
            };
            let key_h = if is_effect { func_h } else { invoke_h };
            let call = ClosedCall {
                handle: invoke_h,
                id: self.id(invoke_h),
                slots: argv_h,
                dark,
                site,
                vs,
                raw_args,
                inputs: inputs_h,
                duration,
                frequency,
            };
            family_map
                .entry(key_h)
                .or_insert_with(|| (is_effect, root, env, env_h, arity, Vec::new()))
                .5
                .push(call);
        }

        if closed_sites_count == 0 {
            self.index_executions();
            return;
        }

        // 3. Score & order families by importance descending.
        let mut repeat_cache: HashMap<TermId, u128> = HashMap::new();
        let mut families: Vec<Family> = family_map
            .into_iter()
            .map(|(key_h, (is_effect, root, env, env_h, arity, mut calls))| {
                // Match Set<ShowTerm> order (Value handle order == Id order for Invokes).
                calls.sort_unstable_by_key(|c| c.handle);
                let first_call_id = calls
                    .iter()
                    .map(|c| c.id)
                    .min()
                    .unwrap_or_else(|| unreachable!("empty family"));
                let total_dur = calls
                    .iter()
                    .map(|c| c.duration)
                    .fold(0u128, u128::saturating_add);
                let repeats = *repeat_cache
                    .entry(root)
                    .or_insert_with(|| facts::static_loop_repeats(&self.db.arena, root));
                let weight = total_dur.saturating_mul(1u128.saturating_add(repeats));
                Family {
                    key_id: self.id(key_h),
                    is_effect,
                    root,
                    env,
                    env_h,
                    arity,
                    calls,
                    importance: (weight, Reverse(first_call_id)),
                }
            })
            .collect();
        families.sort_by_key(|a| Reverse(a.importance));

        // 4. Budget & breadth allocation.
        let initial = ((32_768 / closed_sites_count).clamp(32, 512) >> fusion_count.min(31)).max(1);
        let log2_initial = initial.ilog2() as usize;
        let breadth = if families.len() == 1 {
            initial
        } else if families.len() >= log2_initial {
            2
        } else {
            8
        };

        let mut compiled_cache: HashMap<(TermId, EnvId, u32, Pattern), CompiledPattern> =
            HashMap::new();

        // Pre-compile all generic (empty-pattern) bodies across all families in one batch.
        let generic_jobs: Vec<(usize, Pattern)> =
            (0..families.len()).map(|fi| (fi, Vec::new())).collect();
        self.compile_jobs_batch(&families, &generic_jobs, &mut compiled_cache);

        // Process families in conservative budget waves so all patterns guaranteed
        // to be reached under the current budget share a single batched search.
        let mut remaining = initial;
        let mut idx = 0usize;
        while idx < families.len() {
            if remaining <= 1 {
                for family in &families[idx..] {
                    self.specialize_family(family, 1, None, &mut compiled_cache, None);
                }
                break;
            }
            let mut wave_plans: Vec<(usize, usize, Vec<Turn>)> = Vec::new();
            let mut pending_batch: Vec<(usize, Pattern)> = Vec::new();
            let mut queued: HashSet<(TermId, EnvId, u32, Pattern)> = HashSet::new();
            let mut wave_rem = remaining;
            let mut j = idx;
            while j < families.len() && wave_rem > 1 {
                let family = &families[j];
                let cap_lo = wave_rem.min(breadth);
                let generic = compiled_cache
                    .get(&(family.root, family.env, family.arity, Vec::new()))
                    .unwrap_or_else(|| unreachable!("missing precompiled generic pattern"))
                    .clone();
                let (sibling, turns) = self.prepare_turns(family, &generic);
                let guaranteed = (cap_lo - 1).saturating_sub(usize::from(sibling > 0));
                for pat in turns
                    .iter()
                    .filter_map(|t| match t {
                        Turn::Mask(g) => Some(g),
                        Turn::Generic => None,
                    })
                    .take(guaranteed)
                    .flat_map(|g| g.patterns.iter())
                {
                    let key = (family.root, family.env, family.arity, pat.clone());
                    if !compiled_cache.contains_key(&key) && queued.insert(key) {
                        pending_batch.push((j, pat.clone()));
                    }
                }
                wave_plans.push((j, sibling, turns));
                wave_rem /= cap_lo;
                j += 1;
            }
            if !pending_batch.is_empty() {
                self.compile_jobs_batch(&families, &pending_batch, &mut compiled_cache);
            }
            for (fi, sibling, turns) in wave_plans {
                let cap = if remaining <= 1 {
                    1
                } else {
                    remaining.min(breadth)
                };
                let admitted = self.specialize_family(
                    &families[fi],
                    cap,
                    Some((sibling, turns)),
                    &mut compiled_cache,
                    listing.as_deref_mut(),
                );
                if remaining > 1 {
                    remaining = (remaining / admitted.max(1)).max(1);
                }
            }
            idx = j;
        }

        self.index_executions();
    }

    fn compile_jobs_batch(
        &mut self,
        families: &[Family],
        jobs: &[(usize, Pattern)],
        cache: &mut HashMap<(TermId, EnvId, u32, Pattern), CompiledPattern>,
    ) {
        let mut prepared: Vec<(usize, Pattern, TermId, Vec<usize>)> = Vec::new();
        let mut seen: HashSet<(TermId, EnvId, u32, Pattern)> = HashSet::new();

        for (fi, pat) in jobs {
            let family = &families[*fi];
            let cache_key = (family.root, family.env, family.arity, pat.clone());
            if cache.contains_key(&cache_key) || !seen.insert(cache_key) {
                continue;
            }
            let env_len = self.db.arena.env_params(family.env).len();
            let (norm, keep) = if pat.is_empty() {
                let norm = normalize::normalize(&mut self.db.arena, family.root, true);
                (norm, (0..env_len).collect())
            } else {
                let mut subst = HashMap::with_capacity(pat.len());
                for &(slot, val) in pat {
                    let p = self.db.arena.intern(Op::Param(family.env, slot as u32));
                    let c = self.db.arena.intern(Op::Const(val.to_constant()));
                    subst.insert(p, c);
                }
                let sub = normalize::substitute(&mut self.db.arena, family.root, &subst);
                let norm = normalize::normalize(&mut self.db.arena, sub, true);
                let live = facts::live_slots(&self.db.arena, norm);
                let keep = (0..env_len).filter(|i| live.contains(i)).collect();
                (norm, keep)
            };
            prepared.push((*fi, pat.clone(), norm, keep));
        }

        if prepared.is_empty() {
            return;
        }

        let norm_roots: Vec<TermId> = prepared.iter().map(|(_, _, norm, _)| *norm).collect();
        let selected_roots = self.db.optimize_bodies(&norm_roots);

        for ((fi, pat, _, keep), selected) in prepared.into_iter().zip(selected_roots) {
            let family = &families[fi];
            let choices = self
                .db
                .place_selected(selected, family.env, family.arity, &keep);

            let keep_handle = checked(self.db.eg.update(|mut db| {
                let data: Vec<Handle> = keep.iter().map(|&k| db.base_to_value(k as i64)).collect();
                Ok(db.container_to_value(VecContainer {
                    do_rebuild: false,
                    data,
                }))
            }));

            let mut offers = Vec::with_capacity(choices.len());
            for choice in choices {
                let root_tok = checked(self.db.eg.update(|mut db| {
                    let tok =
                        db.base_to_value(Datum::new(Value::Int(choice.slots.term().0 as i32)));
                    db.add("Const", (tok,))
                }));
                let local = choice.facts.local_literals;
                let id = self.add(
                    Table::Execute,
                    (
                        root_tok,
                        family.env_h,
                        i64::from(family.arity),
                        keep_handle,
                        local,
                    ),
                );
                self.show.functions.entry(id).or_insert(choice);
                offers.push(id);
            }

            let cache_key = (family.root, family.env, family.arity, pat);
            cache.insert(cache_key, CompiledPattern { offers, keep });
        }
    }

    fn compile_patterns_batch(
        &mut self,
        family: &Family,
        patterns: &[&Pattern],
        cache: &mut HashMap<(TermId, EnvId, u32, Pattern), CompiledPattern>,
    ) {
        let mut prepared: Vec<(Pattern, TermId, Vec<usize>)> = Vec::new();
        let mut seen: HashSet<Pattern> = HashSet::new();
        let env_len = self.db.arena.env_params(family.env).len();

        for &pat in patterns {
            let cache_key = (family.root, family.env, family.arity, pat.clone());
            if cache.contains_key(&cache_key) || !seen.insert(pat.clone()) {
                continue;
            }
            let (norm, keep) = if pat.is_empty() {
                let norm = normalize::normalize(&mut self.db.arena, family.root, true);
                (norm, (0..env_len).collect())
            } else {
                let mut subst = HashMap::with_capacity(pat.len());
                for &(slot, val) in pat {
                    let p = self.db.arena.intern(Op::Param(family.env, slot as u32));
                    let c = self.db.arena.intern(Op::Const(val.to_constant()));
                    subst.insert(p, c);
                }
                let sub = normalize::substitute(&mut self.db.arena, family.root, &subst);
                let norm = normalize::normalize(&mut self.db.arena, sub, true);
                let live = facts::live_slots(&self.db.arena, norm);
                let keep = (0..env_len).filter(|i| live.contains(i)).collect();
                (norm, keep)
            };
            prepared.push((pat.clone(), norm, keep));
        }

        if prepared.is_empty() {
            return;
        }

        let norm_roots: Vec<TermId> = prepared.iter().map(|(_, norm, _)| *norm).collect();
        let selected_roots = self.db.optimize_bodies(&norm_roots);

        for ((pat, _, keep), selected) in prepared.into_iter().zip(selected_roots) {
            let choices = self
                .db
                .place_selected(selected, family.env, family.arity, &keep);

            let keep_handle = checked(self.db.eg.update(|mut db| {
                let data: Vec<Handle> = keep.iter().map(|&k| db.base_to_value(k as i64)).collect();
                Ok(db.container_to_value(VecContainer {
                    do_rebuild: false,
                    data,
                }))
            }));

            let mut offers = Vec::with_capacity(choices.len());
            for choice in choices {
                let root_tok = checked(self.db.eg.update(|mut db| {
                    let tok =
                        db.base_to_value(Datum::new(Value::Int(choice.slots.term().0 as i32)));
                    db.add("Const", (tok,))
                }));
                let local = choice.facts.local_literals;
                let id = self.add(
                    Table::Execute,
                    (
                        root_tok,
                        family.env_h,
                        i64::from(family.arity),
                        keep_handle,
                        local,
                    ),
                );
                self.show.functions.entry(id).or_insert(choice);
                offers.push(id);
            }

            let cache_key = (family.root, family.env, family.arity, pat);
            cache.insert(cache_key, CompiledPattern { offers, keep });
        }
    }

    fn build_witness(&mut self, is_effect: bool, calls: &[Id]) -> Id {
        if is_effect {
            let packed = self.pack(calls.iter().copied());
            self.add(Table::Calls, (packed,))
        } else {
            *calls
                .first()
                .unwrap_or_else(|| unreachable!("empty operator witness"))
        }
    }

    fn prepare_turns(&self, family: &Family, generic: &CompiledPattern) -> (usize, Vec<Turn>) {
        // Lazy generic sibling probe: only call infer() if strictly cheaper in simple_score.
        let mut sibling = 0usize;
        let mut best_score = self.show.functions[&generic.offers[0]].simple_score(&self.db.eg);
        for (i, &exec_id) in generic.offers.iter().enumerate().skip(1) {
            let score = self.show.functions[&exec_id].simple_score(&self.db.eg);
            if score < best_score && self.show.functions[&exec_id].infer(&self.db.eg).is_ok() {
                sibling = i;
                best_score = score;
            }
        }

        // Shortlist and group patterns by mask.
        let params = self.db.params(family.env);
        let rows: Vec<Vec<Value>> = family.calls.iter().map(|c| self.db.values(c.vs)).collect();
        let ticks: Vec<u128> = family.calls.iter().map(|c| c.duration).collect();
        let counts: Vec<usize> = family.calls.iter().map(|c| c.frequency).collect();
        let shortlisted = shortlist_patterns(&params, &rows, &ticks, &counts);

        let mut by_mask: BTreeMap<Vec<usize>, MaskGroup> = BTreeMap::new();
        for entry in shortlisted {
            let mask: Vec<usize> = entry.pattern.iter().map(|&(k, _)| k).collect();
            let group = by_mask.entry(mask).or_insert_with(|| MaskGroup {
                patterns: Vec::new(),
                row_match: HashMap::new(),
                covered: BTreeSet::new(),
                first_match: usize::MAX,
                compiled: Vec::new(),
            });
            group.first_match = group.first_match.min(entry.index);
            let pat_idx = group.patterns.len();
            for r in entry.rows {
                group.covered.insert(r);
                group.row_match.insert(r, pat_idx);
            }
            group.patterns.push(entry.pattern);
            group.compiled.push(None);
        }

        let mut mask_groups: Vec<MaskGroup> = by_mask.into_values().collect();
        mask_groups.sort_by_key(|g| {
            let exposure: u128 = g
                .covered
                .iter()
                .map(|&r| ticks[r])
                .fold(0u128, u128::saturating_add);
            (Reverse(exposure), g.first_match)
        });

        let mut turns: Vec<Turn> = Vec::with_capacity(mask_groups.len() + 1);
        if sibling > 0 {
            turns.push(Turn::Generic);
            turns.extend(mask_groups.into_iter().map(Turn::Mask));
        } else {
            turns.extend(mask_groups.into_iter().map(Turn::Mask));
            turns.push(Turn::Generic);
        }

        (sibling, turns)
    }

    fn specialize_family(
        &mut self,
        family: &Family,
        cap: usize,
        planned: Option<(usize, Vec<Turn>)>,
        cache: &mut HashMap<(TermId, EnvId, u32, Pattern), CompiledPattern>,
        mut listing: Option<&mut String>,
    ) -> usize {
        let generic = cache
            .get(&(family.root, family.env, family.arity, Vec::new()))
            .unwrap_or_else(|| unreachable!("missing precompiled generic pattern"))
            .clone();
        let base_exec = *generic
            .offers
            .first()
            .unwrap_or_else(|| unreachable!("missing generic placement"));
        let base_exec_h = self.term(base_exec);

        let base_calls: Vec<Id> = family
            .calls
            .iter()
            .map(|call| self.add(Table::Invoke, (base_exec_h, call.slots, call.inputs)))
            .collect();
        let base_witness = self.build_witness(family.is_effect, &base_calls);
        let base_witness_h = self.term(base_witness);

        if family.is_effect {
            checked(self.db.eg.update(|mut db| {
                for (i, call) in family.calls.iter().enumerate() {
                    db.add("Position", (call.handle, base_witness_h, i as i64))?;
                }
                Ok(())
            }));
        } else {
            let orig_h = family
                .calls
                .first()
                .unwrap_or_else(|| unreachable!("empty operator family"))
                .handle;
            checked(
                self.db
                    .eg
                    .update(|mut db| db.add("Equivalent", (orig_h, base_witness_h))),
            );
        }

        if cap <= 1 {
            return 1;
        }

        let (sibling, mut turns) = planned.unwrap_or_else(|| self.prepare_turns(family, &generic));

        // Batch-compile any remaining round-0 mask turns not yet compiled by the wave.
        let expected_masks = (cap - 1).saturating_sub(usize::from(sibling > 0));
        let upfront: Vec<&Pattern> = turns
            .iter()
            .filter_map(|t| match t {
                Turn::Mask(g) => Some(g),
                Turn::Generic => None,
            })
            .take(expected_masks)
            .flat_map(|g| g.patterns.iter())
            .collect();
        if !upfront.is_empty() {
            self.compile_patterns_batch(family, &upfront, cache);
        }

        let mut seen: HashSet<Id> = HashSet::new();
        seen.insert(base_witness);
        let mut max_rounds = generic.offers.len().saturating_sub(1);
        let mut r = 0usize;

        loop {
            for turn in &mut turns {
                if seen.len() >= cap {
                    break;
                }
                let witness = match turn {
                    Turn::Generic => {
                        let idx = if r == 0 {
                            sibling.max(1)
                        } else if sibling == r + 1 {
                            1
                        } else {
                            r + 1
                        };
                        if let Some(&exec_id) = generic.offers.get(idx) {
                            let exec_h = self.term(exec_id);
                            let calls: Vec<Id> = family
                                .calls
                                .iter()
                                .map(|c| self.add(Table::Invoke, (exec_h, c.slots, c.inputs)))
                                .collect();
                            self.build_witness(family.is_effect, &calls)
                        } else {
                            base_witness
                        }
                    }
                    Turn::Mask(group) => {
                        if group.compiled.iter().any(Option::is_none) {
                            let missing: Vec<&Pattern> = group.patterns.iter().collect();
                            self.compile_patterns_batch(family, &missing, cache);
                            for (pat_idx, pat) in group.patterns.iter().enumerate() {
                                if group.compiled[pat_idx].is_none() {
                                    if !pat.is_empty()
                                        && let Some(out) = listing.as_deref_mut()
                                    {
                                        use std::fmt::Write;
                                        let assignments: Vec<(usize, Value)> =
                                            pat.iter().map(|&(k, v)| (k, v.to_value())).collect();
                                        let _ = writeln!(
                                            out,
                                            "specialization {} {assignments:?}",
                                            family.key_id
                                        );
                                    }
                                    let compiled = cache
                                        .get(&(family.root, family.env, family.arity, pat.clone()))
                                        .unwrap_or_else(|| unreachable!("missing compiled pattern"))
                                        .clone();
                                    max_rounds = max_rounds.max(compiled.offers.len());
                                    group.compiled[pat_idx] = Some(compiled);
                                }
                            }
                        }
                        let mut calls = Vec::with_capacity(family.calls.len());
                        for (row_idx, call) in family.calls.iter().enumerate() {
                            if let Some(&pat_idx) = group.row_match.get(&row_idx) {
                                let compiled = group.compiled[pat_idx]
                                    .as_ref()
                                    .unwrap_or_else(|| unreachable!("compiled pattern"));
                                let exec_id = compiled
                                    .offers
                                    .get(r)
                                    .copied()
                                    .unwrap_or_else(|| compiled.offers[0]);
                                let exec_h = self.term(exec_id);
                                let projected_data: Vec<Handle> =
                                    compiled.keep.iter().map(|&k| call.raw_args[k]).collect();
                                let projected_vs = self.db.eg.container_to_value(VecContainer {
                                    do_rebuild: false,
                                    data: projected_data,
                                });
                                let slots_id =
                                    self.add(Table::Slots, (call.dark, call.site, projected_vs));
                                let slots_h = self.term(slots_id);
                                calls.push(self.add(Table::Invoke, (exec_h, slots_h, call.inputs)));
                            } else {
                                calls.push(base_calls[row_idx]);
                            }
                        }
                        self.build_witness(family.is_effect, &calls)
                    }
                };
                if seen.insert(witness) {
                    let wit_h = self.term(witness);
                    checked(
                        self.db
                            .eg
                            .update(|mut db| db.add("Equivalent", (base_witness_h, wit_h))),
                    );
                }
            }
            r += 1;
            if seen.len() >= cap || r >= cap.min(max_rounds) {
                break;
            }
        }

        seen.len()
    }
}

#[cfg(test)]
impl crate::lower::Database {
    pub(crate) fn mask(&self, p: crate::lower::PatternId) -> Vec<usize> {
        self.assignments(p).into_iter().map(|(k, _)| k).collect()
    }

    pub(crate) fn patterns<'a>(
        &mut self,
        env: EnvId,
        rows: impl IntoIterator<Item = impl IntoIterator<Item = &'a Value>>,
        ticks: &[u128],
        uses: &[usize],
    ) -> Vec<(crate::lower::PatternId, Vec<usize>, bool)> {
        let params = self.params(env);
        let rows: Vec<Vec<Value>> = rows
            .into_iter()
            .map(|row| row.into_iter().cloned().collect())
            .collect();
        assert_eq!(rows.len(), uses.len());
        let entries = shortlist_patterns(&params, &rows, ticks, uses);
        entries
            .into_iter()
            .map(|entry| {
                let pat = entry
                    .pattern
                    .into_iter()
                    .map(|(k, v)| (k, v.to_constant()))
                    .collect();
                let p = self.intern_test_pattern(pat);
                (p, entry.rows, entry.side)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::show::Table;
    use donder_language::values::Value;
    use std::collections::HashMap;
    const WIDTH: usize = 8;

    #[test]
    fn a_thousand_identity_combinations_have_bounded_deterministic_search() {
        use donder_language::{
            ir::{Domain, Param},
            values::Type,
        };
        let mut db = Compiler::default().db;
        let env = db.local(&std::array::from_fn::<_, 10, _>(|_| Param {
            ty: Type::Int,
            domain: Domain::PARAM,
            range: Some((0., 1.)),
        }));
        native::saturate(&mut db.eg, "describe");
        let mut patterns = (0..1000)
            .map(|i| {
                (0..10)
                    .map(|bit| Value::Int((i >> bit) & 1))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let mut ticks = vec![1; patterns.len()];
        ticks[999] = 50;
        let shortlist =
            |db: &mut crate::lower::Database, patterns: &[Vec<Value>], ticks: &[u128]| {
                let choices = db.patterns(env, patterns, ticks, &[1; 1000]);
                assert_eq!(choices.len(), 2 * WIDTH);
                for (p, rows, _) in &choices {
                    for &i in rows {
                        for (k, scalar) in db.assignments(*p) {
                            assert_eq!(patterns[i][k], scalar);
                        }
                    }
                }
                choices.into_iter().map(|(p, _, _)| p).collect::<Vec<_>>()
            };
        let chosen = shortlist(&mut db, &patterns, &ticks);
        assert_eq!(
            db.assignments(chosen[0])
                .into_iter()
                .map(|v| v.1)
                .collect::<Vec<_>>(),
            patterns[999]
        );
        let mut columns = HashMap::new();
        for pattern in &chosen[WIDTH..] {
            *columns.entry(db.mask(*pattern)).or_insert(0) += 1;
        }
        assert!(columns.values().all(|&count| count == 2));
        patterns.reverse();
        ticks.reverse();
        assert_eq!(chosen, shortlist(&mut db, &patterns, &ticks));
    }

    #[test]
    fn specialization_never_captures_time_or_live_handles() {
        use donder_language::{
            ir::{Domain, Param},
            values::Type,
        };
        let mut db = Compiler::default().db;
        let env = db.local(
            &[Domain::TIME, Domain::INPUT, Domain::PARAM].map(|domain| Param {
                ty: Type::Int,
                domain,
                range: Some((0., 1.)),
            }),
        );
        native::saturate(&mut db.eg, "describe");
        let row = [Value::Int(0), Value::Int(1), Value::Int(1)];
        let matches = db.patterns(env, [&row], &[1], &[1]);
        assert!(!matches.is_empty());
        for (assignment, _, _) in matches {
            assert_eq!(db.assignments(assignment), [(2, Value::Int(1))]);
        }
    }

    #[test]
    fn joint_substitution_preserves_the_other_arguments_of_each_call() {
        use crate::show::Binding;
        let d = donder_frontend::check_script(
            "effect Stripe { param n: int in 1..30; param gain: float in 0.0..1.0; sample { rgb(pixel.index % n, time * gain, 0.0) } }"
        ).unwrap().script.into_definitions().remove(0);
        let mut m = Compiler::default();
        let mut clips = vec![];
        let mut calls = vec![];
        for (i, n) in [3, 3, 4, 4].into_iter().enumerate() {
            let call = d
                .invoke(
                    vec![Value::Int(n), Value::Float([0.25, 0.75][i % 2])],
                    Box::default(),
                )
                .unwrap();
            let app = m.apply(
                Binding {
                    invocation: &call,
                    constants: Default::default(),
                    live: vec![],
                },
                None,
                vec![],
            );
            let at = m.add(Table::Timing, (i as i64, 1i64));
            let empty = m.pack([]);
            clips.push(m.add(
                Table::Clip,
                (i as i64, -1i64, false, m.term(app), m.term(at), empty),
            ));
            calls.push(app);
        }
        let layer = m.layer(0, true, clips.iter().copied());
        m.root(layer, clips);
        m.saturate(None);
        let (class, _) = m.projection(calls[0]).unwrap();
        for (i, &app) in calls.iter().enumerate() {
            assert_eq!(m.projection(app), Some((class, i)));
        }
        let tuple = m
            .members(class)
            .iter()
            .map(|&id| m.node(id))
            .find(|t| {
                let f = |i: usize| m.node(t.children[i]).children[0];
                f(0) == f(1)
                    && f(2) == f(3)
                    && f(0) != f(2)
                    && t.children.iter().all(|&id| m.slots(id).1.len() == 1)
            })
            .unwrap();
        for (i, &id) in tuple.children.iter().enumerate() {
            assert_eq!(m.slots(id).1[0], Value::Float([0.25, 0.75][i % 2]));
        }
        assert!(
            m.show
                .functions
                .values()
                .all(|t| t.demand.get().is_none() && t.encoded.get().is_none())
        );
    }

    #[test]
    fn different_arguments_share_a_nonidentity_partial_application() {
        use donder_frontend::check_script;
        let d=check_script("effect Stripe { param n: int in 1..30; param gain: float in 0.0..1.0; sample { rgb(pixel.index % n, time * gain, 0.0) } }").unwrap().script.into_definitions().remove(0);
        let mut templates = Compiler::default();
        let mut args = vec![];
        for gain in [0.25, 0.75] {
            let inv = d
                .invoke(vec![Value::Int(3), Value::Float(gain)], Box::default())
                .unwrap();
            let (_, input) = templates.db.input(
                crate::show::Binding {
                    invocation: &inv,
                    constants: Default::default(),
                    live: vec![],
                },
                &[],
            );
            let call = templates.db.bound(input);
            args.push(templates.db.closed(call));
        }
        assert_eq!(args[0].0, args[1].0);
        let key = args[0].0;
        let options =
            templates
                .db
                .patterns(key.env, args.iter().map(|(_, xs)| xs), &[5, 6], &[1, 1]);
        let (p, rows, extra) = options.iter().find(|(_, rows, _)| rows.len() == 2).unwrap();
        assert!(*extra);
        assert_eq!(rows, &[0, 1]);
        assert_eq!(templates.db.assignments(*p).len(), 1);
        let initial = templates.db.params(key.env).len();
        let variant = templates.db.implementations(key, Some(*p));
        assert!(!variant.is_empty());
        for c in &variant {
            assert_eq!(c.slots.params.len(), initial - 1);
        }
        let complete = options
            .iter()
            .find(|(p, rows, _)| templates.db.assignments(*p).len() == initial && rows == &[0])
            .unwrap();
        let terms = templates.db.implementations(key, Some(complete.0));
        assert!(!terms.is_empty());
        // Saturation must not visit cost rules or write programs, even
        // for a fully closed application with concrete arguments.
        assert!(
            terms
                .iter()
                .all(|t| t.demand.get().is_none() && t.encoded.get().is_none())
        );
        let winner = crate::vm::cost::standalone::minimum(&mut templates.db.eg, &terms).unwrap();
        assert!(
            terms
                .iter()
                .all(|t| t.demand.get().is_some() && t.encoded.get().is_none())
        );
        winner.program(&templates.db.eg);
        assert_eq!(
            terms.iter().filter(|t| t.encoded.get().is_some()).count(),
            1
        );
        assert!(terms.iter().all(|c| c.slots.params.is_empty()));
    }
}
