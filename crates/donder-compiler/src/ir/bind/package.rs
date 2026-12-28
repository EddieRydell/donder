//! Residual capture planning, constant/reciprocal projection, and packaging.
use super::{
    BindCache, BoundCall, CaptureCandidate, CapturePlan, PackageProjKey, PackageProjKeyRef,
    PackagedCall, is_closed, visit_children,
};
use crate::{
    compose::shape,
    ir::{
        Arena, EnvId, Op, ParamKey, TermId,
        eval::Evaluator,
        normalize::{CoeffRef, CurveInfo, GradientInfo, profile_table, reciprocal},
    },
    optimize::Band,
};
use donder_language::{
    ir::{Binary, Constant, Domain, Reducer, Ternary},
    scalar,
    values::{GradientSpace, Type, Value},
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
    let mut has_curve_sample = false;
    let mut has_curve_crossing = false;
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
        match arena.op(id) {
            Op::Binary(Binary::CurveSample, _, _) => has_curve_sample = true,
            Op::Ternary(Ternary::CurveFirstCrossing | Ternary::CurveLastCrossing, _, _, _) => {
                has_curve_crossing = true;
            }
            _ => {}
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
        has_curve_sample,
        has_curve_crossing,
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

    let (curves, gradients) = attach_resource_shapes(
        &mut ps,
        &mut vs,
        plan.has_curve_sample,
        plan.has_curve_crossing,
    );
    let interface_env = arena.intern_env_interface_with_shapes(&ps, &curves, &gradients);
    let projected = project(arena, call, interface_env, &normal_terms, &inv_terms, cache);
    PackagedCall {
        root: projected,
        env: interface_env,
        arity: call.arity,
        values: vs,
    }
}

fn capture_extent_val(v: &Constant) -> Band {
    let mut ext = Band::ANY;
    let vb = Band::datum(&v.value);
    if v.ty == Type::Float && vb.is_finite() {
        ext = ext.intersect(Band::real());
    }
    if matches!(v.ty, Type::Float | Type::Color) && vb.covers(0.0, 1.0) {
        ext = ext.intersect(Band::scalar(0.0, 1.0, false));
    }
    ext
}

/// Append shape coefficient slots for collapsible (`empty`, `flat`, or 2-point
/// linear) `Curve` / `Gradient` `Domain::PARAM` slots so `donder-esat` can
/// rewrite them directly inside the e-graph while sharing programs across clips.
///
/// Unit float coefficients (`-1`, `0`, `1`) are recorded inline as [`CoeffRef`]
/// constants without allocating runtime parameter slots, and 2-point curve
/// segment/crossing coefficients are emitted only when the packaged body uses
/// the corresponding query.
type AttachedShapes = (Vec<(u32, CurveInfo)>, Vec<(u32, GradientInfo)>);

fn attach_resource_shapes(
    ps: &mut Vec<ParamKey>,
    vs: &mut Vec<Constant>,
    need_curve_sample: bool,
    need_curve_crossing: bool,
) -> AttachedShapes {
    let initial_len = ps.len();
    let mut curves: Vec<(u32, CurveInfo)> = Vec::new();
    let mut gradients: Vec<(u32, GradientInfo)> = Vec::new();

    for slot in 0..initial_len {
        if ps[slot].domain != Domain::PARAM {
            continue;
        }
        let val = match &vs[slot].value {
            v @ (Value::Curve(_) | Value::Gradient(_)) => v.clone(),
            _ => continue,
        };
        let Some(profile) = profile_table(&val) else {
            continue;
        };
        let mut push_coeff = |coeff: Value| -> CoeffRef {
            match coeff {
                Value::Float(-1.0) => return CoeffRef::NegOne,
                Value::Float(0.0) => return CoeffRef::Zero,
                Value::Float(1.0) => return CoeffRef::One,
                _ => {}
            }
            let ty = scalar::value_type(&coeff);
            let c = Constant {
                ty: ty.clone(),
                value: scalar::numeric(coeff),
            };
            let bounds = capture_extent_val(&c);
            let k = ps.len() as u32;
            ps.push(ParamKey {
                ty,
                domain: Domain::PARAM,
                bounds,
            });
            vs.push(c);
            CoeffRef::Slot(k)
        };

        match &val {
            Value::Curve(_) => {
                if profile.len == 0 {
                    curves.push((
                        slot as u32,
                        CurveInfo {
                            profile,
                            slot0: CoeffRef::Zero,
                            segment: None,
                            crossing: None,
                        },
                    ));
                } else if profile.flat {
                    let mut slot0 = None;
                    shape::push_coefficients(&val, |coeff| {
                        if slot0.is_none() {
                            slot0 = Some(push_coeff(coeff));
                        }
                    });
                    curves.push((
                        slot as u32,
                        CurveInfo {
                            profile,
                            slot0: slot0.unwrap_or(CoeffRef::Zero),
                            segment: None,
                            crossing: None,
                        },
                    ));
                } else if profile.len == 2
                    && profile.ordered
                    && (need_curve_sample || need_curve_crossing)
                {
                    let mut coeffs: Vec<Value> = Vec::with_capacity(9);
                    shape::push_coefficients(&val, |coeff| coeffs.push(coeff));
                    let segment = (need_curve_sample && coeffs.len() >= 5).then(|| {
                        [
                            push_coeff(coeffs[1].clone()),
                            push_coeff(coeffs[2].clone()),
                            push_coeff(coeffs[3].clone()),
                            push_coeff(coeffs[4].clone()),
                        ]
                    });
                    let crossing = (need_curve_crossing && coeffs.len() >= 9).then(|| {
                        [
                            push_coeff(coeffs[5].clone()),
                            push_coeff(coeffs[6].clone()),
                            push_coeff(coeffs[7].clone()),
                            push_coeff(coeffs[8].clone()),
                        ]
                    });
                    curves.push((
                        slot as u32,
                        CurveInfo {
                            profile,
                            slot0: CoeffRef::Zero,
                            segment,
                            crossing,
                        },
                    ));
                }
            }
            Value::Gradient(g) => {
                if profile.flat {
                    let mut slot0 = None;
                    shape::push_coefficients(&val, |coeff| {
                        if slot0.is_none() {
                            slot0 = Some(push_coeff(coeff));
                        }
                    });
                    gradients.push((
                        slot as u32,
                        GradientInfo {
                            profile,
                            slot0: slot0.unwrap_or(CoeffRef::Zero),
                            stops: None,
                        },
                    ));
                } else if profile.len == 2 && profile.ordered && g.space == GradientSpace::LinearRgb
                {
                    let mut coeffs: Vec<Value> = Vec::with_capacity(4);
                    shape::push_coefficients(&val, |coeff| coeffs.push(coeff));
                    if coeffs.len() >= 4 {
                        let c0 = push_coeff(coeffs[0].clone());
                        let c1 = push_coeff(coeffs[1].clone());
                        let c2 = push_coeff(coeffs[2].clone());
                        let c3 = push_coeff(coeffs[3].clone());
                        gradients.push((
                            slot as u32,
                            GradientInfo {
                                profile,
                                slot0: c0,
                                stops: Some((true, [c1, c2, c3])),
                            },
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    (curves, gradients)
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
    cache.package_proj.insert(
        PackageProjKey {
            root: call.root,
            src_env: call.env,
            dst_env: interface_env,
            normal: normal_terms.into(),
            inv: inv_terms.into(),
        },
        projected,
    );
    projected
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

    let (curves, gradients) = attach_resource_shapes(&mut ps, &mut vs, true, true);
    let interface_env = arena.intern_env_interface_with_shapes(&ps, &curves, &gradients);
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
    };
    memo.insert(id, out);
    out
}
