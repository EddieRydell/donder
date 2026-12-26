//! Post-search strip variants: guarded culling and prefix-packed compaction
//! directly on [`super::Arena`].
use super::{
    Arena, Op, TermId, analysis,
    normalize::{normalize, substitute},
};
use crate::optimize::native::Band;
use donder_language::{
    ir::{Binary, Context, Reducer, Ternary, Unary},
    sampling::EXP_ZERO,
    scalar,
    values::{Type, Value},
    vm::STRIP,
};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Produce the 1..=3 candidate execution roots `[guarded?, selected, packed?]`
/// in tie-breaking order.
pub(crate) fn candidates(arena: &mut Arena, selected: TermId) -> Vec<TermId> {
    let selected = crate::ir::bind::recognize_stencils(arena, selected);
    let reachable = collect_reachable(arena, selected);
    let folds: Vec<TermId> = reachable
        .iter()
        .copied()
        .filter(|&id| matches!(arena.op(id), Op::Fold { .. }))
        .collect();

    if folds.is_empty() {
        return vec![selected];
    }

    let mut ordered_memo: HashMap<TermId, bool> = HashMap::new();
    let mut guarded_masks: HashMap<TermId, TermId> = HashMap::new();
    let mut packed_specs: HashMap<TermId, PackSpec> = HashMap::new();

    for &fold_id in &folds {
        if let Some(mask) = propose_guard(arena, fold_id) {
            guarded_masks.insert(fold_id, mask);
        }
        if let Some(pack) = propose_pack(arena, fold_id, &mut ordered_memo) {
            packed_specs.insert(fold_id, pack);
        }
    }

    let mut out = Vec::with_capacity(3);
    if !guarded_masks.is_empty() {
        let mut memo = HashMap::new();
        let raw = apply_guards(arena, selected, &guarded_masks, &mut memo);
        let guarded = normalize(arena, raw, true);
        if guarded != selected {
            out.push(guarded);
        }
    }
    out.push(selected);
    if !packed_specs.is_empty() {
        let mut memo = HashMap::new();
        let raw = apply_packs(arena, selected, &packed_specs, &mut memo);
        let packed = normalize(arena, raw, true);
        if !out.contains(&packed) {
            out.push(packed);
        }
    }
    out
}

fn visit_children(arena: &Arena, id: TermId, mut f: impl FnMut(TermId)) {
    match arena.op(id) {
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => {}
        Op::Unary(_, a) | Op::Read { index: a, .. } => f(*a),
        Op::Binary(_, a, b)
        | Op::Index {
            start: a, end: b, ..
        }
        | Op::Scan {
            decay: a, body: b, ..
        } => {
            f(*a);
            f(*b);
        }
        Op::Ternary(_, a, b, c) | Op::Choose(a, b, c) => {
            f(*a);
            f(*b);
            f(*c);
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
            f(*a);
            f(*b);
            f(*c);
            f(*d);
        }
        Op::Switch(i, xs) | Op::Pick(i, xs) => {
            f(*i);
            for &x in xs.iter() {
                f(x);
            }
        }
        Op::Items(xs) => {
            for &x in xs.iter() {
                f(x);
            }
        }
    }
}

fn collect_reachable(arena: &Arena, root: TermId) -> Vec<TermId> {
    let mut visited = HashSet::new();
    let mut order = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        order.push(id);
        visit_children(arena, id, |c| stack.push(c));
    }
    order
}

fn is_ordered(arena: &Arena, id: TermId, memo: &mut HashMap<TermId, bool>) -> bool {
    if let Some(&v) = memo.get(&id) {
        return v;
    }
    let res = if matches!(
        arena.op(id),
        Op::Fold { .. } | Op::Scan { .. } | Op::Tap { .. }
    ) {
        true
    } else {
        let mut any = false;
        visit_children(arena, id, |c| {
            if !any && is_ordered(arena, c, memo) {
                any = true;
            }
        });
        any
    };
    memo.insert(id, res);
    res
}

fn inner_ordered(arena: &Arena, fold_id: TermId, memo: &mut HashMap<TermId, bool>) -> bool {
    let mut any = false;
    visit_children(arena, fold_id, |c| {
        if !any && is_ordered(arena, c, memo) {
            any = true;
        }
    });
    any
}

#[derive(Clone, Copy)]
struct PackSpec {
    accepted: TermId,
    old_index: TermId,
    original: TermId,
    body: TermId,
    rest: TermId,
}

