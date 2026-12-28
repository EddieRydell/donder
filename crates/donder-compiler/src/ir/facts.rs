//! Pure-Rust pricing, live-slot collection, and structural sharing / pattern
//! facts over [`super::Arena`].
use super::{Arena, Op, TermId, contains_free};
use donder_language::{
    ir::{Binary, Quaternary, Reducer, Ternary, Unary},
    scalar,
    values::Type,
};
use std::collections::{BTreeSet, HashMap, HashSet};

/// True if `op` is a loop/signal barrier (cannot be freely speculatively masked).
pub(crate) fn is_barrier(op: &Op) -> bool {
    matches!(
        op,
        Op::Fold { .. } | Op::Read { .. } | Op::Scan { .. } | Op::Tap { .. }
    )
}

/// True if `op` is an expensive transcendental, lookup, or color-space operation.
pub(crate) fn is_costly(op: &Op) -> bool {
    matches!(
        op,
        Op::Unary(Unary::Exp | Unary::Log | Unary::Tan, _)
            | Op::Binary(
                Binary::Atan2 | Binary::Power | Binary::GradientSample | Binary::CurveIntegral,
                _,
                _
            )
            | Op::Ternary(
                Ternary::Hsv
                    | Ternary::CurveFirstCrossing
                    | Ternary::CurveLastCrossing
                    | Ternary::TrackAt,
                _,
                _,
                _
            )
            | Op::Quaternary(
                Quaternary::GlyphCoverage | Quaternary::ImageColor,
                _,
                _,
                _,
                _
            )
    )
}

/// Cost-dependency operands of a term.
pub(crate) fn cost_operands(arena: &Arena, id: TermId) -> Vec<TermId> {
    match arena.op(id) {
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => Vec::new(),
        Op::Unary(_, a) | Op::Read { index: a, .. } => vec![*a],
        Op::Binary(_, a, b)
        | Op::Index {
            start: a, end: b, ..
        }
        | Op::Scan {
            decay: a, body: b, ..
        } => vec![*a, *b],
        Op::Ternary(_, a, b, c) | Op::Choose(a, b, c) => vec![*a, *b, *c],
        Op::Quaternary(_, a, b, c, d) => vec![*a, *b, *c, *d],
        Op::Fold {
            index,
            body,
            filter,
            default,
            ..
        } => {
            let Op::Index { start, end, .. } = *arena.op(*index) else {
                unreachable!("fold index must be Index")
            };
            vec![start, end, *body, *filter, *default]
        }
        Op::Tap {
            weight,
            shift,
            value,
            ..
        } => vec![*weight, *shift, *value],
        Op::Switch(x, xs) => {
            let mut out = Vec::with_capacity(1 + xs.len());
            out.push(*x);
            for &arm in xs.iter() {
                if !out[1..].contains(&arm) {
                    out.push(arm);
                }
            }
            out
        }
        Op::Pick(x, xs) => {
            let mut out = Vec::with_capacity(1 + xs.len());
            out.push(*x);
            out.extend_from_slice(xs);
            out
        }
        Op::Items(xs) => xs.to_vec(),
    }
}

fn op_multiplier(op: &Op) -> u128 {
    use donder_esat::{Name, op_weight};
    match op {
        Op::Unary(u, _) => op_weight(Name::from(*u)),
        Op::Binary(b, _, _) => op_weight(Name::from(*b)),
        Op::Ternary(t, _, _, _) => op_weight(Name::from(*t)),
        _ => 1,
    }
}

pub(crate) fn term_weight(arena: &Arena, id: TermId) -> u128 {
    if id == arena.common.absent {
        return 0;
    }
    donder_esat::stage_weight(arena.stage(id)) * op_multiplier(arena.op(id))
}

