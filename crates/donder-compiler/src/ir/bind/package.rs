//! Residual capture planning, constant/reciprocal projection, and packaging.
use super::{
    BindCache, BoundCall, CaptureCandidate, CapturePlan, PackageProjKey, PackageProjKeyRef,
    PackagedCall, is_closed, visit_children,
};
use crate::{
    ir::{
        Arena, EnvId, Op, ParamKey, TermId,
        eval::Evaluator,
        normalize::{normalize, profile_table, reciprocal},
    },
    optimize::Band,
};
use donder_language::{
    ir::{Binary, Constant, Domain, Reducer},
    values::Type,
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
};
fn build_capture_plan(arena: &Arena, root: TermId, env: EnvId) -> CapturePlan {
    let runtime_slots: Box<[(u32, ParamKey)]> = arena
        .env_params(env)
        .iter()
        .enumerate()
        .filter(|(_, pk)| pk.domain == Domain::TIME || pk.domain == Domain::INPUT)
        .map(|(i, pk)| (i as u32, pk.clone()))
        .collect();

    let mut is_cand: HashSet<TermId> = HashSet::new();
    let mut non_available: Vec<TermId> = Vec::new();
    let mut visited: HashSet<TermId> = HashSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        if is_closed(arena, id)
            && !arena.is_const(id)
            && !matches!(
                arena.op(id),
                Op::Fold {
                    reducer: Reducer::Table | Reducer::RunningSum,
                    ..
                }
            )
        {
            is_cand.insert(id);
            continue;
        }
        non_available.push(id);
        visit_children(arena, id, |c| stack.push(c));
    }

    let mut flags: std::collections::BTreeMap<TermId, (bool, bool)> =
        std::collections::BTreeMap::new();
    if is_cand.contains(&root) {
        flags.entry(root).or_insert((false, false)).0 = true;
    }
    for t in non_available {
        visit_children(arena, t, |x| {
            if !is_cand.contains(&x) {
                return;
            }
            let entry = flags.entry(x).or_insert((false, false));
            match *arena.op(t) {
                Op::Binary(Binary::Divide, a, b) if b == x => {
                    if a == x {
                        entry.0 = true;
                    }
                    entry.1 = true;
                }
                _ => {
                    entry.0 = true;
                }
            }
        });
    }

    let candidates: Box<[CaptureCandidate]> = flags
        .into_iter()
        .map(|(term, (used_normal, used_divisor))| {
            let param_slot = match *arena.op(term) {
                Op::Param(_, slot) if arena.domain(term) == Domain::PARAM => Some(slot),
                _ => None,
            };
            CaptureCandidate {
                term,
                param_slot,
                used_normal,
                used_divisor,
            }
        })
        .collect();

    CapturePlan {
        runtime_slots,
        candidates,
    }
}

/// Project a bound call onto its playback inputs and captured constants/reciprocals,
/// and normalize.
pub(crate) fn package(arena: &mut Arena, call: &BoundCall, cache: &mut BindCache) -> PackagedCall {
    let plan_key = (call.root, call.env);
    let plan = Arc::clone(
        cache
            .capture_plan
            .entry(plan_key)
            .or_insert_with(|| Arc::new(build_capture_plan(arena, call.root, call.env))),
    );
    let mut evaluated: Vec<Constant> = Vec::with_capacity(plan.candidates.len());
    let mut all_ok = true;
    {
        let mut eval: Option<Evaluator<'_>> = None;
        for cand in &plan.candidates {
            let val = if let Some(slot) = cand.param_slot {
                call.frame.get(slot as usize).cloned()
            } else {
                eval.get_or_insert_with(|| Evaluator::new(arena, &call.frame))
                    .eval(cand.term)
            };
            if let Some(v) = val {
                evaluated.push(v);
            } else {
                all_ok = false;
                break;
            }
        }
    }

    if !all_ok {
        return package_slow(arena, call, cache);
    }

    let mut normal_terms: Vec<TermId> = Vec::with_capacity(plan.candidates.len());
    let mut normal_vals: Vec<Constant> = Vec::with_capacity(plan.candidates.len());
    let mut inv_terms: Vec<TermId> = Vec::new();
    let mut inv_vals: Vec<Constant> = Vec::new();

    for (cand, val) in plan.candidates.iter().zip(evaluated) {
        if cand.used_divisor {
            if let Some(inv) = reciprocal(&val) {
                if cand.used_normal {
                    normal_terms.push(cand.term);
                    normal_vals.push(val);
                }
                inv_terms.push(cand.term);
                inv_vals.push(inv);
            } else {
                normal_terms.push(cand.term);
                normal_vals.push(val);
            }
        } else if cand.used_normal {
            normal_terms.push(cand.term);
            normal_vals.push(val);
        }
    }

    let total_slots = plan.runtime_slots.len() + normal_terms.len() + inv_terms.len();
    let mut ps: Vec<ParamKey> = Vec::with_capacity(total_slots);
    let mut vs: Vec<Constant> = Vec::with_capacity(total_slots);

    for (slot, pk) in plan.runtime_slots.iter() {
        ps.push(pk.clone());
        vs.push(call.frame[*slot as usize].clone());
    }
    for (&t, v) in normal_terms.iter().zip(normal_vals) {
        let ext = capture_extent(arena, t, false, &v);
        ps.push(ParamKey {
            ty: v.ty.clone(),
            domain: Domain::PARAM,
            bounds: ext,
        });
        vs.push(v);
    }
    for (&t, v) in inv_terms.iter().zip(inv_vals) {
        let ext = capture_extent(arena, t, true, &v);
        ps.push(ParamKey {
            ty: v.ty.clone(),
            domain: Domain::PARAM,
            bounds: ext,
        });
        vs.push(v);
    }

    let interface_env = arena.intern_env_interface(&ps);
    let projected = project(arena, call, interface_env, &normal_terms, &inv_terms, cache);
    PackagedCall {
        root: projected,
        env: interface_env,
        arity: call.arity,
        values: vs,
    }
}