fn propose_pack(
    arena: &mut Arena,
    fold_id: TermId,
    ordered_memo: &mut HashMap<TermId, bool>,
) -> Option<PackSpec> {
    let Op::Fold {
        reducer,
        index,
        body,
        filter,
        default,
    } = *arena.op(fold_id)
    else {
        return None;
    };
    if default != arena.common.absent
        || !matches!(reducer, Reducer::Sum | Reducer::Min | Reducer::Max)
        || !arena.free(fold_id).is_empty()
        || inner_ordered(arena, fold_id, ordered_memo)
    {
        return None;
    }

    let Op::Index {
        scope,
        binder,
        start,
        end,
        ..
    } = *arena.op(index)
    else {
        return None;
    };
    let (lo, hi) = (
        scalar::as_int(&arena.as_const(start)?.value)?,
        scalar::as_int(&arena.as_const(end)?.value)?,
    );
    let n = i64::from(hi) - i64::from(lo);
    if !(2..STRIP as i64).contains(&n) {
        return None;
    }

    let cm = arena.common;
    let Op::Choose(test, a, b) = *arena.op(filter) else {
        return None;
    };
    let (rest, bit) = if b == cm.no {
        (a, arena.intern(Op::Choose(test, cm.one, cm.zero)))
    } else if a == cm.no && b != cm.no {
        (b, arena.intern(Op::Choose(test, cm.zero, cm.one)))
    } else {
        return None;
    };

    if arena.stage(rest) != 4 || arena.free(test) != [index] || arena.stage(test) > 2 {
        return None;
    }

    let n_const = arena.const_val(Value::Int(n as i32));
    let prefix = arena.intern(Op::Fold {
        reducer: Reducer::RunningSum,
        index,
        body: bit,
        filter: cm.absent,
        default: cm.absent,
    });
    let entry = arena.intern(Op::Binary(Binary::Entry, prefix, n_const));
    let count = arena.intern(Op::Unary(Unary::FloatToInt, entry));
    let accepted = arena.intern(Op::Index {
        scope,
        binder,
        start: cm.iz,
        end: count,
        shared: false,
        limit: n as u32,
    });
    let acc_f = arena.intern(Op::Unary(Unary::IntToFloat, accepted));
    let position = arena.intern(Op::Ternary(Ternary::Partition, prefix, n_const, acc_f));
    let pos_minus_1 = arena.intern(Op::Binary(Binary::Subtract, position, cm.io));
    let original = arena.intern(Op::Binary(Binary::Add, start, pos_minus_1));

    Some(PackSpec {
        accepted,
        old_index: index,
        original,
        body,
        rest,
    })
}

fn propose_guard(arena: &mut Arena, fold_id: TermId) -> Option<TermId> {
    let Op::Fold {
        reducer,
        body,
        filter,
        default,
        ..
    } = *arena.op(fold_id)
    else {
        return None;
    };
    let cm = arena.common;
    let mut best: Option<(u8, TermId)> = None;
    let mut consider = |rank: u8, mask: TermId| {
        if best.is_none_or(|(r, m)| (rank, mask) < (r, m)) {
            best = Some((rank, mask));
        }
    };

    let mut ep_memo = HashMap::new();
    let initial_test = if filter == cm.absent {
        cm.yes
    } else if arena.stage(filter) < 4 {
        filter
    } else {
        let m = may_pass(arena, filter, &mut ep_memo);
        let t = arena.intern(Op::Choose(m, filter, cm.no));
        if m != cm.yes {
            consider(4, t);
        }
        t
    };

    let zero_identity = reducer == Reducer::Sum
        || (reducer == Reducer::Max
            && *arena.ty(body) == Type::Color
            && (default == cm.absent || default == cm.black));
    if !zero_identity {
        return best.map(|(_, m)| m);
    }

    let make_cut = |arena: &mut Arena,
                    base_test: TermId,
                    valid: TermId,
                    positive: TermId,
                    axis: TermId,
                    end: TermId|
     -> TermId {
        let eq_end = arena.intern(Op::Binary(Binary::Equal, end, end));
        let pos_ok = arena.intern(Op::Choose(positive, eq_end, cm.no));
        let ok = arena.intern(Op::Choose(valid, pos_ok, cm.no));
        let le = arena.intern(Op::Binary(Binary::LessEqual, axis, end));
        let inside = arena.intern(Op::Choose(ok, le, cm.yes));
        arena.intern(Op::Choose(base_test, inside, cm.no))
    };

    // Scaled zero-weight skip.
    if let Op::Binary(Binary::Multiply, a, b) = *arena.op(body)
        && *arena.ty(a) == Type::Color
        && *arena.ty(b) == Type::Float
        && !arena.free(b).is_empty()
        && is_saturating(arena, b, 5)
        && is_hot(arena, a)
        && let Some(check) = safe_when(arena, a)
    {
        let ne_zero = arena.intern(Op::Binary(Binary::NotEqual, b, cm.zero));
        let keep_inner = arena.intern(Op::Choose(check, ne_zero, cm.yes));
        let keep = arena.intern(Op::Choose(initial_test, keep_inner, cm.no));

        consider(2, keep);

        let b_tails = find_tails(arena, b);
        if !b_tails.is_empty()
            && let Some(valid_body) = safe_when(arena, body)
        {
            for (axis, positive, end) in b_tails {
                let mask = make_cut(arena, initial_test, valid_body, positive, axis, end);
                consider(0, mask);
            }
        }

        let a_tails = find_tails(arena, a);
        if !a_tails.is_empty() {
            let b_fin = arena.intern(Op::Binary(Binary::Equal, b, b));
            for (axis, positive, end) in a_tails {
                let pos = arena.intern(Op::Choose(b_fin, positive, cm.no));
                let mask = make_cut(arena, keep, check, pos, axis, end);
                consider(1, mask);
            }
        }
    }

    // Direct body tail.
    let body_tails = find_tails(arena, body);
    if !body_tails.is_empty()
        && let Some(valid) = safe_when(arena, body)
    {
        for (axis, positive, end) in body_tails {
            let mask = make_cut(arena, initial_test, valid, positive, axis, end);
            consider(3, mask);
        }
    }

    best.map(|(_, m)| m)
}

