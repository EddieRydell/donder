//! Residual capture planning, constant/reciprocal projection, and packaging
//! directly over [`crate::store::TermStore`].
use super::{
    BindCache, BoundCall, CaptureCandidate, CapturePlan, PackageProjKey, PackageProjKeyRef,
    PackagedCall,
};
use crate::{
    compose::shape,
    optimize::{Band, Name},
    store::{
        ParamKey, TermStore,
        eval::TheoryEvaluator,
        shapes::{CoeffRef, CurveInfo, CurveShape, GradientInfo, profile_table, reciprocal},
    },
};
use donder_esat::{
    engine::{Env, ShapeEnode, Term, TermEnode, expand_term_list},
    runtime::{Applied, SlotMapId},
};
use donder_language::{
    ir::{Constant, Domain, Reducer},
    scalar,
    values::{GradientSpace, Type, Value},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

fn is_closed_root(store: &TermStore, r: Term) -> bool {
    let root = store.theory.uf.term_.find_root_imm(r);
    store.theory.uf.term_.live_slots(root) == SlotMapId::EMPTY
        && store.meta_of_root(root).min_stage == 0
}

fn is_table_fold(store: &TermStore, r: Term) -> bool {
    matches!(
        store.shape_enode_by_root(r),
        Some(ShapeEnode {
            node: TermEnode::Fold(Name::Table | Name::RunningSum, ..),
            ..
        })
    )
}

fn build_capture_plan(store: &TermStore, root: Applied<Term>, env: Env) -> CapturePlan {
    let runtime_slots: Box<[(u32, ParamKey)]> = store
        .env_params(env)
        .iter()
        .enumerate()
        .filter(|(_, pk)| pk.domain == Domain::TIME || pk.domain == Domain::INPUT)
        .map(|(i, pk)| (i as u32, pk.clone()))
        .collect();

    let root_r = store.theory.uf.term_.find_root_imm(root.id);
    let mut is_cand: HashSet<Term> = HashSet::new();
    let mut non_available: Vec<Term> = Vec::new();
    let mut visited: HashSet<Term> = HashSet::new();
    let mut has_curve_sample = false;
    let mut has_curve_integral = false;
    let mut has_curve_crossing = false;
    let mut stack = vec![root_r];
    while let Some(r) = stack.pop() {
        if !visited.insert(r) {
            continue;
        }
        if is_closed_root(store, r)
            && !store.is_const(Applied::closed(r))
            && !is_table_fold(store, r)
        {
            is_cand.insert(r);
            continue;
        }
        if let Some(shape) = store.shape_enode_by_root(r) {
            match shape.node {
                TermEnode::Binary(Name::CurveSample, _, _) => has_curve_sample = true,
                TermEnode::Binary(Name::CurveIntegral, _, _) => has_curve_integral = true,
                TermEnode::Ternary(Name::CurveFirstCrossing | Name::CurveLastCrossing, _, _, _) => {
                    has_curve_crossing = true;
                }
                _ => {}
            }
            non_available.push(r);
            store.for_each_child_root(shape.node, |c| stack.push(c));
        } else {
            non_available.push(r);
        }
    }

    let mut flags: BTreeMap<Term, (bool, bool)> = BTreeMap::new();
    if is_cand.contains(&root_r) {
        flags.entry(root_r).or_insert((false, false)).0 = true;
    }
    let uf = &store.theory.uf.term_;
    for t in non_available {
        let Some(shape) = store.shape_enode_by_root(t) else {
            continue;
        };
        store.for_each_child_root(shape.node, |x| {
            if !is_cand.contains(&x) {
                return;
            }
            let entry = flags.entry(x).or_insert((false, false));
            match shape.node {
                TermEnode::Binary(Name::Divide, a, b) if uf.find_root_imm(b.id) == x => {
                    if uf.find_root_imm(a.id) == x {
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
            let param_slot = match store.shape_enode_by_root(term) {
                Some(ShapeEnode {
                    node: TermEnode::Param(e, slot),
                    ..
                }) if store.param_key(e, slot as u32).domain == Domain::PARAM => Some(slot as u32),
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
        has_curve_integral,
        has_curve_crossing,
    }
}

/// Project a bound call onto its playback inputs and captured constants/reciprocals.
pub(crate) fn package(
    store: &mut TermStore,
    call: &BoundCall,
    cache: &mut BindCache,
) -> PackagedCall {
    let call_root = store.find(call.root);
    let plan_key = (call_root, call.env);
    let plan = Arc::clone(
        cache
            .capture_plan
            .entry(plan_key)
            .or_insert_with(|| Arc::new(build_capture_plan(store, call_root, call.env))),
    );
    let mut evaluated: Vec<Constant> = Vec::with_capacity(plan.candidates.len());
    let mut all_ok = true;
    {
        let mut eval: Option<TheoryEvaluator<'_>> = None;
        for cand in &plan.candidates {
            let tr = store.theory.uf.term_.find_root_imm(cand.term);
            let val = if let Some(slot) = cand.param_slot {
                call.frame.get(slot as usize).cloned()
            } else {
                eval.get_or_insert_with(|| TheoryEvaluator::new(store, &call.frame))
                    .eval(Applied::closed(tr))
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
        return package_slow(store, call_root, call, cache);
    }

    let mut normal_terms: Vec<Term> = Vec::with_capacity(plan.candidates.len());
    let mut normal_vals: Vec<Constant> = Vec::with_capacity(plan.candidates.len());
    let mut inv_terms: Vec<Term> = Vec::new();
    let mut inv_vals: Vec<Constant> = Vec::new();

    for (cand, val) in plan.candidates.iter().zip(evaluated) {
        let tr = store.theory.uf.term_.find_root_imm(cand.term);
        if cand.used_divisor {
            if let Some(inv) = reciprocal(&val) {
                if cand.used_normal {
                    normal_terms.push(tr);
                    normal_vals.push(val);
                }
                inv_terms.push(tr);
                inv_vals.push(inv);
            } else {
                normal_terms.push(tr);
                normal_vals.push(val);
            }
        } else if cand.used_normal {
            normal_terms.push(tr);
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
        let ext = capture_extent(store, t, false, &v);
        ps.push(ParamKey {
            ty: v.ty.clone(),
            domain: Domain::PARAM,
            bounds: ext,
        });
        vs.push(v);
    }
    for (&t, v) in inv_terms.iter().zip(inv_vals) {
        let ext = capture_extent(store, t, true, &v);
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
        plan.has_curve_integral,
        plan.has_curve_crossing,
    );
    let interface_env = store.intern_env_interface_with_shapes(&ps, &curves, &gradients);
    let projected = project(
        store,
        call_root,
        call,
        interface_env,
        &normal_terms,
        &inv_terms,
        cache,
    );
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

type AttachedShapes = (Vec<(u32, CurveInfo)>, Vec<(u32, GradientInfo)>);

fn attach_resource_shapes(
    ps: &mut Vec<ParamKey>,
    vs: &mut Vec<Constant>,
    need_curve_sample: bool,
    need_curve_integral: bool,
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
            Value::Curve(c) => {
                if profile.len == 0 {
                    curves.push((
                        slot as u32,
                        CurveInfo {
                            profile,
                            shape: CurveShape::Empty,
                        },
                    ));
                } else if profile.flat {
                    let value = push_coeff(Value::Float(c.points[0].value));
                    curves.push((
                        slot as u32,
                        CurveInfo {
                            profile,
                            shape: CurveShape::Flat { value },
                        },
                    ));
                } else if profile.len == 2
                    && profile.ordered
                    && (need_curve_sample || need_curve_integral || need_curve_crossing)
                    && let Some(kind) = shape::classify_two_point_curve(c)
                {
                    let mut push_f = |x: f32| push_coeff(Value::Float(x));
                    let shape = match kind {
                        shape::TwoPointCurve::Linear {
                            sample,
                            integral,
                            crossing,
                        } => CurveShape::Linear {
                            sample: need_curve_sample.then(|| sample.map(&mut push_f)),
                            integral: need_curve_integral.then(|| integral.map(&mut push_f)),
                            crossing: need_curve_crossing.then(|| crossing.map(&mut push_f)),
                        },
                        shape::TwoPointCurve::Step {
                            jump_at_start,
                            step,
                            crossing,
                        } => CurveShape::Step {
                            step: (need_curve_sample || need_curve_integral)
                                .then(|| step.map(&mut push_f)),
                            crossing: need_curve_crossing
                                .then(|| (jump_at_start, crossing.map(&mut push_f))),
                        },
                        shape::TwoPointCurve::Exp {
                            sample,
                            integral,
                            crossing,
                        } => CurveShape::Exp {
                            sample: (need_curve_sample || need_curve_integral)
                                .then(|| sample.map(&mut push_f)),
                            integral: need_curve_integral.then(|| integral.map(&mut push_f)),
                            crossing: need_curve_crossing
                                .then_some(crossing)
                                .flatten()
                                .map(|xs| xs.map(&mut push_f)),
                        },
                    };
                    curves.push((slot as u32, CurveInfo { profile, shape }));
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
    store: &mut TermStore,
    call_root: Applied<Term>,
    call: &BoundCall,
    interface_env: Env,
    normal_terms: &[Term],
    inv_terms: &[Term],
    cache: &mut BindCache,
) -> Applied<Term> {
    let lookup = PackageProjKeyRef {
        root: call_root,
        src_env: call.env,
        dst_env: interface_env,
        normal: normal_terms,
        inv: inv_terms,
    };
    if let Some(&cached) = cache.package_proj.get(&lookup) {
        return store.find(cached);
    }
    let mut normal_map: HashMap<Term, u32> = HashMap::new();
    let mut inv_map: HashMap<Term, u32> = HashMap::new();
    let mut slot = 0u32;
    for i in 0..call.frame.len() {
        let pk = store.param_key(call.env, i as u32);
        if pk.domain == Domain::TIME || pk.domain == Domain::INPUT {
            let p_term = store.theory.make_param(call.env, i as i64);
            let p_root = store.find(p_term).id;
            normal_map.insert(p_root, slot);
            slot += 1;
        }
    }
    for &t in normal_terms {
        normal_map.insert(store.theory.uf.term_.find_root_imm(t), slot);
        slot += 1;
    }
    for &t in inv_terms {
        inv_map.insert(store.theory.uf.term_.find_root_imm(t), slot);
        slot += 1;
    }
    let mut proj_memo = HashMap::new();
    let projected = project_rec(
        store,
        call_root,
        interface_env,
        &normal_map,
        &inv_map,
        &mut proj_memo,
    );
    store.canonicalize();
    let canon = store.find(projected);
    cache.package_proj.insert(
        PackageProjKey {
            root: call_root,
            src_env: call.env,
            dst_env: interface_env,
            normal: normal_terms.into(),
            inv: inv_terms.into(),
        },
        canon,
    );
    canon
}

fn package_slow(
    store: &mut TermStore,
    call_root: Applied<Term>,
    call: &BoundCall,
    cache: &mut BindCache,
) -> PackagedCall {
    let root_r = store.theory.uf.term_.find_root_imm(call_root.id);
    let mut available: HashMap<Term, Constant> = HashMap::new();
    let mut non_available: Vec<Term> = Vec::new();
    {
        let mut eval = TheoryEvaluator::new(store, &call.frame);
        let mut visited: HashSet<Term> = HashSet::new();
        let mut stack = vec![root_r];
        while let Some(r) = stack.pop() {
            if !visited.insert(r) {
                continue;
            }
            if is_closed_root(store, r)
                && !store.is_const(Applied::closed(r))
                && !is_table_fold(store, r)
                && let Some(v) = eval.eval(Applied::closed(r))
            {
                available.insert(r, v);
                continue;
            }
            non_available.push(r);
            if let Some(shape) = store.shape_enode_by_root(r) {
                store.for_each_child_root(shape.node, |c| stack.push(c));
            }
        }
    }

    let mut normal_caps: BTreeSet<Term> = BTreeSet::new();
    let mut inv_caps: BTreeSet<Term> = BTreeSet::new();
    let mut prepared_normal: HashMap<Term, Constant> = HashMap::new();
    let mut prepared_inv: HashMap<Term, Constant> = HashMap::new();

    if let Some(v) = available.get(&root_r) {
        normal_caps.insert(root_r);
        prepared_normal.insert(root_r, v.clone());
    }
    let uf = &store.theory.uf.term_;
    for t in non_available {
        let Some(shape) = store.shape_enode_by_root(t) else {
            continue;
        };
        store.for_each_child_root(shape.node, |x| {
            let Some(v) = available.get(&x) else {
                return;
            };
            match shape.node {
                TermEnode::Binary(Name::Divide, a, b) if uf.find_root_imm(b.id) == x => {
                    if uf.find_root_imm(a.id) == x {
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

    for (i, val) in call.frame.iter().enumerate() {
        let pk = store.param_key(call.env, i as u32).clone();
        if pk.domain == Domain::TIME || pk.domain == Domain::INPUT {
            ps.push(pk);
            vs.push(val.clone());
        }
    }

    let normal_list: Box<[Term]> = normal_caps.into_iter().collect();
    for &t in &normal_list {
        let v = &prepared_normal[&t];
        let ext = capture_extent(store, t, false, v);
        ps.push(ParamKey {
            ty: v.ty.clone(),
            domain: Domain::PARAM,
            bounds: ext,
        });
        vs.push(v.clone());
    }

    let inv_list: Box<[Term]> = inv_caps.into_iter().collect();
    for &t in &inv_list {
        let v = &prepared_inv[&t];
        let ext = capture_extent(store, t, true, v);
        ps.push(ParamKey {
            ty: v.ty.clone(),
            domain: Domain::PARAM,
            bounds: ext,
        });
        vs.push(v.clone());
    }

    let (curves, gradients) = attach_resource_shapes(&mut ps, &mut vs, true, true, true);
    let interface_env = store.intern_env_interface_with_shapes(&ps, &curves, &gradients);
    let projected = project(
        store,
        call_root,
        call,
        interface_env,
        &normal_list,
        &inv_list,
        cache,
    );

    PackagedCall {
        root: projected,
        env: interface_env,
        arity: call.arity,
        values: vs,
    }
}

fn capture_extent(store: &TermStore, t: Term, inv: bool, v: &Constant) -> Band {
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
        let b = store.meta_of_root(t).bounds;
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
    store: &mut TermStore,
    t: Applied<Term>,
    env: Env,
    normal_map: &HashMap<Term, u32>,
    inv_map: &HashMap<Term, u32>,
    memo: &mut HashMap<Applied<Term>, Applied<Term>>,
) -> Applied<Term> {
    let ct = store.find(t);
    if let Some(&mapped) = memo.get(&ct) {
        return mapped;
    }
    if ct.map == SlotMapId::EMPTY
        && let Some(&slot) = normal_map.get(&ct.id)
    {
        let p = store.theory.make_param(env, i64::from(slot));
        memo.insert(ct, p);
        return p;
    }
    let Some(node) = store.enode_mut(ct) else {
        return ct;
    };
    let out = match node {
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(..)
        | TermEnode::Integral(..)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => ct,
        TermEnode::Binary(Name::Divide, a, b) => {
            let cb = store.find(b);
            if cb.map == SlotMapId::EMPTY
                && let Some(&inv_slot) = inv_map.get(&cb.id)
            {
                let na = project_rec(store, a, env, normal_map, inv_map, memo);
                let k = store.theory.make_param(env, i64::from(inv_slot));
                store.theory.make_binary(Name::Multiply, na, k)
            } else {
                let na = project_rec(store, a, env, normal_map, inv_map, memo);
                let nb = project_rec(store, b, env, normal_map, inv_map, memo);
                if na == store.find(a) && nb == store.find(b) {
                    ct
                } else {
                    store.theory.make_binary(Name::Divide, na, nb)
                }
            }
        }
        TermEnode::Unary(k, a) => {
            let na = project_rec(store, a, env, normal_map, inv_map, memo);
            if na == store.find(a) {
                ct
            } else {
                store.theory.make_unary(k, na)
            }
        }
        TermEnode::Binary(k, a, b) => {
            let na = project_rec(store, a, env, normal_map, inv_map, memo);
            let nb = project_rec(store, b, env, normal_map, inv_map, memo);
            if na == store.find(a) && nb == store.find(b) {
                ct
            } else {
                store.theory.make_binary(k, na, nb)
            }
        }
        TermEnode::Ternary(k, a, b, c) => {
            let na = project_rec(store, a, env, normal_map, inv_map, memo);
            let nb = project_rec(store, b, env, normal_map, inv_map, memo);
            let nc = project_rec(store, c, env, normal_map, inv_map, memo);
            if na == store.find(a) && nb == store.find(b) && nc == store.find(c) {
                ct
            } else {
                store.theory.make_ternary(k, na, nb, nc)
            }
        }
        TermEnode::Quaternary(k, a, b, c, d) => {
            let na = project_rec(store, a, env, normal_map, inv_map, memo);
            let nb = project_rec(store, b, env, normal_map, inv_map, memo);
            let nc = project_rec(store, c, env, normal_map, inv_map, memo);
            let nd = project_rec(store, d, env, normal_map, inv_map, memo);
            if na == store.find(a)
                && nb == store.find(b)
                && nc == store.find(c)
                && nd == store.find(d)
            {
                ct
            } else {
                store.theory.make_quaternary(k, na, nb, nc, nd)
            }
        }
        TermEnode::Choose(c, a, b) => {
            let nc = project_rec(store, c, env, normal_map, inv_map, memo);
            let na = project_rec(store, a, env, normal_map, inv_map, memo);
            let nb = project_rec(store, b, env, normal_map, inv_map, memo);
            if nc == store.find(c) && na == store.find(a) && nb == store.find(b) {
                ct
            } else {
                store.theory.make_choose(nc, na, nb)
            }
        }
        TermEnode::Switch(i, xs) => {
            let ni = project_rec(store, i, env, normal_map, inv_map, memo);
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| project_rec(store, x, env, normal_map, inv_map, memo))
                .collect();
            if ni == store.find(i)
                && nxs
                    .iter()
                    .zip(elems.iter())
                    .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_switch(ni, &nxs)
            }
        }
        TermEnode::Items(xs) => {
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| project_rec(store, x, env, normal_map, inv_map, memo))
                .collect();
            if nxs
                .iter()
                .zip(elems.iter())
                .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_items(&nxs)
            }
        }
        TermEnode::Pick(i, xs) => {
            let ni = project_rec(store, i, env, normal_map, inv_map, memo);
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| project_rec(store, x, env, normal_map, inv_map, memo))
                .collect();
            if ni == store.find(i)
                && nxs
                    .iter()
                    .zip(elems.iter())
                    .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_pick(ni, &nxs)
            }
        }
        TermEnode::Index(s, start, end, shared, _limit) => {
            let ns = project_rec(store, start, env, normal_map, inv_map, memo);
            let ne = project_rec(store, end, env, normal_map, inv_map, memo);
            if ns == store.find(start) && ne == store.find(end) {
                ct
            } else {
                let cap = store.index_capacity(ct);
                store.theory.make_index(s, ns, ne, shared, i64::from(cap))
            }
        }
        TermEnode::Fold(op, s, j, body, filter, default) => {
            let nj = project_rec(store, j, env, normal_map, inv_map, memo);
            let nb = project_rec(store, body, env, normal_map, inv_map, memo);
            let nf = project_rec(store, filter, env, normal_map, inv_map, memo);
            let nd = project_rec(store, default, env, normal_map, inv_map, memo);
            if nj == store.find(j)
                && nb == store.find(body)
                && nf == store.find(filter)
                && nd == store.find(default)
            {
                ct
            } else {
                store.make_fold(Reducer::from(op), s, nj, nb, nf, nd)
            }
        }
        TermEnode::Read(r_env, port, mode, index) => {
            let ni = project_rec(store, index, env, normal_map, inv_map, memo);
            if ni == store.find(index) {
                ct
            } else {
                store.theory.make_read(r_env, port, mode, ni)
            }
        }
        TermEnode::Scan(s_env, port, dir, decay, body) => {
            let nd = project_rec(store, decay, env, normal_map, inv_map, memo);
            let nb = project_rec(store, body, env, normal_map, inv_map, memo);
            if nd == store.find(decay) && nb == store.find(body) {
                ct
            } else {
                store.theory.make_scan(s_env, port, dir, nd, nb)
            }
        }
        _ => ct,
    };
    memo.insert(ct, out);
    out
}
