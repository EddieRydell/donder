//! Control freezing and fixed-point settling for bound invocations directly
//! over [`crate::store::TermStore`].
use super::{
    BindCache, FreezeStepKey, FreezeStepKeyRef, collect_reachable_roots, normalize_with_ctx,
};
use crate::{
    optimize::Name,
    store::{
        TermStore,
        eval::TheoryEvaluator,
        shapes::{CtxKeyRef, WindowCtx},
    },
};
use donder_esat::{
    engine::{Env, ShapeEnode, Term, TermEnode, expand_term_list, expand_term_list_readonly},
    runtime::{Applied, SlotMapId},
};
use donder_language::{
    ir::{Constant, Domain, Reducer},
    sampling::clamp_array_index,
    scalar,
    values::{Type, Value},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

fn is_closed_root(store: &TermStore, r: Term) -> bool {
    let root = store.theory.uf.term_.find_root_imm(r);
    store.theory.uf.term_.live_slots(root) == SlotMapId::EMPTY
        && store.meta_of_root(root).min_stage == 0
}

fn collect_bound_selectors(
    store: &TermStore,
    r: Term,
    seen: &mut HashSet<Term>,
    out: &mut Vec<Term>,
) {
    let root = store.theory.uf.term_.find_root_imm(r);
    if store.is_const(Applied::closed(root)) {
        return;
    }
    if is_closed_root(store, root) {
        if *store.ty_of_root(root) == Type::Int && seen.insert(root) {
            out.push(root);
        }
        return;
    }
    let Some(ShapeEnode { node, .. }) = store.shape_enode_by_root(root) else {
        return;
    };
    match node {
        TermEnode::Unary(Name::Negate, a) => collect_bound_selectors(store, a.id, seen, out),
        TermEnode::Binary(Name::Min | Name::Max | Name::Add | Name::Subtract, a, b) => {
            collect_bound_selectors(store, a.id, seen, out);
            collect_bound_selectors(store, b.id, seen, out);
        }
        TermEnode::Choose(_, a, b) => {
            collect_bound_selectors(store, a.id, seen, out);
            collect_bound_selectors(store, b.id, seen, out);
        }
        TermEnode::Switch(_, xs) | TermEnode::Pick(_, xs) => {
            for (x, _) in
                expand_term_list_readonly(&store.theory.uf.slots, &store.list_shapes, xs, &[])
            {
                collect_bound_selectors(store, x, seen, out);
            }
        }
        _ => {}
    }
}

fn collect_fold_guard_rhs(
    store: &TermStore,
    index_root: Term,
    filter_root: Term,
    out: &mut Vec<Term>,
) {
    let no_root = store
        .theory
        .uf
        .term_
        .find_root_imm(store.theory.global_no().id);
    let froot = store.theory.uf.term_.find_root_imm(filter_root);
    let Some(ShapeEnode { node, .. }) = store.shape_enode_by_root(froot) else {
        return;
    };
    match node {
        TermEnode::Binary(Name::Less, lhs, rhs) => {
            let lhs_r = store.theory.uf.term_.find_root_imm(lhs.id);
            let matches_guard = lhs_r == index_root
                || matches!(
                    store.shape_enode_by_root(lhs_r),
                    Some(ShapeEnode {
                        node: TermEnode::Unary(Name::IntToFloat, inner),
                        ..
                    }) if store.theory.uf.term_.find_root_imm(inner.id) == index_root
                );
            if matches_guard {
                out.push(store.theory.uf.term_.find_root_imm(rhs.id));
            }
        }
        TermEnode::Choose(c, a, b) if store.theory.uf.term_.find_root_imm(b.id) == no_root => {
            collect_fold_guard_rhs(store, index_root, c.id, out);
            collect_fold_guard_rhs(store, index_root, a.id, out);
        }
        _ => {}
    }
}

fn collect_selectors(store: &TermStore, root: Applied<Term>) -> Box<[Term]> {
    let nodes = collect_reachable_roots(store, root);
    let mut selectors = Vec::new();
    let mut seen_sel = HashSet::new();
    for r in nodes {
        let Some(ShapeEnode { node, .. }) = store.shape_enode_by_root(r) else {
            continue;
        };
        match node {
            TermEnode::Choose(c, _, _) | TermEnode::Switch(c, _) | TermEnode::Pick(c, _)
                if store.meta_of_root(r).min_stage > 0 =>
            {
                let cr = store.theory.uf.term_.find_root_imm(c.id);
                if !store.is_const(Applied::closed(cr))
                    && is_closed_root(store, cr)
                    && seen_sel.insert(cr)
                {
                    selectors.push(cr);
                }
            }
            TermEnode::Index(_, start, end, _, _) => {
                collect_bound_selectors(store, start.id, &mut seen_sel, &mut selectors);
                collect_bound_selectors(store, end.id, &mut seen_sel, &mut selectors);
            }
            TermEnode::Fold(_, _, j, _, filter, _) => {
                let jr = store.theory.uf.term_.find_root_imm(j.id);
                let mut guards = Vec::new();
                collect_fold_guard_rhs(store, jr, filter.id, &mut guards);
                for rhs in guards {
                    if !store.is_const(Applied::closed(rhs))
                        && is_closed_root(store, rhs)
                        && seen_sel.insert(rhs)
                    {
                        selectors.push(rhs);
                    }
                }
            }
            _ => {}
        }
    }
    selectors.into_boxed_slice()
}

fn ensure_root_meta(store: &TermStore, root: Applied<Term>, cache: &mut BindCache) {
    if cache.root_meta.contains_key(&root) {
        return;
    }
    let selectors = collect_selectors(store, root);
    cache.root_meta.insert(root, selectors);
}

/// Freeze closed controls to a fixed point, materializing `WindowCtx` lazily
/// only on a cache miss.
#[allow(clippy::too_many_arguments)]
pub(super) fn settle_bound_lazy(
    store: &mut TermStore,
    mut root: Applied<Term>,
    _env: Env,
    frame: &[Constant],
    ctx_key: Option<CtxKeyRef<'_>>,
    lazy_ctx: &mut Option<Arc<WindowCtx>>,
    mut ensure_ctx: impl FnMut(&mut Option<Arc<WindowCtx>>),
    cache: &mut BindCache,
) -> Applied<Term> {
    root = store.find(root);
    let mut vals: Vec<Option<Constant>> = Vec::new();
    loop {
        ensure_root_meta(store, root, cache);
        let selectors = &cache.root_meta[&root];
        if selectors.is_empty() {
            break;
        }
        vals.clear();
        vals.reserve(selectors.len());
        {
            let mut eval: Option<TheoryEvaluator<'_>> = None;
            for &s in selectors.iter() {
                let sr = store.theory.uf.term_.find_root_imm(s);
                let v = match store.shape_enode_by_root(sr) {
                    Some(ShapeEnode {
                        node: TermEnode::Param(e, slot),
                        ..
                    }) if store.param_key(e, slot as u32).domain == Domain::PARAM => {
                        frame.get(slot as usize).cloned()
                    }
                    _ => eval
                        .get_or_insert_with(|| TheoryEvaluator::new(store, frame))
                        .eval(Applied::closed(sr)),
                };
                vals.push(v);
            }
        }
        if vals.iter().all(Option::is_none) {
            break;
        }
        let lookup = FreezeStepKeyRef {
            root,
            vals: &vals,
            ctx_key,
        };
        let next = if let Some(&cached) = cache.freeze_step.get(&lookup) {
            store.find(cached)
        } else {
            let selectors = cache.root_meta[&root].clone();
            let mut decisions: HashMap<Term, Constant> = HashMap::with_capacity(selectors.len());
            for (&s, v) in selectors.iter().zip(vals.iter()) {
                if let Some(c) = v {
                    let sr = store.theory.uf.term_.find_root_imm(s);
                    decisions.insert(sr, c.clone());
                }
            }
            let mut memo = HashMap::new();
            let frozen = freeze_rec(store, root, &decisions, &mut memo);
            ensure_ctx(lazy_ctx);
            let norm = normalize_with_ctx(store, frozen, lazy_ctx.as_deref());
            cache.freeze_step.insert(
                FreezeStepKey {
                    root,
                    vals: vals.as_slice().into(),
                    ctx_key: ctx_key.map(CtxKeyRef::to_owned_key),
                },
                norm,
            );
            norm
        };
        if next == root {
            break;
        }
        root = next;
    }
    root
}

/// Freeze closed controls to a fixed point.
pub(super) fn settle_bound_cached(
    store: &mut TermStore,
    root: Applied<Term>,
    env: Env,
    frame: &[Constant],
    cache: &mut BindCache,
) -> Applied<Term> {
    let mut no_ctx = None;
    settle_bound_lazy(store, root, env, frame, None, &mut no_ctx, |_| {}, cache)
}

/// Freeze closed controls to a fixed point (uncached, used by tooling/link).
#[cfg(any(test, feature = "tooling"))]
pub(super) fn settle_bound(
    store: &mut TermStore,
    mut root: Applied<Term>,
    _env: Env,
    frame: &[Constant],
    ctx: Option<&WindowCtx>,
) -> Applied<Term> {
    root = store.find(root);
    loop {
        let selectors = collect_selectors(store, root);
        if selectors.is_empty() {
            break;
        }
        let mut decisions: HashMap<Term, Constant> = HashMap::new();
        {
            let mut eval = TheoryEvaluator::new(store, frame);
            for &s in &selectors {
                let sr = store.theory.uf.term_.find_root_imm(s);
                if !decisions.contains_key(&sr)
                    && let Some(v) = eval.eval(Applied::closed(sr))
                {
                    decisions.insert(sr, v);
                }
            }
        }
        if decisions.is_empty() {
            break;
        }
        let mut memo = HashMap::new();
        let frozen = freeze_rec(store, root, &decisions, &mut memo);
        let next = normalize_with_ctx(store, frozen, ctx);
        if next == root {
            break;
        }
        root = next;
    }
    root
}

fn freeze_rec(
    store: &mut TermStore,
    t: Applied<Term>,
    decisions: &HashMap<Term, Constant>,
    memo: &mut HashMap<Applied<Term>, Applied<Term>>,
) -> Applied<Term> {
    let ct = store.find(t);
    if let Some(&mapped) = memo.get(&ct) {
        return mapped;
    }
    if ct.map == SlotMapId::EMPTY
        && let Some(val) = decisions.get(&ct.id)
    {
        let c = store.make_const(val);
        memo.insert(ct, c);
        return c;
    }
    let Some(node) = store.enode_mut(ct) else {
        return ct;
    };
    let out = match node {
        TermEnode::Choose(c, a, b) => {
            let cc = store.find(c);
            if cc.map == SlotMapId::EMPTY
                && let Some(val) = decisions.get(&cc.id)
                && let Some(bval) = scalar::as_bool(&val.value)
            {
                let active = if bval { a } else { b };
                freeze_rec(store, active, decisions, memo)
            } else {
                let nc = freeze_rec(store, c, decisions, memo);
                let na = freeze_rec(store, a, decisions, memo);
                let nb = freeze_rec(store, b, decisions, memo);
                if nc == store.find(c) && na == store.find(a) && nb == store.find(b) {
                    ct
                } else {
                    store.theory.make_choose(nc, na, nb)
                }
            }
        }
        TermEnode::Switch(c, xs) => {
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let cc = store.find(c);
            if cc.map == SlotMapId::EMPTY
                && let Some(val) = decisions.get(&cc.id)
                && let (Type::Enum(names), Value::Enum(name)) = (&val.ty, &val.value)
                && let Some(arm) = names.iter().position(|n| n == name)
                && let Some(&active) = elems.get(arm)
            {
                freeze_rec(store, active, decisions, memo)
            } else {
                let nc = freeze_rec(store, c, decisions, memo);
                let nxs: Vec<Applied<Term>> = elems
                    .iter()
                    .map(|&x| freeze_rec(store, x, decisions, memo))
                    .collect();
                if nc == store.find(c)
                    && nxs
                        .iter()
                        .zip(elems.iter())
                        .all(|(&a, &b)| a == store.find(b))
                {
                    ct
                } else {
                    store.make_switch(nc, &nxs)
                }
            }
        }
        TermEnode::Pick(c, xs) => {
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let cc = store.find(c);
            if cc.map == SlotMapId::EMPTY
                && let Some(val) = decisions.get(&cc.id)
                && let Some(i) = scalar::as_int(&val.value)
                && !elems.is_empty()
            {
                let arm = clamp_array_index(i, elems.len());
                freeze_rec(store, elems[arm], decisions, memo)
            } else {
                let nc = freeze_rec(store, c, decisions, memo);
                let nxs: Vec<Applied<Term>> = elems
                    .iter()
                    .map(|&x| freeze_rec(store, x, decisions, memo))
                    .collect();
                if nc == store.find(c)
                    && nxs
                        .iter()
                        .zip(elems.iter())
                        .all(|(&a, &b)| a == store.find(b))
                {
                    ct
                } else {
                    store.make_pick(nc, &nxs)
                }
            }
        }
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(..)
        | TermEnode::Integral(..)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => ct,
        TermEnode::Unary(k, a) => {
            let na = freeze_rec(store, a, decisions, memo);
            if na == store.find(a) {
                ct
            } else {
                store.theory.make_unary(k, na)
            }
        }
        TermEnode::Binary(k, a, b) => {
            let na = freeze_rec(store, a, decisions, memo);
            let nb = freeze_rec(store, b, decisions, memo);
            if na == store.find(a) && nb == store.find(b) {
                ct
            } else {
                store.theory.make_binary(k, na, nb)
            }
        }
        TermEnode::Ternary(k, a, b, c) => {
            let na = freeze_rec(store, a, decisions, memo);
            let nb = freeze_rec(store, b, decisions, memo);
            let nc = freeze_rec(store, c, decisions, memo);
            if na == store.find(a) && nb == store.find(b) && nc == store.find(c) {
                ct
            } else {
                store.theory.make_ternary(k, na, nb, nc)
            }
        }
        TermEnode::Quaternary(k, a, b, c, d) => {
            let na = freeze_rec(store, a, decisions, memo);
            let nb = freeze_rec(store, b, decisions, memo);
            let nc = freeze_rec(store, c, decisions, memo);
            let nd = freeze_rec(store, d, decisions, memo);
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
        TermEnode::Items(xs) => {
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| freeze_rec(store, x, decisions, memo))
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
        TermEnode::Index(s, start, end, shared, _limit) => {
            let ns = freeze_rec(store, start, decisions, memo);
            let ne = freeze_rec(store, end, decisions, memo);
            if ns == store.find(start) && ne == store.find(end) {
                ct
            } else {
                let cap = store.index_capacity(ct);
                store.theory.make_index(s, ns, ne, shared, i64::from(cap))
            }
        }
        TermEnode::Fold(op, s, j, body, filter, default) => {
            let nj = freeze_rec(store, j, decisions, memo);
            let nb = freeze_rec(store, body, decisions, memo);
            let nf = freeze_rec(store, filter, decisions, memo);
            let nd = freeze_rec(store, default, decisions, memo);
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
        TermEnode::Read(env, port, mode, index) => {
            let ni = freeze_rec(store, index, decisions, memo);
            if ni == store.find(index) {
                ct
            } else {
                store.theory.make_read(env, port, mode, ni)
            }
        }
        TermEnode::Scan(env, port, dir, decay, body) => {
            let nd = freeze_rec(store, decay, decisions, memo);
            let nb = freeze_rec(store, body, decisions, memo);
            if nd == store.find(decay) && nb == store.find(body) {
                ct
            } else {
                store.theory.make_scan(env, port, dir, nd, nb)
            }
        }
        _ => ct,
    };
    memo.insert(ct, out);
    out
}
