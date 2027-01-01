//! Direct Rust binding, control freezing, loop tightening, port compaction,
//! operator linking/fusion, and residual projection directly over
//! [`super::TermStore`].
mod freeze;
#[cfg(any(test, feature = "tooling"))]
mod link;
mod package;

#[cfg(any(test, feature = "tooling"))]
pub(crate) use link::{direct_port, finite_color, fuse, observed_color, supply_black};
pub(crate) use package::package;

use self::freeze::{settle_bound_cached, settle_bound_lazy};
use super::{
    ParamKey, TermStore,
    shapes::{CtxKey, CtxKeyRef, WindowCtx, WindowKind},
};
use crate::{
    optimize::{Band, Interval, Name},
    show::{Binding, LiveInput},
};
use donder_esat::{
    engine::{Env, ShapeEnode, Term, TermEnode, expand_term_list, expand_term_list_readonly},
    runtime::Applied,
};
use donder_language::{
    AutomationBinding, AutomationMapping, AutomationSource, Shared,
    ir::{Constant, Domain, Param, Reducer},
    scalar,
    values::{Curve, CurvePoint, Type, Value},
};
use indexmap::{Equivalent, IndexMap};
use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    sync::Arc,
};

/// A bound invocation with open signal ports and fixed/live parameter values.
#[derive(Clone)]
pub(crate) struct BoundCall {
    pub(crate) root: Applied<Term>,
    pub(crate) env: Env,
    pub(crate) arity: u32,
    pub(crate) frame: Vec<Constant>,
    #[cfg_attr(
        not(any(test, feature = "tooling")),
        expect(dead_code, reason = "read by bind::link in tests and tooling")
    )]
    pub(crate) ctx: Option<Arc<WindowCtx>>,
}

/// A closed residual invocation whose interface contains only playback inputs
/// and captured constants/reciprocals.
#[derive(Clone)]
pub(crate) struct PackagedCall {
    pub(crate) root: Applied<Term>,
    pub(crate) env: Env,
    pub(crate) arity: u32,
    pub(crate) values: Vec<Constant>,
}

/// Memoized packaged effect call whose playback argument list is already
/// normalized and shared via `Arc<[Constant]>`.
#[derive(Clone)]
pub(crate) struct CachedEffectCall {
    pub(crate) root: Applied<Term>,
    pub(crate) env: Env,
    pub(crate) arity: u32,
    pub(crate) values: Arc<[Constant]>,
}

/// Collect all reachable canonical root `Term`s from `root`.
pub(super) fn collect_reachable_roots(store: &TermStore, root: Applied<Term>) -> Vec<Term> {
    let mut visited = HashSet::new();
    let mut order = Vec::new();
    let mut stack = vec![store.theory.uf.term_.find_root_imm(root.id)];
    while let Some(r) = stack.pop() {
        if !visited.insert(r) {
            continue;
        }
        order.push(r);
        if let Some(shape) = store.shape_enode_by_root(r) {
            store.for_each_child_root(shape.node, |c| stack.push(c));
        }
    }
    order
}

/// Canonicalize `root` in `store` and expand any call-scoped curve windows
/// until a fixed point.
pub(super) fn normalize_with_ctx(
    store: &mut TermStore,
    mut root: Applied<Term>,
    ctx: Option<&WindowCtx>,
) -> Applied<Term> {
    store.canonicalize();
    root = store.find(root);
    if let Some(ctx) = ctx
        && !ctx.windows.is_empty()
    {
        loop {
            let mut memo = HashMap::new();
            let expanded = expand_windows_rec(store, root, ctx, &mut memo);
            if expanded == root {
                break;
            }
            store.canonicalize();
            root = store.find(expanded);
        }
    }
    root
}

fn is_window(store: &TermStore, ctx: &WindowCtx, t: Applied<Term>) -> bool {
    let ct = store.find_imm(t);
    if ctx.windows.contains_key(&ct) {
        return true;
    }
    let Some(ShapeEnode { node, .. }) = store.shape_enode_by_root(ct.id) else {
        return false;
    };
    match node {
        TermEnode::Choose(_, a, b) => is_window(store, ctx, a) || is_window(store, ctx, b),
        TermEnode::Switch(_, xs) | TermEnode::Pick(_, xs) => {
            expand_term_list_readonly(&store.theory.uf.slots, &store.list_shapes, xs, &[])
                .iter()
                .any(|&(r, _)| is_window(store, ctx, Applied::closed(r)))
        }
        _ => false,
    }
}

