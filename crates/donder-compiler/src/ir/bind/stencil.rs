//! Neighborhood stencil recognition over normalized folds.
use super::{collect_reachable, visit_children};
use crate::{
    ir::{Arena, EnvId, Op, ReadMode, TermId, analysis, contains_free, normalize::substitute},
    optimize::native::Band,
};
use donder_language::{
    Edges,
    ir::{Binary, Domain, Reducer},
    values::Type,
};
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct TapSpec {
    read: TermId,
    read_env: EnvId,
    port: u32,
    mode: ReadMode,
    weight: TermId,
    shift: TermId,
    value: TermId,
}

fn check_weight(
    arena: &Arena,
    read: TermId,
    index: TermId,
    y: TermId,
    memo: &mut HashMap<TermId, (bool, bool)>,
) -> (bool, bool) {
    if let Some(&res) = memo.get(&y) {
        return res;
    }
    if y == read {
        memo.insert(y, (true, true));
        return (true, true);
    }
    let varying = Domain::PIXEL.union(Domain::SIGNAL).union(Domain::TARGET);
    let base_allowed = !contains_free(arena.free(y), index) && !arena.domain(y).intersects(varying);

    let mut all_children_allowed = true;
    let mut uses_sample = false;
    visit_children(arena, y, |c| {
        let (ca, cu) = check_weight(arena, read, index, c, memo);
        all_children_allowed &= ca;
        uses_sample |= cu;
    });

    let op_allowed = matches!(
        arena.op(y),
        Op::Unary(..)
            | Op::Binary(..)
            | Op::Ternary(..)
            | Op::Quaternary(..)
            | Op::Choose(..)
            | Op::Switch(..)
    );
    let allowed = base_allowed || (op_allowed && all_children_allowed);
    memo.insert(y, (allowed, uses_sample));
    (allowed, uses_sample)
}

fn detect_tap(arena: &Arena, fold_id: TermId) -> Option<TapSpec> {
    let Op::Fold {
        reducer,
        index,
        body,
        filter,
        ..
    } = *arena.op(fold_id)
    else {
        return None;
    };
    if !matches!(reducer, Reducer::Sum | Reducer::Max) {
        return None;
    }
    let Op::Index { start, end, .. } = *arena.op(index) else {
        return None;
    };
    if arena.stage(index) >= 4
        || Band::cardinality(arena.bounds(start), arena.bounds(end)).upper_int()
            > donder_language::vm::STRIP as u32
    {
        return None;
    }

    let absent = arena.common.absent;
    let (read, factor) = match *arena.op(body) {
        Op::Read { index: ridx, .. } if ridx == index => (body, absent),
        Op::Binary(Binary::Multiply, x, y)
            if matches!(*arena.op(x), Op::Read { index: ridx, .. } if ridx == index)
                && *arena.ty(y) == Type::Float =>
        {
            (x, y)
        }
        _ => return None,
    };

    let Op::Read {
        env: read_env,
        port,
        mode,
        ..
    } = *arena.op(read)
    else {
        return None;
    };

    let half = (donder_language::vm::STRIP / 2) as f64;
    let jb = arena.bounds(index);
    let windowed = match mode {
        ReadMode::Shifted(Edges::Skip) => {
            analysis::includes_center(arena, index, filter) || (filter == absent && jb.zero_range())
        }
        ReadMode::Shifted(Edges::Extend | Edges::Mirror) => {
            filter == absent
                && Band::scalar(-half, -half, false).entirely_le(jb)
                && jb.entirely_le(Band::scalar(half, half, false))
        }
        _ => false,
    };
    if !windowed {
        return None;
    }

    let mut memo = HashMap::new();
    let (allowed, uses_sample) = check_weight(arena, read, index, factor, &mut memo);
    let (weight, shift, value) = if uses_sample && allowed {
        (factor, absent, absent)
    } else if !uses_sample && contains_free(arena.free(factor), index) && arena.stage(factor) < 4 {
        (absent, factor, absent)
    } else if !uses_sample && !contains_free(arena.free(factor), index) {
        (absent, absent, factor)
    } else {
        return None;
    };

    Some(TapSpec {
        read,
        read_env,
        port,
        mode,
        weight,
        shift,
        value,
    })
}