fn project(
    arena: &mut Arena,
    call: &BoundCall,
    interface_env: EnvId,
    normal_terms: &[TermId],
    inv_terms: &[TermId],
    cache: &mut BindCache,
) -> TermId {
    let lookup = PackageProjKeyRef {
        root: call.root,
        src_env: call.env,
        dst_env: interface_env,
        normal: normal_terms,
        inv: inv_terms,
    };
    if let Some(&cached) = cache.package_proj.get(&lookup) {
        return cached;
    }
    let mut normal_map: HashMap<TermId, u32> = HashMap::new();
    let mut inv_map: HashMap<TermId, u32> = HashMap::new();
    let mut slot = 0u32;
    for i in 0..call.frame.len() {
        let pk = arena.param_key(call.env, i as u32);
        if pk.domain == Domain::TIME || pk.domain == Domain::INPUT {
            let p_term = arena.intern(Op::Param(call.env, i as u32));
            normal_map.insert(p_term, slot);
            slot += 1;
        }
    }
    for &t in normal_terms {
        normal_map.insert(t, slot);
        slot += 1;
    }
    for &t in inv_terms {
        inv_map.insert(t, slot);
        slot += 1;
    }
    let mut proj_memo = HashMap::new();
    let projected = project_rec(
        arena,
        call.root,
        interface_env,
        &normal_map,
        &inv_map,
        &mut proj_memo,
    );
    let normalized = normalize(arena, projected, true);
    cache.package_proj.insert(
        PackageProjKey {
            root: call.root,
            src_env: call.env,
            dst_env: interface_env,
            normal: normal_terms.into(),
            inv: inv_terms.into(),
        },
        normalized,
    );
    normalized
}