fn step_window(store: &mut TermStore, node: TermEnode, ctx: &WindowCtx) -> Option<Applied<Term>> {
    let zero = store.theory.global_zero();
    let missing = store.theory.global_missing();
    match node {
        TermEnode::Binary(Name::CurveSample, c, a) => {
            let cc = store.find(c);
            if let Some(&win) = ctx.windows.get(&cc) {
                return Some(match win {
                    WindowKind::Shifted { curve, at } => {
                        let shifted = store.theory.make_binary(Name::Add, a, at);
                        store.theory.make_binary(Name::CurveSample, curve, shifted)
                    }
                    WindowKind::Live(x) => x,
                });
            }
        }
        TermEnode::Binary(Name::CurveIntegral, c, a) => {
            let cc = store.find(c);
            if let Some(&win) = ctx.windows.get(&cc) {
                return Some(match win {
                    WindowKind::Shifted { curve, at } => {
                        let shifted = store.theory.make_binary(Name::Add, a, at);
                        let hi = store
                            .theory
                            .make_binary(Name::CurveIntegral, curve, shifted);
                        let lo = store.theory.make_binary(Name::CurveIntegral, curve, at);
                        store.theory.make_binary(Name::Subtract, hi, lo)
                    }
                    WindowKind::Live(x) => store.theory.make_binary(Name::Multiply, x, a),
                });
            }
        }
        TermEnode::Ternary(Name::CurveFirstCrossing, c, y, b) => {
            let cc = store.find(c);
            if let Some(&win) = ctx.windows.get(&cc) {
                return Some(match win {
                    WindowKind::Shifted { curve, at } => {
                        let lo = store.theory.make_binary(Name::Max, b, zero);
                        let shifted = store.theory.make_binary(Name::Add, lo, at);
                        let cross =
                            store
                                .theory
                                .make_ternary(Name::CurveFirstCrossing, curve, y, shifted);
                        store.theory.make_binary(Name::Subtract, cross, at)
                    }
                    WindowKind::Live(x) => {
                        let eq = store.theory.make_binary(Name::Equal, y, x);
                        let pos = store.theory.make_binary(Name::Max, b, zero);
                        store.theory.make_choose(eq, pos, missing)
                    }
                });
            }
        }
        TermEnode::Ternary(Name::CurveLastCrossing, c, y, b) => {
            let cc = store.find(c);
            if let Some(&win) = ctx.windows.get(&cc) {
                return Some(match win {
                    WindowKind::Shifted { curve, at } => {
                        let shifted = store.theory.make_binary(Name::Add, b, at);
                        let cross =
                            store
                                .theory
                                .make_ternary(Name::CurveLastCrossing, curve, y, shifted);
                        store.theory.make_binary(Name::Subtract, cross, at)
                    }
                    WindowKind::Live(x) => {
                        let eq = store.theory.make_binary(Name::Equal, y, x);
                        let ge = store.theory.make_binary(Name::GreaterEqual, b, zero);
                        let pos = store.theory.make_choose(ge, zero, missing);
                        store.theory.make_choose(eq, pos, missing)
                    }
                });
            }
        }
        _ => {}
    }

    match node {
        TermEnode::Binary(k @ (Name::CurveSample | Name::CurveIntegral), c, a)
            if is_window(store, ctx, c) =>
        {
            match store.enode_mut(c)? {
                TermEnode::Choose(test, x, y) => {
                    let qx = store.theory.make_binary(k, x, a);
                    let qy = store.theory.make_binary(k, y, a);
                    return Some(store.theory.make_choose(test, qx, qy));
                }
                TermEnode::Switch(j, xs) => {
                    let elems =
                        expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
                    let ys: Vec<Applied<Term>> = elems
                        .into_iter()
                        .map(|x| store.theory.make_binary(k, x, a))
                        .collect();
                    return Some(store.make_switch(j, &ys));
                }
                TermEnode::Pick(j, xs) => {
                    let elems =
                        expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
                    let ys: Vec<Applied<Term>> = elems
                        .into_iter()
                        .map(|x| store.theory.make_binary(k, x, a))
                        .collect();
                    return Some(store.make_pick(j, &ys));
                }
                _ => {}
            }
        }
        TermEnode::Ternary(k @ (Name::CurveFirstCrossing | Name::CurveLastCrossing), c, a, b)
            if is_window(store, ctx, c) =>
        {
            match store.enode_mut(c)? {
                TermEnode::Choose(test, x, y) => {
                    let qx = store.theory.make_ternary(k, x, a, b);
                    let qy = store.theory.make_ternary(k, y, a, b);
                    return Some(store.theory.make_choose(test, qx, qy));
                }
                TermEnode::Switch(j, xs) => {
                    let elems =
                        expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
                    let ys: Vec<Applied<Term>> = elems
                        .into_iter()
                        .map(|x| store.theory.make_ternary(k, x, a, b))
                        .collect();
                    return Some(store.make_switch(j, &ys));
                }
                TermEnode::Pick(j, xs) => {
                    let elems =
                        expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
                    let ys: Vec<Applied<Term>> = elems
                        .into_iter()
                        .map(|x| store.theory.make_ternary(k, x, a, b))
                        .collect();
                    return Some(store.make_pick(j, &ys));
                }
                _ => {}
            }
        }
        _ => {}
    }

    None
}

fn expand_windows_rec(
    store: &mut TermStore,
    t: Applied<Term>,
    ctx: &WindowCtx,
    memo: &mut HashMap<Applied<Term>, Applied<Term>>,
) -> Applied<Term> {
    let ct = store.find(t);
    if let Some(&mapped) = memo.get(&ct) {
        return mapped;
    }
    let Some(node) = store.enode_mut(ct) else {
        return ct;
    };
    let out = match node {
        TermEnode::Absent()
        | TermEnode::Const(_)
        | TermEnode::Param(..)
        | TermEnode::Integral(..)
        | TermEnode::Context(_)
        | TermEnode::Neighbor(_) => ct,
        TermEnode::Unary(op, a) => {
            let na = expand_windows_rec(store, a, ctx, memo);
            if na == store.find(a) {
                ct
            } else {
                store.theory.make_unary(op, na)
            }
        }
        TermEnode::Binary(op, a, b) => {
            let na = expand_windows_rec(store, a, ctx, memo);
            let nb = expand_windows_rec(store, b, ctx, memo);
            if let Some(rewritten) = step_window(store, TermEnode::Binary(op, na, nb), ctx) {
                rewritten
            } else if na == store.find(a) && nb == store.find(b) {
                ct
            } else {
                store.theory.make_binary(op, na, nb)
            }
        }
        TermEnode::Ternary(op, a, b, c) => {
            let na = expand_windows_rec(store, a, ctx, memo);
            let nb = expand_windows_rec(store, b, ctx, memo);
            let nc = expand_windows_rec(store, c, ctx, memo);
            if let Some(rewritten) = step_window(store, TermEnode::Ternary(op, na, nb, nc), ctx) {
                rewritten
            } else if na == store.find(a) && nb == store.find(b) && nc == store.find(c) {
                ct
            } else {
                store.theory.make_ternary(op, na, nb, nc)
            }
        }
        TermEnode::Quaternary(op, a, b, c, d) => {
            let na = expand_windows_rec(store, a, ctx, memo);
            let nb = expand_windows_rec(store, b, ctx, memo);
            let nc = expand_windows_rec(store, c, ctx, memo);
            let nd = expand_windows_rec(store, d, ctx, memo);
            if na == store.find(a)
                && nb == store.find(b)
                && nc == store.find(c)
                && nd == store.find(d)
            {
                ct
            } else {
                store.theory.make_quaternary(op, na, nb, nc, nd)
            }
        }
        TermEnode::Choose(c, a, b) => {
            let nc = expand_windows_rec(store, c, ctx, memo);
            let na = expand_windows_rec(store, a, ctx, memo);
            let nb = expand_windows_rec(store, b, ctx, memo);
            if nc == store.find(c) && na == store.find(a) && nb == store.find(b) {
                ct
            } else {
                store.theory.make_choose(nc, na, nb)
            }
        }
        TermEnode::Switch(x, xs) => {
            let nx = expand_windows_rec(store, x, ctx, memo);
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&e| expand_windows_rec(store, e, ctx, memo))
                .collect();
            if nx == store.find(x)
                && nxs
                    .iter()
                    .zip(elems.iter())
                    .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_switch(nx, &nxs)
            }
        }
        TermEnode::Items(xs) => {
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&e| expand_windows_rec(store, e, ctx, memo))
                .collect();
            if nxs
                .iter()
                .zip(elems.iter())
                .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_items(&nxs)
            }
        }
        TermEnode::Pick(x, xs) => {
            let nx = expand_windows_rec(store, x, ctx, memo);
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&e| expand_windows_rec(store, e, ctx, memo))
                .collect();
            if nx == store.find(x)
                && nxs
                    .iter()
                    .zip(elems.iter())
                    .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_pick(nx, &nxs)
            }
        }
        TermEnode::Index(s, lo, hi, shared, _limit) => {
            let nlo = expand_windows_rec(store, lo, ctx, memo);
            let nhi = expand_windows_rec(store, hi, ctx, memo);
            if nlo == store.find(lo) && nhi == store.find(hi) {
                ct
            } else {
                let cap = store.index_capacity(ct);
                store.theory.make_index(s, nlo, nhi, shared, i64::from(cap))
            }
        }
        TermEnode::Fold(op, s, j, body, filter, default) => {
            let nj = expand_windows_rec(store, j, ctx, memo);
            let nb = expand_windows_rec(store, body, ctx, memo);
            let nf = expand_windows_rec(store, filter, ctx, memo);
            let nd = expand_windows_rec(store, default, ctx, memo);
            if nj == store.find(j)
                && nb == store.find(body)
                && nf == store.find(filter)
                && nd == store.find(default)
            {
                ct
            } else {
                store.make_fold(Reducer::from(op), s, nj, nb, nf, nd)
            }
        }
        TermEnode::Read(e, port, mode, idx) => {
            let ni = expand_windows_rec(store, idx, ctx, memo);
            if ni == store.find(idx) {
                ct
            } else {
                store.theory.make_read(e, port, mode, ni)
            }
        }
        TermEnode::Scan(e, port, dir, decay, body) => {
            let nd = expand_windows_rec(store, decay, ctx, memo);
            let nb = expand_windows_rec(store, body, ctx, memo);
            if nd == store.find(decay) && nb == store.find(body) {
                ct
            } else {
                store.theory.make_scan(e, port, dir, nd, nb)
            }
        }
        _ => ct,
    };
    memo.insert(ct, out);
    out
}

