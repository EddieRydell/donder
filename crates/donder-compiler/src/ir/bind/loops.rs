//! Loop bound tightening and mark-range clamping for bound invocations.
use super::{collect_reachable, is_closed};
use crate::{
    ir::{Arena, EnvId, Op, TermId, analysis, eval::Evaluator, normalize::substitute},
    optimize::native::Band,
};
use donder_language::{
    ir::{Binary, Constant, Domain, Reducer, Unary},
    scalar,
    values::Value,
};
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct FoldAdjust {
    width: u32,
    cut: Option<TermId>,
}

fn ceil_int(v: &Value) -> Option<i32> {
    match v {
        Value::Int(i) => Some(*i),
        Value::Float(n) if n.is_finite() => Some(n.ceil() as i32),
        _ => None,
    }
}

/// Tighten loop bounds and marks from constant frame values.
pub(super) fn adjust_loops(
    arena: &mut Arena,
    root: TermId,
    env: EnvId,
    frame: &[Constant],
) -> TermId {
    let nodes = collect_reachable(arena, root);
    let folds: Vec<TermId> = nodes
        .into_iter()
        .filter(|&id| matches!(arena.op(id), Op::Fold { .. }))
        .collect();
    if folds.is_empty() {
        return root;
    }

    let mut hypotheses = HashMap::new();
    for (i, val) in frame.iter().enumerate() {
        let slot = i as u32;
        if arena.param_key(env, slot).domain == Domain::PARAM {
            let p = arena.intern(Op::Param(env, slot));
            hypotheses.insert(p, Band::datum(&val.value));
        }
    }

    let mut adjustments: HashMap<TermId, FoldAdjust> = HashMap::with_capacity(folds.len());
    let mut cuts_to_intern: Vec<(TermId, i32, u32)> = Vec::new();
    {
        let mut eval = Evaluator::new(arena, frame);
        for &fold_id in &folds {
            let Op::Fold { index, filter, .. } = *arena.op(fold_id) else {
                continue;
            };
            let Op::Index { start, end, .. } = *arena.op(index) else {
                continue;
            };
            let a = analysis::bounds_under(arena, start, &hypotheses);
            let h = analysis::bounds_under(arena, end, &hypotheses);
            let mut width = Band::cardinality(a, h).upper_int();

            let mut tightened = None;
            if let (Some(lo_c), Some(hi_c)) = (arena.as_const(start), arena.as_const(end))
                && let (Some(lo), Some(hi)) =
                    (scalar::as_int(&lo_c.value), scalar::as_int(&hi_c.value))
                && let Op::Binary(Binary::Less, lhs, rhs) = *arena.op(filter)
            {
                let matches_guard = lhs == index
                    || (lo >= -16_777_216
                        && hi <= 16_777_216
                        && matches!(*arena.op(lhs), Op::Unary(Unary::IntToFloat, inner) if inner == index));
                if matches_guard
                    && is_closed(arena, rhs)
                    && let Some(val) = eval.eval(rhs)
                    && let Some(n) = ceil_int(&val.value)
                {
                    let z = hi.min(n);
                    let w = (i64::from(z) - i64::from(lo)).max(0) as u32;
                    width = width.min(w);
                    tightened = Some(z);
                }
            }
            if let Some(z) = tightened {
                cuts_to_intern.push((fold_id, z, width));
            } else {
                adjustments.insert(fold_id, FoldAdjust { width, cut: None });
            }
        }
    }
    for (fold_id, z, width) in cuts_to_intern {
        let cut_term = arena.const_val(Value::Int(z));
        adjustments.insert(
            fold_id,
            FoldAdjust {
                width,
                cut: Some(cut_term),
            },
        );
    }

    let mut memo = HashMap::new();
    adjust_rec(arena, root, &adjustments, &mut memo)
}

