//! Single-pass bottom-up directed `IR -> IR` legalization, confluent
//! normalization, and substitution over [`super::Arena`].
use super::{Arena, Op, TermId};
use crate::optimize::Band;
pub(crate) use donder_esat::confluent::reciprocal;
use donder_esat::confluent::{self, ChooseArg, ConstResult, OperandInfo, ScalarKind, SpecialConst};
use donder_language::{
    ir::{Binary, Constant, Context, Reducer, Ternary, Unary},
    scalar,
    values::{Type, Value},
};
use indexmap::Equivalent;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/// Simultaneous substitution over an [`Arena`] DAG (memoized single pass).
#[cfg(any(test, feature = "tooling"))]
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

#[cfg(any(test, feature = "tooling"))]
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
    };
    memo.insert(id, rebuilt);
    rebuilt
}

/// Summary of a fixed curve or gradient table.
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

/// Profile a curve or gradient value.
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
pub(crate) enum CoeffRef {
    Slot(u32),
    NegOne,
    Zero,
    One,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CurveInfo {
    pub(crate) profile: TableProfile,
    pub(crate) slot0: CoeffRef,
    pub(crate) segment: Option<[CoeffRef; 4]>,
    pub(crate) crossing: Option<[CoeffRef; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GradientInfo {
    pub(crate) profile: TableProfile,
    pub(crate) slot0: CoeffRef,
    pub(crate) stops: Option<(bool, [CoeffRef; 3])>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WindowKind {
    Shifted { curve: TermId, at: TermId },
    Live(TermId),
}

/// Structural hash key for [`NormalizeCtx`] capturing curve-window descriptors
/// expanded during instantiation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CtxKey {
    pub(crate) windows: Box<[(TermId, WindowKind)]>,
}

impl Hash for CtxKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.windows.as_ref().hash(state);
    }
}

/// Borrowed view of [`CtxKey`] for zero-allocation map lookups.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CtxKeyRef<'a> {
    pub(crate) windows: &'a [(TermId, WindowKind)],
}

impl CtxKeyRef<'_> {
    pub(crate) fn to_owned_key(self) -> CtxKey {
        CtxKey {
            windows: self.windows.into(),
        }
    }
}

impl Hash for CtxKeyRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.windows.hash(state);
    }
}

impl Equivalent<CtxKey> for CtxKeyRef<'_> {
    fn equivalent(&self, key: &CtxKey) -> bool {
        self.windows == key.windows.as_ref()
    }
}

/// Optional call-scoped context for curve-window syntactic expansion during
/// instantiation.
#[derive(Clone, Debug)]
pub(crate) struct NormalizeCtx {
    pub(crate) windows: HashMap<TermId, WindowKind>,
}

/// Bottom-up directed normalization. When `optimize` is `false`, only mandatory
/// legalization (array/table lowering + open `Integral` lowering) runs; when
/// `true`, all confluent algebraic, comparison, and reduction normalizations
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

fn enum_index(c: &Constant) -> Option<usize> {
    let (Type::Enum(names), Value::Enum(name)) = (&c.ty, &c.value) else {
        return None;
    };
    names.iter().position(|n| n == name)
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

fn is_window(arena: &Arena, ctx: &NormalizeCtx, id: TermId) -> bool {
    if ctx.windows.contains_key(&id) {
        return true;
    }
    match arena.op(id) {
        Op::Choose(_, a, b) => is_window(arena, ctx, *a) || is_window(arena, ctx, *b),
        Op::Switch(_, xs) | Op::Pick(_, xs) => xs.iter().any(|&x| is_window(arena, ctx, x)),
        _ => false,
    }
}

fn step_context(arena: &mut Arena, op: &Op, ctx: &NormalizeCtx) -> Option<TermId> {
    let cm = arena.common;
    // Priority -30: curve window queries.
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

    // Priority -10: push curve queries into choice/switch/pick arms holding windows.
    match *op {
        Op::Binary(k @ (Binary::CurveSample | Binary::CurveIntegral), c, a)
            if is_window(arena, ctx, c) =>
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
            if is_window(arena, ctx, c) =>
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

fn arena_operand_info(arena: &Arena, id: TermId) -> OperandInfo {
    let c = arena.common;
    let special = if id == c.iz {
        SpecialConst::IntZero
    } else if id == c.io {
        SpecialConst::IntOne
    } else if id == c.zero {
        SpecialConst::FloatZero
    } else if id == c.one {
        SpecialConst::FloatOne
    } else if id == c.black {
        SpecialConst::Black
    } else if id == c.missing {
        SpecialConst::Missing
    } else if id == c.yes {
        SpecialConst::Yes
    } else if id == c.no {
        SpecialConst::No
    } else {
        SpecialConst::None
    };
    let bounds = arena.bounds(id);
    let defined = bounds.is_finite();
    OperandInfo {
        kind: ScalarKind::from_type(arena.ty(id)),
        special,
        bounds,
        defined,
        nonneg: defined && bounds.nonnegative(),
    }
}

fn const_result_term(arena: &Arena, res: ConstResult) -> TermId {
    let c = arena.common;
    match res {
        ConstResult::Zero => c.zero,
        ConstResult::One => c.one,
        ConstResult::Black => c.black,
        ConstResult::Yes => c.yes,
        ConstResult::No => c.no,
    }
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

    // Priority -30..-10: call-scoped curve windows and resource shapes.
    if let Some(ctx) = ctx
        && let Some(r) = step_context(arena, &op, ctx)
    {
        return Some(r);
    }

    // Minimal pre-e-sat identities needed by bind/freeze/link (dead-branch
    // pruning, `Black` annihilation, and constant folding). All structural
    // algebraic, Choose, ValueOr, Fold, and point-interval simplifications
    // live in `donder-esat`.
    match op {
        Op::Binary(k, a, b) => {
            let info_a = arena_operand_info(arena, a);
            let info_b = arena_operand_info(arena, b);
            if let Some(arg) = confluent::simplify_binary_term(k, a == b, info_a, info_b) {
                return Some(match arg {
                    ChooseArg::First => a,
                    ChooseArg::Second | ChooseArg::Third => b,
                });
            }
            if let Some(res) = confluent::simplify_binary_const(k, a == b, info_a, info_b) {
                return Some(const_result_term(arena, res));
            }
        }

        Op::Ternary(k, a, b, d) => {
            let info_a = arena_operand_info(arena, a);
            let info_b = arena_operand_info(arena, b);
            let info_d = arena_operand_info(arena, d);
            if let Some(arg) = confluent::simplify_ternary_term(k, a == b, info_a, info_b, info_d) {
                return Some(match arg {
                    ChooseArg::First => a,
                    ChooseArg::Second => b,
                    ChooseArg::Third => d,
                });
            }
            if let Some(res) = confluent::simplify_ternary_const(k, info_a, info_b, info_d) {
                return Some(const_result_term(arena, res));
            }
        }

        Op::Choose(cond, a, b) => {
            let info_c = arena_operand_info(arena, cond);
            let info_a = arena_operand_info(arena, a);
            let info_b = arena_operand_info(arena, b);
            if let Some(arg) = confluent::simplify_choose_term(a == b, info_c, info_a, info_b) {
                return Some(match arg {
                    ChooseArg::First => cond,
                    ChooseArg::Second => a,
                    ChooseArg::Third => b,
                });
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

        _ => {}
    }

    None
}