#[derive(Clone, PartialEq, Eq)]
struct InstKey {
    def_root: Applied<Term>,
    env: Env,
    arguments: Box<[Applied<Term>]>,
    integrals: Box<[Option<Applied<Term>>]>,
    duration_term: Option<Applied<Term>>,
    pixel_count_term: Option<Applied<Term>>,
    ctx_key: CtxKey,
}

impl Hash for InstKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.def_root.hash(state);
        self.env.hash(state);
        self.arguments.as_ref().hash(state);
        self.integrals.as_ref().hash(state);
        self.duration_term.hash(state);
        self.pixel_count_term.hash(state);
        self.ctx_key.hash(state);
    }
}

struct InstKeyRef<'a> {
    def_root: Applied<Term>,
    env: Env,
    arguments: &'a [Applied<Term>],
    integrals: &'a [Option<Applied<Term>>],
    duration_term: Option<Applied<Term>>,
    pixel_count_term: Option<Applied<Term>>,
    ctx_key: CtxKeyRef<'a>,
}

impl Hash for InstKeyRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.def_root.hash(state);
        self.env.hash(state);
        self.arguments.hash(state);
        self.integrals.hash(state);
        self.duration_term.hash(state);
        self.pixel_count_term.hash(state);
        self.ctx_key.hash(state);
    }
}

impl Equivalent<InstKey> for InstKeyRef<'_> {
    fn equivalent(&self, key: &InstKey) -> bool {
        self.def_root == key.def_root
            && self.env == key.env
            && self.duration_term == key.duration_term
            && self.pixel_count_term == key.pixel_count_term
            && self.arguments == key.arguments.as_ref()
            && self.integrals == key.integrals.as_ref()
            && self.ctx_key.equivalent(&key.ctx_key)
    }
}

#[derive(Clone)]
pub(super) struct CaptureCandidate {
    pub(super) term: Term,
    pub(super) param_slot: Option<u32>,
    pub(super) used_normal: bool,
    pub(super) used_divisor: bool,
}

#[derive(Clone)]
pub(super) struct CapturePlan {
    pub(super) runtime_slots: Box<[(u32, ParamKey)]>,
    pub(super) candidates: Box<[CaptureCandidate]>,
    pub(super) has_curve_sample: bool,
    pub(super) has_curve_integral: bool,
    pub(super) has_curve_crossing: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PackageProjKey {
    pub(super) root: Applied<Term>,
    pub(super) src_env: Env,
    pub(super) dst_env: Env,
    pub(super) normal: Box<[Term]>,
    pub(super) inv: Box<[Term]>,
}

impl Hash for PackageProjKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.root.hash(state);
        self.src_env.hash(state);
        self.dst_env.hash(state);
        self.normal.as_ref().hash(state);
        self.inv.as_ref().hash(state);
    }
}

pub(super) struct PackageProjKeyRef<'a> {
    pub(super) root: Applied<Term>,
    pub(super) src_env: Env,
    pub(super) dst_env: Env,
    pub(super) normal: &'a [Term],
    pub(super) inv: &'a [Term],
}

impl Hash for PackageProjKeyRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.root.hash(state);
        self.src_env.hash(state);
        self.dst_env.hash(state);
        self.normal.hash(state);
        self.inv.hash(state);
    }
}