/// Additive physical score of an implementation root: each distinct term in the
/// `cost_operands` closure is charged once.
pub(crate) fn score_root(arena: &Arena, root: TermId) -> u128 {
    let mut seen = HashSet::new();
    let mut stack = vec![root];
    let mut total = 0u128;
    while let Some(t) = stack.pop() {
        if !seen.insert(t) {
            continue;
        }
        total += term_weight(arena, t);
        for child in cost_operands(arena, t) {
            if !seen.contains(&child) {
                stack.push(child);
            }
        }
    }
    total
}

/// Collect live parameter slot indices referenced by `root`.
pub(crate) fn live_slots(arena: &Arena, root: TermId) -> BTreeSet<usize> {
    let mut visited = HashSet::new();
    let mut slots = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        match arena.op(id) {
            Op::Param(_, k) | Op::Integral(_, k) => {
                slots.insert(*k as usize);
            }
            Op::Absent | Op::Const(_) | Op::Context(_) | Op::Neighbor(_) => {}
            Op::Unary(_, a) | Op::Read { index: a, .. } => stack.push(*a),
            Op::Binary(_, a, b)
            | Op::Index {
                start: a, end: b, ..
            }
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
                stack.push(*a);
                stack.push(*b);
                stack.push(*c);
                stack.push(*d);
            }
            Op::Switch(i, xs) | Op::Pick(i, xs) => {
                stack.push(*i);
                stack.extend_from_slice(xs);
            }
            Op::Items(xs) => stack.extend_from_slice(xs),
        }
    }
    slots
}

fn is_commutative(op: Binary) -> bool {
    matches!(
        op,
        Binary::Add
            | Binary::Multiply
            | Binary::Min
            | Binary::Max
            | Binary::Equal
            | Binary::NotEqual
    )
}

/// Structural equivalence of `x` (under index `j`) and `y` (under index `k`)
/// Two terms are structurally equal modulo renaming binder `a` to `b`.
pub(crate) fn same_at(arena: &Arena, j: TermId, k: TermId, x: TermId, y: TermId) -> bool {
    let mut memo = HashMap::new();
    same_at_rec(arena, j, k, x, y, &mut memo)
}

fn same_at_rec(
    arena: &Arena,
    j: TermId,
    k: TermId,
    t: TermId,
    u: TermId,
    memo: &mut HashMap<(TermId, TermId), bool>,
) -> bool {
    if t == u || (t == j && u == k) {
        return true;
    }
    if let Some(&res) = memo.get(&(t, u)) {
        return res;
    }
    let res = match (arena.op(t), arena.op(u)) {
        (Op::Unary(op1, a), Op::Unary(op2, b)) if op1 == op2 => {
            same_at_rec(arena, j, k, *a, *b, memo)
        }
        (Op::Binary(op1, a, b), Op::Binary(op2, c, d)) if op1 == op2 => {
            (same_at_rec(arena, j, k, *a, *c, memo) && same_at_rec(arena, j, k, *b, *d, memo))
                || (is_commutative(*op1)
                    && arena.ty(*a) == arena.ty(*b)
                    && same_at_rec(arena, j, k, *a, *d, memo)
                    && same_at_rec(arena, j, k, *b, *c, memo))
        }
        (Op::Ternary(op1, a, b, c), Op::Ternary(op2, x, y, z)) if op1 == op2 => {
            same_at_rec(arena, j, k, *a, *x, memo)
                && same_at_rec(arena, j, k, *b, *y, memo)
                && same_at_rec(arena, j, k, *c, *z, memo)
        }
        (Op::Quaternary(op1, a, b, c, d), Op::Quaternary(op2, w, x, y, z)) if op1 == op2 => {
            same_at_rec(arena, j, k, *a, *w, memo)
                && same_at_rec(arena, j, k, *b, *x, memo)
                && same_at_rec(arena, j, k, *c, *y, memo)
                && same_at_rec(arena, j, k, *d, *z, memo)
        }
        (Op::Choose(a, b, c), Op::Choose(x, y, z)) => {
            same_at_rec(arena, j, k, *a, *x, memo)
                && same_at_rec(arena, j, k, *b, *y, memo)
                && same_at_rec(arena, j, k, *c, *z, memo)
        }
        _ => false,
    };
    memo.insert((t, u), res);
    res
}

