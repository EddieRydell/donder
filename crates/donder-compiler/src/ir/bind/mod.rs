//! Direct Rust binding, control freezing, loop tightening, port compaction,
//! operator linking/fusion, residual projection, and stencil recognition over
//! [`super::Arena`].
mod freeze;
mod link;
mod loops;
mod package;
mod stencil;

pub(crate) use link::{connect, fuse, inlineable, observed_color, response, supply_black};
#[cfg(any(test, feature = "tooling"))]
pub(crate) use link::{direct_port, finite_color};
pub(crate) use package::package;
pub(crate) use stencil::recognize_stencils;

use self::freeze::{settle_bound_cached, settle_bound_lazy};
use super::{
    Arena, EnvId, Op, ParamKey, TermId,
    normalize::{
        CtxKey, CtxKeyRef, CurveInfo, GradientInfo, NormalizeCtx, WindowKind, normalize,
        normalize_with_ctx, profile_table,
    },
};
use crate::{
    compose::shape,
    optimize::{Band, Interval},
    show::{Binding, LiveInput},
};
use donder_language::{
    AutomationBinding, AutomationMapping, AutomationSource, Shared,
    ir::{Binary, Constant, Context, Domain, Param, Ternary, Unary},
    scalar,
    values::{Curve, CurvePoint, GradientSpace, Type, Value},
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
    pub(crate) root: TermId,
    pub(crate) env: EnvId,
    pub(crate) arity: u32,
    pub(crate) frame: Vec<Constant>,
    pub(crate) ctx: Option<Arc<NormalizeCtx>>,
}

/// A closed residual invocation whose interface contains only playback inputs
/// and captured constants/reciprocals.
#[derive(Clone)]
pub(crate) struct PackagedCall {
    pub(crate) root: TermId,
    pub(crate) env: EnvId,
    pub(crate) arity: u32,
    pub(crate) values: Vec<Constant>,
}

/// Memoized packaged effect call whose playback argument list is already
/// normalized and shared via `Arc<[Constant]>`.
#[derive(Clone)]
pub(crate) struct CachedEffectCall {
    pub(crate) root: TermId,
    pub(crate) env: EnvId,
    pub(crate) arity: u32,
    pub(crate) values: Arc<[Constant]>,
}

pub(super) fn is_closed(arena: &Arena, id: TermId) -> bool {
    arena.stage(id) == 0 && arena.free(id).is_empty()
}