fn package_slow(arena: &mut Arena, call: &BoundCall, cache: &mut BindCache) -> PackagedCall {
    let mut available: HashMap<TermId, Constant> = HashMap::new();
    let mut non_available: Vec<TermId> = Vec::new();
    {
        let mut eval = Evaluator::new(arena, &call.frame);
        let mut visited: HashSet<TermId> = HashSet::new();
        let mut stack = vec![call.root];
        while let Some(id) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            if is_closed(arena, id)
                && !arena.is_const(id)
                && !matches!(
                    arena.op(id),
                    Op::Fold {
                        reducer: Reducer::Table | Reducer::RunningSum,
                        ..
                    }
                )
                && let Some(v) = eval.eval(id)
            {
                available.insert(id, v);
                continue;
            }
            non_available.push(id);
            visit_children(arena, id, |c| stack.push(c));
        }
    }

    let mut normal_caps: BTreeSet<TermId> = BTreeSet::new();
    let mut inv_caps: BTreeSet<TermId> = BTreeSet::new();
    let mut prepared_normal: HashMap<TermId, Constant> = HashMap::new();
    let mut prepared_inv: HashMap<TermId, Constant> = HashMap::new();

    if let Some(v) = available.get(&call.root) {
        normal_caps.insert(call.root);
        prepared_normal.insert(call.root, v.clone());
    }
    for t in non_available {
        visit_children(arena, t, |x| {
            let Some(v) = available.get(&x) else {
                return;
            };
            match *arena.op(t) {
                Op::Binary(Binary::Divide, a, b) if b == x => {
                    if a == x {
                        normal_caps.insert(x);
                        prepared_normal.insert(x, v.clone());
                    }
                    if let Some(inv) = reciprocal(v) {
                        inv_caps.insert(x);
                        prepared_inv.insert(x, inv);
                    } else {
                        normal_caps.insert(x);
                        prepared_normal.insert(x, v.clone());
                    }
                }
                _ => {
                    normal_caps.insert(x);
                    prepared_normal.insert(x, v.clone());
                }
            }
        });
    }

    let mut ps: Vec<ParamKey> = Vec::new();
    let mut vs: Vec<Constant> = Vec::new();

    // 1. Runtime inputs (TIME / INPUT) in slot order.
    for (i, val) in call.frame.iter().enumerate() {
        let pk = arena.param_key(call.env, i as u32).clone();
        if pk.domain == Domain::TIME || pk.domain == Domain::INPUT {
            ps.push(pk);
            vs.push(val.clone());
        }
    }

    // 2. Normal captures.
    let normal_list: Box<[TermId]> = normal_caps.into_iter().collect();
    for &t in &normal_list {
        let v = &prepared_normal[&t];
        let ext = capture_extent(arena, t, false, v);
        ps.push(ParamKey {
            ty: v.ty.clone(),
            domain: Domain::PARAM,
            bounds: ext,
        });
        vs.push(v.clone());
    }

    // 3. Reciprocal captures.
    let inv_list: Box<[TermId]> = inv_caps.into_iter().collect();
    for &t in &inv_list {
        let v = &prepared_inv[&t];
        let ext = capture_extent(arena, t, true, v);
        ps.push(ParamKey {
            ty: v.ty.clone(),
            domain: Domain::PARAM,
            bounds: ext,
        });
        vs.push(v.clone());
    }

    let interface_env = arena.intern_env_interface(&ps);
    let projected = project(arena, call, interface_env, &normal_list, &inv_list, cache);

    PackagedCall {
        root: projected,
        env: interface_env,
        arity: call.arity,
        values: vs,
    }
}

fn capture_extent(arena: &Arena, t: TermId, inv: bool, v: &Constant) -> Band {
    let mut ext = Band::ANY;
    if inv {
        return ext.intersect(Band::real());
    }
    let vb = Band::datum(&v.value);
    if v.ty == Type::Float && vb.is_finite() {
        ext = ext.intersect(Band::real());
    }
    if matches!(v.ty, Type::Float | Type::Color) && vb.covers(0.0, 1.0) {
        ext = ext.intersect(Band::scalar(0.0, 1.0, false));
    }
    if v.ty == Type::Float && vb.is_finite() && !vb.covers(0.0, 1.0) {
        let b = arena.bounds(t);
        if b.interior_range(vb) {
            ext = ext.intersect(b.present_only());
        }
    }
    if profile_table(&v.value).is_some_and(|p| p.is_unit_table()) {
        ext = ext.intersect(Band::scalar(0.0, 1.0, false));
    }
    ext
}

