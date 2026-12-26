//! Compositional type, domain, free-binder, and interval-bound inference
//! computed in a single O(1)-per-node pass on interning.
use super::{Arena, NodeMeta, Op, TermId, stage};
use crate::optimize::native::Band;
use donder_language::{
    ir::{Binary, Context, Domain, Reducer, Ternary, Unary},
    scalar::ScalarOutput,
    values::{Type, Value},
};
use std::collections::{BTreeSet, HashMap};

fn scalar_ty(out: ScalarOutput, first: &Type) -> Type {
    match out {
        ScalarOutput::Fixed(t) => t,
        ScalarOutput::First => first.clone(),
        ScalarOutput::Element => first.element_type(),
    }
}

fn merge_free(lists: &[&[TermId]]) -> Box<[TermId]> {
    // Fast paths avoid allocating a BTreeSet for the common 0- or 1-binder cases.
    let mut non_empty = lists.iter().copied().filter(|s| !s.is_empty());
    let Some(first) = non_empty.next() else {
        return Box::new([]);
    };
    let Some(second) = non_empty.next() else {
        return first.into();
    };
    let mut set = BTreeSet::new();
    set.extend(first.iter().copied());
    set.extend(second.iter().copied());
    for slice in non_empty {
        set.extend(slice.iter().copied());
    }
    set.into_iter().collect::<Vec<_>>().into_boxed_slice()
}

fn free_without(lists: &[&[TermId]], drop: TermId) -> Box<[TermId]> {
    let mut set = BTreeSet::new();
    for slice in lists {
        for &id in *slice {
            if id != drop {
                set.insert(id);
            }
        }
    }
    set.into_iter().collect::<Vec<_>>().into_boxed_slice()
}

pub(crate) fn includes_center(arena: &Arena, j: TermId, filter: TermId) -> bool {
    let Op::Choose(cond, then_arm, else_arm) = *arena.op(filter) else {
        return false;
    };
    if !matches!(arena.op(else_arm), Op::Const(c) if c.value == Value::Bool(false)) {
        return false;
    }
    let Op::Binary(Binary::GreaterEqual, at1, zero) = *arena.op(cond) else {
        return false;
    };
    if !matches!(arena.op(zero), Op::Const(c) if c.value == Value::Int(0)) {
        return false;
    }
    let Op::Binary(Binary::Less, at2, count) = *arena.op(then_arm) else {
        return false;
    };
    if at1 != at2 || !matches!(arena.op(count), Op::Context(Context::TargetCount)) {
        return false;
    }
    match *arena.op(at1) {
        Op::Binary(Binary::Add, a, b) => {
            (a == j && matches!(arena.op(b), Op::Context(Context::PixelIndex)))
                || (b == j && matches!(arena.op(a), Op::Context(Context::PixelIndex)))
        }
        _ => false,
    }
}

pub(super) fn infer_meta(arena: &Arena, self_id: TermId, op: &Op) -> NodeMeta {
    let ty = infer_type(arena, op);
    let (domain, free) = infer_domain_and_free(arena, self_id, op);
    let bounds = infer_bounds(arena, op, &ty);
    NodeMeta {
        ty,
        domain,
        stage: stage(domain),
        free,
        bounds,
    }
}

fn infer_type(arena: &Arena, op: &Op) -> Type {
    match op {
        Op::Absent => Type::Void,
        Op::Const(c) => c.ty.clone(),
        Op::Param(env, slot) => arena.param_key(*env, *slot).ty.clone(),
        Op::Integral(..) => Type::Float,
        Op::Context(k) => k.ty(),
        Op::Neighbor(_) | Op::Read { .. } | Op::Scan { .. } | Op::Tap { .. } => Type::Color,
        Op::Unary(k, a) => scalar_ty(k.output(), arena.ty(*a)),
        Op::Binary(k, a, _) => scalar_ty(k.output(), arena.ty(*a)),
        Op::Ternary(k, a, _, _) => scalar_ty(k.output(), arena.ty(*a)),
        Op::Quaternary(k, a, _, _, _) => scalar_ty(k.output(), arena.ty(*a)),
        Op::Choose(_, a, _) => arena.ty(*a).clone(),
        Op::Switch(_, xs) | Op::Pick(_, xs) => xs
            .first()
            .map_or(Type::Void, |&first| arena.ty(first).clone()),
        Op::Items(xs) => Type::array(
            xs.first()
                .map_or(Type::Void, |&first| arena.ty(first).clone()),
        ),
        Op::Index { .. } => Type::Int,
        Op::Fold { reducer, body, .. } => match reducer {
            Reducer::Table | Reducer::RunningSum => Type::array(arena.ty(*body).clone()),
            _ => arena.ty(*body).clone(),
        },
    }
}

