//! Pre-saturation affine distribution over maximal single-use linear float regions on [`Arena`].
use crate::ir::{Arena, Op, TermId as ArenaTermId, normalize::normalize};
use donder_language::{
    ir::{Binary, Unary},
    values::Type,
};
use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};

fn is_per_pixel(arena: &Arena, id: ArenaTermId) -> bool {
    arena.domain(id).per_pixel()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkKind {
    None,
    AddSub,
    Negate,
    ScaleRight,
    ScaleLeft,
    DivRight,
}

fn link_kind(arena: &Arena, id: ArenaTermId) -> LinkKind {
    match *arena.op(id) {
        Op::Binary(op, a, b) => {
            if *arena.ty(a) != Type::Float || *arena.ty(b) != Type::Float {
                return LinkKind::None;
            }
            if matches!(op, Binary::Add | Binary::Subtract) && is_per_pixel(arena, id) {
                return LinkKind::AddSub;
            }
            if op == Binary::Multiply {
                if is_per_pixel(arena, a) && !is_per_pixel(arena, b) {
                    return LinkKind::ScaleRight;
                }
                if is_per_pixel(arena, b) && !is_per_pixel(arena, a) {
                    return LinkKind::ScaleLeft;
                }
            }
            if op == Binary::Divide
                && is_per_pixel(arena, a)
                && !is_per_pixel(arena, b)
                && b != arena.common.zero
            {
                return LinkKind::DivRight;
            }
            LinkKind::None
        }
        Op::Unary(Unary::Negate, _) if is_per_pixel(arena, id) && *arena.ty(id) == Type::Float => {
            LinkKind::Negate
        }
        _ => LinkKind::None,
    }
}

fn children_of(arena: &Arena, id: ArenaTermId, out: &mut Vec<ArenaTermId>) {
    out.clear();
    match arena.op(id) {
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => {}
        Op::Unary(_, a) | Op::Read { index: a, .. } => out.push(*a),
        Op::Binary(_, a, b)
        | Op::Index {
            start: a, end: b, ..
        }
        | Op::Scan {
            decay: a, body: b, ..
        } => {
            out.push(*a);
            out.push(*b);
        }
        Op::Ternary(_, a, b, c) | Op::Choose(a, b, c) => {
            out.push(*a);
            out.push(*b);
            out.push(*c);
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
            out.push(*a);
            out.push(*b);
            out.push(*c);
            out.push(*d);
        }
        Op::Switch(i, xs) | Op::Pick(i, xs) => {
            out.push(*i);
            out.extend_from_slice(xs);
        }
        Op::Items(xs) => out.extend_from_slice(xs),
    }
}

pub(super) fn collect_affine_candidates(
    arena: &mut Arena,
    root: ArenaTermId,
    out: &mut Vec<(ArenaTermId, ArenaTermId, i64)>,
) {
    let mut visited = HashSet::new();
    let mut order = Vec::new();
    let mut stack = vec![root];
    let mut scratch = Vec::new();
    while let Some(t) = stack.pop() {
        if !visited.insert(t) {
            continue;
        }
        order.push(t);
        children_of(arena, t, &mut scratch);
        stack.extend_from_slice(&scratch);
    }

    let mut links = HashMap::with_capacity(order.len());
    for &t in &order {
        links.insert(t, link_kind(arena, t));
    }

    let mut usage: HashMap<ArenaTermId, u8> = HashMap::with_capacity(order.len());
    usage.insert(root, 2);
    for &t in &order {
        let non_linear = links[&t] == LinkKind::None;
        children_of(arena, t, &mut scratch);
        for (i, &c) in scratch.iter().enumerate() {
            let entry = usage.entry(c).or_insert(0);
            if non_linear {
                *entry = 2;
            } else {
                let dup_in_parent = scratch[i + 1..].contains(&c);
                *entry = if *entry == 0 && !dup_in_parent { 1 } else { 2 };
            }
        }
    }

    let one = arena.common.one;
    let zero = arena.common.zero;
    let neg_unit = arena.intern(Op::Unary(Unary::Negate, one));

    for &region_root in &order {
        if usage.get(&region_root).copied().unwrap_or(0) != 2
            || links[&region_root] == LinkKind::None
        {
            continue;
        }

        let mut coeffs: IndexMap<Option<ArenaTermId>, ArenaTermId> = IndexMap::new();
        let mut nodes_expanded = 0usize;
        let mut changed_shape = false;
        let mut unsafe_rewrite = false;

        struct AffineWalk<'a> {
            arena: &'a mut Arena,
            links: &'a HashMap<ArenaTermId, LinkKind>,
            usage: &'a HashMap<ArenaTermId, u8>,
            one: ArenaTermId,
            coeffs: &'a mut IndexMap<Option<ArenaTermId>, ArenaTermId>,
            nodes_expanded: &'a mut usize,
            changed_shape: &'a mut bool,
            unsafe_rewrite: &'a mut bool,
        }

        impl AffineWalk<'_> {
            fn walk(
                &mut self,
                t: ArenaTermId,
                is_root: bool,
                neg: bool,
                scale: ArenaTermId,
                scale_ok: bool,
            ) {
                if *self.unsafe_rewrite {
                    return;
                }
                let kind = self.links[&t];
                let expand = kind != LinkKind::None
                    && (is_root || self.usage.get(&t).copied().unwrap_or(0) == 1);
                if expand {
                    *self.nodes_expanded += 1;
                    match *self.arena.op(t) {
                        Op::Binary(op, a, b) if kind == LinkKind::AddSub => {
                            if scale != self.one {
                                if !scale_ok {
                                    *self.unsafe_rewrite = true;
                                    return;
                                }
                                *self.changed_shape = true;
                            }
                            let sub = op == Binary::Subtract;
                            self.walk(a, false, neg, scale, scale_ok);
                            self.walk(b, false, neg ^ sub, scale, scale_ok);
                        }
                        Op::Unary(Unary::Negate, a) if kind == LinkKind::Negate => {
                            self.walk(a, false, !neg, scale, scale_ok);
                        }
                        Op::Binary(Binary::Multiply, a, b) if kind == LinkKind::ScaleRight => {
                            if scale != self.one {
                                *self.changed_shape = true;
                            }
                            let next_ok = scale_ok && self.arena.is_finite(b);
                            let next = self.arena.intern(Op::Binary(Binary::Multiply, scale, b));
                            self.walk(a, false, neg, next, next_ok);
                        }
                        Op::Binary(Binary::Multiply, a, b) if kind == LinkKind::ScaleLeft => {
                            if scale != self.one {
                                *self.changed_shape = true;
                            }
                            let next_ok = scale_ok && self.arena.is_finite(a);
                            let next = self.arena.intern(Op::Binary(Binary::Multiply, scale, a));
                            self.walk(b, false, neg, next, next_ok);
                        }
                        Op::Binary(Binary::Divide, a, b) if kind == LinkKind::DivRight => {
                            *self.changed_shape = true;
                            let inv = self.arena.intern(Op::Binary(Binary::Divide, self.one, b));
                            let next = if scale == self.one {
                                inv
                            } else {
                                self.arena.intern(Op::Binary(Binary::Multiply, scale, inv))
                            };
                            self.walk(a, false, neg, next, scale_ok);
                        }
                        _ => unreachable!(),
                    }
                    return;
                }

                let (key, piece_scale) = if is_per_pixel(self.arena, t) {
                    (Some(t), scale)
                } else {
                    if !scale_ok || !self.arena.is_finite(t) {
                        *self.unsafe_rewrite = true;
                        return;
                    }
                    let prod = self.arena.intern(Op::Binary(Binary::Multiply, t, scale));
                    (None, prod)
                };

                if let Some(&prev) = self.coeffs.get(&key) {
                    if let Some(atom) = key
                        && !self.arena.is_finite(atom)
                    {
                        *self.unsafe_rewrite = true;
                        return;
                    }
                    let op = if neg { Binary::Subtract } else { Binary::Add };
                    let combined = self.arena.intern(Op::Binary(op, prev, piece_scale));
                    if key.is_some() && !self.arena.is_finite(combined) {
                        *self.unsafe_rewrite = true;
                        return;
                    }
                    self.coeffs.insert(key, combined);
                    *self.changed_shape = true;
                } else {
                    let val = if neg {
                        if key.is_some() {
                            *self.changed_shape = true;
                        }
                        self.arena.intern(Op::Unary(Unary::Negate, piece_scale))
                    } else {
                        piece_scale
                    };
                    self.coeffs.insert(key, val);
                }
            }
        }

        let mut walker = AffineWalk {
            arena,
            links: &links,
            usage: &usage,
            one,
            coeffs: &mut coeffs,
            nodes_expanded: &mut nodes_expanded,
            changed_shape: &mut changed_shape,
            unsafe_rewrite: &mut unsafe_rewrite,
        };
        walker.walk(region_root, true, false, one, true);

        if unsafe_rewrite || !changed_shape || nodes_expanded <= 1 {
            continue;
        }

        let mut acc = zero;
        let mut scalar_offset = None;
        for (key, coeff) in coeffs {
            match key {
                Some(atom) => {
                    acc = if coeff == neg_unit {
                        arena.intern(Op::Binary(Binary::Subtract, acc, atom))
                    } else {
                        let prod = arena.intern(Op::Binary(Binary::Multiply, atom, coeff));
                        arena.intern(Op::Binary(Binary::Add, acc, prod))
                    };
                }
                None => scalar_offset = Some(coeff),
            }
        }
        if let Some(offset) = scalar_offset {
            acc = arena.intern(Op::Binary(Binary::Add, acc, offset));
        }

        let acc = normalize(arena, acc, true);
        if acc == region_root {
            continue;
        }

        let d = arena.free(region_root).len().min(1) as i64;
        let pref = -2 - d;
        out.push((region_root, acc, pref));
    }
}