impl Equivalent<PackageProjKey> for PackageProjKeyRef<'_> {
    fn equivalent(&self, key: &PackageProjKey) -> bool {
        self.root == key.root
            && self.src_env == key.src_env
            && self.dst_env == key.dst_env
            && self.normal == key.normal.as_ref()
            && self.inv == key.inv.as_ref()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct FreezeStepKey {
    pub(super) root: Applied<Term>,
    pub(super) vals: Box<[Option<Constant>]>,
    pub(super) ctx_key: Option<CtxKey>,
}

impl Hash for FreezeStepKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.root.hash(state);
        self.vals.as_ref().hash(state);
        match &self.ctx_key {
            None => 0u8.hash(state),
            Some(c) => {
                1u8.hash(state);
                c.hash(state);
            }
        }
    }
}

pub(super) struct FreezeStepKeyRef<'a> {
    pub(super) root: Applied<Term>,
    pub(super) vals: &'a [Option<Constant>],
    pub(super) ctx_key: Option<CtxKeyRef<'a>>,
}

impl Hash for FreezeStepKeyRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.root.hash(state);
        self.vals.hash(state);
        match &self.ctx_key {
            None => 0u8.hash(state),
            Some(c) => {
                1u8.hash(state);
                c.hash(state);
            }
        }
    }
}

impl Equivalent<FreezeStepKey> for FreezeStepKeyRef<'_> {
    fn equivalent(&self, key: &FreezeStepKey) -> bool {
        self.root == key.root
            && self.vals == key.vals.as_ref()
            && match (&self.ctx_key, &key.ctx_key) {
                (None, None) => true,
                (Some(a), Some(b)) => a.equivalent(b),
                _ => false,
            }
    }
}

struct EffectCallKey {
    def_root: Applied<Term>,
    values: Box<[Value]>,
    automation: Box<[AutomationBinding]>,
    duration_bits: Option<u32>,
    pixel_count: Option<i32>,
    live: Box<[LiveInput]>,
}

impl PartialEq for EffectCallKey {
    fn eq(&self, other: &Self) -> bool {
        self.def_root == other.def_root
            && self.duration_bits == other.duration_bits
            && self.pixel_count == other.pixel_count
            && self.live == other.live
            && self.values.len() == other.values.len()
            && self.automation.len() == other.automation.len()
            && self
                .values
                .iter()
                .zip(other.values.iter())
                .all(|(a, b)| a.same(b))
            && self
                .automation
                .iter()
                .zip(other.automation.iter())
                .all(|(a, b)| a.same(b))
    }
}

impl Eq for EffectCallKey {}

impl Hash for EffectCallKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.def_root.hash(state);
        self.duration_bits.hash(state);
        self.pixel_count.hash(state);
        self.live.as_ref().hash(state);
        self.values.len().hash(state);
        for v in &self.values {
            v.hash_same(state);
        }
        self.automation.len().hash(state);
        for a in &self.automation {
            a.hash_same(state);
        }
    }
}

struct EffectCallRef<'a> {
    def_root: Applied<Term>,
    values: &'a [Value],
    automation: &'a [AutomationBinding],
    duration_bits: Option<u32>,
    pixel_count: Option<i32>,
    live: &'a [LiveInput],
}

impl Hash for EffectCallRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.def_root.hash(state);
        self.duration_bits.hash(state);
        self.pixel_count.hash(state);
        self.live.hash(state);
        self.values.len().hash(state);
        for v in self.values {
            v.hash_same(state);
        }
        self.automation.len().hash(state);
        for a in self.automation {
            a.hash_same(state);
        }
    }
}

impl Equivalent<EffectCallKey> for EffectCallRef<'_> {
    fn equivalent(&self, key: &EffectCallKey) -> bool {
        self.def_root == key.def_root
            && self.duration_bits == key.duration_bits
            && self.pixel_count == key.pixel_count
            && self.live == key.live.as_ref()
            && self.values.len() == key.values.len()
            && self.automation.len() == key.automation.len()
            && self
                .values
                .iter()
                .zip(key.values.iter())
                .all(|(a, b)| a.same(b))
            && self
                .automation
                .iter()
                .zip(key.automation.iter())
                .all(|(a, b)| a.same(b))
    }
}

type PlainBindKey = (Applied<Term>, bool, bool);

/// Structural memoization tables for binding, control freezing, and packaging
/// over a persistent [`TermStore`].
#[derive(Default)]
pub(crate) struct BindCache {
    packaged_effects: IndexMap<EffectCallKey, CachedEffectCall>,
    plain_bind: HashMap<PlainBindKey, (Env, Applied<Term>)>,
    inst_norm: IndexMap<InstKey, Applied<Term>>,
    pub(super) root_meta: HashMap<Applied<Term>, Box<[Term]>>,
    pub(super) freeze_step: IndexMap<FreezeStepKey, Applied<Term>>,
    pub(super) capture_plan: HashMap<(Applied<Term>, Env), Arc<CapturePlan>>,
    pub(super) package_proj: IndexMap<PackageProjKey, Applied<Term>>,
}

impl BindCache {
    pub(crate) fn get_packaged_effect(
        &self,
        def_root: Applied<Term>,
        call: &Binding<'_>,
    ) -> Option<CachedEffectCall> {
        let lookup = EffectCallRef {
            def_root,
            values: call.invocation.params().values(),
            automation: call.invocation.automation(),
            duration_bits: call.constants.duration_seconds.map(f32::to_bits),
            pixel_count: call.constants.pixel_count,
            live: &call.live,
        };
        self.packaged_effects.get(&lookup).cloned()
    }

    pub(crate) fn insert_packaged_effect(
        &mut self,
        def_root: Applied<Term>,
        call: &Binding<'_>,
        result: CachedEffectCall,
    ) {
        let key = EffectCallKey {
            def_root,
            values: call.invocation.params().values().into(),
            automation: call.invocation.automation().into(),
            duration_bits: call.constants.duration_seconds.map(f32::to_bits),
            pixel_count: call.constants.pixel_count,
            live: call.live.as_slice().into(),
        };
        self.packaged_effects.insert(key, result);
    }
}

pub(crate) struct DefSig<'a> {
    pub(crate) root: Applied<Term>,
    pub(crate) arity: u32,
    pub(crate) params: &'a [Param],
}