fn may_pass(
    arena: &mut Arena,
    t: TermId,
    ep_memo: &mut HashMap<TermId, Option<(TermId, TermId)>>,
) -> TermId {
    if arena.stage(t) < 4 {
        return t;
    }
    let cm = arena.common;
    match *arena.op(t) {
        Op::Choose(c, a, b) => {
            if b == cm.no {
                let x = may_pass(arena, c, ep_memo);
                let y = may_pass(arena, a, ep_memo);
                arena.intern(Op::Choose(x, y, cm.no))
            } else if a == cm.yes && b != cm.no {
                let x = may_pass(arena, c, ep_memo);
                let y = may_pass(arena, b, ep_memo);
                arena.intern(Op::Choose(x, cm.yes, y))
            } else {
                cm.yes
            }
        }
        Op::Binary(
            k @ (Binary::Less | Binary::LessEqual | Binary::Greater | Binary::GreaterEqual),
            a,
            b,
        ) => {
            let Some((l, h)) = endpoints(arena, a, ep_memo) else {
                return cm.yes;
            };
            let Some((x, y)) = endpoints(arena, b, ep_memo) else {
                return cm.yes;
            };
            let disjoint = match k {
                Binary::Less => arena.intern(Op::Binary(Binary::GreaterEqual, l, y)),
                Binary::LessEqual => arena.intern(Op::Binary(Binary::Greater, l, y)),
                Binary::Greater => arena.intern(Op::Binary(Binary::LessEqual, h, x)),
                Binary::GreaterEqual => arena.intern(Op::Binary(Binary::Less, h, x)),
                _ => unreachable!(),
            };
            arena.intern(Op::Unary(Unary::Not, disjoint))
        }
        _ => cm.yes,
    }
}