/// Match a `First`-index search against a `Min`/`Max` over the same constant
/// interval.
pub(crate) fn extremum_for(arena: &Arena, fold_id: TermId) -> Option<TermId> {
    let cm = arena.common;
    let Op::Fold {
        reducer: Reducer::First,
        index: j,
        body,
        filter,
        default,
    } = *arena.op(fold_id)
    else {
        return None;
    };
    if body != j || default == cm.absent {
        return None;
    }
    let Op::Binary(Binary::Equal, a, b) = *arena.op(filter) else {
        return None;
    };
    let Op::Index {
        start: j_lo,
        end: j_hi,
        ..
    } = *arena.op(j)
    else {
        return None;
    };
    let (lo, hi) = (
        scalar::as_int(&arena.as_const(j_lo)?.value)?,
        scalar::as_int(&arena.as_const(j_hi)?.value)?,
    );
    if lo >= hi {
        return None;
    }

    let check = |best: TermId, x: TermId| -> Option<TermId> {
        let Op::Fold {
            reducer: Reducer::Min | Reducer::Max,
            index: k,
            body: y,
            filter: bf,
            ..
        } = *arena.op(best)
        else {
            return None;
        };
        if bf != cm.absent || *arena.ty(best) != Type::Float || contains_free(arena.free(best), j) {
            return None;
        }
        let Op::Index {
            start: k_lo,
            end: k_hi,
            ..
        } = *arena.op(k)
        else {
            return None;
        };
        if k_lo != j_lo || k_hi != j_hi {
            return None;
        }
        same_at(arena, j, k, x, y).then_some(best)
    };

    match (check(a, b), check(b, a)) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

/// Static pixel-varying loop repeat count (`static_loops_repeats` in `compose/specialize.rs`).
pub(crate) fn static_loop_repeats(arena: &Arena, root: TermId) -> u128 {
    let mut visited = HashSet::new();
    let mut stack = vec![root];
    let mut total = 0u128;
    while let Some(t) = stack.pop() {
        if !visited.insert(t) {
            continue;
        }
        match arena.op(t) {
            Op::Fold {
                index,
                body,
                filter,
                default,
                ..
            } => {
                if arena.domain(*body).per_pixel()
                    && let Op::Index { start, end, .. } = *arena.op(*index)
                    && let (Some(lc), Some(hc)) = (arena.as_const(start), arena.as_const(end))
                    && let (Some(l), Some(h)) =
                        (scalar::as_int(&lc.value), scalar::as_int(&hc.value))
                {
                    total = total.saturating_add((i64::from(h) - i64::from(l)).max(0) as u128);
                }
                stack.push(*index);
                stack.push(*body);
                stack.push(*filter);
                stack.push(*default);
            }
            Op::Absent
            | Op::Const(_)
            | Op::Param(..)
            | Op::Integral(..)
            | Op::Context(_)
            | Op::Neighbor(_) => {}
            Op::Unary(_, a) | Op::Read { index: a, .. } => stack.push(*a),
            Op::Binary(_, a, b)
            | Op::Index {
                start: a, end: b, ..
            }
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
            Op::Quaternary(_, a, b, c, d)
            | Op::Tap {
                index: a,
                weight: b,
                shift: c,
                value: d,
                ..
            } => {
                stack.push(*a);
                stack.push(*b);
                stack.push(*c);
                stack.push(*d);
            }
            Op::Switch(i, xs) | Op::Pick(i, xs) => {
                stack.push(*i);
                stack.extend_from_slice(xs);
            }
            Op::Items(xs) => stack.extend_from_slice(xs),
        }
    }
    total
}