/// Bind a checked invocation to its arguments, automation drivers, and constants,
/// then canonicalize, freeze closed controls, and tighten loop bounds.
pub(crate) fn bind_invocation(
    store: &mut TermStore,
    def: DefSig<'_>,
    call: Binding<'_>,
    dynamic: &[usize],
    retain_ctx: bool,
    cache: &mut BindCache,
) -> BoundCall {
    let DefSig {
        root: raw_def_root,
        arity: def_arity,
        params: def_params,
    } = def;
    let def_root = store.find(raw_def_root);
    let raw_values = call.invocation.params().values();
    let automation = call.invocation.automation();
    let constants = call.constants;
    let live = &call.live;

    // Fast path for unautomated calls without dynamic slots.
    if automation.is_empty() && dynamic.is_empty() {
        let plain_key = (
            def_root,
            constants.duration_seconds.is_some(),
            constants.pixel_count.is_some(),
        );
        let (env, normalized) = if let Some(&(env, cached_norm)) = cache.plain_bind.get(&plain_key)
        {
            (env, store.find(cached_norm))
        } else {
            let mut slots: Vec<ParamKey> = Vec::with_capacity(def_params.len() + 2);
            for p in def_params {
                slots.push(ParamKey {
                    ty: p.ty.clone(),
                    domain: Domain::PARAM,
                    bounds: Band::Scalar(
                        p.range
                            .map_or(Interval::ANY, |(a, b)| Interval::new(a, b, false)),
                    ),
                });
            }
            let duration_slot = constants.duration_seconds.map(|_| {
                let idx = slots.len() as u32;
                slots.push(ParamKey {
                    ty: Type::Float,
                    domain: Domain::PARAM,
                    bounds: Band::ANY,
                });
                idx
            });
            let pixel_count_slot = constants.pixel_count.map(|_| {
                let idx = slots.len() as u32;
                slots.push(ParamKey {
                    ty: Type::Int,
                    domain: Domain::PARAM,
                    bounds: Band::ANY,
                });
                idx
            });
            let env = store.intern_env_interface(&slots);
            let now = store.theory.make_context(Name::Time);
            let mut arguments = Vec::with_capacity(def_params.len());
            let mut integrals: Vec<Option<Applied<Term>>> = vec![None; def_params.len()];
            for (i, slot) in integrals.iter_mut().enumerate() {
                let idx = i as u32;
                let param_term = store.theory.make_param(env, i64::from(idx));
                arguments.push(param_term);
                if store.param_key(env, idx).ty == Type::Float {
                    *slot = Some(store.theory.make_binary(Name::Multiply, param_term, now));
                }
            }
            let duration_term = duration_slot.map(|s| store.theory.make_param(env, i64::from(s)));
            let pixel_count_term =
                pixel_count_slot.map(|s| store.theory.make_param(env, i64::from(s)));
            let mut inst_memo = HashMap::new();
            let instantiated = instantiate_rec(
                store,
                def_root,
                &arguments,
                &integrals,
                duration_term,
                pixel_count_term,
                &mut inst_memo,
            );
            let norm = normalize_with_ctx(store, instantiated, None);
            cache.plain_bind.insert(plain_key, (env, norm));
            (env, norm)
        };
        let mut values: Vec<Constant> = Vec::with_capacity(
            raw_values.len()
                + usize::from(constants.duration_seconds.is_some())
                + usize::from(constants.pixel_count.is_some()),
        );
        for (v, p) in raw_values.iter().zip(def_params.iter()) {
            values.push(Constant {
                ty: p.ty.clone(),
                value: scalar::numeric(v.clone()),
            });
        }
        if let Some(s) = constants.duration_seconds {
            values.push(Constant {
                ty: Type::Float,
                value: scalar::numeric(Value::Float(s)),
            });
        }
        if let Some(n) = constants.pixel_count {
            values.push(Constant {
                ty: Type::Int,
                value: Value::Int(n),
            });
        }
        let settled = settle_bound_cached(store, normalized, env, &values, cache);
        return BoundCall {
            root: settled,
            env,
            arity: def_arity,
            frame: values,
            ctx: None,
        };
    }

    let is_playback = |i: usize| {
        dynamic.contains(&i)
            || automation.iter().any(|a| {
                usize::from(a.param_index) == i && a.mapping == AutomationMapping::LiveMarks
            })
    };

    let mut slots: Vec<ParamKey> = def_params
        .iter()
        .enumerate()
        .map(|(i, p)| ParamKey {
            ty: p.ty.clone(),
            domain: if is_playback(i) {
                Domain::TIME
            } else {
                Domain::PARAM
            },
            bounds: Band::Scalar(
                p.range
                    .map_or(Interval::ANY, |(a, b)| Interval::new(a, b, false)),
            ),
        })
        .collect();
    let mut values: Vec<Constant> = raw_values
        .iter()
        .zip(slots.iter())
        .map(|(v, p)| Constant {
            ty: p.ty.clone(),
            value: scalar::numeric(v.clone()),
        })
        .collect();

    let mut push_slot = |ty: Type, domain: Domain, val: Value| -> u32 {
        let idx = slots.len() as u32;
        slots.push(ParamKey {
            ty: ty.clone(),
            domain,
            bounds: Band::ANY,
        });
        values.push(Constant {
            ty,
            value: scalar::numeric(val),
        });
        idx
    };

    let duration_slot = constants
        .duration_seconds
        .map(|s| push_slot(Type::Float, Domain::PARAM, Value::Float(s)));
    let pixel_count_slot = constants
        .pixel_count
        .map(|n| push_slot(Type::Int, Domain::PARAM, Value::Int(n)));

    enum DriverSourceSpec {
        ShowCurve {
            curve: u32,
            start: u32,
            inv: u32,
            dur: u32,
        },
        OwnCurve {
            curve: u32,
        },
        LiveInput {
            value: u32,
            base: u32,
            since: u32,
            snapshot: Option<u32>,
        },
    }

    enum DriverKindSpec {
        Curve,
        Int,
        Bool,
        Float,
        Enum(Vec<Constant>),
    }

    struct DriverSpec {
        min: u32,
        max: u32,
        kind: DriverKindSpec,
        source: DriverSourceSpec,
    }

    let mut drivers: Vec<Option<DriverSpec>> = if automation.is_empty() {
        Vec::new()
    } else {
        (0..def_params.len()).map(|_| None).collect()
    };

    for binding in automation {
        if binding.mapping == AutomationMapping::LiveMarks {
            continue;
        }
        let (min_v, max_v) = match binding.mapping {
            AutomationMapping::Float { min, max } | AutomationMapping::Curve { min, max } => {
                (min, max)
            }
            AutomationMapping::Int { min, max } => (min as f32, max as f32),
            _ => (0.0, 1.0),
        };
        let min_slot = push_slot(Type::Float, Domain::PARAM, Value::Float(min_v));
        let max_slot = push_slot(Type::Float, Domain::PARAM, Value::Float(max_v));
        let in_range = |curve: &Shared<Curve>| -> Value {
            Value::Curve(match binding.mapping {
                AutomationMapping::Curve { min, max } => {
                    let tensions = if max < min {
                        curve.tensions.iter().map(|&t| -t).collect()
                    } else if max == min {
                        vec![0.0; curve.tensions.len()]
                    } else {
                        curve.tensions.clone()
                    };
                    Shared::new(Curve {
                        points: curve
                            .points
                            .iter()
                            .map(|point| CurvePoint {
                                position: point.position,
                                value: min + (max - min) * point.value,
                            })
                            .collect(),
                        tensions,
                    })
                }
                _ => Shared::clone(curve),
            })
        };

        let source = match &binding.source {
            AutomationSource::Curve {
                start,
                duration,
                curve,
            } => {
                let seconds = |ticks: u32| (f64::from(ticks) / 1_000_000.0) as f32;
                let span = seconds(duration.as_ticks());
                let start_slot = push_slot(
                    Type::Float,
                    Domain::PARAM,
                    Value::Float(seconds(start.as_ticks())),
                );
                let inv_slot = push_slot(Type::Float, Domain::PARAM, Value::Float(1.0 / span));
                let dur_slot = push_slot(Type::Float, Domain::PARAM, Value::Float(span));
                let curve_val = in_range(curve);
                let curve_slot = push_slot(Type::Curve, Domain::PARAM, curve_val);
                DriverSourceSpec::ShowCurve {
                    curve: curve_slot,
                    start: start_slot,
                    inv: inv_slot,
                    dur: dur_slot,
                }
            }
            AutomationSource::Own(curve) => {
                let curve_val = in_range(curve);
                let curve_slot = push_slot(Type::Curve, Domain::PARAM, curve_val);
                DriverSourceSpec::OwnCurve { curve: curve_slot }
            }
            AutomationSource::Live(index) => {
                let input = live[usize::from(*index)];
                let value_slot =
                    push_slot(Type::Int, Domain::INPUT, Value::Int(input.value as i32));
                let base_slot = push_slot(Type::Int, Domain::INPUT, Value::Int(input.base as i32));
                let since_slot =
                    push_slot(Type::Int, Domain::INPUT, Value::Int(input.since as i32));
                let snap_slot = input
                    .snapshot
                    .map(|id| push_slot(Type::Int, Domain::INPUT, Value::Int(id as i32)));
                DriverSourceSpec::LiveInput {
                    value: value_slot,
                    base: base_slot,
                    since: since_slot,
                    snapshot: snap_slot,
                }
            }
        };

        let index = usize::from(binding.param_index);
        let kind = match &binding.mapping {
            AutomationMapping::Curve { .. } => DriverKindSpec::Curve,
            AutomationMapping::Int { .. } => DriverKindSpec::Int,
            AutomationMapping::Bool => DriverKindSpec::Bool,
            AutomationMapping::Float { .. } => DriverKindSpec::Float,
            AutomationMapping::Enum { values: opts } => {
                let ty = def_params[index].ty.clone();
                DriverKindSpec::Enum(
                    opts.iter()
                        .map(|v| Constant {
                            ty: ty.clone(),
                            value: scalar::numeric(Value::Enum(v.clone())),
                        })
                        .collect(),
                )
            }
            AutomationMapping::LiveMarks => unreachable!("handled by playback"),
        };
        // Last binding wins.
        drivers[index] = Some(DriverSpec {
            min: min_slot,
            max: max_slot,
            kind,
            source,
        });
    }

    let env = store.intern_env_interface(&slots);

    let now = store.theory.make_context(Name::Time);
    let origin = store.theory.make_context(Name::Origin);
    let duration_term = duration_slot.map(|s| store.theory.make_param(env, i64::from(s)));
    let clip_duration = duration_term.unwrap_or_else(|| store.theory.make_context(Name::Duration));
    let half = store.const_val(Value::Float(0.5));
    let zero = store.theory.global_zero();

    let mut arguments = Vec::with_capacity(def_params.len());
    let mut integrals: Vec<Option<Applied<Term>>> = vec![None; def_params.len()];
    let mut window_entries: Vec<(Applied<Term>, WindowKind)> = Vec::new();

    if drivers.is_empty() {
        for (i, slot) in integrals.iter_mut().enumerate() {
            let idx = i as u32;
            let param_term = store.theory.make_param(env, i64::from(idx));
            arguments.push(param_term);
            if store.param_key(env, idx).ty == Type::Float {
                *slot = Some(store.theory.make_binary(Name::Multiply, param_term, now));
            }
        }
    } else {
        for (i, driver_opt) in drivers.into_iter().enumerate() {
            let idx = i as u32;
            let param_term = store.theory.make_param(env, i64::from(idx));
            let Some(driver) = driver_opt else {
                arguments.push(param_term);
                if store.param_key(env, idx).ty == Type::Float {
                    integrals[i] = Some(store.theory.make_binary(Name::Multiply, param_term, now));
                }
                continue;
            };

            let p_min = store.theory.make_param(env, i64::from(driver.min));
            let p_max = store.theory.make_param(env, i64::from(driver.max));

            let (amount_at, area, curve_window) = match driver.source {
                DriverSourceSpec::OwnCurve { curve } => {
                    let c_term = store.theory.make_param(env, i64::from(curve));
                    let at = store.theory.make_binary(Name::Divide, now, clip_duration);
                    let amt = store.theory.make_binary(Name::CurveSample, c_term, at);
                    let hi = store.theory.make_binary(Name::CurveIntegral, c_term, at);
                    let lo = store.theory.make_binary(Name::CurveIntegral, c_term, zero);
                    let diff = store.theory.make_binary(Name::Subtract, hi, lo);
                    let area = store
                        .theory
                        .make_binary(Name::Multiply, clip_duration, diff);
                    (amt, area, Some((c_term, at)))
                }
                DriverSourceSpec::ShowCurve {
                    curve,
                    start,
                    inv,
                    dur,
                } => {
                    let c_term = store.theory.make_param(env, i64::from(curve));
                    let p_start = store.theory.make_param(env, i64::from(start));
                    let p_inv = store.theory.make_param(env, i64::from(inv));
                    let p_dur = store.theory.make_param(env, i64::from(dur));
                    let delta = store.theory.make_binary(Name::Subtract, origin, p_start);
                    let elapsed = store.theory.make_binary(Name::Add, now, delta);
                    let at = store.theory.make_binary(Name::Multiply, elapsed, p_inv);
                    let begin = store.theory.make_binary(Name::Multiply, delta, p_inv);
                    let amt = store.theory.make_binary(Name::CurveSample, c_term, at);
                    let hi = store.theory.make_binary(Name::CurveIntegral, c_term, at);
                    let lo = store.theory.make_binary(Name::CurveIntegral, c_term, begin);
                    let diff = store.theory.make_binary(Name::Subtract, hi, lo);
                    let area = store.theory.make_binary(Name::Multiply, p_dur, diff);
                    (amt, area, Some((c_term, at)))
                }
                DriverSourceSpec::LiveInput {
                    value,
                    base,
                    since,
                    snapshot,
                } => {
                    let pv = store.theory.make_param(env, i64::from(value));
                    let pb = store.theory.make_param(env, i64::from(base));
                    let ps = store.theory.make_param(env, i64::from(since));
                    let y = store.theory.make_unary(Name::Live, pv);
                    let live_since = store.theory.make_unary(Name::Live, ps);
                    let live_base = store.theory.make_unary(Name::Live, pb);
                    let since_delta = store.theory.make_binary(Name::Subtract, origin, live_since);
                    let dt = store.theory.make_binary(Name::Add, since_delta, now);
                    let prod = store.theory.make_binary(Name::Multiply, y, dt);
                    let raw_area = store.theory.make_binary(Name::Add, live_base, prod);
                    let area = if let Some(snap) = snapshot {
                        let psnap = store.theory.make_param(env, i64::from(snap));
                        let live_snap = store.theory.make_unary(Name::Live, psnap);
                        store
                            .theory
                            .make_binary(Name::Subtract, raw_area, live_snap)
                    } else {
                        raw_area
                    };
                    (y, area, None)
                }
            };

            let base_int = store.theory.make_binary(Name::Multiply, p_min, now);
            let span = store.theory.make_binary(Name::Subtract, p_max, p_min);
            let scaled_area = store.theory.make_binary(Name::Multiply, span, area);
            integrals[i] = Some(store.theory.make_binary(Name::Add, base_int, scaled_area));

            let arg = match driver.kind {
                DriverKindSpec::Int => {
                    let mixed = store
                        .theory
                        .make_ternary(Name::Mix, p_min, p_max, amount_at);
                    let rounded = store.theory.make_unary(Name::Round, mixed);
                    store.theory.make_unary(Name::FloatToInt, rounded)
                }
                DriverKindSpec::Bool => {
                    store
                        .theory
                        .make_binary(Name::GreaterEqual, amount_at, half)
                }
                DriverKindSpec::Float => {
                    store
                        .theory
                        .make_ternary(Name::Mix, p_min, p_max, amount_at)
                }
                DriverKindSpec::Enum(opts) => {
                    let n = opts.len();
                    let choices: Vec<Applied<Term>> =
                        opts.iter().map(|c| store.make_const(c)).collect();
                    let n_f = store.const_val(Value::Float(n as f32));
                    let scaled = store.theory.make_binary(Name::Multiply, amount_at, n_f);
                    let floored = store.theory.make_unary(Name::Floor, scaled);
                    let j = store.theory.make_unary(Name::FloatToInt, floored);
                    let last = store.const_val(Value::Int(n as i32 - 1));
                    let clamped = store.theory.make_binary(Name::Min, j, last);
                    store.make_pick(clamped, &choices)
                }
                DriverKindSpec::Curve => {
                    if let Some((curve, at)) = curve_window {
                        window_entries.push((param_term, WindowKind::Shifted { curve, at }));
                    } else {
                        let mixed = store
                            .theory
                            .make_ternary(Name::Mix, p_min, p_max, amount_at);
                        window_entries.push((param_term, WindowKind::Live(mixed)));
                    }
                    param_term
                }
            };
            arguments.push(arg);
        }
    }

    window_entries.sort_unstable_by_key(|&(t, _)| (t.id.0, t.map.0));

    let ctx_key = CtxKeyRef {
        windows: &window_entries,
    };

    let mut lazy_ctx: Option<Arc<WindowCtx>> = None;
    fn materialize_ctx<'a>(
        slot: &'a mut Option<Arc<WindowCtx>>,
        key: CtxKeyRef<'_>,
    ) -> &'a WindowCtx {
        slot.get_or_insert_with(|| {
            let windows = key.windows.iter().copied().collect();
            Arc::new(WindowCtx { windows })
        })
    }

    let pixel_count_term = pixel_count_slot.map(|s| store.theory.make_param(env, i64::from(s)));

    let inst_lookup = InstKeyRef {
        def_root,
        env,
        arguments: &arguments,
        integrals: &integrals,
        duration_term,
        pixel_count_term,
        ctx_key,
    };
    let normalized = if let Some(&cached) = cache.inst_norm.get(&inst_lookup) {
        store.find(cached)
    } else {
        let mut inst_memo = HashMap::new();
        let instantiated = instantiate_rec(
            store,
            def_root,
            &arguments,
            &integrals,
            duration_term,
            pixel_count_term,
            &mut inst_memo,
        );
        let ctx_opt = (!window_entries.is_empty()).then(|| materialize_ctx(&mut lazy_ctx, ctx_key));
        let norm = normalize_with_ctx(store, instantiated, ctx_opt);
        cache.inst_norm.insert(
            InstKey {
                def_root,
                env,
                arguments: arguments.into_boxed_slice(),
                integrals: integrals.into_boxed_slice(),
                duration_term,
                pixel_count_term,
                ctx_key: ctx_key.to_owned_key(),
            },
            norm,
        );
        norm
    };
    let settled = settle_bound_lazy(
        store,
        normalized,
        env,
        &values,
        (!window_entries.is_empty()).then_some(ctx_key),
        &mut lazy_ctx,
        |slot| {
            if !window_entries.is_empty() {
                materialize_ctx(slot, ctx_key);
            }
        },
        cache,
    );
    if retain_ctx && !window_entries.is_empty() {
        materialize_ctx(&mut lazy_ctx, ctx_key);
    }

    BoundCall {
        root: settled,
        env,
        arity: def_arity,
        frame: values,
        ctx: if retain_ctx { lazy_ctx } else { None },
    }
}