fn endpoints(
    arena: &mut Arena,
    t: TermId,
    memo: &mut HashMap<TermId, Option<(TermId, TermId)>>,
) -> Option<(TermId, TermId)> {
    if let Some(&cached) = memo.get(&t) {
        return cached;
    }
    let res = if arena.stage(t) < 4 {
        matches!(arena.ty(t), Type::Int | Type::Float).then_some((t, t))
    } else {
        let cm = arena.common;
        let is_float = *arena.ty(t) == Type::Float;
        match *arena.op(t) {
            Op::Context(
                Context::PixelIndex
                | Context::PixelX
                | Context::PixelY
                | Context::PixelZ
                | Context::PixelMember
                | Context::PixelStrand
                | Context::PixelAlong,
            ) => {
                let lo = arena.intern(Op::Unary(Unary::GroupMin, t));
                let hi = arena.intern(Op::Unary(Unary::GroupMax, t));
                Some((lo, hi))
            }
            Op::Unary(
                k @ (Unary::IntToFloat | Unary::Floor | Unary::Ceil | Unary::Round | Unary::Sqrt),
                a,
            ) => endpoints(arena, a, memo)
                .map(|(l, h)| (arena.intern(Op::Unary(k, l)), arena.intern(Op::Unary(k, h)))),
            Op::Unary(Unary::Negate, a) if is_float => endpoints(arena, a, memo).map(|(l, h)| {
                (
                    arena.intern(Op::Unary(Unary::Negate, h)),
                    arena.intern(Op::Unary(Unary::Negate, l)),
                )
            }),
            Op::Unary(Unary::Abs, a) if is_float => endpoints(arena, a, memo).map(|(l, h)| {
                let neg_h = arena.intern(Op::Unary(Unary::Negate, h));
                let neg_l = arena.intern(Op::Unary(Unary::Negate, l));
                let m1 = arena.intern(Op::Binary(Binary::Max, l, neg_h));
                let lo = arena.intern(Op::Binary(Binary::Max, m1, cm.zero));
                let hi = arena.intern(Op::Binary(Binary::Max, neg_l, h));
                (lo, hi)
            }),
            Op::Unary(Unary::Sin | Unary::Cos, _) => Some((cm.neg_one, cm.one)),
            Op::Binary(Binary::Atan2, _, _) => {
                let pi = arena.const_val(Value::Float(std::f32::consts::PI));
                let neg_pi = arena.intern(Op::Unary(Unary::Negate, pi));
                Some((neg_pi, pi))
            }
            Op::Binary(Binary::Add, a, b) if is_float => {
                let (l, h) = endpoints(arena, a, memo)?;
                let (x, y) = endpoints(arena, b, memo)?;
                Some((
                    arena.intern(Op::Binary(Binary::Add, l, x)),
                    arena.intern(Op::Binary(Binary::Add, h, y)),
                ))
            }
            Op::Binary(Binary::Subtract, a, b) if is_float => {
                let (l, h) = endpoints(arena, a, memo)?;
                let (x, y) = endpoints(arena, b, memo)?;
                Some((
                    arena.intern(Op::Binary(Binary::Subtract, l, y)),
                    arena.intern(Op::Binary(Binary::Subtract, h, x)),
                ))
            }
            Op::Binary(Binary::Min, a, b) if is_float => {
                let (l, h) = endpoints(arena, a, memo)?;
                let (x, y) = endpoints(arena, b, memo)?;
                Some((
                    arena.intern(Op::Binary(Binary::Min, l, x)),
                    arena.intern(Op::Binary(Binary::Min, h, y)),
                ))
            }
            Op::Binary(Binary::Max, a, b) if is_float => {
                let (l, h) = endpoints(arena, a, memo)?;
                let (x, y) = endpoints(arena, b, memo)?;
                Some((
                    arena.intern(Op::Binary(Binary::Max, l, x)),
                    arena.intern(Op::Binary(Binary::Max, h, y)),
                ))
            }
            Op::Binary(Binary::Multiply, a, b) if is_float && a == b => {
                let (l, h) = endpoints(arena, a, memo)?;
                let x = arena.intern(Op::Binary(Binary::Multiply, l, l));
                let y = arena.intern(Op::Binary(Binary::Multiply, h, h));
                let gt0 = arena.intern(Op::Binary(Binary::Greater, l, cm.zero));
                let lt0 = arena.intern(Op::Binary(Binary::Less, h, cm.zero));
                let inner = arena.intern(Op::Choose(lt0, y, cm.zero));
                let lo = arena.intern(Op::Choose(gt0, x, inner));
                let hi = arena.intern(Op::Binary(Binary::Max, x, y));
                Some((lo, hi))
            }
            Op::Binary(Binary::Multiply, a, b) if is_float => {
                let (l, h) = endpoints(arena, a, memo)?;
                let (x, y) = endpoints(arena, b, memo)?;
                let c0 = arena.intern(Op::Binary(Binary::Multiply, l, x));
                let c1 = arena.intern(Op::Binary(Binary::Multiply, l, y));
                let c2 = arena.intern(Op::Binary(Binary::Multiply, h, x));
                let c3 = arena.intern(Op::Binary(Binary::Multiply, h, y));
                let mn1 = arena.intern(Op::Binary(Binary::Min, c0, c1));
                let mn2 = arena.intern(Op::Binary(Binary::Min, mn1, c2));
                let lo = arena.intern(Op::Binary(Binary::Min, mn2, c3));
                let mx1 = arena.intern(Op::Binary(Binary::Max, c0, c1));
                let mx2 = arena.intern(Op::Binary(Binary::Max, mx1, c2));
                let hi = arena.intern(Op::Binary(Binary::Max, mx2, c3));
                Some((lo, hi))
            }
            Op::Binary(Binary::Divide, a, b) if is_float => {
                let (l, h) = endpoints(arena, a, memo)?;
                let (x, y) = endpoints(arena, b, memo)?;
                if x != y {
                    return None;
                }
                let u = arena.intern(Op::Binary(Binary::Divide, l, x));
                let v = arena.intern(Op::Binary(Binary::Divide, h, x));
                Some((
                    arena.intern(Op::Binary(Binary::Min, u, v)),
                    arena.intern(Op::Binary(Binary::Max, u, v)),
                ))
            }
            Op::Binary(Binary::Remainder, a, b) if is_float && arena.stage(b) < 4 => {
                let (l, _) = endpoints(arena, a, memo)?;
                let y = arena.intern(Op::Unary(Unary::Abs, b));
                let ge0 = arena.intern(Op::Binary(Binary::GreaterEqual, l, cm.zero));
                let neg_y = arena.intern(Op::Unary(Unary::Negate, y));
                let lo = arena.intern(Op::Choose(ge0, cm.zero, neg_y));
                Some((lo, y))
            }
            Op::Ternary(Ternary::Clamp, a, b, c) => {
                let (l, h) = endpoints(arena, a, memo)?;
                let (x, y) = endpoints(arena, b, memo)?;
                let (u, v) = endpoints(arena, c, memo)?;
                let m1 = arena.intern(Op::Binary(Binary::Max, l, x));
                let lo = arena.intern(Op::Binary(Binary::Min, m1, u));
                let m2 = arena.intern(Op::Binary(Binary::Max, h, y));
                let hi = arena.intern(Op::Binary(Binary::Min, m2, v));
                Some((lo, hi))
            }
            Op::Choose(c, a, b) if is_float => {
                let (l, h) = endpoints(arena, a, memo)?;
                let (x, y) = endpoints(arena, b, memo)?;
                if arena.stage(c) == 4 {
                    Some((
                        arena.intern(Op::Binary(Binary::Min, l, x)),
                        arena.intern(Op::Binary(Binary::Max, h, y)),
                    ))
                } else {
                    Some((
                        arena.intern(Op::Choose(c, l, x)),
                        arena.intern(Op::Choose(c, h, y)),
                    ))
                }
            }
            _ => None,
        }
    };
    memo.insert(t, res);
    res
}

