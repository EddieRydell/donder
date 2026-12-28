//! Static loop-repeat estimation over [`super::Arena`] for specialization priority.
use super::{Arena, Op, TermId};
use donder_language::scalar;
use std::collections::HashSet;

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
            Op::Quaternary(_, a, b, c, d) => {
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