fn instantiate_rec(
    store: &mut TermStore,
    t: Applied<Term>,
    arguments: &[Applied<Term>],
    integrals: &[Option<Applied<Term>>],
    duration_term: Option<Applied<Term>>,
    pixel_count_term: Option<Applied<Term>>,
    memo: &mut HashMap<Applied<Term>, Applied<Term>>,
) -> Applied<Term> {
    let ct = store.find(t);
    if let Some(&mapped) = memo.get(&ct) {
        return mapped;
    }
    let Some(node) = store.enode_mut(ct) else {
        return ct;
    };
    let out = match node {
        TermEnode::Absent() | TermEnode::Const(_) | TermEnode::Neighbor(_) => ct,
        TermEnode::Param(_, i) => arguments[i as usize],
        TermEnode::Integral(_, i) => {
            integrals[i as usize].unwrap_or_else(|| unreachable!("missing integral for param {i}"))
        }
        TermEnode::Context(Name::Duration) => duration_term.unwrap_or(ct),
        TermEnode::Context(Name::TargetCount) => pixel_count_term.unwrap_or(ct),
        TermEnode::Context(_) => ct,
        TermEnode::Unary(k, a) => {
            let na = instantiate_rec(
                store,
                a,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if na == store.find(a) {
                ct
            } else {
                store.theory.make_unary(k, na)
            }
        }
        TermEnode::Binary(k, a, b) => {
            let na = instantiate_rec(
                store,
                a,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                store,
                b,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if na == store.find(a) && nb == store.find(b) {
                ct
            } else {
                store.theory.make_binary(k, na, nb)
            }
        }
        TermEnode::Ternary(k, a, b, c) => {
            let na = instantiate_rec(
                store,
                a,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                store,
                b,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nc = instantiate_rec(
                store,
                c,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if na == store.find(a) && nb == store.find(b) && nc == store.find(c) {
                ct
            } else {
                store.theory.make_ternary(k, na, nb, nc)
            }
        }
        TermEnode::Quaternary(k, a, b, c, d) => {
            let na = instantiate_rec(
                store,
                a,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                store,
                b,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nc = instantiate_rec(
                store,
                c,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nd = instantiate_rec(
                store,
                d,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if na == store.find(a)
                && nb == store.find(b)
                && nc == store.find(c)
                && nd == store.find(d)
            {
                ct
            } else {
                store.theory.make_quaternary(k, na, nb, nc, nd)
            }
        }
        TermEnode::Choose(c, a, b) => {
            let nc = instantiate_rec(
                store,
                c,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let na = instantiate_rec(
                store,
                a,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                store,
                b,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if nc == store.find(c) && na == store.find(a) && nb == store.find(b) {
                ct
            } else {
                store.theory.make_choose(nc, na, nb)
            }
        }
        TermEnode::Switch(i, xs) => {
            let ni = instantiate_rec(
                store,
                i,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| {
                    instantiate_rec(
                        store,
                        x,
                        arguments,
                        integrals,
                        duration_term,
                        pixel_count_term,
                        memo,
                    )
                })
                .collect();
            if ni == store.find(i)
                && nxs
                    .iter()
                    .zip(elems.iter())
                    .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_switch(ni, &nxs)
            }
        }
        TermEnode::Items(xs) => {
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| {
                    instantiate_rec(
                        store,
                        x,
                        arguments,
                        integrals,
                        duration_term,
                        pixel_count_term,
                        memo,
                    )
                })
                .collect();
            if nxs
                .iter()
                .zip(elems.iter())
                .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_items(&nxs)
            }
        }
        TermEnode::Pick(i, xs) => {
            let ni = instantiate_rec(
                store,
                i,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let elems = expand_term_list(&store.list_shapes, &mut store.theory.uf.slots, xs);
            let nxs: Vec<Applied<Term>> = elems
                .iter()
                .map(|&x| {
                    instantiate_rec(
                        store,
                        x,
                        arguments,
                        integrals,
                        duration_term,
                        pixel_count_term,
                        memo,
                    )
                })
                .collect();
            if ni == store.find(i)
                && nxs
                    .iter()
                    .zip(elems.iter())
                    .all(|(&a, &b)| a == store.find(b))
            {
                ct
            } else {
                store.make_pick(ni, &nxs)
            }
        }
        TermEnode::Index(s, start, end, shared, _limit) => {
            let ns = instantiate_rec(
                store,
                start,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let ne = instantiate_rec(
                store,
                end,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if ns == store.find(start) && ne == store.find(end) {
                ct
            } else {
                let cap = store.index_capacity(ct);
                store.theory.make_index(s, ns, ne, shared, i64::from(cap))
            }
        }
        TermEnode::Fold(op, s, j, body, filter, default) => {
            let nj = instantiate_rec(
                store,
                j,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                store,
                body,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nf = instantiate_rec(
                store,
                filter,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nd = instantiate_rec(
                store,
                default,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if nj == store.find(j)
                && nb == store.find(body)
                && nf == store.find(filter)
                && nd == store.find(default)
            {
                ct
            } else {
                store.make_fold(Reducer::from(op), s, nj, nb, nf, nd)
            }
        }
        TermEnode::Read(env, port, mode, index) => {
            let ni = instantiate_rec(
                store,
                index,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if ni == store.find(index) {
                ct
            } else {
                store.theory.make_read(env, port, mode, ni)
            }
        }
        TermEnode::Scan(env, port, dir, decay, body) => {
            let nd = instantiate_rec(
                store,
                decay,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                store,
                body,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if nd == store.find(decay) && nb == store.find(body) {
                ct
            } else {
                store.theory.make_scan(env, port, dir, nd, nb)
            }
        }
        _ => ct,
    };
    memo.insert(ct, out);
    out
}