/// Recognize neighborhood stencils over normalized folds.
pub(super) fn recognize_stencils(arena: &mut Arena, root: TermId) -> TermId {
    let mut taps = HashMap::new();
    for id in collect_reachable(arena, root) {
        if let Some(spec) = detect_tap(arena, id) {
            taps.insert(id, spec);
        }
    }
    if taps.is_empty() {
        return root;
    }
    let mut memo = HashMap::new();
    stencil_rec(arena, root, &taps, &mut memo)
}

fn stencil_rec(
    arena: &mut Arena,
    id: TermId,
    taps: &HashMap<TermId, TapSpec>,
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
            if let Some(&spec) = taps.get(&id) {
                let nj = stencil_rec(arena, index, taps, memo);
                let nd = stencil_rec(arena, default, taps, memo);
                let mut sub = HashMap::new();
                let nb = arena.intern(Op::Neighbor(spec.read_env));
                sub.insert(spec.read, nb);
                let weight = substitute(arena, spec.weight, &sub);
                let shift = stencil_rec(arena, spec.shift, taps, memo);
                let value = stencil_rec(arena, spec.value, taps, memo);
                let tap = arena.intern(Op::Tap {
                    env: spec.read_env,
                    port: spec.port,
                    mode: spec.mode,
                    index: nj,
                    weight,
                    shift,
                    value,
                });
                arena.intern(Op::Fold {
                    reducer,
                    index: nj,
                    body: tap,
                    filter: arena.common.absent,
                    default: nd,
                })
            } else {
                let nj = stencil_rec(arena, index, taps, memo);
                let nb = stencil_rec(arena, body, taps, memo);
                let nf = stencil_rec(arena, filter, taps, memo);
                let nd = stencil_rec(arena, default, taps, memo);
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
        }
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => id,
        Op::Unary(k, a) => {
            let na = stencil_rec(arena, a, taps, memo);
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = stencil_rec(arena, a, taps, memo);
            let nb = stencil_rec(arena, b, taps, memo);
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = stencil_rec(arena, a, taps, memo);
            let nb = stencil_rec(arena, b, taps, memo);
            let nc = stencil_rec(arena, c, taps, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = stencil_rec(arena, a, taps, memo);
            let nb = stencil_rec(arena, b, taps, memo);
            let nc = stencil_rec(arena, c, taps, memo);
            let nd = stencil_rec(arena, d, taps, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Choose(c, a, b) => {
            let nc = stencil_rec(arena, c, taps, memo);
            let na = stencil_rec(arena, a, taps, memo);
            let nb = stencil_rec(arena, b, taps, memo);
            if nc == c && na == a && nb == b {
                id
            } else {
                arena.intern(Op::Choose(nc, na, nb))
            }
        }
        Op::Switch(i, xs) => {
            let ni = stencil_rec(arena, i, taps, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| stencil_rec(arena, x, taps, memo))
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
                .map(|&x| stencil_rec(arena, x, taps, memo))
                .collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
            }
        }
        Op::Pick(i, xs) => {
            let ni = stencil_rec(arena, i, taps, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| stencil_rec(arena, x, taps, memo))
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
            let ns = stencil_rec(arena, start, taps, memo);
            let ne = stencil_rec(arena, end, taps, memo);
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
        Op::Read {
            env,
            port,
            mode,
            index,
        } => {
            let ni = stencil_rec(arena, index, taps, memo);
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
            let nd = stencil_rec(arena, decay, taps, memo);
            let nb = stencil_rec(arena, body, taps, memo);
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
            let ni = stencil_rec(arena, index, taps, memo);
            let nw = stencil_rec(arena, weight, taps, memo);
            let ns = stencil_rec(arena, shift, taps, memo);
            let nv = stencil_rec(arena, value, taps, memo);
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