fn find_tails(arena: &mut Arena, t: TermId) -> Vec<(TermId, TermId, TermId)> {
    let mut out = Vec::new();
    let cm = arena.common;
    let push_tail = |arena: &mut Arena,
                     out: &mut Vec<(TermId, TermId, TermId)>,
                     axis: TermId,
                     pos: TermId,
                     end: TermId| {
        if let Op::Unary(Unary::Sqrt, u) = *arena.op(axis)
            && arena.stage(u) == 4
            && arena.bounds(u).nonnegative()
        {
            let nonneg = arena.intern(Op::Binary(Binary::GreaterEqual, end, cm.zero));
            let ok = arena.intern(Op::Choose(pos, nonneg, cm.no));
            let end2 = arena.intern(Op::Binary(Binary::Multiply, end, end));
            out.push((u, ok, end2));
        } else {
            out.push((axis, pos, end));
        }
    };
    if arena.stage(t) == 4 {
        let ramp_arg = match *arena.op(t) {
            Op::Binary(Binary::Max, a, b) if b == cm.zero => Some(a),
            Op::Binary(Binary::Max, a, b) if a == cm.zero => Some(b),
            Op::Ternary(Ternary::Clamp, a, lo, hi)
                if lo == cm.zero && arena.bounds(hi).nonnegative() =>
            {
                Some(a)
            }
            Op::Unary(Unary::Smoothstep, a) => Some(a),
            _ => None,
        };
        if let Some(arg) = ramp_arg {
            match *arena.op(arg) {
                Op::Binary(Binary::Subtract, lhs, rhs) => {
                    if lhs == cm.one
                        && let Op::Binary(Binary::Divide, axis, w) = *arena.op(rhs)
                        && arena.stage(axis) == 4
                        && arena.stage(w) < 4
                    {
                        let pos = arena.intern(Op::Binary(Binary::Greater, w, cm.zero));
                        push_tail(arena, &mut out, axis, pos, w);
                    } else if *arena.ty(lhs) == Type::Float
                        && arena.stage(lhs) < 4
                        && arena.stage(rhs) == 4
                    {
                        if let Op::Binary(Binary::Multiply, x, y) = *arena.op(rhs) {
                            let pair = if arena.stage(x) == 4 && arena.stage(y) < 4 {
                                Some((x, y))
                            } else if arena.stage(y) == 4 && arena.stage(x) < 4 {
                                Some((y, x))
                            } else {
                                None
                            };
                            if let Some((axis, k)) = pair {
                                let k_pos = arena.intern(Op::Binary(Binary::Greater, k, cm.zero));
                                let l_pos = arena.intern(Op::Binary(Binary::Greater, lhs, cm.zero));
                                let pos = arena.intern(Op::Choose(k_pos, l_pos, cm.no));
                                let end = arena.intern(Op::Binary(Binary::Divide, lhs, k));
                                push_tail(arena, &mut out, axis, pos, end);
                            }
                        } else {
                            let pos = arena.intern(Op::Binary(Binary::Greater, lhs, cm.zero));
                            push_tail(arena, &mut out, rhs, pos, lhs);
                        }
                    }
                }
                Op::Binary(Binary::Add, a, b) => {
                    let pair = if arena.stage(a) == 4 && arena.stage(b) < 4 {
                        Some((a, b))
                    } else if arena.stage(b) == 4 && arena.stage(a) < 4 {
                        Some((b, a))
                    } else {
                        None
                    };
                    if let Some((prod, c)) = pair
                        && let Op::Binary(Binary::Multiply, x, y) = *arena.op(prod)
                    {
                        let scaled = if arena.stage(x) == 4 && arena.stage(y) < 4 {
                            Some((x, y))
                        } else if arena.stage(y) == 4 && arena.stage(x) < 4 {
                            Some((y, x))
                        } else {
                            None
                        };
                        if let Some((axis, neg_k)) = scaled {
                            let neg = arena.intern(Op::Binary(Binary::Less, neg_k, cm.zero));
                            let c_pos = arena.intern(Op::Binary(Binary::Greater, c, cm.zero));
                            let pos = arena.intern(Op::Choose(neg, c_pos, cm.no));
                            let neg_c = arena.intern(Op::Unary(Unary::Negate, c));
                            let end = arena.intern(Op::Binary(Binary::Divide, neg_c, neg_k));
                            push_tail(arena, &mut out, axis, pos, end);
                        }
                    }
                }
                Op::Binary(Binary::Multiply, a, b) => {
                    let pair = if arena.stage(a) == 4 && arena.stage(b) < 4 {
                        Some((a, b))
                    } else if arena.stage(b) == 4 && arena.stage(a) < 4 {
                        Some((b, a))
                    } else {
                        None
                    };
                    if let Some((diff, k)) = pair
                        && let Op::Binary(Binary::Subtract, lhs, rhs) = *arena.op(diff)
                    {
                        if arena.stage(lhs) == 4 && arena.stage(rhs) < 4 {
                            let neg = arena.intern(Op::Binary(Binary::Less, k, cm.zero));
                            push_tail(arena, &mut out, lhs, neg, rhs);
                        } else if arena.stage(lhs) < 4 && arena.stage(rhs) == 4 {
                            let pos = arena.intern(Op::Binary(Binary::Greater, k, cm.zero));
                            push_tail(arena, &mut out, rhs, pos, lhs);
                        }
                    }
                }
                Op::Binary(Binary::Divide, num, w)
                    if arena.stage(num) == 4 && arena.stage(w) < 4 =>
                {
                    if let Op::Binary(Binary::Subtract, lhs, rhs) = *arena.op(num) {
                        if arena.stage(lhs) == 4 && arena.stage(rhs) < 4 {
                            let neg = arena.intern(Op::Binary(Binary::Less, w, cm.zero));
                            push_tail(arena, &mut out, lhs, neg, rhs);
                        } else if arena.stage(lhs) < 4 && arena.stage(rhs) == 4 {
                            let pos = arena.intern(Op::Binary(Binary::Greater, w, cm.zero));
                            push_tail(arena, &mut out, rhs, pos, lhs);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Op::Unary(Unary::Exp, inner) = *arena.op(t) {
            let cutoff = arena.const_val(Value::Float(1.0 - EXP_ZERO));
            match *arena.op(inner) {
                Op::Binary(Binary::Divide, num, w)
                    if matches!(*arena.op(num), Op::Unary(Unary::Negate, _))
                        && arena.stage(w) < 4 =>
                {
                    let Op::Unary(Unary::Negate, axis) = *arena.op(num) else {
                        unreachable!()
                    };
                    let pos = arena.intern(Op::Binary(Binary::Greater, w, cm.zero));
                    let end = arena.intern(Op::Binary(Binary::Multiply, w, cutoff));
                    push_tail(arena, &mut out, axis, pos, end);
                }
                Op::Unary(Unary::Negate, prod) => {
                    if let Op::Binary(Binary::Multiply, x, y) = *arena.op(prod) {
                        let scaled = if arena.stage(x) == 4 && arena.stage(y) < 4 {
                            Some((x, y))
                        } else if arena.stage(y) == 4 && arena.stage(x) < 4 {
                            Some((y, x))
                        } else {
                            None
                        };
                        if let Some((axis, k)) = scaled {
                            let pos = arena.intern(Op::Binary(Binary::Greater, k, cm.zero));
                            let end = arena.intern(Op::Binary(Binary::Divide, cutoff, k));
                            push_tail(arena, &mut out, axis, pos, end);
                        }
                    } else if arena.stage(prod) == 4 {
                        push_tail(arena, &mut out, prod, cm.yes, cutoff);
                    }
                }
                Op::Binary(Binary::Multiply, x, y) => {
                    let scaled = if arena.stage(x) == 4 && arena.stage(y) < 4 {
                        Some((x, y))
                    } else if arena.stage(y) == 4 && arena.stage(x) < 4 {
                        Some((y, x))
                    } else {
                        None
                    };
                    if let Some((axis, neg_k)) = scaled {
                        if let Op::Unary(Unary::Negate, raw) = *arena.op(axis) {
                            let pos = arena.intern(Op::Binary(Binary::Greater, neg_k, cm.zero));
                            let end = arena.intern(Op::Binary(Binary::Divide, cutoff, neg_k));
                            push_tail(arena, &mut out, raw, pos, end);
                        } else {
                            let pos = arena.intern(Op::Binary(Binary::Less, neg_k, cm.zero));
                            let neg_cutoff = arena.const_val(Value::Float(EXP_ZERO - 1.0));
                            let end = arena.intern(Op::Binary(Binary::Divide, neg_cutoff, neg_k));
                            push_tail(arena, &mut out, axis, pos, end);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    match *arena.op(t) {
        Op::Binary(Binary::Multiply, a, b) if arena.stage(t) == 4 => {
            out.extend(find_tails(arena, a));
            out.extend(find_tails(arena, b));
        }
        Op::Binary(Binary::Add | Binary::Subtract, a, b) if arena.stage(t) == 4 => {
            let ta = find_tails(arena, a);
            let tb = find_tails(arena, b);
            for (ax1, v, x) in &ta {
                for (ax2, w, y) in &tb {
                    if ax1 == ax2 {
                        let pos = arena.intern(Op::Choose(*v, *w, cm.no));
                        let end = arena.intern(Op::Binary(Binary::Max, *x, *y));
                        out.push((*ax1, pos, end));
                    }
                }
            }
        }
        _ => {}
    }

    out
}

fn is_saturating(arena: &Arena, t: TermId, depth: u8) -> bool {
    let cm = arena.common;
    match *arena.op(t) {
        Op::Unary(Unary::Smoothstep | Unary::Exp, _) => true,
        Op::Binary(Binary::Subtract, a, b)
            if a == cm.one && matches!(arena.op(b), Op::Unary(Unary::Smoothstep, _)) =>
        {
            true
        }
        Op::Ternary(Ternary::Clamp, _, lo, _) if lo == cm.zero => true,
        Op::Binary(Binary::Multiply, a, b) if depth > 1 => {
            is_saturating(arena, a, depth - 1) || is_saturating(arena, b, depth - 1)
        }
        _ => false,
    }
}

pub(crate) fn is_barrier(op: &Op) -> bool {
    matches!(
        op,
        Op::Fold { .. } | Op::Read { .. } | Op::Scan { .. } | Op::Tap { .. }
    )
}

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

use donder_language::ir::Quaternary;

fn is_hot(arena: &Arena, root: TermId) -> bool {
    let mut visited: HashSet<TermId> = HashSet::new();
    let mut stack = vec![root];
    while let Some(x) = stack.pop() {
        if visited.contains(&x) || arena.stage(x) < 4 || arena.free(x).is_empty() {
            continue;
        }
        let op = arena.op(x);
        if is_barrier(op) {
            continue;
        }
        if visited.len() >= 16 || is_costly(op) {
            return true;
        }
        visited.insert(x);
        visit_children(arena, x, |c| stack.push(c));
    }
    false
}

fn safe_when(arena: &mut Arena, r: TermId) -> Option<TermId> {
    let cm = arena.common;
    if arena.is_finite(r) {
        return Some(cm.yes);
    }

    // Collect hoistable float subexpressions whose parent depends on a loop index.
    let mut seen = HashSet::new();
    let mut stack = vec![r];
    let mut hoistable = BTreeSet::new();
    while let Some(t) = stack.pop() {
        if !seen.insert(t) {
            continue;
        }
        let t_has_free = !arena.free(t).is_empty();
        visit_children(arena, t, |x| {
            if !arena.free(x).is_empty() {
                stack.push(x);
            } else if t_has_free && *arena.ty(x) == Type::Float {
                hoistable.insert(x);
            }
        });
    }

    let eps = 1.0f32 / 65536.0f32;
    let eps_band = Band::datum(&Value::Float(eps));
    let zero_band = Band::datum(&Value::Float(0.0));
    let mag_band = Band::scalar(-65536.0, 65536.0, false);
    let pos_band = Band::scalar(f64::from(eps), 65536.0, false);

    let mut checks: Vec<(TermId, Band, bool)> = Vec::new();
    for x in hoistable {
        let b = arena.bounds(x);
        if !b.covers(-65536.0, 65536.0) {
            checks.push((x, mag_band, true));
        } else if b.covers(0.0, 65536.0)
            && !zero_band.entirely_less(b)
            && !b.entirely_less(eps_band)
        {
            checks.push((x, b.intersect(pos_band), false));
        }
    }

    if checks.is_empty() || checks.len() > 16 {
        return None;
    }

    let mut hyps: HashMap<TermId, Band> = checks.iter().map(|&(x, b, _)| (x, b)).collect();
    if !analysis::bounds_under(arena, r, &hyps).is_finite() {
        return None;
    }

    // Omit unnecessary hypotheses one at a time in reverse order.
    for &(x, b, _) in checks.iter().rev() {
        hyps.remove(&x);
        if !analysis::bounds_under(arena, r, &hyps).is_finite() {
            hyps.insert(x, b);
        }
    }

    let limit = arena.const_val(Value::Float(65536.0));
    let small = arena.const_val(Value::Float(eps));
    let mut acc = cm.yes;
    for (x, _, is_mag) in checks {
        if !hyps.contains_key(&x) {
            continue;
        }
        let guard = if is_mag {
            let abs_x = arena.intern(Op::Unary(Unary::Abs, x));
            let lhs = if arena.stage(x) < 4 {
                abs_x
            } else {
                arena.intern(Op::Unary(Unary::GroupMax, abs_x))
            };
            arena.intern(Op::Binary(Binary::LessEqual, lhs, limit))
        } else {
            let lhs = if arena.stage(x) < 4 {
                x
            } else {
                arena.intern(Op::Unary(Unary::GroupMin, x))
            };
            arena.intern(Op::Binary(Binary::GreaterEqual, lhs, small))
        };
        acc = arena.intern(Op::Choose(acc, guard, cm.no));
    }
    Some(acc)
}

fn apply_guards(
    arena: &mut Arena,
    id: TermId,
    masks: &HashMap<TermId, TermId>,
    memo: &mut HashMap<TermId, TermId>,
) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    let op = arena.op(id).clone();
    let out = match op {
        Op::Fold {
            reducer,
            index,
            body,
            filter,
            default,
        } => {
            let nj = apply_guards(arena, index, masks, memo);
            let nb = apply_guards(arena, body, masks, memo);
            let nd = apply_guards(arena, default, masks, memo);
            let nf = if let Some(&mask) = masks.get(&id) {
                apply_guards(arena, mask, masks, memo)
            } else {
                apply_guards(arena, filter, masks, memo)
            };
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
        _ => rebuild_with(arena, id, |a, c| apply_guards(a, c, masks, memo)),
    };
    memo.insert(id, out);
    out
}

fn apply_packs(
    arena: &mut Arena,
    id: TermId,
    packs: &HashMap<TermId, PackSpec>,
    memo: &mut HashMap<TermId, TermId>,
) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    let op = arena.op(id).clone();
    let out = match op {
        Op::Fold { reducer, .. } if packs.contains_key(&id) => {
            let spec = packs[&id];
            let mut sub = HashMap::new();
            sub.insert(spec.old_index, spec.original);
            let a = substitute(arena, spec.body, &sub);
            let b = substitute(arena, spec.rest, &sub);
            arena.intern(Op::Fold {
                reducer,
                index: spec.accepted,
                body: a,
                filter: b,
                default: arena.common.absent,
            })
        }
        _ => rebuild_with(arena, id, |a, c| apply_packs(a, c, packs, memo)),
    };
    memo.insert(id, out);
    out
}

fn rebuild_with(
    arena: &mut Arena,
    id: TermId,
    mut rec: impl FnMut(&mut Arena, TermId) -> TermId,
) -> TermId {
    let op = arena.op(id).clone();
    match op {
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => id,
        Op::Unary(k, a) => {
            let na = rec(arena, a);
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = rec(arena, a);
            let nb = rec(arena, b);
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = rec(arena, a);
            let nb = rec(arena, b);
            let nc = rec(arena, c);
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = rec(arena, a);
            let nb = rec(arena, b);
            let nc = rec(arena, c);
            let nd = rec(arena, d);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Choose(c, a, b) => {
            let nc = rec(arena, c);
            let na = rec(arena, a);
            let nb = rec(arena, b);
            if nc == c && na == a && nb == b {
                id
            } else {
                arena.intern(Op::Choose(nc, na, nb))
            }
        }
        Op::Switch(i, xs) => {
            let ni = rec(arena, i);
            let nxs: Box<[TermId]> = xs.iter().map(|&x| rec(arena, x)).collect();
            if ni == i && nxs == xs {
                id
            } else {
                arena.intern(Op::Switch(ni, nxs))
            }
        }
        Op::Items(xs) => {
            let nxs: Box<[TermId]> = xs.iter().map(|&x| rec(arena, x)).collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
            }
        }
        Op::Pick(i, xs) => {
            let ni = rec(arena, i);
            let nxs: Box<[TermId]> = xs.iter().map(|&x| rec(arena, x)).collect();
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
            let ns = rec(arena, start);
            let ne = rec(arena, end);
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
            let nj = rec(arena, index);
            let nb = rec(arena, body);
            let nf = rec(arena, filter);
            let nd = rec(arena, default);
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
            let ni = rec(arena, index);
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
            let nd = rec(arena, decay);
            let nb = rec(arena, body);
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
            let ni = rec(arena, index);
            let nw = rec(arena, weight);
            let ns = rec(arena, shift);
            let nv = rec(arena, value);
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
    }
}
