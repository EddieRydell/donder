//! Whole-show specialization budget, shortlist selection, and round-robin
//! candidate generation over `TermStore` and batched `oatlog` search.
use crate::{
    Compiler,
    database::CompiledKey,
    show::{ArgListId, Id, ShowNode},
};
use donder_esat::{
    engine::{Env, SearchInterner, Term, Theory},
    runtime::{Applied, EclassProvider, Relation},
};
use donder_language::{
    Shared,
    ir::{Constant, Domain, Param},
    surface::DeclarationKind,
    values::{Color, Type, Value},
};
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

#[cfg(test)]
fn shortlist_patterns<V>(
    params: &[Param],
    live_slots: Option<&[usize]>,
    rows: &[&[V]],
    ticks: &[u128],
    counts: &[usize],
    value_of: impl Fn(&V) -> &Value,
) -> Vec<ShortlistEntry> {
    shortlist_patterns_via_theory(None, params, live_slots, rows, ticks, counts, value_of)
}

fn shortlist_patterns_via_theory<V>(
    theory_ctx: Option<(&mut Theory, &mut SearchInterner, Applied<Term>)>,
    params: &[Param],
    live_slots: Option<&[usize]>,
    rows: &[&[V]],
    ticks: &[u128],
    counts: &[usize],
    value_of: impl Fn(&V) -> &Value,
) -> Vec<ShortlistEntry> {
    let mut joint_rows: HashMap<Pattern, BTreeSet<usize>> = HashMap::new();
    let mut tuple_rows: HashMap<Pattern, BTreeSet<usize>> = HashMap::new();
    let mut support: HashMap<(usize, ScalarVal), BTreeSet<usize>> = HashMap::new();

    for (row_idx, row) in rows.iter().enumerate() {
        let mut tuple_pat = Vec::new();
        let mut joint_pat = Vec::new();
        let mut visit = |slot: usize| {
            let Some(param) = params.get(slot) else {
                return;
            };
            let Some(val) = row.get(slot) else {
                return;
            };
            let Some(sv) = ScalarVal::from_param_value(param, value_of(val)) else {
                return;
            };
            tuple_pat.push((slot, sv));
            support.entry((slot, sv)).or_default().insert(row_idx);
            if sv.is_identity() {
                joint_pat.push((slot, sv));
            }
        };
        if let Some(slots) = live_slots {
            for &slot in slots {
                visit(slot);
            }
        } else {
            for slot in 0..params.len().min(row.len()) {
                visit(slot);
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
    if let Some((theory, interner, body_root)) = theory_ctx
        && side_false.len() > SHORTLIST_WIDTH
    {
        side_false.sort_by(|a, b| a.0.cmp(&b.0));
        theory.checkpoint();
        theory.set_limit_hot_pattern(SHORTLIST_WIDTH);
        theory.set_min_score_hot_pattern(None);
        let canon = theory.find(body_root);
        for (pat_id, (pat, rs, _)) in side_false.iter().enumerate() {
            let width = pat.len() as i64;
            for &r in rs {
                let t = ticks.get(r).copied().unwrap_or(0).min(i64::MAX as u128) as i64;
                theory.insert_pattern_use((canon, pat_id as i64, width, r as i64, t));
            }
        }
        theory.canonicalize(interner);
        let canon_id = theory.uf.term_.find_root_imm(canon.id);
        let mut hot_ids: Vec<usize> = theory
            .hot_pattern_
            .iter_all()
            .filter_map(|(b, pat_id, _width)| {
                (theory.uf.term_.find_root_imm(b.id) == canon_id).then_some(pat_id as usize)
            })
            .collect();
        theory.rollback();
        hot_ids.sort_by(|&a, &b| {
            Reverse(side_false[a].2)
                .cmp(&Reverse(side_false[b].2))
                .then_with(|| a.cmp(&b))
        });
        for pat_id in hot_ids {
            if out.len() >= SHORTLIST_WIDTH {
                break;
            }
            let (pat, rs, _) = &side_false[pat_id];
            if taken_false.insert(pat.clone()) {
                let idx = out.len();
                out.push(ShortlistEntry {
                    pattern: pat.clone(),
                    rows: rs.clone(),
                    #[cfg(test)]
                    side: false,
                    index: idx,
                });
            }
        }
    } else {
        side_false.sort_by(|a, b| Reverse(a.2).cmp(&Reverse(b.2)).then_with(|| a.0.cmp(&b.0)));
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
    id: Id,
    slots: Id,
    dark: Option<Color>,
    black_ports: Box<[donder_runtime::builder::PortBlack]>,
    finite_nonneg: bool,
    site: Id,
    args: ArgListId,
    inputs: Box<[Id]>,
    duration: u128,
    frequency: usize,
}

struct Family {
    key_id: Id,
    is_effect: bool,
    root: Applied<Term>,
    env: Env,
    arity: u32,
    finite_nonneg: bool,
    calls: Vec<ClosedCall>,
    importance: (u128, Reverse<Id>),
}

#[derive(Clone)]
struct CompiledPattern {
    offers: Vec<(Id, Shared<[usize]>)>,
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
        let mut closed_for_src: HashMap<Id, Vec<Id>> = HashMap::new();
        for &(src, closed) in &self.show.close_calls {
            closed_for_src.entry(src).or_default().push(closed);
        }

        let mut clip_ticks: HashMap<Id, u128> = HashMap::new();
        let mut clip_counts: HashMap<Id, usize> = HashMap::new();
        let node_count = self.node_count();
        for i in 0..node_count {
            let ShowNode::Clip { app, timing, .. } = self.raw_node(Id::from(i)) else {
                continue;
            };
            let Some(closed_list) = closed_for_src.get(app) else {
                continue;
            };
            let dur = match self.raw_node(*timing) {
                ShowNode::Timing(_, d) => u128::from(*d),
                _ => 0,
            };
            for &closed in closed_list {
                *clip_ticks.entry(closed).or_insert(0) += dur;
                *clip_counts.entry(closed).or_insert(0) += 1;
            }
        }

        // 2. Collect all closed Invoke(Lambda, Slots, inputs) sites into families.
        type FamilyEntry = (bool, Applied<Term>, Env, u32, Vec<ClosedCall>);
        let mut family_map: HashMap<Id, FamilyEntry> = HashMap::new();
        let mut closed_sites_count = 0usize;

        for i in 0..node_count {
            let invoke_id = Id::from(i);
            let ShowNode::Invoke {
                func,
                argv,
                signals,
            } = self.raw_node(invoke_id)
            else {
                continue;
            };
            let ShowNode::Lambda {
                root: Some(root),
                env,
                ports: arity,
            } = *self.raw_node(*func)
            else {
                continue;
            };
            let ShowNode::Slots {
                dark,
                ref black_ports,
                finite_nonneg,
                site,
                args,
            } = *self.raw_node(*argv)
            else {
                continue;
            };
            let black_ports = black_ports.clone();
            let ShowNode::Placement {
                pixel_count, kind, ..
            } = *self.raw_node(site)
            else {
                continue;
            };
            let pixels = pixel_count.unwrap_or(1).max(1) as u128;
            let is_effect = kind == DeclarationKind::Effect;
            closed_sites_count += 1;
            let (duration, frequency) = if is_effect {
                (
                    clip_ticks
                        .get(&invoke_id)
                        .copied()
                        .unwrap_or(0)
                        .saturating_mul(pixels),
                    clip_counts.get(&invoke_id).copied().unwrap_or(0),
                )
            } else {
                (pixels, 1)
            };
            let key_id = if is_effect { *func } else { invoke_id };
            let call = ClosedCall {
                id: invoke_id,
                slots: *argv,
                dark,
                black_ports,
                finite_nonneg,
                site,
                args,
                inputs: signals.clone(),
                duration,
                frequency,
            };
            family_map
                .entry(key_id)
                .or_insert_with(|| (is_effect, root, env, arity, Vec::new()))
                .4
                .push(call);
        }

        if closed_sites_count == 0 {
            return;
        }

        // 3. Score & order families by importance descending.
        let mut repeat_cache: HashMap<Applied<Term>, u128> = HashMap::new();
        let mut families: Vec<Family> = family_map
            .into_iter()
            .map(|(key_id, (is_effect, root, env, arity, mut calls))| {
                calls.sort_unstable_by_key(|c| c.id);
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
                    .or_insert_with(|| self.db.store.static_loop_repeats(root));
                let weight = total_dur.saturating_mul(1u128.saturating_add(repeats));
                let finite_nonneg = calls.iter().all(|c| c.finite_nonneg);
                Family {
                    key_id,
                    is_effect,
                    root,
                    env,
                    arity,
                    finite_nonneg,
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

        let mut compiled_cache: HashMap<(Applied<Term>, Env, u32, Pattern), CompiledPattern> =
            HashMap::new();

        // Pre-compile all generic (empty-pattern) bodies across all families in one
        // whole-show in-place saturation pass while pooling `ClipExposure` -> `BodyExposure`
        // across any bodies that unify inside `oatlog`.
        let pooled_weights = self.compile_generic_families(&families, &mut compiled_cache);
        for (family, pooled) in families.iter_mut().zip(pooled_weights) {
            if pooled > 0 {
                family.importance.0 = family.importance.0.max(pooled as u128);
            }
        }
        families.sort_by_key(|a| Reverse(a.importance));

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
            let mut queued: HashSet<(Applied<Term>, Env, u32, Pattern)> = HashSet::new();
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
    }

    fn compile_generic_families(
        &mut self,
        families: &[Family],
        cache: &mut HashMap<(Applied<Term>, Env, u32, Pattern), CompiledPattern>,
    ) -> Vec<i64> {
        if families.is_empty() {
            return Vec::new();
        }
        let compile_keys: Vec<CompiledKey> = families
            .iter()
            .map(|family| {
                (
                    family.root,
                    family.finite_nonneg,
                    family.env,
                    family.arity,
                    false,
                    Box::new([]) as Box<[(usize, Constant)]>,
                )
            })
            .collect();
        let exposures: Vec<(Applied<Term>, i64)> = families
            .iter()
            .map(|f| (f.root, f.importance.0.min(i64::MAX as u128) as i64))
            .collect();
        let (compiled, pooled) = self
            .db
            .compile_bodies_with_exposure(&compile_keys, &exposures);
        for (family, choices) in families.iter().zip(compiled) {
            let mut offers = Vec::with_capacity(choices.len());
            for (keep_arc, choice) in choices.iter() {
                let id = self.add_node(ShowNode::Execute {
                    fingerprint: choice.slots.fingerprint,
                    arity: family.arity,
                    argc: keep_arc.len(),
                    local: choice.facts.local_literals,
                });
                self.show
                    .functions
                    .entry(id)
                    .or_insert_with(|| choice.clone());
                offers.push((id, keep_arc.clone()));
            }
            let cache_key = (family.root, family.env, family.arity, Vec::new());
            cache.insert(cache_key, CompiledPattern { offers });
        }
        pooled
    }

    fn compile_jobs_batch(
        &mut self,
        families: &[Family],
        jobs: &[(usize, Pattern)],
        cache: &mut HashMap<(Applied<Term>, Env, u32, Pattern), CompiledPattern>,
    ) {
        let mut prepared: Vec<(usize, Pattern)> = Vec::new();
        let mut seen: HashSet<(Applied<Term>, Env, u32, Pattern)> = HashSet::new();

        for (fi, pat) in jobs {
            let family = &families[*fi];
            let cache_key = (family.root, family.env, family.arity, pat.clone());
            if cache.contains_key(&cache_key) || !seen.insert(cache_key) {
                continue;
            }
            prepared.push((*fi, pat.clone()));
        }

        if prepared.is_empty() {
            return;
        }

        let compile_keys: Vec<CompiledKey> = prepared
            .iter()
            .map(|(fi, pat)| {
                let family = &families[*fi];
                let bake = pat
                    .iter()
                    .map(|&(slot, val)| (slot, val.to_constant()))
                    .collect();
                (
                    family.root,
                    family.finite_nonneg,
                    family.env,
                    family.arity,
                    false,
                    bake,
                )
            })
            .collect();
        let compiled = self.db.compile_bodies(&compile_keys);

        for ((fi, pat), choices) in prepared.into_iter().zip(compiled) {
            let family = &families[fi];
            let mut offers = Vec::with_capacity(choices.len());
            for (keep_arc, choice) in choices.iter() {
                let id = self.add_node(ShowNode::Execute {
                    fingerprint: choice.slots.fingerprint,
                    arity: family.arity,
                    argc: keep_arc.len(),
                    local: choice.facts.local_literals,
                });
                self.show
                    .functions
                    .entry(id)
                    .or_insert_with(|| choice.clone());
                offers.push((id, keep_arc.clone()));
            }

            let cache_key = (family.root, family.env, family.arity, pat);
            cache.insert(cache_key, CompiledPattern { offers });
        }
    }

    fn compile_patterns_batch(
        &mut self,
        family: &Family,
        patterns: &[&Pattern],
        cache: &mut HashMap<(Applied<Term>, Env, u32, Pattern), CompiledPattern>,
    ) {
        let mut prepared: Vec<Pattern> = Vec::new();
        let mut seen: HashSet<Pattern> = HashSet::new();

        for &pat in patterns {
            let cache_key = (family.root, family.env, family.arity, pat.clone());
            if cache.contains_key(&cache_key) || !seen.insert(pat.clone()) {
                continue;
            }
            prepared.push(pat.clone());
        }

        if prepared.is_empty() {
            return;
        }

        let compile_keys: Vec<CompiledKey> = prepared
            .iter()
            .map(|pat| {
                let bake = pat
                    .iter()
                    .map(|&(slot, val)| (slot, val.to_constant()))
                    .collect();
                (
                    family.root,
                    family.finite_nonneg,
                    family.env,
                    family.arity,
                    false,
                    bake,
                )
            })
            .collect();
        let compiled = self.db.compile_bodies(&compile_keys);

        for (pat, choices) in prepared.into_iter().zip(compiled) {
            let mut offers = Vec::with_capacity(choices.len());
            for (keep_arc, choice) in choices.iter() {
                let id = self.add_node(ShowNode::Execute {
                    fingerprint: choice.slots.fingerprint,
                    arity: family.arity,
                    argc: keep_arc.len(),
                    local: choice.facts.local_literals,
                });
                self.show
                    .functions
                    .entry(id)
                    .or_insert_with(|| choice.clone());
                offers.push((id, keep_arc.clone()));
            }

            let cache_key = (family.root, family.env, family.arity, pat);
            cache.insert(cache_key, CompiledPattern { offers });
        }
    }

    fn project_slots(
        &mut self,
        call: &ClosedCall,
        exec_id: Id,
        keep: &[usize],
        args_cache: &mut HashMap<(ArgListId, Id), ArgListId>,
        slots_cache: &mut HashMap<(Id, Id), Id>,
    ) -> Id {
        if let Some(&cached) = slots_cache.get(&(call.slots, exec_id)) {
            return cached;
        }
        let projected_args = if let Some(&cached_args) = args_cache.get(&(call.args, exec_id)) {
            cached_args
        } else {
            let raw = self.arg_constants(call.args);
            let args_id =
                if keep.len() == raw.len() && keep.iter().enumerate().all(|(i, &k)| i == k) {
                    call.args
                } else {
                    let projected: Vec<Constant> = keep.iter().map(|&k| raw[k].clone()).collect();
                    self.intern_args(projected)
                };
            args_cache.insert((call.args, exec_id), args_id);
            args_id
        };
        let id = if projected_args == call.args {
            call.slots
        } else {
            self.add_node(ShowNode::Slots {
                dark: call.dark,
                black_ports: call.black_ports.clone(),
                finite_nonneg: call.finite_nonneg,
                site: call.site,
                args: projected_args,
            })
        };
        slots_cache.insert((call.slots, exec_id), id);
        id
    }

    fn build_witness(&mut self, is_effect: bool, calls: &[Id]) -> Id {
        if is_effect {
            self.add_node(ShowNode::Calls(calls.into()))
        } else {
            *calls
                .first()
                .unwrap_or_else(|| unreachable!("empty operator witness"))
        }
    }

    fn prepare_turns(&mut self, family: &Family, generic: &CompiledPattern) -> (usize, Vec<Turn>) {
        // Lazy generic sibling probe: only call infer() if strictly cheaper in simple_score.
        let mut sibling = 0usize;
        let mut best_score = self.show.functions[&generic.offers[0].0].simple_score();
        for (i, &(exec_id, _)) in generic.offers.iter().enumerate().skip(1) {
            let score = self.show.functions[&exec_id].simple_score();
            if score < best_score && self.show.functions[&exec_id].infer().is_ok() {
                sibling = i;
                best_score = score;
            }
        }

        // Shortlist and group patterns by mask over live generic parameters only.
        let mut live_set: BTreeSet<usize> = BTreeSet::new();
        for (_, keep) in &generic.offers {
            live_set.extend(keep.iter().copied());
        }
        let live_slots: Vec<usize> = live_set.into_iter().collect();
        let params = self.db.params(family.env);
        let rows: Vec<&[Constant]> = family
            .calls
            .iter()
            .map(|c| {
                self.show
                    .arg_lists
                    .get_index(c.args.0)
                    .unwrap_or_else(|| unreachable!("invalid ArgListId"))
                    .as_ref()
            })
            .collect();
        let ticks: Vec<u128> = family.calls.iter().map(|c| c.duration).collect();
        let counts: Vec<usize> = family.calls.iter().map(|c| c.frequency).collect();
        let shortlisted = shortlist_patterns_via_theory(
            Some((
                &mut self.db.store.theory,
                &mut self.db.store.interner,
                family.root,
            )),
            &params,
            Some(&live_slots),
            &rows,
            &ticks,
            &counts,
            |c| &c.value,
        );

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
        cache: &mut HashMap<(Applied<Term>, Env, u32, Pattern), CompiledPattern>,
        mut listing: Option<&mut String>,
    ) -> usize {
        let generic = cache
            .get(&(family.root, family.env, family.arity, Vec::new()))
            .unwrap_or_else(|| unreachable!("missing precompiled generic pattern"))
            .clone();
        let mut args_cache: HashMap<(ArgListId, Id), ArgListId> = HashMap::new();
        let mut slots_cache: HashMap<(Id, Id), Id> = HashMap::new();
        let (base_exec, base_keep) = generic
            .offers
            .first()
            .unwrap_or_else(|| unreachable!("missing generic placement"));

        let base_calls: Vec<Id> = family
            .calls
            .iter()
            .map(|call| {
                let slots_id = self.project_slots(
                    call,
                    *base_exec,
                    base_keep,
                    &mut args_cache,
                    &mut slots_cache,
                );
                self.add_node(ShowNode::Invoke {
                    func: *base_exec,
                    argv: slots_id,
                    signals: call.inputs.clone(),
                })
            })
            .collect();
        let base_witness = self.build_witness(family.is_effect, &base_calls);

        if family.is_effect {
            for (i, call) in family.calls.iter().enumerate() {
                self.show.positions.insert(call.id, (base_witness, i));
            }
        } else {
            let orig_id = family
                .calls
                .first()
                .unwrap_or_else(|| unreachable!("empty operator family"))
                .id;
            self.show.equivalents.push((orig_id, base_witness));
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
                        if let Some((exec_id, keep)) = generic.offers.get(idx) {
                            let calls: Vec<Id> = family
                                .calls
                                .iter()
                                .map(|c| {
                                    let slots_id = self.project_slots(
                                        c,
                                        *exec_id,
                                        keep,
                                        &mut args_cache,
                                        &mut slots_cache,
                                    );
                                    self.add_node(ShowNode::Invoke {
                                        func: *exec_id,
                                        argv: slots_id,
                                        signals: c.inputs.clone(),
                                    })
                                })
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
                                let (exec_id, keep) = compiled
                                    .offers
                                    .get(r)
                                    .unwrap_or_else(|| &compiled.offers[0]);
                                let slots_id = self.project_slots(
                                    call,
                                    *exec_id,
                                    keep,
                                    &mut args_cache,
                                    &mut slots_cache,
                                );
                                calls.push(self.add_node(ShowNode::Invoke {
                                    func: *exec_id,
                                    argv: slots_id,
                                    signals: call.inputs.clone(),
                                }));
                            } else {
                                calls.push(base_calls[row_idx]);
                            }
                        }
                        self.build_witness(family.is_effect, &calls)
                    }
                };
                if seen.insert(witness) {
                    self.show.equivalents.push((base_witness, witness));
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
impl crate::database::Database {
    pub(crate) fn mask(&self, p: crate::database::PatternId) -> Vec<usize> {
        self.assignments(p).into_iter().map(|(k, _)| k).collect()
    }

    pub(crate) fn patterns<'a>(
        &mut self,
        env: Env,
        rows: impl IntoIterator<Item = impl IntoIterator<Item = &'a Value>>,
        ticks: &[u128],
        uses: &[usize],
    ) -> Vec<(crate::database::PatternId, Vec<usize>, bool)> {
        let params = self.params(env);
        let rows: Vec<Vec<Value>> = rows
            .into_iter()
            .map(|row| row.into_iter().cloned().collect())
            .collect();
        let row_slices: Vec<&[Value]> = rows.iter().map(Vec::as_slice).collect();
        assert_eq!(rows.len(), uses.len());
        let entries = shortlist_patterns(&params, None, &row_slices, ticks, uses, |v| v);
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
            |db: &mut crate::database::Database, patterns: &[Vec<Value>], ticks: &[u128]| {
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
            let at = m.add_node(ShowNode::Timing(i as u32, 1));
            clips.push(m.add_node(ShowNode::Clip {
                serial: i,
                event: None,
                voice: false,
                app,
                timing: at,
                held: Box::new([]),
            }));
            calls.push(app);
        }
        let layer = m.layer(0, true, clips.iter().copied());
        m.root(layer, clips);
        m.saturate(None);
        let (class, _) = m.projection(calls[0]).unwrap();
        for (i, &app) in calls.iter().enumerate() {
            assert_eq!(m.projection(app), Some((class, i)));
        }
        let tuple_calls = m
            .members(class)
            .into_iter()
            .filter_map(|id| match m.raw_node(id) {
                ShowNode::Calls(xs) => Some(xs.as_ref()),
                _ => None,
            })
            .find(|xs| {
                let f = |i: usize| match *m.raw_node(xs[i]) {
                    ShowNode::Invoke { func, .. } => func,
                    _ => panic!("expected Invoke"),
                };
                f(0) == f(1)
                    && f(2) == f(3)
                    && f(0) != f(2)
                    && xs.iter().all(|&id| m.slots(id).1.len() == 1)
            })
            .unwrap()
            .to_vec();
        for (i, id) in tuple_calls.into_iter().enumerate() {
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
        let winner = crate::vm::cost::standalone::minimum(&terms).unwrap();
        assert!(
            terms
                .iter()
                .all(|t| t.demand.get().is_some() && t.encoded.get().is_none())
        );
        winner.program();
        assert_eq!(
            terms.iter().filter(|t| t.encoded.get().is_some()).count(),
            1
        );
        assert!(terms.iter().all(|c| c.slots.params.is_empty()));
    }
}