fn adjust_rec(
    arena: &mut Arena,
    id: TermId,
    adjustments: &HashMap<TermId, FoldAdjust>,
    memo: &mut HashMap<TermId, TermId>,
) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    let op = arena.op(id).clone();
    let out = match op {
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => id,
        Op::Unary(k, a) => {
            let na = adjust_rec(arena, a, adjustments, memo);
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = adjust_rec(arena, a, adjustments, memo);
            let nb = adjust_rec(arena, b, adjustments, memo);
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = adjust_rec(arena, a, adjustments, memo);
            let nb = adjust_rec(arena, b, adjustments, memo);
            let nc = adjust_rec(arena, c, adjustments, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = adjust_rec(arena, a, adjustments, memo);
            let nb = adjust_rec(arena, b, adjustments, memo);
            let nc = adjust_rec(arena, c, adjustments, memo);
            let nd = adjust_rec(arena, d, adjustments, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Choose(c, a, b) => {
            let nc = adjust_rec(arena, c, adjustments, memo);
            let na = adjust_rec(arena, a, adjustments, memo);
            let nb = adjust_rec(arena, b, adjustments, memo);
            if nc == c && na == a && nb == b {
                id
            } else {
                arena.intern(Op::Choose(nc, na, nb))
            }
        }
        Op::Switch(i, xs) => {
            let ni = adjust_rec(arena, i, adjustments, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| adjust_rec(arena, x, adjustments, memo))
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
                .map(|&x| adjust_rec(arena, x, adjustments, memo))
                .collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
            }
        }
        Op::Pick(i, xs) => {
            let ni = adjust_rec(arena, i, adjustments, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| adjust_rec(arena, x, adjustments, memo))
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
            let ns = adjust_rec(arena, start, adjustments, memo);
            let ne = adjust_rec(arena, end, adjustments, memo);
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
            let j = adjust_rec(arena, index, adjustments, memo);
            let x = adjust_rec(arena, body, adjustments, memo);
            let b = adjust_rec(arena, filter, adjustments, memo);
            let d = adjust_rec(arena, default, adjustments, memo);
            let adj = adjustments
                .get(&id)
                .copied()
                .unwrap_or_else(|| unreachable!("missing fold adjustment"));
            let Op::Index {
                scope,
                binder,
                start,
                end,
                shared,
                limit,
            } = *arena.op(j)
            else {
                unreachable!("fold index must be Index")
            };
            let (h, b2) = if let Some(cut) = adj.cut {
                (cut, arena.common.absent)
            } else {
                (end, b)
            };
            let dom = arena.domain(start).union(arena.domain(h));
            let common = shared
                || (adj.width <= donder_language::vm::STRIP as u32
                    && dom.intersects(Domain::PIXEL));
            let k = arena.intern(Op::Index {
                scope,
                binder,
                start,
                end: h,
                shared: common,
                limit,
            });
            let replace_with = if adj.width <= 1
                && !matches!(reducer, Reducer::Table | Reducer::RunningSum)
                && !matches!(arena.op(x), Op::Tap { .. })
            {
                start
            } else {
                k
            };
            let (final_body, final_filter) = if replace_with == j {
                (x, b2)
            } else {
                let mut sub = HashMap::new();
                sub.insert(j, replace_with);
                (substitute(arena, x, &sub), substitute(arena, b2, &sub))
            };
            arena.intern(Op::Fold {
                reducer,
                index: k,
                body: final_body,
                filter: final_filter,
                default: d,
            })
        }
        Op::Read {
            env,
            port,
            mode,
            index,
        } => {
            let ni = adjust_rec(arena, index, adjustments, memo);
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
            let nd = adjust_rec(arena, decay, adjustments, memo);
            let nb = adjust_rec(arena, body, adjustments, memo);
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
            let ni = adjust_rec(arena, index, adjustments, memo);
            let nw = adjust_rec(arena, weight, adjustments, memo);
            let ns = adjust_rec(arena, shift, adjustments, memo);
            let nv = adjust_rec(arena, value, adjustments, memo);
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