pub(super) fn visit_children(arena: &Arena, id: TermId, mut f: impl FnMut(TermId)) {
    match arena.op(id) {
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => {}
        Op::Unary(_, a) => f(*a),
        Op::Binary(_, a, b) => {
            f(*a);
            f(*b);
        }
        Op::Ternary(_, a, b, c) | Op::Choose(a, b, c) => {
            f(*a);
            f(*b);
            f(*c);
        }
        Op::Quaternary(_, a, b, c, d) => {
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
        Op::Index { start, end, .. } => {
            f(*start);
            f(*end);
        }
        Op::Fold {
            index,
            body,
            filter,
            default,
            ..
        } => {
            f(*index);
            f(*body);
            f(*filter);
            f(*default);
        }
        Op::Read { index, .. } => f(*index),
        Op::Scan { decay, body, .. } => {
            f(*decay);
            f(*body);
        }
        Op::Tap {
            index,
            weight,
            shift,
            value,
            ..
        } => {
            f(*index);
            f(*weight);
            f(*shift);
            f(*value);
        }
    }
}

pub(super) fn collect_reachable(arena: &Arena, root: TermId) -> Vec<TermId> {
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

#[derive(Clone, PartialEq, Eq)]
struct InstKey {
    def_root: TermId,
    env: EnvId,
    arguments: Box<[TermId]>,
    integrals: Box<[Option<TermId>]>,
    duration_term: Option<TermId>,
    pixel_count_term: Option<TermId>,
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
    def_root: TermId,
    env: EnvId,
    arguments: &'a [TermId],
    integrals: &'a [Option<TermId>],
    duration_term: Option<TermId>,
    pixel_count_term: Option<TermId>,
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
    pub(super) term: TermId,
    pub(super) param_slot: Option<u32>,
    pub(super) used_normal: bool,
    pub(super) used_divisor: bool,
}

#[derive(Clone)]
pub(super) struct CapturePlan {
    pub(super) runtime_slots: Box<[(u32, ParamKey)]>,
    pub(super) candidates: Box<[CaptureCandidate]>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PackageProjKey {
    pub(super) root: TermId,
    pub(super) src_env: EnvId,
    pub(super) dst_env: EnvId,
    pub(super) normal: Box<[TermId]>,
    pub(super) inv: Box<[TermId]>,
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
    pub(super) root: TermId,
    pub(super) src_env: EnvId,
    pub(super) dst_env: EnvId,
    pub(super) normal: &'a [TermId],
    pub(super) inv: &'a [TermId],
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
    pub(super) root: TermId,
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
    pub(super) root: TermId,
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
    def_root: TermId,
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
    def_root: TermId,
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

type PlainBindKey = (TermId, bool, bool);

/// Structural memoization tables for binding, control freezing, and packaging
/// over an append-only [`Arena`]. Keys depend only on immutable `Arena` IDs and
/// observed structural shapes, so entries stay valid across compiles.
#[derive(Default)]
pub(crate) struct BindCache {
    packaged_effects: IndexMap<EffectCallKey, CachedEffectCall>,
    plain_bind: HashMap<PlainBindKey, (EnvId, TermId)>,
    inst_norm: IndexMap<InstKey, TermId>,
    pub(super) root_meta: HashMap<TermId, (Box<[TermId]>, bool)>,
    pub(super) freeze_step: IndexMap<FreezeStepKey, TermId>,
    pub(super) capture_plan: HashMap<(TermId, EnvId), Arc<CapturePlan>>,
    pub(super) package_proj: IndexMap<PackageProjKey, TermId>,
}

impl BindCache {
    pub(crate) fn get_packaged_effect(
        &self,
        def_root: TermId,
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
        def_root: TermId,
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
    pub(crate) root: TermId,
    pub(crate) arity: u32,
    pub(crate) params: &'a [Param],
}

/// Bind a checked invocation to its arguments, automation drivers, and constants,
/// then normalize, freeze closed controls, and tighten loop bounds.
pub(crate) fn bind_invocation(
    arena: &mut Arena,
    def: DefSig<'_>,
    call: Binding<'_>,
    dynamic: &[usize],
    retain_ctx: bool,
    cache: &mut BindCache,
) -> BoundCall {
    let DefSig {
        root: def_root,
        arity: def_arity,
        params: def_params,
    } = def;
    let raw_values = call.invocation.params().values();
    let automation = call.invocation.automation();
    let constants = call.constants;
    let live = &call.live;

    // Fast path for unautomated calls without curve/gradient resources or dynamic slots:
    // `(def_root, has_duration, has_pixel_count)` uniquely determines `(env, normalized)`.
    if automation.is_empty()
        && dynamic.is_empty()
        && !raw_values
            .iter()
            .any(|v| matches!(v, Value::Curve(_) | Value::Gradient(_)))
    {
        let plain_key = (
            def_root,
            constants.duration_seconds.is_some(),
            constants.pixel_count.is_some(),
        );
        let (env, normalized) = if let Some(&cached) = cache.plain_bind.get(&plain_key) {
            cached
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
            let env = arena.intern_env_interface(&slots);
            let now = arena.intern(Op::Context(Context::Time));
            let mut arguments = Vec::with_capacity(def_params.len());
            let mut integrals: Vec<Option<TermId>> = vec![None; def_params.len()];
            for (i, slot) in integrals.iter_mut().enumerate() {
                let idx = i as u32;
                let param_term = arena.intern(Op::Param(env, idx));
                arguments.push(param_term);
                if arena.param_key(env, idx).ty == Type::Float {
                    *slot = Some(arena.intern(Op::Binary(Binary::Multiply, param_term, now)));
                }
            }
            let duration_term = duration_slot.map(|s| arena.intern(Op::Param(env, s)));
            let pixel_count_term = pixel_count_slot.map(|s| arena.intern(Op::Param(env, s)));
            let mut inst_memo = HashMap::new();
            let instantiated = instantiate_rec(
                arena,
                def_root,
                &arguments,
                &integrals,
                duration_term,
                pixel_count_term,
                &mut inst_memo,
            );
            let norm = normalize(arena, instantiated, true);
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
        let settled = settle_bound_cached(arena, normalized, env, &values, cache);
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

    let mut resources: Vec<(u32, Value)> = raw_values
        .iter()
        .enumerate()
        .filter(|&(i, v)| {
            matches!(v, Value::Curve(_) | Value::Gradient(_))
                && !is_playback(i)
                && !automation.iter().any(|a| usize::from(a.param_index) == i)
        })
        .map(|(i, v)| (i as u32, v.clone()))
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
                AutomationMapping::Curve { min, max } => Shared::new(Curve {
                    points: curve
                        .points
                        .iter()
                        .map(|point| CurvePoint {
                            position: point.position,
                            value: min + (max - min) * point.value,
                        })
                        .collect(),
                }),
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
                let curve_slot = push_slot(Type::Curve, Domain::PARAM, curve_val.clone());
                resources.push((curve_slot, curve_val));
                DriverSourceSpec::ShowCurve {
                    curve: curve_slot,
                    start: start_slot,
                    inv: inv_slot,
                    dur: dur_slot,
                }
            }
            AutomationSource::Own(curve) => {
                let curve_val = in_range(curve);
                let curve_slot = push_slot(Type::Curve, Domain::PARAM, curve_val.clone());
                resources.push((curve_slot, curve_val));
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
        // Last binding wins (matches `compose/application.rs:176-177`).
        drivers[index] = Some(DriverSpec {
            min: min_slot,
            max: max_slot,
            kind,
            source,
        });
    }

    let mut coeff_slots: Vec<u32> = Vec::new();
    let mut unit_coeffs: Vec<(u32, i8)> = Vec::new();
    let mut curve_entries: Vec<(u32, CurveInfo)> = Vec::new();
    let mut gradient_entries: Vec<(u32, GradientInfo)> = Vec::new();

    for (res_slot, val) in resources {
        let mut first = None;
        shape::push_coefficients(&val, |coeff| {
            let ty = scalar::value_type(&coeff);
            let unit = match coeff {
                Value::Float(-1.0) => Some(-1),
                Value::Float(0.0) => Some(0),
                Value::Float(1.0) => Some(1),
                _ => None,
            };
            let k = push_slot(ty, Domain::PARAM, coeff);
            first.get_or_insert(k);
            coeff_slots.push(k);
            if let Some(u) = unit {
                unit_coeffs.push((k, u));
            }
        });
        let first = first.unwrap_or(0);
        if let Some(profile) = profile_table(&val) {
            match &val {
                Value::Curve(_) => {
                    curve_entries.push((
                        res_slot,
                        CurveInfo {
                            profile,
                            slot0: first,
                            segment: (profile.len == 2).then_some([
                                first + 1,
                                first + 2,
                                first + 3,
                                first + 4,
                            ]),
                            crossing: (profile.len == 2).then_some([
                                first + 5,
                                first + 6,
                                first + 7,
                                first + 8,
                            ]),
                        },
                    ));
                }
                Value::Gradient(g) => {
                    let linear = g.space == GradientSpace::LinearRgb;
                    gradient_entries.push((
                        res_slot,
                        GradientInfo {
                            profile,
                            slot0: first,
                            stops: (profile.len == 2)
                                .then_some((linear, [first + 1, first + 2, first + 3])),
                        },
                    ));
                }
                _ => {}
            }
        }
    }

    let env = arena.intern_env_interface(&slots);

    let now = arena.intern(Op::Context(Context::Time));
    let origin = arena.intern(Op::Context(Context::Origin));
    let clip_duration = arena.intern(Op::Context(Context::Duration));
    let half = arena.const_val(Value::Float(0.5));
    let zero = arena.common.zero;

    let mut arguments = Vec::with_capacity(def_params.len());
    let mut integrals: Vec<Option<TermId>> = vec![None; def_params.len()];
    let mut window_entries: Vec<(TermId, WindowKind)> = Vec::new();

    if drivers.is_empty() {
        for (i, slot) in integrals.iter_mut().enumerate() {
            let idx = i as u32;
            let param_term = arena.intern(Op::Param(env, idx));
            arguments.push(param_term);
            if arena.param_key(env, idx).ty == Type::Float {
                *slot = Some(arena.intern(Op::Binary(Binary::Multiply, param_term, now)));
            }
        }
    } else {
        for (i, driver_opt) in drivers.into_iter().enumerate() {
            let idx = i as u32;
            let param_term = arena.intern(Op::Param(env, idx));
            let Some(driver) = driver_opt else {
                arguments.push(param_term);
                if arena.param_key(env, idx).ty == Type::Float {
                    integrals[i] =
                        Some(arena.intern(Op::Binary(Binary::Multiply, param_term, now)));
                }
                continue;
            };

            let p_min = arena.intern(Op::Param(env, driver.min));
            let p_max = arena.intern(Op::Param(env, driver.max));

            let (amount_at, area, curve_window) = match driver.source {
                DriverSourceSpec::OwnCurve { curve } => {
                    let c_term = arena.intern(Op::Param(env, curve));
                    let at = arena.intern(Op::Binary(Binary::Divide, now, clip_duration));
                    let amt = arena.intern(Op::Binary(Binary::CurveSample, c_term, at));
                    let hi = arena.intern(Op::Binary(Binary::CurveIntegral, c_term, at));
                    let lo = arena.intern(Op::Binary(Binary::CurveIntegral, c_term, zero));
                    let diff = arena.intern(Op::Binary(Binary::Subtract, hi, lo));
                    let area = arena.intern(Op::Binary(Binary::Multiply, clip_duration, diff));
                    (amt, area, Some((c_term, at)))
                }
                DriverSourceSpec::ShowCurve {
                    curve,
                    start,
                    inv,
                    dur,
                } => {
                    let c_term = arena.intern(Op::Param(env, curve));
                    let p_start = arena.intern(Op::Param(env, start));
                    let p_inv = arena.intern(Op::Param(env, inv));
                    let p_dur = arena.intern(Op::Param(env, dur));
                    let delta = arena.intern(Op::Binary(Binary::Subtract, origin, p_start));
                    let elapsed = arena.intern(Op::Binary(Binary::Add, now, delta));
                    let at = arena.intern(Op::Binary(Binary::Multiply, elapsed, p_inv));
                    let begin = arena.intern(Op::Binary(Binary::Multiply, delta, p_inv));
                    let amt = arena.intern(Op::Binary(Binary::CurveSample, c_term, at));
                    let hi = arena.intern(Op::Binary(Binary::CurveIntegral, c_term, at));
                    let lo = arena.intern(Op::Binary(Binary::CurveIntegral, c_term, begin));
                    let diff = arena.intern(Op::Binary(Binary::Subtract, hi, lo));
                    let area = arena.intern(Op::Binary(Binary::Multiply, p_dur, diff));
                    (amt, area, Some((c_term, at)))
                }
                DriverSourceSpec::LiveInput {
                    value,
                    base,
                    since,
                    snapshot,
                } => {
                    let pv = arena.intern(Op::Param(env, value));
                    let pb = arena.intern(Op::Param(env, base));
                    let ps = arena.intern(Op::Param(env, since));
                    let y = arena.intern(Op::Unary(Unary::Live, pv));
                    let live_since = arena.intern(Op::Unary(Unary::Live, ps));
                    let live_base = arena.intern(Op::Unary(Unary::Live, pb));
                    let since_delta =
                        arena.intern(Op::Binary(Binary::Subtract, origin, live_since));
                    let dt = arena.intern(Op::Binary(Binary::Add, since_delta, now));
                    let prod = arena.intern(Op::Binary(Binary::Multiply, y, dt));
                    let raw_area = arena.intern(Op::Binary(Binary::Add, live_base, prod));
                    let area = if let Some(snap) = snapshot {
                        let psnap = arena.intern(Op::Param(env, snap));
                        let live_snap = arena.intern(Op::Unary(Unary::Live, psnap));
                        arena.intern(Op::Binary(Binary::Subtract, raw_area, live_snap))
                    } else {
                        raw_area
                    };
                    (y, area, None)
                }
            };

            let base_int = arena.intern(Op::Binary(Binary::Multiply, p_min, now));
            let span = arena.intern(Op::Binary(Binary::Subtract, p_max, p_min));
            let scaled_area = arena.intern(Op::Binary(Binary::Multiply, span, area));
            integrals[i] = Some(arena.intern(Op::Binary(Binary::Add, base_int, scaled_area)));

            let arg = match driver.kind {
                DriverKindSpec::Int => {
                    let mixed = arena.intern(Op::Ternary(Ternary::Mix, p_min, p_max, amount_at));
                    let rounded = arena.intern(Op::Unary(Unary::Round, mixed));
                    arena.intern(Op::Unary(Unary::FloatToInt, rounded))
                }
                DriverKindSpec::Bool => {
                    arena.intern(Op::Binary(Binary::GreaterEqual, amount_at, half))
                }
                DriverKindSpec::Float => {
                    arena.intern(Op::Ternary(Ternary::Mix, p_min, p_max, amount_at))
                }
                DriverKindSpec::Enum(opts) => {
                    let n = opts.len();
                    let choices: Box<[TermId]> = opts
                        .into_iter()
                        .map(|c| arena.intern(Op::Const(c)))
                        .collect();
                    let n_f = arena.const_val(Value::Float(n as f32));
                    let scaled = arena.intern(Op::Binary(Binary::Multiply, amount_at, n_f));
                    let floored = arena.intern(Op::Unary(Unary::Floor, scaled));
                    let j = arena.intern(Op::Unary(Unary::FloatToInt, floored));
                    let last = arena.const_val(Value::Int(n as i32 - 1));
                    let clamped = arena.intern(Op::Binary(Binary::Min, j, last));
                    arena.intern(Op::Pick(clamped, choices))
                }
                DriverKindSpec::Curve => {
                    if let Some((curve, at)) = curve_window {
                        window_entries.push((param_term, WindowKind::Shifted { curve, at }));
                    } else {
                        let mixed =
                            arena.intern(Op::Ternary(Ternary::Mix, p_min, p_max, amount_at));
                        window_entries.push((param_term, WindowKind::Live(mixed)));
                    }
                    param_term
                }
            };
            arguments.push(arg);
        }
    }

    unit_coeffs.sort_unstable_by_key(|&(slot, _)| slot);
    curve_entries.sort_unstable_by_key(|&(slot, _)| slot);
    gradient_entries.sort_unstable_by_key(|&(slot, _)| slot);
    window_entries.sort_unstable_by_key(|&(id, _)| id);

    let ctx_key = CtxKeyRef {
        env,
        unit_coeffs: &unit_coeffs,
        curves: &curve_entries,
        gradients: &gradient_entries,
        windows: &window_entries,
    };

    let mut lazy_ctx: Option<Arc<NormalizeCtx>> = None;
    fn materialize_ctx<'a>(
        slot: &'a mut Option<Arc<NormalizeCtx>>,
        values: &[Constant],
        coeff_slots: &[u32],
        key: CtxKeyRef<'_>,
    ) -> &'a NormalizeCtx {
        slot.get_or_insert_with(|| {
            let coefficients = coeff_slots
                .iter()
                .map(|&k| (k, values[k as usize].clone()))
                .collect();
            let curves = key.curves.iter().copied().collect();
            let gradients = key.gradients.iter().copied().collect();
            let windows = key.windows.iter().copied().collect();
            Arc::new(NormalizeCtx {
                env: key.env,
                coefficients,
                curves,
                gradients,
                windows,
            })
        })
    }

    let duration_term = duration_slot.map(|s| arena.intern(Op::Param(env, s)));
    let pixel_count_term = pixel_count_slot.map(|s| arena.intern(Op::Param(env, s)));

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
        cached
    } else {
        let mut inst_memo = HashMap::new();
        let instantiated = instantiate_rec(
            arena,
            def_root,
            &arguments,
            &integrals,
            duration_term,
            pixel_count_term,
            &mut inst_memo,
        );
        let ctx_ref = materialize_ctx(&mut lazy_ctx, &values, &coeff_slots, ctx_key);
        let norm = normalize_with_ctx(arena, instantiated, true, Some(ctx_ref));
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
        arena,
        normalized,
        env,
        &values,
        Some(ctx_key),
        &mut lazy_ctx,
        |slot| {
            materialize_ctx(slot, &values, &coeff_slots, ctx_key);
        },
        cache,
    );
    if retain_ctx {
        materialize_ctx(&mut lazy_ctx, &values, &coeff_slots, ctx_key);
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
    arena: &mut Arena,
    id: TermId,
    arguments: &[TermId],
    integrals: &[Option<TermId>],
    duration_term: Option<TermId>,
    pixel_count_term: Option<TermId>,
    memo: &mut HashMap<TermId, TermId>,
) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    let op = arena.op(id).clone();
    let out = match op {
        Op::Absent | Op::Const(_) | Op::Neighbor(_) => id,
        Op::Param(_, i) => arguments[i as usize],
        Op::Integral(_, i) => {
            integrals[i as usize].unwrap_or_else(|| unreachable!("missing integral for param {i}"))
        }
        Op::Context(Context::Duration) => duration_term.unwrap_or(id),
        Op::Context(Context::TargetCount) => pixel_count_term.unwrap_or(id),
        Op::Context(_) => id,
        Op::Unary(k, a) => {
            let na = instantiate_rec(
                arena,
                a,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = instantiate_rec(
                arena,
                a,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                arena,
                b,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = instantiate_rec(
                arena,
                a,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                arena,
                b,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nc = instantiate_rec(
                arena,
                c,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = instantiate_rec(
                arena,
                a,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                arena,
                b,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nc = instantiate_rec(
                arena,
                c,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nd = instantiate_rec(
                arena,
                d,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Choose(c, a, b) => {
            let nc = instantiate_rec(
                arena,
                c,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let na = instantiate_rec(
                arena,
                a,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                arena,
                b,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            if nc == c && na == a && nb == b {
                id
            } else {
                arena.intern(Op::Choose(nc, na, nb))
            }
        }
        Op::Switch(i, xs) => {
            let ni = instantiate_rec(
                arena,
                i,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| {
                    instantiate_rec(
                        arena,
                        x,
                        arguments,
                        integrals,
                        duration_term,
                        pixel_count_term,
                        memo,
                    )
                })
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
                .map(|&x| {
                    instantiate_rec(
                        arena,
                        x,
                        arguments,
                        integrals,
                        duration_term,
                        pixel_count_term,
                        memo,
                    )
                })
                .collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
            }
        }
        Op::Pick(i, xs) => {
            let ni = instantiate_rec(
                arena,
                i,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| {
                    instantiate_rec(
                        arena,
                        x,
                        arguments,
                        integrals,
                        duration_term,
                        pixel_count_term,
                        memo,
                    )
                })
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
            let ns = instantiate_rec(
                arena,
                start,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let ne = instantiate_rec(
                arena,
                end,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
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
            let nj = instantiate_rec(
                arena,
                index,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                arena,
                body,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nf = instantiate_rec(
                arena,
                filter,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nd = instantiate_rec(
                arena,
                default,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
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
            let ni = instantiate_rec(
                arena,
                index,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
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
            let nd = instantiate_rec(
                arena,
                decay,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nb = instantiate_rec(
                arena,
                body,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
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
            let ni = instantiate_rec(
                arena,
                index,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nw = instantiate_rec(
                arena,
                weight,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let ns = instantiate_rec(
                arena,
                shift,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
            let nv = instantiate_rec(
                arena,
                value,
                arguments,
                integrals,
                duration_term,
                pixel_count_term,
                memo,
            );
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