fn infer_domain_and_free(arena: &Arena, self_id: TermId, op: &Op) -> (Domain, Box<[TermId]>) {
    let pixel_signal = Domain::SIGNAL.union(Domain::PIXEL);
    match op {
        Op::Absent | Op::Const(_) => (Domain::CONSTANT, Box::new([])),
        Op::Param(env, slot) => (arena.param_key(*env, *slot).domain, Box::new([])),
        Op::Integral(..) => (Domain::TIME, Box::new([])),
        Op::Context(k) => (k.domain(), Box::new([])),
        Op::Neighbor(_) => (Domain::SIGNAL, Box::new([])),
        Op::Unary(Unary::GroupMin | Unary::GroupMax, _) => (Domain::GROUP, Box::new([])),
        Op::Unary(Unary::Live, a) => (arena.domain(*a).union(Domain::TIME), arena.free(*a).into()),
        Op::Unary(_, a) => (arena.domain(*a), arena.free(*a).into()),
        Op::Binary(_, a, b) => (
            arena.domain(*a).union(arena.domain(*b)),
            merge_free(&[arena.free(*a), arena.free(*b)]),
        ),
        Op::Ternary(_, a, b, c) | Op::Choose(a, b, c) => (
            arena
                .domain(*a)
                .union(arena.domain(*b))
                .union(arena.domain(*c)),
            merge_free(&[arena.free(*a), arena.free(*b), arena.free(*c)]),
        ),
        Op::Quaternary(_, a, b, c, d) => (
            arena
                .domain(*a)
                .union(arena.domain(*b))
                .union(arena.domain(*c))
                .union(arena.domain(*d)),
            merge_free(&[
                arena.free(*a),
                arena.free(*b),
                arena.free(*c),
                arena.free(*d),
            ]),
        ),
        Op::Read { index, .. } => (
            arena.domain(*index).union(pixel_signal),
            arena.free(*index).into(),
        ),
        Op::Scan { decay, body, .. } => (
            arena
                .domain(*decay)
                .union(arena.domain(*body))
                .union(pixel_signal),
            merge_free(&[arena.free(*decay), arena.free(*body)]),
        ),
        Op::Tap {
            index,
            weight,
            shift,
            value,
            ..
        } => (
            arena
                .domain(*index)
                .union(arena.domain(*weight))
                .union(arena.domain(*shift))
                .union(arena.domain(*value))
                .union(pixel_signal),
            merge_free(&[
                arena.free(*index),
                arena.free(*weight),
                arena.free(*shift),
                arena.free(*value),
            ]),
        ),
        Op::Items(xs) => {
            let mut dom = Domain::CONSTANT;
            let mut set = BTreeSet::new();
            for &x in xs.iter() {
                dom = dom.union(arena.domain(x));
                set.extend(arena.free(x).iter().copied());
            }
            (dom, set.into_iter().collect::<Vec<_>>().into_boxed_slice())
        }
        Op::Switch(i, xs) | Op::Pick(i, xs) => {
            let mut dom = arena.domain(*i);
            let mut set = BTreeSet::new();
            set.extend(arena.free(*i).iter().copied());
            for &x in xs.iter() {
                dom = dom.union(arena.domain(x));
                set.extend(arena.free(x).iter().copied());
            }
            (dom, set.into_iter().collect::<Vec<_>>().into_boxed_slice())
        }
        Op::Index {
            start, end, shared, ..
        } => {
            let dom = if *shared {
                Domain::CONSTANT
            } else {
                arena.domain(*start).union(arena.domain(*end))
            };
            let mut set = BTreeSet::new();
            set.extend(arena.free(*start).iter().copied());
            set.extend(arena.free(*end).iter().copied());
            set.insert(self_id);
            (dom, set.into_iter().collect::<Vec<_>>().into_boxed_slice())
        }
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
            let dom = arena
                .domain(start)
                .union(arena.domain(end))
                .union(arena.domain(*body))
                .union(arena.domain(*filter))
                .union(arena.domain(*default));
            let free = free_without(
                &[
                    arena.free(*index),
                    arena.free(*body),
                    arena.free(*filter),
                    arena.free(*default),
                ],
                *index,
            );
            (dom, free)
        }
    }
}

