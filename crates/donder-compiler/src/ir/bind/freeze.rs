//! Control freezing and fixed-point settling for bound invocations.
use super::{BindCache, FreezeStepKey, FreezeStepKeyRef, collect_reachable, is_closed};
use crate::ir::{
    Arena, EnvId, Op, TermId,
    eval::Evaluator,
    normalize::{CtxKeyRef, NormalizeCtx, normalize_with_ctx},
};
use donder_language::{
    ir::{Binary, Constant, Domain, Unary},
    sampling::clamp_array_index,
    scalar,
    values::{Type, Value},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

fn collect_bound_selectors(
    arena: &Arena,
    id: TermId,
    seen: &mut HashSet<TermId>,
    out: &mut Vec<TermId>,
) {
    if arena.is_const(id) {
        return;
    }
    if is_closed(arena, id) {
        if *arena.ty(id) == Type::Int && seen.insert(id) {
            out.push(id);
        }
        return;
    }
    match arena.op(id) {
        Op::Unary(Unary::Negate, a) => collect_bound_selectors(arena, *a, seen, out),
        Op::Binary(Binary::Min | Binary::Max | Binary::Add | Binary::Subtract, a, b) => {
            collect_bound_selectors(arena, *a, seen, out);
            collect_bound_selectors(arena, *b, seen, out);
        }
        Op::Choose(_, a, b) => {
            collect_bound_selectors(arena, *a, seen, out);
            collect_bound_selectors(arena, *b, seen, out);
        }
        Op::Switch(_, xs) | Op::Pick(_, xs) => {
            for &x in xs.iter() {
                collect_bound_selectors(arena, x, seen, out);
            }
        }
        _ => {}
    }
}

fn collect_fold_guard_rhs(arena: &Arena, index: TermId, filter: TermId, out: &mut Vec<TermId>) {
    match *arena.op(filter) {
        Op::Binary(Binary::Less, lhs, rhs) => {
            let matches_guard = lhs == index
                || matches!(*arena.op(lhs), Op::Unary(Unary::IntToFloat, inner) if inner == index);
            if matches_guard {
                out.push(rhs);
            }
        }
        Op::Choose(c, a, b) if b == arena.common.no => {
            collect_fold_guard_rhs(arena, index, c, out);
            collect_fold_guard_rhs(arena, index, a, out);
        }
        _ => {}
    }
}

fn ensure_root_meta(arena: &Arena, root: TermId, cache: &mut BindCache) {
    if cache.root_meta.contains_key(&root) {
        return;
    }
    let nodes = collect_reachable(arena, root);
    let mut selectors = Vec::new();
    let mut seen_sel = HashSet::new();
    for id in nodes {
        match arena.op(id) {
            Op::Choose(c, _, _) | Op::Switch(c, _) | Op::Pick(c, _) if arena.stage(id) > 0 => {
                if !arena.is_const(*c) && is_closed(arena, *c) && seen_sel.insert(*c) {
                    selectors.push(*c);
                }
            }
            Op::Index { start, end, .. } => {
                collect_bound_selectors(arena, *start, &mut seen_sel, &mut selectors);
                collect_bound_selectors(arena, *end, &mut seen_sel, &mut selectors);
            }
            Op::Fold { index, filter, .. } => {
                let mut guards = Vec::new();
                collect_fold_guard_rhs(arena, *index, *filter, &mut guards);
                for rhs in guards {
                    if !arena.is_const(rhs) && is_closed(arena, rhs) && seen_sel.insert(rhs) {
                        selectors.push(rhs);
                    }
                }
            }
            _ => {}
        }
    }
    cache.root_meta.insert(root, selectors.into_boxed_slice());
}

/// Freeze closed controls to a fixed point, materializing `NormalizeCtx` lazily
/// only on a cache miss.
#[allow(clippy::too_many_arguments)]
pub(super) fn settle_bound_lazy(
    arena: &mut Arena,
    mut root: TermId,
    _env: EnvId,
    frame: &[Constant],
    ctx_key: Option<CtxKeyRef<'_>>,
    lazy_ctx: &mut Option<Arc<NormalizeCtx>>,
    mut ensure_ctx: impl FnMut(&mut Option<Arc<NormalizeCtx>>),
    cache: &mut BindCache,
) -> TermId {
    let mut vals: Vec<Option<Constant>> = Vec::new();
    loop {
        ensure_root_meta(arena, root, cache);
        let selectors = &cache.root_meta[&root];
        if selectors.is_empty() {
            break;
        }
        vals.clear();
        vals.reserve(selectors.len());
        {
            let mut eval: Option<Evaluator<'_>> = None;
            for &s in selectors.iter() {
                let v = match *arena.op(s) {
                    Op::Param(_, slot) if arena.domain(s) == Domain::PARAM => {
                        frame.get(slot as usize).cloned()
                    }
                    _ => eval
                        .get_or_insert_with(|| Evaluator::new(arena, frame))
                        .eval(s),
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
            cached
        } else {
            let selectors = cache.root_meta[&root].clone();
            let mut decisions = HashMap::with_capacity(selectors.len());
            for (&s, v) in selectors.iter().zip(vals.iter()) {
                if let Some(c) = v {
                    decisions.insert(s, c.clone());
                }
            }
            let mut memo = HashMap::new();
            let frozen = freeze_rec(arena, root, &decisions, &mut memo);
            ensure_ctx(lazy_ctx);
            let norm = normalize_with_ctx(arena, frozen, true, lazy_ctx.as_deref());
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
    arena: &mut Arena,
    root: TermId,
    env: EnvId,
    frame: &[Constant],
    cache: &mut BindCache,
) -> TermId {
    let mut no_ctx = None;
    settle_bound_lazy(arena, root, env, frame, None, &mut no_ctx, |_| {}, cache)
}

/// Freeze closed controls to a fixed point.
pub(super) fn settle_bound(
    arena: &mut Arena,
    mut root: TermId,
    _env: EnvId,
    frame: &[Constant],
    ctx: Option<&NormalizeCtx>,
) -> TermId {
    loop {
        let decisions = collect_decisions(arena, root, frame);
        if decisions.is_empty() {
            break;
        }
        let mut memo = HashMap::new();
        let frozen = freeze_rec(arena, root, &decisions, &mut memo);
        let next = normalize_with_ctx(arena, frozen, true, ctx);
        if next == root {
            break;
        }
        root = next;
    }
    root
}

fn collect_decisions(arena: &Arena, root: TermId, frame: &[Constant]) -> HashMap<TermId, Constant> {
    let nodes = collect_reachable(arena, root);
    let mut selectors = Vec::new();
    let mut seen_sel = HashSet::new();
    for id in nodes {
        match arena.op(id) {
            Op::Choose(c, _, _) | Op::Switch(c, _) | Op::Pick(c, _) if arena.stage(id) > 0 => {
                if !arena.is_const(*c) && is_closed(arena, *c) && seen_sel.insert(*c) {
                    selectors.push(*c);
                }
            }
            Op::Index { start, end, .. } => {
                collect_bound_selectors(arena, *start, &mut seen_sel, &mut selectors);
                collect_bound_selectors(arena, *end, &mut seen_sel, &mut selectors);
            }
            Op::Fold { index, filter, .. } => {
                let mut guards = Vec::new();
                collect_fold_guard_rhs(arena, *index, *filter, &mut guards);
                for rhs in guards {
                    if !arena.is_const(rhs) && is_closed(arena, rhs) && seen_sel.insert(rhs) {
                        selectors.push(rhs);
                    }
                }
            }
            _ => {}
        }
    }
    if selectors.is_empty() {
        return HashMap::new();
    }
    let mut eval = Evaluator::new(arena, frame);
    let mut out = HashMap::new();
    for s in selectors {
        if !out.contains_key(&s)
            && let Some(v) = eval.eval(s)
        {
            out.insert(s, v);
        }
    }
    out
}

fn freeze_rec(
    arena: &mut Arena,
    id: TermId,
    decisions: &HashMap<TermId, Constant>,
    memo: &mut HashMap<TermId, TermId>,
) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    if let Some(val) = decisions.get(&id) {
        let c = arena.intern(Op::Const(val.clone()));
        memo.insert(id, c);
        return c;
    }
    let op = arena.op(id).clone();
    let out = match op {
        Op::Choose(c, a, b) => {
            if let Some(val) = decisions.get(&c)
                && let Some(bval) = scalar::as_bool(&val.value)
            {
                let active = if bval { a } else { b };
                freeze_rec(arena, active, decisions, memo)
            } else {
                let nc = freeze_rec(arena, c, decisions, memo);
                let na = freeze_rec(arena, a, decisions, memo);
                let nb = freeze_rec(arena, b, decisions, memo);
                if nc == c && na == a && nb == b {
                    id
                } else {
                    arena.intern(Op::Choose(nc, na, nb))
                }
            }
        }
        Op::Switch(c, xs) => {
            if let Some(val) = decisions.get(&c)
                && let (Type::Enum(names), Value::Enum(name)) = (&val.ty, &val.value)
                && let Some(arm) = names.iter().position(|n| n == name)
                && let Some(&active) = xs.get(arm)
            {
                freeze_rec(arena, active, decisions, memo)
            } else {
                let nc = freeze_rec(arena, c, decisions, memo);
                let nxs: Box<[TermId]> = xs
                    .iter()
                    .map(|&x| freeze_rec(arena, x, decisions, memo))
                    .collect();
                if nc == c && nxs == xs {
                    id
                } else {
                    arena.intern(Op::Switch(nc, nxs))
                }
            }
        }
        Op::Pick(c, xs) => {
            if let Some(val) = decisions.get(&c)
                && let Some(i) = scalar::as_int(&val.value)
                && !xs.is_empty()
            {
                let arm = clamp_array_index(i, xs.len());
                freeze_rec(arena, xs[arm], decisions, memo)
            } else {
                let nc = freeze_rec(arena, c, decisions, memo);
                let nxs: Box<[TermId]> = xs
                    .iter()
                    .map(|&x| freeze_rec(arena, x, decisions, memo))
                    .collect();
                if nc == c && nxs == xs {
                    id
                } else {
                    arena.intern(Op::Pick(nc, nxs))
                }
            }
        }
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => id,
        Op::Unary(k, a) => {
            let na = freeze_rec(arena, a, decisions, memo);
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = freeze_rec(arena, a, decisions, memo);
            let nb = freeze_rec(arena, b, decisions, memo);
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = freeze_rec(arena, a, decisions, memo);
            let nb = freeze_rec(arena, b, decisions, memo);
            let nc = freeze_rec(arena, c, decisions, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = freeze_rec(arena, a, decisions, memo);
            let nb = freeze_rec(arena, b, decisions, memo);
            let nc = freeze_rec(arena, c, decisions, memo);
            let nd = freeze_rec(arena, d, decisions, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Items(xs) => {
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| freeze_rec(arena, x, decisions, memo))
                .collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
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
            let ns = freeze_rec(arena, start, decisions, memo);
            let ne = freeze_rec(arena, end, decisions, memo);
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
            let nj = freeze_rec(arena, index, decisions, memo);
            let nb = freeze_rec(arena, body, decisions, memo);
            let nf = freeze_rec(arena, filter, decisions, memo);
            let nd = freeze_rec(arena, default, decisions, memo);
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
            env,
            port,
            mode,
            index,
        } => {
            let ni = freeze_rec(arena, index, decisions, memo);
            if ni == index {
                id
            } else {
                arena.intern(Op::Read {
                    env,
                    port,
                    mode,
                    index: ni,
                })
            }
        }
        Op::Scan {
            env,
            port,
            direction,
            decay,
            body,
        } => {
            let nd = freeze_rec(arena, decay, decisions, memo);
            let nb = freeze_rec(arena, body, decisions, memo);
            if nd == decay && nb == body {
                id
            } else {
                arena.intern(Op::Scan {
                    env,
                    port,
                    direction,
                    decay: nd,
                    body: nb,
                })
            }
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
            let ni = freeze_rec(arena, index, decisions, memo);
            let nw = freeze_rec(arena, weight, decisions, memo);
            let ns = freeze_rec(arena, shift, decisions, memo);
            let nv = freeze_rec(arena, value, decisions, memo);
            if ni == index && nw == weight && ns == shift && nv == value {
                id
            } else {
                arena.intern(Op::Tap {
                    env,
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
