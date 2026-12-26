//! Single-pass bottom-up directed `IR -> IR` reduction and substitution.
//! Mirrors `legal.egg`, `normalize.egg`, `comparisons.egg`, and `reductions.egg`
//! without multi-round Datalog traversal overhead.
use super::{Arena, EnvId, Op, ReadMode, TermId, contains_free};
use crate::optimize::native::Band;
use donder_language::{
    Edges,
    ir::{Binary, Constant, Context, Reducer, Ternary, Unary},
    scalar,
    values::{Type, Value},
};
use std::collections::HashMap;

/// Simultaneous substitution over an [`Arena`] DAG (memoized single pass).
pub(crate) fn substitute(
    arena: &mut Arena,
    root: TermId,
    subst: &HashMap<TermId, TermId>,
) -> TermId {
    if subst.is_empty() {
        return root;
    }
    let mut memo: HashMap<TermId, TermId> = subst.clone();
    subst_rec(arena, root, &mut memo)
}

fn subst_rec(arena: &mut Arena, id: TermId, memo: &mut HashMap<TermId, TermId>) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    let op = arena.op(id).clone();
    let rebuilt = match op {
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => id,
        Op::Unary(k, a) => {
            let na = subst_rec(arena, a, memo);
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = subst_rec(arena, a, memo);
            let nb = subst_rec(arena, b, memo);
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = subst_rec(arena, a, memo);
            let nb = subst_rec(arena, b, memo);
            let nc = subst_rec(arena, c, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = subst_rec(arena, a, memo);
            let nb = subst_rec(arena, b, memo);
            let nc = subst_rec(arena, c, memo);
            let nd = subst_rec(arena, d, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Choose(c, a, b) => {
            let nc = subst_rec(arena, c, memo);
            let na = subst_rec(arena, a, memo);
            let nb = subst_rec(arena, b, memo);
            if nc == c && na == a && nb == b {
                id
            } else {
                arena.intern(Op::Choose(nc, na, nb))
            }
        }
        Op::Switch(i, xs) => {
            let ni = subst_rec(arena, i, memo);
            let nxs: Box<[TermId]> = xs.iter().map(|&x| subst_rec(arena, x, memo)).collect();
            if ni == i && nxs == xs {
                id
            } else {
                arena.intern(Op::Switch(ni, nxs))
            }
        }
        Op::Items(xs) => {
            let nxs: Box<[TermId]> = xs.iter().map(|&x| subst_rec(arena, x, memo)).collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
            }
        }
        Op::Pick(i, xs) => {
            let ni = subst_rec(arena, i, memo);
            let nxs: Box<[TermId]> = xs.iter().map(|&x| subst_rec(arena, x, memo)).collect();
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
            let ns = subst_rec(arena, start, memo);
            let ne = subst_rec(arena, end, memo);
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
            let nj = subst_rec(arena, index, memo);
            let nb = subst_rec(arena, body, memo);
            let nf = subst_rec(arena, filter, memo);
            let nd = subst_rec(arena, default, memo);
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
            let ni = subst_rec(arena, index, memo);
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
            let nd = subst_rec(arena, decay, memo);
            let nb = subst_rec(arena, body, memo);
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
            let ni = subst_rec(arena, index, memo);
            let nw = subst_rec(arena, weight, memo);
            let ns = subst_rec(arena, shift, memo);
            let nv = subst_rec(arena, value, memo);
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
    memo.insert(id, rebuilt);
    rebuilt
}

/// Summary of a fixed curve or gradient table (`Profile` / `UnitTable` in `resources.egg`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TableProfile {
    pub(crate) len: usize,
    pub(crate) flat: bool,
    pub(crate) ordered: bool,
    pub(crate) unit: bool,
}

impl TableProfile {
    pub(crate) fn is_unit_table(self) -> bool {
        self.ordered && self.unit
    }
}

/// Profile a curve or gradient value (`resources.egg:28-38`).
pub(crate) fn profile_table(v: &Value) -> Option<TableProfile> {
    match v {
        Value::Curve(c) => {
            let n = c.points.len();
            let mut flat = true;
            let mut ordered = true;
            let mut unit = true;
            let first = c
                .points
                .first()
                .map(|p| scalar::numeric(Value::Float(p.value)));
            for i in 0..n {
                let pt = c.points[i];
                let x = scalar::numeric(Value::Float(pt.value));
                let p = scalar::numeric(Value::Float(pt.position));
                if let Some(ref a) = first
                    && x != *a
                {
                    flat = false;
                }
                if i > 0 {
                    let prev = scalar::numeric(Value::Float(c.points[i - 1].position));
                    if !Band::datum(&prev).entirely_less(Band::datum(&p)) {
                        ordered = false;
                    }
                }
                if !Band::datum(&x).covers(0.0, 1.0) {
                    unit = false;
                }
            }
            Some(TableProfile {
                len: n,
                flat,
                ordered,
                unit,
            })
        }
        Value::Gradient(g) => {
            let n = g.stops.len();
            let mut flat = true;
            let mut ordered = true;
            let mut unit = true;
            let first = g
                .stops
                .first()
                .map(|s| scalar::numeric(Value::Color(s.color)));
            for i in 0..n {
                let stop = &g.stops[i];
                let x = scalar::numeric(Value::Color(stop.color));
                let p = scalar::numeric(Value::Float(stop.position));
                if let Some(ref a) = first
                    && x != *a
                {
                    flat = false;
                }
                if i > 0 {
                    let prev = scalar::numeric(Value::Float(g.stops[i - 1].position));
                    if !Band::datum(&prev).entirely_less(Band::datum(&p)) {
                        ordered = false;
                    }
                }
                if !Band::datum(&p).covers(0.0, 1.0) {
                    unit = false;
                }
            }
            Some(TableProfile {
                len: n,
                flat,
                ordered,
                unit,
            })
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CurveInfo {
    pub(crate) profile: TableProfile,
    pub(crate) slot0: u32,
    pub(crate) segment: Option<[u32; 4]>,
    pub(crate) crossing: Option<[u32; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GradientInfo {
    pub(crate) profile: TableProfile,
    pub(crate) slot0: u32,
    pub(crate) stops: Option<(bool, [u32; 3])>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WindowKind {
    Shifted { curve: TermId, at: TermId },
    Live(TermId),
}

/// Structural hash key for [`NormalizeCtx`] capturing every property that
/// normalization can observe (unit/zero/-1 float coefficients, table profiles,
/// and curve window descriptors), independent of arbitrary numeric values.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CtxKey {
    env: EnvId,
    unit_coeffs: Box<[(u32, i8)]>,
    curves: Box<[(u32, CurveInfo)]>,
    gradients: Box<[(u32, GradientInfo)]>,
    windows: Box<[(TermId, WindowKind)]>,
}

/// Optional call-scoped context for resource-shape and curve-window normalization
/// (`application.egg:86-104` and `resources.egg:40-105`).
#[derive(Clone, Debug)]
pub(crate) struct NormalizeCtx {
    pub(crate) env: EnvId,
    pub(crate) coefficients: HashMap<u32, Constant>,
    pub(crate) curves: HashMap<u32, CurveInfo>,
    pub(crate) gradients: HashMap<u32, GradientInfo>,
    pub(crate) windows: HashMap<TermId, WindowKind>,
}

impl NormalizeCtx {
    pub(crate) fn shape_key(&self) -> CtxKey {
        let mut unit_coeffs: Vec<(u32, i8)> = self
            .coefficients
            .iter()
            .filter_map(|(&slot, c)| {
                if c.ty == Type::Float {
                    match c.value {
                        Value::Float(-1.0) => Some((slot, -1)),
                        Value::Float(0.0) => Some((slot, 0)),
                        Value::Float(1.0) => Some((slot, 1)),
                        _ => None,
                    }
                } else {
                    None
                }
            })
            .collect();
        unit_coeffs.sort_unstable_by_key(|&(slot, _)| slot);
        let mut curves: Vec<(u32, CurveInfo)> = self.curves.iter().map(|(&k, &v)| (k, v)).collect();
        curves.sort_unstable_by_key(|&(slot, _)| slot);
        let mut gradients: Vec<(u32, GradientInfo)> =
            self.gradients.iter().map(|(&k, &v)| (k, v)).collect();
        gradients.sort_unstable_by_key(|&(slot, _)| slot);
        let mut windows: Vec<(TermId, WindowKind)> =
            self.windows.iter().map(|(&k, &v)| (k, v)).collect();
        windows.sort_unstable_by_key(|&(id, _)| id);
        CtxKey {
            env: self.env,
            unit_coeffs: unit_coeffs.into_boxed_slice(),
            curves: curves.into_boxed_slice(),
            gradients: gradients.into_boxed_slice(),
            windows: windows.into_boxed_slice(),
        }
    }
}

/// Bottom-up directed normalization. When `optimize` is `false`, only mandatory
/// legalization (`legal.egg` + open `Integral` lowering) runs; when `true`, all
/// confluent normalizations (`normalize.egg`, `comparisons.egg`, `reductions.egg`)
/// run to a fixed point in one memoized pass.
pub(crate) fn normalize(arena: &mut Arena, root: TermId, optimize: bool) -> TermId {
    normalize_with_ctx(arena, root, optimize, None)
}

pub(crate) fn normalize_with_ctx(
    arena: &mut Arena,
    root: TermId,
    optimize: bool,
    ctx: Option<&NormalizeCtx>,
) -> TermId {
    let mut memo: HashMap<TermId, TermId> = HashMap::new();
    norm_rec(arena, root, optimize, ctx, &mut memo)
}

fn norm_rec(
    arena: &mut Arena,
    id: TermId,
    optimize: bool,
    ctx: Option<&NormalizeCtx>,
    memo: &mut HashMap<TermId, TermId>,
) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    let built = rebuild_children(arena, id, optimize, ctx, memo);
    let result = if let Some(rewritten) = step_local(arena, built, optimize, ctx) {
        if rewritten == built {
            built
        } else {
            norm_rec(arena, rewritten, optimize, ctx, memo)
        }
    } else {
        built
    };
    memo.insert(id, result);
    memo.insert(built, result);
    memo.insert(result, result);
    result
}

fn rebuild_children(
    arena: &mut Arena,
    id: TermId,
    optimize: bool,
    ctx: Option<&NormalizeCtx>,
    memo: &mut HashMap<TermId, TermId>,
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
            let na = norm_rec(arena, a, optimize, ctx, memo);
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = norm_rec(arena, a, optimize, ctx, memo);
            let nb = norm_rec(arena, b, optimize, ctx, memo);
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = norm_rec(arena, a, optimize, ctx, memo);
            let nb = norm_rec(arena, b, optimize, ctx, memo);
            let nc = norm_rec(arena, c, optimize, ctx, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = norm_rec(arena, a, optimize, ctx, memo);
            let nb = norm_rec(arena, b, optimize, ctx, memo);
            let nc = norm_rec(arena, c, optimize, ctx, memo);
            let nd = norm_rec(arena, d, optimize, ctx, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Choose(c, a, b) => {
            let nc = norm_rec(arena, c, optimize, ctx, memo);
            let na = norm_rec(arena, a, optimize, ctx, memo);
            let nb = norm_rec(arena, b, optimize, ctx, memo);
            if nc == c && na == a && nb == b {
                id
            } else {
                arena.intern(Op::Choose(nc, na, nb))
            }
        }
        Op::Switch(i, xs) => {
            let ni = norm_rec(arena, i, optimize, ctx, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| norm_rec(arena, x, optimize, ctx, memo))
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
                .map(|&x| norm_rec(arena, x, optimize, ctx, memo))
                .collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
            }
        }
        Op::Pick(i, xs) => {
            let ni = norm_rec(arena, i, optimize, ctx, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| norm_rec(arena, x, optimize, ctx, memo))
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
            let ns = norm_rec(arena, start, optimize, ctx, memo);
            let ne = norm_rec(arena, end, optimize, ctx, memo);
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
            let nj = norm_rec(arena, index, optimize, ctx, memo);
            let nb = norm_rec(arena, body, optimize, ctx, memo);
            let nf = norm_rec(arena, filter, optimize, ctx, memo);
            let nd = norm_rec(arena, default, optimize, ctx, memo);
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
            let ni = norm_rec(arena, index, optimize, ctx, memo);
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
            let nd = norm_rec(arena, decay, optimize, ctx, memo);
            let nb = norm_rec(arena, body, optimize, ctx, memo);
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
            let ni = norm_rec(arena, index, optimize, ctx, memo);
            let nw = norm_rec(arena, weight, optimize, ctx, memo);
            let ns = norm_rec(arena, shift, optimize, ctx, memo);
            let nv = norm_rec(arena, value, optimize, ctx, memo);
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

fn is_local_array(arena: &Arena, id: TermId) -> bool {
    match arena.op(id) {
        Op::Items(_) => true,
        Op::Fold {
            reducer: Reducer::Table | Reducer::RunningSum,
            ..
        } => true,
        Op::Choose(_, a, b) => is_local_array(arena, *a) || is_local_array(arena, *b),
        Op::Switch(_, xs) => xs.iter().any(|&x| is_local_array(arena, x)),
        _ => false,
    }
}

fn length_expr(arena: &mut Arena, id: TermId) -> Option<TermId> {
    let Op::Fold { reducer, index, .. } = *arena.op(id) else {
        return None;
    };
    if !matches!(reducer, Reducer::Table | Reducer::RunningSum) {
        return None;
    }
    let Op::Index { start, end, .. } = *arena.op(index) else {
        return None;
    };
    let max = arena.intern(Op::Binary(Binary::Max, end, start));
    let span = arena.intern(Op::Binary(Binary::Subtract, max, start));
    if reducer == Reducer::RunningSum {
        let io = arena.common.io;
        Some(arena.intern(Op::Binary(Binary::Add, span, io)))
    } else {
        Some(span)
    }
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

pub(crate) fn reciprocal(c: &Constant) -> Option<Constant> {
    if c.ty != Type::Float || !Band::datum(&c.value).is_finite() {
        return None;
    }
    let inv = scalar::binary(Binary::Divide, &Value::Float(1.0), &c.value, &Type::Float)?;
    let b = Band::datum(&inv);
    if b.is_finite() && b.away_from_zero() {
        Some(Constant {
            ty: Type::Float,
            value: scalar::numeric(inv),
        })
    } else {
        None
    }
}

fn default_only(arena: &Arena, a: TermId, b: TermId) -> bool {
    if a == b || a == arena.common.missing {
        return true;
    }
    if let Op::Choose(_, x, y) = *arena.op(a) {
        return default_only(arena, x, b) && default_only(arena, y, b);
    }
    false
}

fn opposite_cmp(op: Binary) -> Option<Binary> {
    match op {
        Binary::Less => Some(Binary::Greater),
        Binary::Greater => Some(Binary::Less),
        Binary::LessEqual => Some(Binary::GreaterEqual),
        Binary::GreaterEqual => Some(Binary::LessEqual),
        _ => None,
    }
}

fn enum_index(c: &Constant) -> Option<usize> {
    let (Type::Enum(names), Value::Enum(name)) = (&c.ty, &c.value) else {
        return None;
    };
    names.iter().position(|n| n == name)
}

fn is_computed(op: &Op) -> bool {
    matches!(
        op,
        Op::Unary(..)
            | Op::Binary(..)
            | Op::Ternary(..)
            | Op::Choose(..)
            | Op::Switch(..)
            | Op::Pick(..)
    )
}

fn step_legal(arena: &mut Arena, id: TermId) -> Option<TermId> {
    let op = arena.op(id).clone();
    match op {
        Op::Integral(env, slot) => {
            let p = arena.intern(Op::Param(env, slot));
            let now = arena.intern(Op::Context(Context::Time));
            Some(arena.intern(Op::Binary(Binary::Multiply, p, now)))
        }
        Op::Unary(Unary::Len, a) => {
            if let Op::Items(xs) = arena.op(a) {
                return Some(arena.const_val(Value::Int(xs.len() as i32)));
            }
            if let Some(count) = length_expr(arena, a) {
                return Some(count);
            }
            if is_local_array(arena, a) {
                match arena.op(a).clone() {
                    Op::Choose(c, x, y) => {
                        let lx = arena.intern(Op::Unary(Unary::Len, x));
                        let ly = arena.intern(Op::Unary(Unary::Len, y));
                        return Some(arena.intern(Op::Choose(c, lx, ly)));
                    }
                    Op::Switch(j, xs) => {
                        let ys: Box<[TermId]> = xs
                            .iter()
                            .map(|&x| arena.intern(Op::Unary(Unary::Len, x)))
                            .collect();
                        return Some(arena.intern(Op::Switch(j, ys)));
                    }
                    _ => {}
                }
            }
            None
        }
        Op::Binary(Binary::Index, a, i) => {
            if let Op::Items(xs) = arena.op(a).clone() {
                return Some(arena.intern(Op::Pick(i, xs)));
            }
            if let Some(count) = length_expr(arena, a) {
                let ty = arena.ty(id).clone();
                let iz = arena.common.iz;
                let io = arena.common.io;
                let last = arena.intern(Op::Binary(Binary::Subtract, count, io));
                let capped = arena.intern(Op::Binary(Binary::Min, i, last));
                let at = arena.intern(Op::Binary(Binary::Max, capped, iz));
                let nonempty = arena.intern(Op::Binary(Binary::Greater, count, iz));
                let entry = arena.intern(Op::Binary(Binary::Entry, a, at));
                let def = arena.const_typed(ty.default_value(), ty);
                return Some(arena.intern(Op::Choose(nonempty, entry, def)));
            }
            if is_local_array(arena, a) {
                match arena.op(a).clone() {
                    Op::Choose(c, x, y) => {
                        let ix = arena.intern(Op::Binary(Binary::Index, x, i));
                        let iy = arena.intern(Op::Binary(Binary::Index, y, i));
                        return Some(arena.intern(Op::Choose(c, ix, iy)));
                    }
                    Op::Switch(j, xs) => {
                        let ys: Box<[TermId]> = xs
                            .iter()
                            .map(|&x| arena.intern(Op::Binary(Binary::Index, x, i)))
                            .collect();
                        return Some(arena.intern(Op::Switch(j, ys)));
                    }
                    _ => {}
                }
            }
            None
        }
        _ => None,
    }
}

fn is_resource(arena: &Arena, ctx: &NormalizeCtx, id: TermId) -> bool {
    if ctx.windows.contains_key(&id) {
        return true;
    }
    match arena.op(id) {
        Op::Param(e, i) if *e == ctx.env => ctx.curves.get(i).is_some_and(|info| {
            info.profile.flat
                || (info.profile.len == 2 && !info.profile.flat && info.profile.ordered)
        }),
        Op::Choose(_, a, b) => is_resource(arena, ctx, *a) || is_resource(arena, ctx, *b),
        Op::Switch(_, xs) | Op::Pick(_, xs) => xs.iter().any(|&x| is_resource(arena, ctx, x)),
        _ => false,
    }
}

fn step_context(arena: &mut Arena, op: &Op, ctx: &NormalizeCtx) -> Option<TermId> {
    let cm = arena.common;
    // Priority -30: curve window queries (`application.egg:86-104`).
    match *op {
        Op::Binary(Binary::CurveSample, c, a) => {
            if let Some(&win) = ctx.windows.get(&c) {
                return Some(match win {
                    WindowKind::Shifted { curve, at } => {
                        let shifted = arena.intern(Op::Binary(Binary::Add, a, at));
                        arena.intern(Op::Binary(Binary::CurveSample, curve, shifted))
                    }
                    WindowKind::Live(x) => x,
                });
            }
        }
        Op::Binary(Binary::CurveIntegral, c, a) => {
            if let Some(&win) = ctx.windows.get(&c) {
                return Some(match win {
                    WindowKind::Shifted { curve, at } => {
                        let shifted = arena.intern(Op::Binary(Binary::Add, a, at));
                        let hi = arena.intern(Op::Binary(Binary::CurveIntegral, curve, shifted));
                        let lo = arena.intern(Op::Binary(Binary::CurveIntegral, curve, at));
                        arena.intern(Op::Binary(Binary::Subtract, hi, lo))
                    }
                    WindowKind::Live(x) => arena.intern(Op::Binary(Binary::Multiply, x, a)),
                });
            }
        }
        Op::Ternary(Ternary::CurveFirstCrossing, c, y, b) => {
            if let Some(&win) = ctx.windows.get(&c) {
                return Some(match win {
                    WindowKind::Shifted { curve, at } => {
                        let lo = arena.intern(Op::Binary(Binary::Max, b, cm.zero));
                        let shifted = arena.intern(Op::Binary(Binary::Add, lo, at));
                        let cross = arena.intern(Op::Ternary(
                            Ternary::CurveFirstCrossing,
                            curve,
                            y,
                            shifted,
                        ));
                        arena.intern(Op::Binary(Binary::Subtract, cross, at))
                    }
                    WindowKind::Live(x) => {
                        let eq = arena.intern(Op::Binary(Binary::Equal, y, x));
                        let pos = arena.intern(Op::Binary(Binary::Max, b, cm.zero));
                        arena.intern(Op::Choose(eq, pos, cm.missing))
                    }
                });
            }
        }
        Op::Ternary(Ternary::CurveLastCrossing, c, y, b) => {
            if let Some(&win) = ctx.windows.get(&c) {
                return Some(match win {
                    WindowKind::Shifted { curve, at } => {
                        let shifted = arena.intern(Op::Binary(Binary::Add, b, at));
                        let cross = arena.intern(Op::Ternary(
                            Ternary::CurveLastCrossing,
                            curve,
                            y,
                            shifted,
                        ));
                        arena.intern(Op::Binary(Binary::Subtract, cross, at))
                    }
                    WindowKind::Live(x) => {
                        let eq = arena.intern(Op::Binary(Binary::Equal, y, x));
                        let ge = arena.intern(Op::Binary(Binary::GreaterEqual, b, cm.zero));
                        let pos = arena.intern(Op::Choose(ge, cm.zero, cm.missing));
                        arena.intern(Op::Choose(eq, pos, cm.missing))
                    }
                });
            }
        }
        _ => {}
    }

    // Priority -20: prepared coefficients and flat/2-point curve & gradient shapes (`resources.egg:40-71`).
    match *op {
        Op::Param(e, i) if e == ctx.env => {
            if let Some(x) = ctx.coefficients.get(&i)
                && x.ty == Type::Float
                && matches!(x.value, Value::Float(f) if f == -1.0 || f == 0.0 || f == 1.0)
            {
                return Some(arena.intern(Op::Const(x.clone())));
            }
        }
        Op::Binary(Binary::CurveSample, curve_term, p) => {
            if let Op::Param(e, i) = *arena.op(curve_term)
                && e == ctx.env
                && let Some(info) = ctx.curves.get(&i)
            {
                if info.profile.len == 0 {
                    return Some(cm.missing);
                }
                if info.profile.flat && (info.profile.len == 1 || arena.is_finite(p)) {
                    return Some(arena.intern(Op::Param(e, info.slot0)));
                }
                if info.profile.len == 2
                    && !info.profile.flat
                    && info.profile.ordered
                    && let Some([a, b, base, slope]) = info.segment
                {
                    let pa = arena.intern(Op::Param(e, a));
                    let pb = arena.intern(Op::Param(e, b));
                    let pbase = arena.intern(Op::Param(e, base));
                    let pslope = arena.intern(Op::Param(e, slope));
                    let x = arena.intern(Op::Ternary(Ternary::Clamp, p, pa, pb));
                    let prod = arena.intern(Op::Binary(Binary::Multiply, x, pslope));
                    return Some(arena.intern(Op::Binary(Binary::Add, pbase, prod)));
                }
            }
        }
        Op::Ternary(
            k @ (Ternary::CurveFirstCrossing | Ternary::CurveLastCrossing),
            curve_term,
            x,
            b,
        ) => {
            if let Op::Param(e, i) = *arena.op(curve_term)
                && e == ctx.env
                && let Some(info) = ctx.curves.get(&i)
                && info.profile.len == 2
                && !info.profile.flat
                && info.profile.ordered
                && let Some([bias, scale, lo, hi]) = info.crossing
            {
                let pbias = arena.intern(Op::Param(e, bias));
                let pscale = arena.intern(Op::Param(e, scale));
                let plo = arena.intern(Op::Param(e, lo));
                let phi = arena.intern(Op::Param(e, hi));
                let prod = arena.intern(Op::Binary(Binary::Multiply, x, pscale));
                let pos = arena.intern(Op::Binary(Binary::Add, pbias, prod));
                let ge = arena.intern(Op::Binary(Binary::GreaterEqual, x, plo));
                let le = arena.intern(Op::Binary(Binary::LessEqual, x, phi));
                let inside = arena.intern(Op::Choose(ge, le, cm.no));
                let bound_cmp = if k == Ternary::CurveFirstCrossing {
                    Binary::GreaterEqual
                } else {
                    Binary::LessEqual
                };
                let ok_pos = arena.intern(Op::Binary(bound_cmp, pos, b));
                let cond = arena.intern(Op::Choose(inside, ok_pos, cm.no));
                return Some(arena.intern(Op::Choose(cond, pos, cm.missing)));
            }
        }
        Op::Binary(Binary::GradientSample, grad_term, p) => {
            if let Op::Param(e, i) = *arena.op(grad_term)
                && e == ctx.env
                && let Some(info) = ctx.gradients.get(&i)
            {
                if info.profile.flat && (info.profile.len <= 1 || arena.is_finite(p)) {
                    return Some(arena.intern(Op::Param(e, info.slot0)));
                }
                if info.profile.len == 2
                    && !info.profile.flat
                    && info.profile.ordered
                    && let Some((true, [b_slot, start, inv])) = info.stops
                {
                    let pa = arena.intern(Op::Param(e, info.slot0));
                    let pb = arena.intern(Op::Param(e, b_slot));
                    let pstart = arena.intern(Op::Param(e, start));
                    let pinv = arena.intern(Op::Param(e, inv));
                    let diff = arena.intern(Op::Binary(Binary::Subtract, p, pstart));
                    let alpha = arena.intern(Op::Binary(Binary::Multiply, diff, pinv));
                    let clamped = arena.intern(Op::Ternary(Ternary::Clamp, alpha, cm.zero, cm.one));
                    return Some(arena.intern(Op::Ternary(Ternary::Mix, pa, pb, clamped)));
                }
            }
        }
        _ => {}
    }

    // Priority -10: push curve queries into choice/switch/pick arms (`resources.egg:85-105`).
    match *op {
        Op::Binary(k @ (Binary::CurveSample | Binary::CurveIntegral), c, a)
            if is_resource(arena, ctx, c) =>
        {
            match arena.op(c).clone() {
                Op::Choose(test, x, y) => {
                    let qx = arena.intern(Op::Binary(k, x, a));
                    let qy = arena.intern(Op::Binary(k, y, a));
                    return Some(arena.intern(Op::Choose(test, qx, qy)));
                }
                Op::Switch(j, xs) => {
                    let ys: Box<[TermId]> = xs
                        .iter()
                        .map(|&x| arena.intern(Op::Binary(k, x, a)))
                        .collect();
                    return Some(arena.intern(Op::Switch(j, ys)));
                }
                Op::Pick(j, xs) => {
                    let ys: Box<[TermId]> = xs
                        .iter()
                        .map(|&x| arena.intern(Op::Binary(k, x, a)))
                        .collect();
                    return Some(arena.intern(Op::Pick(j, ys)));
                }
                _ => {}
            }
        }
        Op::Ternary(k @ (Ternary::CurveFirstCrossing | Ternary::CurveLastCrossing), c, a, b)
            if is_resource(arena, ctx, c) =>
        {
            match arena.op(c).clone() {
                Op::Choose(test, x, y) => {
                    let qx = arena.intern(Op::Ternary(k, x, a, b));
                    let qy = arena.intern(Op::Ternary(k, y, a, b));
                    return Some(arena.intern(Op::Choose(test, qx, qy)));
                }
                Op::Switch(j, xs) => {
                    let ys: Box<[TermId]> = xs
                        .iter()
                        .map(|&x| arena.intern(Op::Ternary(k, x, a, b)))
                        .collect();
                    return Some(arena.intern(Op::Switch(j, ys)));
                }
                Op::Pick(j, xs) => {
                    let ys: Box<[TermId]> = xs
                        .iter()
                        .map(|&x| arena.intern(Op::Ternary(k, x, a, b)))
                        .collect();
                    return Some(arena.intern(Op::Pick(j, ys)));
                }
                _ => {}
            }
        }
        _ => {}
    }

    None
}

fn step_local(
    arena: &mut Arena,
    id: TermId,
    optimize: bool,
    ctx: Option<&NormalizeCtx>,
) -> Option<TermId> {
    // Priority -100: mandatory legalization runs in both baseline and optimized modes.
    if let Some(r) = step_legal(arena, id) {
        return Some(r);
    }
    if !optimize {
        return None;
    }

    let c = arena.common;
    let op = arena.op(id).clone();

    // Priority -60: constant folding.
    match &op {
        Op::Unary(k, a) => {
            if let Some(va) = arena.as_const(*a)
                && let Some(res) = scalar::unary(*k, &va.value)
            {
                let ty = arena.ty(id).clone();
                return Some(arena.const_typed(res, ty));
            }
        }
        Op::Binary(k, a, b) => {
            if let (Some(va), Some(vb)) = (arena.as_const(*a), arena.as_const(*b)) {
                let ty = arena.ty(id).clone();
                if let Some(res) = scalar::binary(*k, &va.value, &vb.value, &ty) {
                    return Some(arena.const_typed(res, ty));
                }
            }
        }
        Op::Ternary(k, a, b, d) => {
            if let (Some(va), Some(vb), Some(vc)) =
                (arena.as_const(*a), arena.as_const(*b), arena.as_const(*d))
                && let Some(res) = scalar::ternary(*k, &va.value, &vb.value, &vc.value)
            {
                let ty = arena.ty(id).clone();
                return Some(arena.const_typed(res, ty));
            }
        }
        _ => {}
    }

    // Priority -50: commutative canonical ordering (more-varying first, literals last).
    if let Op::Binary(k, a, b) = op
        && is_commutative(k)
        && a != b
        && arena.ty(a) == arena.ty(b)
    {
        let a_const = arena.is_const(a);
        let b_const = arena.is_const(b);
        let sa = arena.stage(a);
        let sb = arena.stage(b);
        let should_swap =
            (a_const && !b_const) || sa < sb || (sa == sb && a_const == b_const && b < a);
        if should_swap {
            return Some(arena.intern(Op::Binary(k, b, a)));
        }
    }

    // Priority -30..-10: call-scoped curve windows and resource shapes.
    if let Some(ctx) = ctx
        && let Some(r) = step_context(arena, &op, ctx)
    {
        return Some(r);
    }

    // Priority 0..7: local identities, choices, switches, picks, reductions.
    match op.clone() {
        Op::Read {
            env,
            port,
            mode: ReadMode::Local,
            index,
        } => {
            if let Op::Binary(Binary::Add, a, b) = *arena.op(index) {
                if matches!(arena.op(a), Op::Context(Context::PixelIndex)) {
                    return Some(arena.intern(Op::Read {
                        env,
                        port,
                        mode: ReadMode::Shifted(Edges::Skip),
                        index: b,
                    }));
                }
                if matches!(arena.op(b), Op::Context(Context::PixelIndex)) {
                    return Some(arena.intern(Op::Read {
                        env,
                        port,
                        mode: ReadMode::Shifted(Edges::Skip),
                        index: a,
                    }));
                }
            }
        }

        Op::Unary(Unary::Red, a) => {
            if let Op::Ternary(Ternary::Rgb, r, _, _) = *arena.op(a) {
                return Some(r);
            }
        }
        Op::Unary(Unary::Green, a) => {
            if let Op::Ternary(Ternary::Rgb, _, g, _) = *arena.op(a) {
                return Some(g);
            }
        }
        Op::Unary(Unary::Blue, a) => {
            if let Op::Ternary(Ternary::Rgb, _, _, b) = *arena.op(a) {
                return Some(b);
            }
        }
        Op::Unary(Unary::Not, a) => {
            if let Op::Unary(Unary::Not, inner) = *arena.op(a) {
                return Some(inner);
            }
        }
        Op::Unary(Unary::Negate, a) => {
            if let Op::Unary(Unary::Negate, inner) = *arena.op(a) {
                return Some(inner);
            }
        }

        Op::Binary(Binary::Add, a, b) if b == c.iz || b == c.zero || b == c.black => {
            return Some(a);
        }
        Op::Binary(Binary::Subtract, a, b) if b == c.iz || b == c.zero => {
            return Some(a);
        }
        Op::Binary(Binary::Multiply, a, b) => {
            if b == c.io || b == c.one {
                return Some(a);
            }
            if a == c.black && arena.is_finite(b) {
                return Some(c.black);
            }
            if b == c.zero && arena.is_finite(a) {
                if *arena.ty(a) == Type::Color {
                    return Some(c.black);
                }
                if *arena.ty(a) == Type::Float {
                    return Some(c.zero);
                }
            }
        }
        Op::Binary(Binary::Divide, a, b) => {
            if b == c.io || b == c.one {
                return Some(a);
            }
            if let Some(cb) = arena.as_const(b)
                && let Some(inv) = reciprocal(cb)
            {
                let inv_id = arena.intern(Op::Const(inv));
                return Some(arena.intern(Op::Binary(Binary::Multiply, a, inv_id)));
            }
            if *arena.ty(b) == Type::Float
                && arena.stage(b) > 0
                && arena.bounds(b).away_from_zero()
                && arena.earlier(b, a)
            {
                let inv = arena.intern(Op::Binary(Binary::Divide, c.one, b));
                return Some(arena.intern(Op::Binary(Binary::Multiply, a, inv)));
            }
        }
        Op::Binary(Binary::Min | Binary::Max, a, b) if a == b => {
            return Some(a);
        }
        Op::Binary(Binary::Power, a, b) => {
            if b == c.zero && arena.is_finite(a) {
                return Some(c.one);
            }
            if b == c.one {
                return Some(a);
            }
        }
        Op::Binary(k @ (Binary::Equal | Binary::NotEqual), a, b) => {
            if *arena.ty(a) == Type::Color {
                let ar = arena.intern(Op::Unary(Unary::Red, a));
                let br = arena.intern(Op::Unary(Unary::Red, b));
                let ag = arena.intern(Op::Unary(Unary::Green, a));
                let bg = arena.intern(Op::Unary(Unary::Green, b));
                let ab = arena.intern(Op::Unary(Unary::Blue, a));
                let bb = arena.intern(Op::Unary(Unary::Blue, b));
                let eq_r = arena.intern(Op::Binary(Binary::Equal, ar, br));
                let eq_g = arena.intern(Op::Binary(Binary::Equal, ag, bg));
                let eq_b = arena.intern(Op::Binary(Binary::Equal, ab, bb));
                let rg = arena.intern(Op::Choose(eq_r, eq_g, c.no));
                let all = arena.intern(Op::Choose(rg, eq_b, c.no));
                return Some(if k == Binary::Equal {
                    all
                } else {
                    arena.intern(Op::Unary(Unary::Not, all))
                });
            }
            if a == b && *arena.ty(a) != Type::Float {
                return Some(if k == Binary::Equal { c.yes } else { c.no });
            }
        }
        Op::Binary(Binary::ValueOr, a, b) if default_only(arena, a, b) => {
            return Some(b);
        }

        Op::Ternary(Ternary::Hsv, _, s, v) if v == c.zero && arena.is_finite(s) => {
            return Some(c.black);
        }
        Op::Ternary(Ternary::Mix, a, b, k)
            if a == b && arena.is_finite(a) && arena.is_finite(k) =>
        {
            return Some(a);
        }

        Op::Choose(cond, a, b) => {
            if cond == c.yes {
                return Some(a);
            }
            if cond == c.no {
                return Some(b);
            }
            if a == b {
                return Some(a);
            }
            if a == c.yes && b == c.no {
                return Some(cond);
            }
            if a == c.no && b == c.yes {
                return Some(arena.intern(Op::Unary(Unary::Not, cond)));
            }
            if let Op::Unary(Unary::Not, inner) = *arena.op(cond) {
                return Some(arena.intern(Op::Choose(inner, b, a)));
            }
            // Movable nested Choose (normalize.egg:125-136).
            let dom_ab = arena.domain(a).union(arena.domain(b));
            let movable = (arena.stage(cond) == 4 || super::stage(dom_ab) < 4)
                && (!arena.free(cond).is_empty()
                    || (arena.free(a).is_empty() && arena.free(b).is_empty()));
            if movable && let Op::Choose(cc, x, y) = *arena.op(cond) {
                if y == c.yes {
                    let inner = arena.intern(Op::Choose(x, a, b));
                    return Some(arena.intern(Op::Choose(cc, inner, a)));
                }
                if y == c.no {
                    let inner = arena.intern(Op::Choose(x, a, b));
                    return Some(arena.intern(Op::Choose(cc, inner, b)));
                }
                if x == c.yes {
                    let inner = arena.intern(Op::Choose(y, a, b));
                    return Some(arena.intern(Op::Choose(cc, a, inner)));
                }
                if x == c.no {
                    let inner = arena.intern(Op::Choose(y, a, b));
                    return Some(arena.intern(Op::Choose(cc, b, inner)));
                }
            }
            if let Op::Choose(c2, x, _) = *arena.op(a)
                && c2 == cond
            {
                return Some(arena.intern(Op::Choose(cond, x, b)));
            }
            if let Op::Choose(c2, _, y) = *arena.op(b)
                && c2 == cond
            {
                return Some(arena.intern(Op::Choose(cond, a, y)));
            }
        }

        Op::Switch(idx, xs) => {
            if let Some(ci) = arena.as_const(idx)
                && let Some(arm) = enum_index(ci)
                && let Some(&target) = xs.get(arm)
            {
                return Some(target);
            }
            if let Some(&first) = xs.first()
                && xs.iter().all(|&x| x == first)
            {
                return Some(first);
            }
        }

        Op::Pick(idx, xs) => {
            if let Some(ci) = arena.as_const(idx)
                && let Some(i) = scalar::as_int(&ci.value)
                && !xs.is_empty()
            {
                let clamped = donder_language::sampling::clamp_array_index(i, xs.len());
                return Some(xs[clamped]);
            }
            if let Some(&first) = xs.first()
                && xs.iter().all(|&x| x == first)
            {
                return Some(first);
            }
        }

        Op::Fold {
            reducer,
            index,
            body,
            filter,
            default,
        } if !matches!(reducer, Reducer::Table | Reducer::RunningSum) => {
            let Op::Index { start, end, .. } = *arena.op(index) else {
                return None;
            };
            let seed = if default != c.absent {
                Some(default)
            } else {
                scalar::reduce_identity(reducer, arena.ty(body)).map(|v| arena.const_val(v))
            };
            if let Some(z) = seed {
                if filter == c.no || arena.bounds(end).entirely_le(arena.bounds(start)) {
                    return Some(z);
                }
                if body == z {
                    return Some(body);
                }
            }
            if !contains_free(arena.free(body), index) && !contains_free(arena.free(filter), index)
            {
                let le = arena.intern(Op::Binary(Binary::LessEqual, end, start));
                let nonempty = arena.intern(Op::Unary(Unary::Not, le));
                let contribs = if filter == c.absent {
                    nonempty
                } else {
                    arena.intern(Op::Choose(nonempty, filter, c.no))
                };
                match reducer {
                    Reducer::Any => return Some(arena.intern(Op::Choose(contribs, body, c.no))),
                    Reducer::All => return Some(arena.intern(Op::Choose(contribs, body, c.yes))),
                    Reducer::First | Reducer::Last => {
                        if let Some(z) = seed {
                            return Some(arena.intern(Op::Choose(contribs, body, z)));
                        }
                    }
                    Reducer::Min | Reducer::Max => {
                        if let Some(z) = seed {
                            if *arena.ty(body) == Type::Float {
                                return Some(arena.intern(Op::Choose(contribs, body, z)));
                            }
                            let bin = if reducer == Reducer::Min {
                                Binary::Min
                            } else {
                                Binary::Max
                            };
                            let combined = arena.intern(Op::Binary(bin, z, body));
                            return Some(arena.intern(Op::Choose(contribs, combined, z)));
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }

    // Priority 10..=17: integer clamp elimination and sqrt-comparison squaring.
    if let Op::Binary(k, a, b) = op {
        match k {
            Binary::Min if *arena.ty(a) == Type::Int => {
                if arena.bounds(a).entirely_le(arena.bounds(b)) {
                    return Some(a);
                }
                if arena.bounds(b).entirely_le(arena.bounds(a)) {
                    return Some(b);
                }
            }
            Binary::Max if *arena.ty(a) == Type::Int => {
                if arena.bounds(b).entirely_le(arena.bounds(a)) {
                    return Some(a);
                }
                if arena.bounds(a).entirely_le(arena.bounds(b)) {
                    return Some(b);
                }
            }
            _ => {}
        }

        if let Some(inv_k) = opposite_cmp(k) {
            let root_case = if let Op::Unary(Unary::Sqrt, x) = *arena.op(a) {
                Some((k, x, b))
            } else if let Op::Unary(Unary::Sqrt, x) = *arena.op(b) {
                Some((inv_k, x, a))
            } else {
                None
            };
            if let Some((rk, x, r)) = root_case {
                let bx = arena.bounds(x);
                let br = arena.bounds(r);
                if bx.nonnegative() && *arena.ty(r) == Type::Float && br.times(br).is_finite() {
                    let sq = arena.intern(Op::Binary(Binary::Multiply, r, r));
                    if br.nonnegative() {
                        return Some(arena.intern(Op::Binary(rk, x, sq)));
                    }
                    if arena.earlier(r, x) {
                        let nonneg = arena.intern(Op::Binary(Binary::GreaterEqual, r, c.zero));
                        let rhs = if matches!(rk, Binary::Greater | Binary::GreaterEqual) {
                            let neg = arena.intern(Op::Binary(Binary::Less, r, c.zero));
                            let below = arena.intern(Op::Choose(neg, c.neg_one, c.missing));
                            arena.intern(Op::Choose(nonneg, sq, below))
                        } else {
                            arena.intern(Op::Choose(nonneg, sq, c.missing))
                        };
                        return Some(arena.intern(Op::Binary(rk, x, rhs)));
                    }
                }
            }
        }

        // Priority 70..=71: range-decided comparisons and equalities.
        if arena.is_finite(a) && arena.is_finite(b) {
            let ba = arena.bounds(a);
            let bb = arena.bounds(b);
            match k {
                Binary::Less => {
                    if ba.entirely_less(bb) {
                        return Some(c.yes);
                    }
                    if bb.entirely_le(ba) {
                        return Some(c.no);
                    }
                }
                Binary::LessEqual => {
                    if ba.entirely_le(bb) {
                        return Some(c.yes);
                    }
                    if bb.entirely_less(ba) {
                        return Some(c.no);
                    }
                }
                Binary::Greater => {
                    if bb.entirely_less(ba) {
                        return Some(c.yes);
                    }
                    if ba.entirely_le(bb) {
                        return Some(c.no);
                    }
                }
                Binary::GreaterEqual => {
                    if bb.entirely_le(ba) {
                        return Some(c.yes);
                    }
                    if ba.entirely_less(bb) {
                        return Some(c.no);
                    }
                }
                Binary::Equal | Binary::NotEqual => {
                    if ba.entirely_less(bb) || bb.entirely_less(ba) {
                        return Some(if k == Binary::NotEqual { c.yes } else { c.no });
                    }
                    if ba.entirely_le(bb) && bb.entirely_le(ba) {
                        return Some(if k == Binary::Equal { c.yes } else { c.no });
                    }
                }
                _ => {}
            }
        }
    }

    // Priority 100: point-interval constant folding for computed scalars.
    if is_computed(&op) {
        let b = arena.bounds(id);
        match arena.ty(id) {
            Type::Int => {
                if let Some(v) = b.exact_int() {
                    return Some(arena.const_val(Value::Int(v)));
                }
            }
            Type::Float => {
                if let Some(v) = b.exact_float() {
                    return Some(arena.const_val(Value::Float(v)));
                }
            }
            _ => {}
        }
    }

    None
}