/// Compute numeric bounds under local hypotheses.
pub(crate) fn bounds_under(
    arena: &Arena,
    root: TermId,
    hypotheses: &HashMap<TermId, Band>,
) -> Band {
    if hypotheses.is_empty() {
        return arena.bounds(root);
    }
    let mut memo: HashMap<TermId, Band> = HashMap::new();
    under_rec(arena, root, hypotheses, &mut memo)
}

fn under_rec(
    arena: &Arena,
    id: TermId,
    hypotheses: &HashMap<TermId, Band>,
    memo: &mut HashMap<TermId, Band>,
) -> Band {
    if let Some(&b) = hypotheses.get(&id) {
        return b;
    }
    if let Some(&b) = memo.get(&id) {
        return b;
    }
    let op = arena.op(id);
    let ty = arena.ty(id);
    let b = compute_bounds(arena, op, ty, &mut |child| {
        under_rec(arena, child, hypotheses, memo)
    });
    memo.insert(id, b);
    b
}

fn infer_bounds(arena: &Arena, op: &Op, ty: &Type) -> Band {
    compute_bounds(arena, op, ty, &mut |child| arena.bounds(child))
}

fn compute_bounds(
    arena: &Arena,
    op: &Op,
    ty: &Type,
    child_bounds: &mut dyn FnMut(TermId) -> Band,
) -> Band {
    let wrap_if_int = |b: Band| if *ty == Type::Int { b.wrap() } else { b };
    match op {
        Op::Const(c) => Band::datum(&c.value),
        Op::Param(env, slot) => arena.param_key(*env, *slot).bounds,
        Op::Context(k) => match k {
            Context::Time | Context::Origin => Band::time(),
            Context::Duration => Band::duration(),
            Context::PixelX
            | Context::PixelY
            | Context::PixelZ
            | Context::TargetMinX
            | Context::TargetMinY
            | Context::TargetMaxX
            | Context::TargetMaxY
            | Context::TargetMinZ
            | Context::TargetMaxZ => Band::real(),
            Context::PixelIndex
            | Context::PixelMember
            | Context::PixelStrand
            | Context::PixelAlong
            | Context::TargetCount
            | Context::TargetMembers
            | Context::TargetStrands
            | Context::TargetStrandLength => Band::ordinal(),
            Context::FrameRate => Band::ANY,
        },
        Op::Absent
        | Op::Integral(..)
        | Op::Read { .. }
        | Op::Scan { .. }
        | Op::Tap { .. }
        | Op::Neighbor(_)
        | Op::Quaternary(..) => Band::ANY,

        Op::Unary(k, a) => {
            let x = child_bounds(*a);
            match k {
                Unary::Negate => wrap_if_int(x.negate()),
                Unary::Abs => wrap_if_int(x.abs()),
                Unary::Floor => x.floor(),
                Unary::Ceil => x.ceil(),
                Unary::Round => x.round(),
                Unary::Exp => x.exp(),
                Unary::Sqrt => x.sqrt(),
                Unary::IntToFloat => x.to_float(),
                Unary::Intensity => x,
                Unary::Sin | Unary::Cos => Band::scalar(-1.0, 1.0, !x.is_finite()),
                Unary::Smoothstep | Unary::Rand => Band::scalar(0.0, 1.0, !x.is_finite()),
                Unary::FloatToInt => {
                    if x.is_finite() {
                        x.trunc()
                    } else {
                        x.trunc().union(Band::scalar(0.0, 0.0, false))
                    }
                }
                Unary::Red => x.channel(0),
                Unary::Green => x.channel(1),
                Unary::Blue => x.channel(2),
                Unary::Len => x.length_band(),
                _ => Band::ANY,
            }
        }

        Op::Binary(k, a, b) => {
            let x = child_bounds(*a);
            let y = child_bounds(*b);
            match k {
                Binary::Add => wrap_if_int(x.plus(y)),
                Binary::Subtract => {
                    let mut res = wrap_if_int(x.minus(y));
                    if matches!(arena.op(*b), Op::Unary(Unary::Floor, inner) if *inner == *a) {
                        res = res.intersect(Band::scalar(0.0, 1.0, !x.is_finite()));
                    }
                    res
                }
                Binary::Multiply => {
                    let mut res = wrap_if_int(x.times(y));
                    if *a == *b && *arena.ty(*a) != Type::Int {
                        let abs = x.abs();
                        res = res.intersect(abs.times(abs));
                    }
                    res
                }
                Binary::Max => x.max_band(y),
                Binary::Min => x.min_band(y),
                Binary::ValueOr => x.coalesce(y),
                Binary::Divide => {
                    if *arena.ty(*a) != Type::Int {
                        x.quotient(y)
                    } else {
                        Band::ANY
                    }
                }
                Binary::Remainder => {
                    if *arena.ty(*a) == Type::Int {
                        x.present_only().remainder(y.present_only(), 1)
                    } else {
                        x.remainder(y, 0)
                    }
                }
                Binary::CurveSample => {
                    if x.is_finite() {
                        x.optional()
                    } else {
                        Band::ANY
                    }
                }
                Binary::Index | Binary::Entry => x.entry(),
                Binary::MarkLastIndex => x.last_mark(),
                _ => Band::ANY,
            }
        }

        Op::Ternary(k, a, b, c) => {
            let x = child_bounds(*a);
            let y = child_bounds(*b);
            let z = child_bounds(*c);
            match k {
                Ternary::Rgb => Band::color(x, y, z),
                Ternary::Hsv => Band::hsv(x, y, z),
                Ternary::Mix => x.plus(y.minus(x).times(z)),
                Ternary::Clamp => x.max_band(y).min_band(z),
                _ => Band::ANY,
            }
        }

        Op::Choose(_, a, b) => {
            let x = child_bounds(*a);
            let y = child_bounds(*b);
            x.union(y)
        }

        Op::Switch(_, xs) | Op::Pick(_, xs) => {
            let Some((&first, rest)) = xs.split_first() else {
                return Band::ANY;
            };
            let init = child_bounds(first);
            rest.iter().fold(init, |acc, &x| acc.union(child_bounds(x)))
        }

        Op::Items(xs) => {
            let Some((&first, rest)) = xs.split_first() else {
                return Band::array(0, Band::ANY);
            };
            let init = child_bounds(first);
            let env = rest.iter().fold(init, |acc, &x| acc.union(child_bounds(x)));
            Band::array(xs.len(), env)
        }

        Op::Index { start, end, .. } => {
            let lo = child_bounds(*start);
            let hi = child_bounds(*end);
            Band::half_open(lo, hi)
        }

        Op::Fold {
            reducer,
            index,
            body,
            filter,
            ..
        } => {
            let Op::Index { start, end, .. } = *arena.op(*index) else {
                unreachable!("fold index must be Index")
            };
            let lo = child_bounds(start);
            let hi = child_bounds(end);
            let count = Band::cardinality(lo, hi);
            let contribs = if matches!(arena.op(*filter), Op::Absent) {
                count
            } else if *reducer == Reducer::Sum
                && includes_center(arena, *index, *filter)
                && Band::includes_origin(lo, hi)
            {
                count.zero_to().intersect(count.one_to())
            } else {
                count.zero_to()
            };
            let x = child_bounds(*body);
            match reducer {
                Reducer::Sum if *arena.ty(*body) == Type::Int && x.is_finite() => {
                    x.times(contribs).wrap()
                }
                Reducer::Min | Reducer::Max if *arena.ty(*body) == Type::Float => {
                    if Band::scalar(1.0, 1.0, false).entirely_le(contribs) {
                        x
                    } else {
                        x.optional()
                    }
                }
                Reducer::Table => Band::list_range(count, x.union(Band::scalar(0.0, 0.0, false))),
                Reducer::RunningSum => {
                    let len = count.plus(Band::scalar(1.0, 1.0, false));
                    let entries = if *arena.ty(*body) == Type::Int && x.is_finite() {
                        x.times(count.zero_to()).wrap()
                    } else {
                        Band::ANY
                    };
                    Band::list_range(len, entries)
                }
                _ => Band::ANY,
            }
        }
    }
}