fn project_rec(
    arena: &mut Arena,
    id: TermId,
    env: EnvId,
    normal_map: &HashMap<TermId, u32>,
    inv_map: &HashMap<TermId, u32>,
    memo: &mut HashMap<TermId, TermId>,
) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    if let Some(&slot) = normal_map.get(&id) {
        let p = arena.intern(Op::Param(env, slot));
        memo.insert(id, p);
        return p;
    }
    let op = arena.op(id).clone();
    let out = match op {
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => id,
        Op::Binary(Binary::Divide, a, b) => {
            if let Some(&inv_slot) = inv_map.get(&b) {
                let na = project_rec(arena, a, env, normal_map, inv_map, memo);
                let k = arena.intern(Op::Param(env, inv_slot));
                arena.intern(Op::Binary(Binary::Multiply, na, k))
            } else {
                let na = project_rec(arena, a, env, normal_map, inv_map, memo);
                let nb = project_rec(arena, b, env, normal_map, inv_map, memo);
                if na == a && nb == b {
                    id
                } else {
                    arena.intern(Op::Binary(Binary::Divide, na, nb))
                }
            }
        }
        Op::Unary(k, a) => {
            let na = project_rec(arena, a, env, normal_map, inv_map, memo);
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = project_rec(arena, a, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, b, env, normal_map, inv_map, memo);
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = project_rec(arena, a, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, b, env, normal_map, inv_map, memo);
            let nc = project_rec(arena, c, env, normal_map, inv_map, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = project_rec(arena, a, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, b, env, normal_map, inv_map, memo);
            let nc = project_rec(arena, c, env, normal_map, inv_map, memo);
            let nd = project_rec(arena, d, env, normal_map, inv_map, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Choose(c, a, b) => {
            let nc = project_rec(arena, c, env, normal_map, inv_map, memo);
            let na = project_rec(arena, a, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, b, env, normal_map, inv_map, memo);
            if nc == c && na == a && nb == b {
                id
            } else {
                arena.intern(Op::Choose(nc, na, nb))
            }
        }
        Op::Switch(i, xs) => {
            let ni = project_rec(arena, i, env, normal_map, inv_map, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| project_rec(arena, x, env, normal_map, inv_map, memo))
                .collect();
            if ni == i && nxs == xs {
                id
            } else {
                arena.intern(Op::Switch(ni, nxs))
            }
        }
        Op::Items(xs) => {
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| project_rec(arena, x, env, normal_map, inv_map, memo))
                .collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
            }
        }
        Op::Pick(i, xs) => {
            let ni = project_rec(arena, i, env, normal_map, inv_map, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| project_rec(arena, x, env, normal_map, inv_map, memo))
                .collect();
            if ni == i && nxs == xs {
                id
            } else {
                arena.intern(Op::Pick(ni, nxs))
            }
        }
        Op::Index {
            scope,
            binder,
            start,
            end,
            shared,
            limit: _,
        } => {
            let ns = project_rec(arena, start, env, normal_map, inv_map, memo);
            let ne = project_rec(arena, end, env, normal_map, inv_map, memo);
            if ns == start && ne == end {
                id
            } else {
                let cap = arena.index_capacity(id);
                arena.intern(Op::Index {
                    scope,
                    binder,
                    start: ns,
                    end: ne,
                    shared,
                    limit: cap,
                })
            }
        }
        Op::Fold {
            reducer,
            index,
            body,
            filter,
            default,
        } => {
            let nj = project_rec(arena, index, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, body, env, normal_map, inv_map, memo);
            let nf = project_rec(arena, filter, env, normal_map, inv_map, memo);
            let nd = project_rec(arena, default, env, normal_map, inv_map, memo);
            if nj == index && nb == body && nf == filter && nd == default {
                id
            } else {
                arena.intern(Op::Fold {
                    reducer,
                    index: nj,
                    body: nb,
                    filter: nf,
                    default: nd,
                })
            }
        }
        Op::Read {
            env: r_env,
            port,
            mode,
            index,
        } => {
            let ni = project_rec(arena, index, env, normal_map, inv_map, memo);
            if ni == index {
                id
            } else {
                arena.intern(Op::Read {
                    env: r_env,
                    port,
                    mode,
                    index: ni,
                })
            }
        }
        Op::Scan {
            env: s_env,
            port,
            direction,
            decay,
            body,
        } => {
            let nd = project_rec(arena, decay, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, body, env, normal_map, inv_map, memo);
            if nd == decay && nb == body {
                id
            } else {
                arena.intern(Op::Scan {
                    env: s_env,
                    port,
                    direction,
                    decay: nd,
                    body: nb,
                })
            }
        }
        Op::Tap {
            env: t_env,
            port,
            mode,
            index,
            weight,
            shift,
            value,
        } => {
            let ni = project_rec(arena, index, env, normal_map, inv_map, memo);
            let nw = project_rec(arena, weight, env, normal_map, inv_map, memo);
            let ns = project_rec(arena, shift, env, normal_map, inv_map, memo);
            let nv = project_rec(arena, value, env, normal_map, inv_map, memo);
            if ni == index && nw == weight && ns == shift && nv == value {
                id
            } else {
                arena.intern(Op::Tap {
                    env: t_env,
                    port,
                    mode,
                    index: ni,
                    weight: nw,
                    shift: ns,
                    value: nv,
                })
            }
        }
    };
    memo.insert(id, out);
    out
}
