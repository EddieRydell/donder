//! Direct Rust binding, control freezing, loop tightening, port compaction,
//! operator linking/fusion, residual projection, and stencil recognition over
//! [`super::Arena`]. Mirrors `application.egg`, `resources.egg`, `prepare.egg`,
//! `loops.egg`, `link.egg`, `binding.egg`, `stencil.egg`, and `observe.egg`.
use super::{
    Arena, EnvId, EnvSpec, Op, ParamKey, ReadMode, TermId, analysis, contains_free,
    eval::Evaluator,
    normalize::{
        CtxKey, CurveInfo, GradientInfo, NormalizeCtx, WindowKind, normalize, normalize_with_ctx,
        profile_table, reciprocal, substitute,
    },
};
use crate::{
    compose::shape,
    optimize::native::{Band, Interval},
    show::Binding,
};
use donder_language::{
    AutomationMapping, AutomationSource, Edges, Shared,
    ir::{Binary, Constant, Context, Domain, Param, Reducer, Ternary, Unary},
    sampling::clamp_array_index,
    scalar,
    values::{Color, Curve, CurvePoint, GradientSpace, Type, Value},
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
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

fn is_closed(arena: &Arena, id: TermId) -> bool {
    arena.stage(id) == 0 && arena.free(id).is_empty()
}

fn visit_children(arena: &Arena, id: TermId, mut f: impl FnMut(TermId)) {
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

#[derive(Clone, PartialEq, Eq, Hash)]
struct InstKey {
    def_root: TermId,
    env: EnvId,
    arguments: Box<[TermId]>,
    integrals: Box<[Option<TermId>]>,
    duration_term: Option<TermId>,
    pixel_count_term: Option<TermId>,
    ctx_key: CtxKey,
}

#[derive(Clone)]
struct CaptureCandidate {
    term: TermId,
    param_slot: Option<u32>,
    used_normal: bool,
    used_divisor: bool,
}

#[derive(Clone)]
struct CapturePlan {
    runtime_slots: Box<[(u32, ParamKey)]>,
    candidates: Box<[CaptureCandidate]>,
}

type PackageProjKey = (TermId, EnvId, EnvId, Box<[TermId]>, Box<[TermId]>);
type FreezeStepKey = (TermId, Box<[Option<Constant>]>, Option<CtxKey>);
type PlainBindKey = (TermId, bool, bool);

/// Structural memoization tables for binding, control freezing, and packaging
/// over an append-only [`Arena`]. Keys depend only on immutable `Arena` IDs and
/// observed structural shapes, so entries stay valid across compiles.
#[derive(Default)]
pub(crate) struct BindCache {
    plain_bind: HashMap<PlainBindKey, (EnvId, TermId)>,
    inst_norm: HashMap<InstKey, TermId>,
    root_meta: HashMap<TermId, (Box<[TermId]>, bool)>,
    freeze_step: HashMap<FreezeStepKey, TermId>,
    capture_plan: HashMap<(TermId, EnvId), CapturePlan>,
    package_proj: HashMap<PackageProjKey, TermId>,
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
            let env = arena.intern_env(EnvSpec::Interface {
                params: slots.into_boxed_slice(),
            });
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

    let mut drivers: Vec<Option<DriverSpec>> = (0..def_params.len()).map(|_| None).collect();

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

    let env = arena.intern_env(EnvSpec::Interface {
        params: slots.into_boxed_slice(),
    });

    let now = arena.intern(Op::Context(Context::Time));
    let origin = arena.intern(Op::Context(Context::Origin));
    let clip_duration = arena.intern(Op::Context(Context::Duration));
    let half = arena.const_val(Value::Float(0.5));
    let zero = arena.common.zero;

    let mut arguments = Vec::with_capacity(def_params.len());
    let mut integrals: Vec<Option<TermId>> = vec![None; def_params.len()];
    let mut window_entries: Vec<(TermId, WindowKind)> = Vec::new();

    for (i, driver_opt) in drivers.into_iter().enumerate() {
        let idx = i as u32;
        let param_term = arena.intern(Op::Param(env, idx));
        let Some(driver) = driver_opt else {
            arguments.push(param_term);
            if arena.param_key(env, idx).ty == Type::Float {
                integrals[i] = Some(arena.intern(Op::Binary(Binary::Multiply, param_term, now)));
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
                let since_delta = arena.intern(Op::Binary(Binary::Subtract, origin, live_since));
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
            DriverKindSpec::Bool => arena.intern(Op::Binary(Binary::GreaterEqual, amount_at, half)),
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
                    let mixed = arena.intern(Op::Ternary(Ternary::Mix, p_min, p_max, amount_at));
                    window_entries.push((param_term, WindowKind::Live(mixed)));
                }
                param_term
            }
        };
        arguments.push(arg);
    }

    unit_coeffs.sort_unstable_by_key(|&(slot, _)| slot);
    curve_entries.sort_unstable_by_key(|&(slot, _)| slot);
    gradient_entries.sort_unstable_by_key(|&(slot, _)| slot);
    window_entries.sort_unstable_by_key(|&(id, _)| id);

    let ctx_key = CtxKey {
        env,
        unit_coeffs: unit_coeffs.into_boxed_slice(),
        curves: curve_entries.into_boxed_slice(),
        gradients: gradient_entries.into_boxed_slice(),
        windows: window_entries.into_boxed_slice(),
    };

    let mut lazy_ctx: Option<Arc<NormalizeCtx>> = None;
    fn materialize_ctx<'a>(
        slot: &'a mut Option<Arc<NormalizeCtx>>,
        values: &[Constant],
        coeff_slots: &[u32],
        key: &CtxKey,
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

    let inst_key = InstKey {
        def_root,
        env,
        arguments: arguments.as_slice().into(),
        integrals: integrals.as_slice().into(),
        duration_term,
        pixel_count_term,
        ctx_key: ctx_key.clone(),
    };
    let normalized = if let Some(&cached) = cache.inst_norm.get(&inst_key) {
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
        let ctx_ref = materialize_ctx(&mut lazy_ctx, &values, &coeff_slots, &ctx_key);
        let norm = normalize_with_ctx(arena, instantiated, true, Some(ctx_ref));
        cache.inst_norm.insert(inst_key, norm);
        norm
    };
    let settled = settle_bound_lazy(
        arena,
        normalized,
        env,
        &values,
        Some(&ctx_key),
        &mut lazy_ctx,
        |slot| {
            materialize_ctx(slot, &values, &coeff_slots, &ctx_key);
        },
        cache,
    );
    if retain_ctx {
        materialize_ctx(&mut lazy_ctx, &values, &coeff_slots, &ctx_key);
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

fn ensure_root_meta(arena: &Arena, root: TermId, cache: &mut BindCache) {
    if cache.root_meta.contains_key(&root) {
        return;
    }
    let nodes = collect_reachable(arena, root);
    let mut selectors = Vec::new();
    let mut seen_sel = HashSet::new();
    let mut has_folds = false;
    for id in nodes {
        match arena.op(id) {
            Op::Choose(c, _, _) | Op::Switch(c, _) | Op::Pick(c, _) if arena.stage(id) > 0 => {
                if !arena.is_const(*c) && is_closed(arena, *c) && seen_sel.insert(*c) {
                    selectors.push(*c);
                }
            }
            Op::Index { start, end, .. } => {
                if !arena.is_const(*start) && is_closed(arena, *start) && seen_sel.insert(*start) {
                    selectors.push(*start);
                }
                if !arena.is_const(*end) && is_closed(arena, *end) && seen_sel.insert(*end) {
                    selectors.push(*end);
                }
            }
            Op::Fold { .. } => {
                has_folds = true;
            }
            _ => {}
        }
    }
    cache
        .root_meta
        .insert(root, (selectors.into_boxed_slice(), has_folds));
}

/// Freeze closed controls to a fixed point, then tighten loop ranges and normalize,
/// materializing `NormalizeCtx` lazily only on a cache miss or loop adjustment.
#[allow(clippy::too_many_arguments)]
fn settle_bound_lazy(
    arena: &mut Arena,
    mut root: TermId,
    env: EnvId,
    frame: &[Constant],
    ctx_key: Option<&CtxKey>,
    lazy_ctx: &mut Option<Arc<NormalizeCtx>>,
    mut ensure_ctx: impl FnMut(&mut Option<Arc<NormalizeCtx>>),
    cache: &mut BindCache,
) -> TermId {
    loop {
        ensure_root_meta(arena, root, cache);
        let selectors = &cache.root_meta[&root].0;
        if selectors.is_empty() {
            break;
        }
        let vals: Box<[Option<Constant>]> = {
            let mut eval: Option<Evaluator<'_>> = None;
            selectors
                .iter()
                .map(|&s| match *arena.op(s) {
                    Op::Param(_, slot) if arena.domain(s) == Domain::PARAM => {
                        frame.get(slot as usize).cloned()
                    }
                    _ => eval
                        .get_or_insert_with(|| Evaluator::new(arena, frame))
                        .eval(s),
                })
                .collect()
        };
        if vals.iter().all(Option::is_none) {
            break;
        }
        let key = (root, vals, ctx_key.cloned());
        let next = if let Some(&cached) = cache.freeze_step.get(&key) {
            cached
        } else {
            let selectors = cache.root_meta[&root].0.clone();
            let mut decisions = HashMap::with_capacity(selectors.len());
            for (&s, v) in selectors.iter().zip(key.1.iter()) {
                if let Some(c) = v {
                    decisions.insert(s, c.clone());
                }
            }
            let mut memo = HashMap::new();
            let frozen = freeze_rec(arena, root, &decisions, &mut memo);
            ensure_ctx(lazy_ctx);
            let norm = normalize_with_ctx(arena, frozen, true, lazy_ctx.as_deref());
            cache.freeze_step.insert(key, norm);
            norm
        };
        if next == root {
            break;
        }
        root = next;
    }
    ensure_root_meta(arena, root, cache);
    if !cache.root_meta[&root].1 {
        return root;
    }
    let adjusted = adjust_loops(arena, root, env, frame);
    if adjusted == root {
        root
    } else {
        ensure_ctx(lazy_ctx);
        normalize_with_ctx(arena, adjusted, true, lazy_ctx.as_deref())
    }
}

/// Freeze closed controls to a fixed point, then tighten loop ranges and normalize.
fn settle_bound_cached(
    arena: &mut Arena,
    root: TermId,
    env: EnvId,
    frame: &[Constant],
    cache: &mut BindCache,
) -> TermId {
    let mut no_ctx = None;
    settle_bound_lazy(arena, root, env, frame, None, &mut no_ctx, |_| {}, cache)
}

/// Freeze closed controls to a fixed point, then tighten loop ranges and normalize.
fn settle_bound(
    arena: &mut Arena,
    mut root: TermId,
    env: EnvId,
    frame: &[Constant],
    ctx: Option<&NormalizeCtx>,
) -> TermId {
    loop {
        let decisions = collect_decisions(arena, root, frame);
        if decisions.is_empty() {
            break;
        }
        let mut memo = HashMap::new();
        let frozen = freeze_rec(arena, root, &decisions, &mut memo);
        let next = normalize_with_ctx(arena, frozen, true, ctx);
        if next == root {
            break;
        }
        root = next;
    }
    let adjusted = adjust_loops(arena, root, env, frame);
    if adjusted == root {
        root
    } else {
        normalize_with_ctx(arena, adjusted, true, ctx)
    }
}

fn collect_decisions(arena: &Arena, root: TermId, frame: &[Constant]) -> HashMap<TermId, Constant> {
    let nodes = collect_reachable(arena, root);
    let mut selectors = Vec::new();
    for id in nodes {
        match arena.op(id) {
            Op::Choose(c, _, _) | Op::Switch(c, _) | Op::Pick(c, _) if arena.stage(id) > 0 => {
                if !arena.is_const(*c) && is_closed(arena, *c) {
                    selectors.push(*c);
                }
            }
            Op::Index { start, end, .. } => {
                if !arena.is_const(*start) && is_closed(arena, *start) {
                    selectors.push(*start);
                }
                if !arena.is_const(*end) && is_closed(arena, *end) {
                    selectors.push(*end);
                }
            }
            _ => {}
        }
    }
    if selectors.is_empty() {
        return HashMap::new();
    }
    let mut eval = Evaluator::new(arena, frame);
    let mut out = HashMap::new();
    for s in selectors {
        if !out.contains_key(&s)
            && let Some(v) = eval.eval(s)
        {
            out.insert(s, v);
        }
    }
    out
}

fn freeze_rec(
    arena: &mut Arena,
    id: TermId,
    decisions: &HashMap<TermId, Constant>,
    memo: &mut HashMap<TermId, TermId>,
) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    if let Some(val) = decisions.get(&id) {
        let c = arena.intern(Op::Const(val.clone()));
        memo.insert(id, c);
        return c;
    }
    let op = arena.op(id).clone();
    let out = match op {
        Op::Choose(c, a, b) => {
            if let Some(val) = decisions.get(&c)
                && let Some(bval) = scalar::as_bool(&val.value)
            {
                let active = if bval { a } else { b };
                freeze_rec(arena, active, decisions, memo)
            } else {
                let nc = freeze_rec(arena, c, decisions, memo);
                let na = freeze_rec(arena, a, decisions, memo);
                let nb = freeze_rec(arena, b, decisions, memo);
                if nc == c && na == a && nb == b {
                    id
                } else {
                    arena.intern(Op::Choose(nc, na, nb))
                }
            }
        }
        Op::Switch(c, xs) => {
            if let Some(val) = decisions.get(&c)
                && let (Type::Enum(names), Value::Enum(name)) = (&val.ty, &val.value)
                && let Some(arm) = names.iter().position(|n| n == name)
                && let Some(&active) = xs.get(arm)
            {
                freeze_rec(arena, active, decisions, memo)
            } else {
                let nc = freeze_rec(arena, c, decisions, memo);
                let nxs: Box<[TermId]> = xs
                    .iter()
                    .map(|&x| freeze_rec(arena, x, decisions, memo))
                    .collect();
                if nc == c && nxs == xs {
                    id
                } else {
                    arena.intern(Op::Switch(nc, nxs))
                }
            }
        }
        Op::Pick(c, xs) => {
            if let Some(val) = decisions.get(&c)
                && let Some(i) = scalar::as_int(&val.value)
                && !xs.is_empty()
            {
                let arm = clamp_array_index(i, xs.len());
                freeze_rec(arena, xs[arm], decisions, memo)
            } else {
                let nc = freeze_rec(arena, c, decisions, memo);
                let nxs: Box<[TermId]> = xs
                    .iter()
                    .map(|&x| freeze_rec(arena, x, decisions, memo))
                    .collect();
                if nc == c && nxs == xs {
                    id
                } else {
                    arena.intern(Op::Pick(nc, nxs))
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
            let na = freeze_rec(arena, a, decisions, memo);
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = freeze_rec(arena, a, decisions, memo);
            let nb = freeze_rec(arena, b, decisions, memo);
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = freeze_rec(arena, a, decisions, memo);
            let nb = freeze_rec(arena, b, decisions, memo);
            let nc = freeze_rec(arena, c, decisions, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = freeze_rec(arena, a, decisions, memo);
            let nb = freeze_rec(arena, b, decisions, memo);
            let nc = freeze_rec(arena, c, decisions, memo);
            let nd = freeze_rec(arena, d, decisions, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Items(xs) => {
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| freeze_rec(arena, x, decisions, memo))
                .collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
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
            let ns = freeze_rec(arena, start, decisions, memo);
            let ne = freeze_rec(arena, end, decisions, memo);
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
            let nj = freeze_rec(arena, index, decisions, memo);
            let nb = freeze_rec(arena, body, decisions, memo);
            let nf = freeze_rec(arena, filter, decisions, memo);
            let nd = freeze_rec(arena, default, decisions, memo);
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
            let ni = freeze_rec(arena, index, decisions, memo);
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
            let nd = freeze_rec(arena, decay, decisions, memo);
            let nb = freeze_rec(arena, body, decisions, memo);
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
            let ni = freeze_rec(arena, index, decisions, memo);
            let nw = freeze_rec(arena, weight, decisions, memo);
            let ns = freeze_rec(arena, shift, decisions, memo);
            let nv = freeze_rec(arena, value, decisions, memo);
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

/// Tighten loop bounds and marks (`loops.egg`).
fn adjust_loops(arena: &mut Arena, root: TermId, env: EnvId, frame: &[Constant]) -> TermId {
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

/// Port usage sites per port index across reachable nodes (`link.egg:16-29`).
fn port_sites(arena: &Arena, root: TermId, arity: u32) -> Vec<Vec<TermId>> {
    let mut sites: Vec<Vec<TermId>> = vec![Vec::new(); arity as usize];
    for id in collect_reachable(arena, root) {
        let port = match *arena.op(id) {
            Op::Read { port, .. } | Op::Scan { port, .. } | Op::Tap { port, .. } => Some(port),
            _ => None,
        };
        if let Some(p) = port
            && let Some(slot) = sites.get_mut(p as usize)
        {
            slot.push(id);
        }
    }
    sites
}

pub(crate) fn direct_port(arena: &Arena, root: TermId) -> Option<usize> {
    match *arena.op(root) {
        Op::Read {
            port,
            mode: ReadMode::Current,
            ..
        } => Some(port as usize),
        _ => None,
    }
}

/// True if `port` has exactly one reachable use and it is a `Current` read (`link.egg:28-29`).
pub(crate) fn inlineable(arena: &Arena, root: TermId, arity: u32, port: u32) -> bool {
    let sites = port_sites(arena, root, arity);
    let Some(list) = sites.get(port as usize) else {
        return false;
    };
    list.len() == 1 && direct_port(arena, list[0]) == Some(port as usize)
}

fn scope_offset(arena: &Arena, root: TermId) -> u32 {
    let mut offset = 0u32;
    for id in collect_reachable(arena, root) {
        if let Op::Index { scope, .. } = *arena.op(id) {
            offset = offset.max(scope + 1);
        }
    }
    offset
}

#[allow(clippy::too_many_arguments)]
fn wire_rec(
    arena: &mut Arena,
    id: TermId,
    dest_env: EnvId,
    base: u32,
    delta: u32,
    ports: &[i32],
    source: TermId,
    frame: &[Constant],
    memo: &mut HashMap<TermId, TermId>,
) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    let op = arena.op(id).clone();
    let black = arena.common.black;
    let out = match op {
        Op::Absent | Op::Const(_) | Op::Context(_) => id,
        Op::Integral(e, i) => arena.intern(Op::Integral(e, i)),
        Op::Param(_, i) => {
            if source == black && arena.domain(id) == Domain::PARAM && *arena.ty(id) == Type::Int {
                arena.intern(Op::Const(frame[i as usize].clone()))
            } else {
                arena.intern(Op::Param(dest_env, i + base))
            }
        }
        Op::Neighbor(_) => arena.intern(Op::Neighbor(dest_env)),
        Op::Read {
            port, mode, index, ..
        } => {
            let ni = wire_rec(
                arena, index, dest_env, base, delta, ports, source, frame, memo,
            );
            let mapped_port = ports[port as usize];
            if mapped_port >= 0 {
                arena.intern(Op::Read {
                    env: dest_env,
                    port: mapped_port as u32,
                    mode,
                    index: ni,
                })
            } else {
                source
            }
        }
        Op::Scan {
            port,
            direction,
            decay,
            body,
            ..
        } => {
            let nd = wire_rec(
                arena, decay, dest_env, base, delta, ports, source, frame, memo,
            );
            let nb = wire_rec(
                arena, body, dest_env, base, delta, ports, source, frame, memo,
            );
            let mapped_port = ports[port as usize];
            if mapped_port >= 0 {
                arena.intern(Op::Scan {
                    env: dest_env,
                    port: mapped_port as u32,
                    direction,
                    decay: nd,
                    body: nb,
                })
            } else {
                let mut sub = HashMap::new();
                let nb_var = arena.intern(Op::Neighbor(dest_env));
                sub.insert(nb_var, black);
                let y = substitute(arena, nb, &sub);
                let prod = arena.intern(Op::Binary(Binary::Multiply, black, nd));
                arena.intern(Op::Binary(Binary::Add, prod, y))
            }
        }
        Op::Tap {
            port,
            mode,
            index,
            weight,
            shift,
            value,
            ..
        } => {
            let ni = wire_rec(
                arena, index, dest_env, base, delta, ports, source, frame, memo,
            );
            let nw = wire_rec(
                arena, weight, dest_env, base, delta, ports, source, frame, memo,
            );
            let ns = wire_rec(
                arena, shift, dest_env, base, delta, ports, source, frame, memo,
            );
            let nv = wire_rec(
                arena, value, dest_env, base, delta, ports, source, frame, memo,
            );
            let mapped_port = ports[port as usize];
            arena.intern(Op::Tap {
                env: dest_env,
                port: mapped_port.max(0) as u32,
                mode,
                index: ni,
                weight: nw,
                shift: ns,
                value: nv,
            })
        }
        Op::Index {
            scope,
            binder,
            start,
            end,
            shared,
            limit,
        } => {
            let ns = wire_rec(
                arena, start, dest_env, base, delta, ports, source, frame, memo,
            );
            let ne = wire_rec(
                arena, end, dest_env, base, delta, ports, source, frame, memo,
            );
            let cap = if ns == start && ne == end {
                limit
            } else {
                arena.index_capacity(id)
            };
            arena.intern(Op::Index {
                scope: scope + delta,
                binder,
                start: ns,
                end: ne,
                shared,
                limit: cap,
            })
        }
        Op::Unary(k, a) => {
            let na = wire_rec(arena, a, dest_env, base, delta, ports, source, frame, memo);
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = wire_rec(arena, a, dest_env, base, delta, ports, source, frame, memo);
            let nb = wire_rec(arena, b, dest_env, base, delta, ports, source, frame, memo);
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = wire_rec(arena, a, dest_env, base, delta, ports, source, frame, memo);
            let nb = wire_rec(arena, b, dest_env, base, delta, ports, source, frame, memo);
            let nc = wire_rec(arena, c, dest_env, base, delta, ports, source, frame, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = wire_rec(arena, a, dest_env, base, delta, ports, source, frame, memo);
            let nb = wire_rec(arena, b, dest_env, base, delta, ports, source, frame, memo);
            let nc = wire_rec(arena, c, dest_env, base, delta, ports, source, frame, memo);
            let nd = wire_rec(arena, d, dest_env, base, delta, ports, source, frame, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Choose(c, a, b) => {
            let nc = wire_rec(arena, c, dest_env, base, delta, ports, source, frame, memo);
            let na = wire_rec(arena, a, dest_env, base, delta, ports, source, frame, memo);
            let nb = wire_rec(arena, b, dest_env, base, delta, ports, source, frame, memo);
            if nc == c && na == a && nb == b {
                id
            } else {
                arena.intern(Op::Choose(nc, na, nb))
            }
        }
        Op::Switch(i, xs) => {
            let ni = wire_rec(arena, i, dest_env, base, delta, ports, source, frame, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| wire_rec(arena, x, dest_env, base, delta, ports, source, frame, memo))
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
                .map(|&x| wire_rec(arena, x, dest_env, base, delta, ports, source, frame, memo))
                .collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
            }
        }
        Op::Pick(i, xs) => {
            let ni = wire_rec(arena, i, dest_env, base, delta, ports, source, frame, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| wire_rec(arena, x, dest_env, base, delta, ports, source, frame, memo))
                .collect();
            if ni == i && nxs == xs {
                id
            } else {
                arena.intern(Op::Pick(ni, nxs))
            }
        }
        Op::Fold {
            reducer,
            index,
            body,
            filter,
            default,
        } => {
            let nj = wire_rec(
                arena, index, dest_env, base, delta, ports, source, frame, memo,
            );
            let nb = wire_rec(
                arena, body, dest_env, base, delta, ports, source, frame, memo,
            );
            let nf = wire_rec(
                arena, filter, dest_env, base, delta, ports, source, frame, memo,
            );
            let nd = wire_rec(
                arena, default, dest_env, base, delta, ports, source, frame, memo,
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
    };
    memo.insert(id, out);
    out
}

/// Compact black, unused, and duplicate ports to a fixed point (`link.egg:96-107`,
/// `binding.egg:66-72`). Returns the compacted call and the original port indices
/// that remain live, in order.
pub(crate) fn connect(
    arena: &mut Arena,
    call: &BoundCall,
    labels: &[i32],
) -> (BoundCall, Vec<usize>) {
    let mut root = call.root;
    let mut cur_labels: Vec<i32> = labels.to_vec();
    loop {
        let sites = port_sites(arena, root, cur_labels.len() as u32);
        let mut seen: HashMap<i32, i32> = HashMap::new();
        let mut port_map: Vec<i32> = Vec::with_capacity(cur_labels.len());
        let mut live: Vec<i32> = Vec::new();
        for (i, &lbl) in cur_labels.iter().enumerate() {
            if lbl == -1 || sites[i].is_empty() {
                port_map.push(-1);
            } else if let Some(&existing) = seen.get(&lbl) {
                port_map.push(existing);
            } else {
                let k = live.len() as i32;
                seen.insert(lbl, k);
                port_map.push(k);
                live.push(lbl);
            }
        }
        if live.len() == cur_labels.len() {
            let out_ports = live.into_iter().map(|x| x as usize).collect::<Vec<_>>();
            return (
                BoundCall {
                    root,
                    env: call.env,
                    arity: out_ports.len() as u32,
                    frame: call.frame.clone(),
                    ctx: call.ctx.clone(),
                },
                out_ports,
            );
        }
        let source = if cur_labels.contains(&-1) {
            arena.common.black
        } else {
            arena.common.absent
        };
        let mut memo = HashMap::new();
        let wired = wire_rec(
            arena,
            root,
            call.env,
            0,
            0,
            &port_map,
            source,
            &call.frame,
            &mut memo,
        );
        let ctx_ref = call.ctx.as_deref();
        let norm = normalize_with_ctx(arena, wired, true, ctx_ref);
        root = settle_bound(arena, norm, call.env, &call.frame, ctx_ref);
        cur_labels = live;
    }
}

fn relocated(n: u32, start: i32, omit: i32) -> Vec<i32> {
    (0..n as i32)
        .map(|i| {
            if omit == -1 || i == omit {
                -1
            } else if i < omit {
                start + i
            } else {
                start + i - 1
            }
        })
        .collect()
}

/// Supply black on `port` (or on all ports when `port == -1`, `binding.egg:122-128`).
pub(crate) fn supply_black(arena: &mut Arena, call: &BoundCall, port: i32) -> BoundCall {
    if port == -1 && call.arity == 0 {
        return call.clone();
    }
    let ps = relocated(call.arity, 0, port);
    let black = arena.common.black;
    let mut memo = HashMap::new();
    let wired = wire_rec(
        arena,
        call.root,
        call.env,
        0,
        0,
        &ps,
        black,
        &call.frame,
        &mut memo,
    );
    let ctx_ref = call.ctx.as_deref();
    let norm = normalize_with_ctx(arena, wired, true, ctx_ref);
    let settled = settle_bound(arena, norm, call.env, &call.frame, ctx_ref);
    let arity = if port == -1 { 0 } else { call.arity - 1 };
    BoundCall {
        root: settled,
        env: call.env,
        arity,
        frame: call.frame.clone(),
        ctx: call.ctx.clone(),
    }
}

/// Inline `producer` into `consumer`'s single `Current` read at `port` (`link.egg:131-143`,
/// `binding.egg:112-120`).
pub(crate) fn fuse(
    arena: &mut Arena,
    consumer: &BoundCall,
    port: usize,
    producer: &BoundCall,
) -> Option<BoundCall> {
    if port >= consumer.arity as usize
        || !inlineable(arena, consumer.root, consumer.arity, port as u32)
    {
        return None;
    }
    let mut params = Vec::with_capacity(
        arena.env_params(consumer.env).len() + arena.env_params(producer.env).len(),
    );
    params.extend_from_slice(arena.env_params(consumer.env));
    params.extend_from_slice(arena.env_params(producer.env));
    let dest_env = arena.intern_env(EnvSpec::Interface {
        params: params.into_boxed_slice(),
    });

    let mut frame = Vec::with_capacity(consumer.frame.len() + producer.frame.len());
    frame.extend_from_slice(&consumer.frame);
    frame.extend_from_slice(&producer.frame);

    let shift = scope_offset(arena, consumer.root);
    let prod_ports = relocated(
        producer.arity,
        (consumer.arity - 1) as i32,
        producer.arity as i32,
    );
    let absent = arena.common.absent;
    let mut prod_memo = HashMap::new();
    let wired_prod = wire_rec(
        arena,
        producer.root,
        dest_env,
        consumer.frame.len() as u32,
        shift,
        &prod_ports,
        absent,
        &producer.frame,
        &mut prod_memo,
    );

    let cons_ports = relocated(consumer.arity, 0, port as i32);
    let mut cons_memo = HashMap::new();
    let wired_cons = wire_rec(
        arena,
        consumer.root,
        dest_env,
        0,
        0,
        &cons_ports,
        wired_prod,
        &consumer.frame,
        &mut cons_memo,
    );

    let norm = normalize(arena, wired_cons, true);
    let settled = settle_bound(arena, norm, dest_env, &frame, None);

    Some(BoundCall {
        root: settled,
        env: dest_env,
        arity: (consumer.arity - 1) + producer.arity,
        frame,
        ctx: None,
    })
}

/// Evaluate `call.root` under `call.frame` if it is a closed constant color.
pub(crate) fn observed_color(arena: &Arena, call: &BoundCall) -> Option<Color> {
    if !is_closed(arena, call.root) {
        return None;
    }
    let mut eval = Evaluator::new(arena, &call.frame);
    match eval.eval(call.root)?.value {
        Value::Color(c) => Some(c),
        _ => None,
    }
}

/// Check for a direct bypass (`Some(port >= 0)`) or constant black (`Some(-1)`).
pub(crate) fn response(arena: &Arena, call: &BoundCall) -> Option<i32> {
    if let Some(p) = direct_port(arena, call.root) {
        return Some(p as i32);
    }
    if observed_color(arena, call) == Some(Color::BLACK) {
        return Some(-1);
    }
    None
}

/// Constant color assuming plain `Read` signals produce finite channels (`observe.egg:9-22`).
#[cfg(any(test, feature = "tooling"))]
pub(crate) fn finite_color(arena: &Arena, call: &BoundCall) -> Option<Color> {
    if let Some(c) = observed_color(arena, call) {
        return Some(c);
    }
    let mut hypotheses = HashMap::new();
    for id in collect_reachable(arena, call.root) {
        if matches!(arena.op(id), Op::Read { .. }) {
            hypotheses.insert(id, Band::real());
        }
    }
    let b = analysis::bounds_under(arena, call.root, &hypotheses);
    if b.zero_range() && b.is_finite() {
        Some(Color::BLACK)
    } else {
        None
    }
}

fn build_capture_plan(arena: &Arena, root: TermId, env: EnvId) -> CapturePlan {
    let runtime_slots: Box<[(u32, ParamKey)]> = arena
        .env_params(env)
        .iter()
        .enumerate()
        .filter(|(_, pk)| pk.domain == Domain::TIME || pk.domain == Domain::INPUT)
        .map(|(i, pk)| (i as u32, pk.clone()))
        .collect();

    let mut is_cand: HashSet<TermId> = HashSet::new();
    let mut non_available: Vec<TermId> = Vec::new();
    let mut visited: HashSet<TermId> = HashSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        if is_closed(arena, id)
            && !arena.is_const(id)
            && !matches!(
                arena.op(id),
                Op::Fold {
                    reducer: Reducer::Table | Reducer::RunningSum,
                    ..
                }
            )
        {
            is_cand.insert(id);
            continue;
        }
        non_available.push(id);
        visit_children(arena, id, |c| stack.push(c));
    }

    let mut flags: std::collections::BTreeMap<TermId, (bool, bool)> =
        std::collections::BTreeMap::new();
    if is_cand.contains(&root) {
        flags.entry(root).or_insert((false, false)).0 = true;
    }
    for t in non_available {
        visit_children(arena, t, |x| {
            if !is_cand.contains(&x) {
                return;
            }
            let entry = flags.entry(x).or_insert((false, false));
            match *arena.op(t) {
                Op::Binary(Binary::Divide, a, b) if b == x => {
                    if a == x {
                        entry.0 = true;
                    }
                    entry.1 = true;
                }
                _ => {
                    entry.0 = true;
                }
            }
        });
    }

    let candidates: Box<[CaptureCandidate]> = flags
        .into_iter()
        .map(|(term, (used_normal, used_divisor))| {
            let param_slot = match *arena.op(term) {
                Op::Param(_, slot) if arena.domain(term) == Domain::PARAM => Some(slot),
                _ => None,
            };
            CaptureCandidate {
                term,
                param_slot,
                used_normal,
                used_divisor,
            }
        })
        .collect();

    CapturePlan {
        runtime_slots,
        candidates,
    }
}

/// Project a bound call onto its playback inputs and captured constants/reciprocals,
/// normalize, and recognize stencils (`prepare.egg:65-134`, `binding.egg:78-107`, `stencil.egg`).
pub(crate) fn package(arena: &mut Arena, call: &BoundCall, cache: &mut BindCache) -> PackagedCall {
    let plan_key = (call.root, call.env);
    let plan = cache
        .capture_plan
        .entry(plan_key)
        .or_insert_with(|| build_capture_plan(arena, call.root, call.env))
        .clone();
    let mut evaluated: Vec<Constant> = Vec::with_capacity(plan.candidates.len());
    let mut all_ok = true;
    {
        let mut eval: Option<Evaluator<'_>> = None;
        for cand in &plan.candidates {
            let val = if let Some(slot) = cand.param_slot {
                call.frame.get(slot as usize).cloned()
            } else {
                eval.get_or_insert_with(|| Evaluator::new(arena, &call.frame))
                    .eval(cand.term)
            };
            if let Some(v) = val {
                evaluated.push(v);
            } else {
                all_ok = false;
                break;
            }
        }
    }

    if !all_ok {
        return package_slow(arena, call, cache);
    }

    let mut normal_terms: Vec<TermId> = Vec::with_capacity(plan.candidates.len());
    let mut normal_vals: Vec<Constant> = Vec::with_capacity(plan.candidates.len());
    let mut inv_terms: Vec<TermId> = Vec::new();
    let mut inv_vals: Vec<Constant> = Vec::new();

    for (cand, val) in plan.candidates.iter().zip(evaluated) {
        if cand.used_divisor {
            if let Some(inv) = reciprocal(&val) {
                if cand.used_normal {
                    normal_terms.push(cand.term);
                    normal_vals.push(val);
                }
                inv_terms.push(cand.term);
                inv_vals.push(inv);
            } else {
                normal_terms.push(cand.term);
                normal_vals.push(val);
            }
        } else if cand.used_normal {
            normal_terms.push(cand.term);
            normal_vals.push(val);
        }
    }

    let total_slots = plan.runtime_slots.len() + normal_terms.len() + inv_terms.len();
    let mut ps: Vec<ParamKey> = Vec::with_capacity(total_slots);
    let mut vs: Vec<Constant> = Vec::with_capacity(total_slots);

    for (slot, pk) in plan.runtime_slots.iter() {
        ps.push(pk.clone());
        vs.push(call.frame[*slot as usize].clone());
    }
    for (&t, v) in normal_terms.iter().zip(normal_vals) {
        let ext = capture_extent(arena, t, false, &v);
        ps.push(ParamKey {
            ty: v.ty.clone(),
            domain: Domain::PARAM,
            bounds: ext,
        });
        vs.push(v);
    }
    for (&t, v) in inv_terms.iter().zip(inv_vals) {
        let ext = capture_extent(arena, t, true, &v);
        ps.push(ParamKey {
            ty: v.ty.clone(),
            domain: Domain::PARAM,
            bounds: ext,
        });
        vs.push(v);
    }

    let interface_env = arena.intern_env(EnvSpec::Interface {
        params: ps.into_boxed_slice(),
    });
    let proj_key = (
        call.root,
        call.env,
        interface_env,
        normal_terms.into_boxed_slice(),
        inv_terms.into_boxed_slice(),
    );
    let stenciled = project_and_stencil(arena, call, interface_env, proj_key, cache);
    PackagedCall {
        root: stenciled,
        env: interface_env,
        arity: call.arity,
        values: vs,
    }
}

fn project_and_stencil(
    arena: &mut Arena,
    call: &BoundCall,
    interface_env: EnvId,
    proj_key: PackageProjKey,
    cache: &mut BindCache,
) -> TermId {
    if let Some(&cached) = cache.package_proj.get(&proj_key) {
        return cached;
    }
    let mut normal_map: HashMap<TermId, u32> = HashMap::new();
    let mut inv_map: HashMap<TermId, u32> = HashMap::new();
    let mut slot = 0u32;
    for i in 0..call.frame.len() {
        let pk = arena.param_key(call.env, i as u32);
        if pk.domain == Domain::TIME || pk.domain == Domain::INPUT {
            let p_term = arena.intern(Op::Param(call.env, i as u32));
            normal_map.insert(p_term, slot);
            slot += 1;
        }
    }
    for &t in &proj_key.3 {
        normal_map.insert(t, slot);
        slot += 1;
    }
    for &t in &proj_key.4 {
        inv_map.insert(t, slot);
        slot += 1;
    }
    let mut proj_memo = HashMap::new();
    let projected = project_rec(
        arena,
        call.root,
        interface_env,
        &normal_map,
        &inv_map,
        &mut proj_memo,
    );
    let normalized = normalize(arena, projected, true);
    let res = recognize_stencils(arena, normalized);
    cache.package_proj.insert(proj_key, res);
    res
}

fn package_slow(arena: &mut Arena, call: &BoundCall, cache: &mut BindCache) -> PackagedCall {
    let mut available: HashMap<TermId, Constant> = HashMap::new();
    let mut non_available: Vec<TermId> = Vec::new();
    {
        let mut eval = Evaluator::new(arena, &call.frame);
        let mut visited: HashSet<TermId> = HashSet::new();
        let mut stack = vec![call.root];
        while let Some(id) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            if is_closed(arena, id)
                && !arena.is_const(id)
                && !matches!(
                    arena.op(id),
                    Op::Fold {
                        reducer: Reducer::Table | Reducer::RunningSum,
                        ..
                    }
                )
                && let Some(v) = eval.eval(id)
            {
                available.insert(id, v);
                continue;
            }
            non_available.push(id);
            visit_children(arena, id, |c| stack.push(c));
        }
    }

    let mut normal_caps: BTreeSet<TermId> = BTreeSet::new();
    let mut inv_caps: BTreeSet<TermId> = BTreeSet::new();
    let mut prepared_normal: HashMap<TermId, Constant> = HashMap::new();
    let mut prepared_inv: HashMap<TermId, Constant> = HashMap::new();

    if let Some(v) = available.get(&call.root) {
        normal_caps.insert(call.root);
        prepared_normal.insert(call.root, v.clone());
    }
    for t in non_available {
        visit_children(arena, t, |x| {
            let Some(v) = available.get(&x) else {
                return;
            };
            match *arena.op(t) {
                Op::Binary(Binary::Divide, a, b) if b == x => {
                    if a == x {
                        normal_caps.insert(x);
                        prepared_normal.insert(x, v.clone());
                    }
                    if let Some(inv) = reciprocal(v) {
                        inv_caps.insert(x);
                        prepared_inv.insert(x, inv);
                    } else {
                        normal_caps.insert(x);
                        prepared_normal.insert(x, v.clone());
                    }
                }
                _ => {
                    normal_caps.insert(x);
                    prepared_normal.insert(x, v.clone());
                }
            }
        });
    }

    let mut ps: Vec<ParamKey> = Vec::new();
    let mut vs: Vec<Constant> = Vec::new();

    // 1. Runtime inputs (TIME / INPUT) in slot order (`binding.egg:86-92`).
    for (i, val) in call.frame.iter().enumerate() {
        let pk = arena.param_key(call.env, i as u32).clone();
        if pk.domain == Domain::TIME || pk.domain == Domain::INPUT {
            ps.push(pk);
            vs.push(val.clone());
        }
    }

    // 2. Normal captures (`binding.egg:93-102`).
    let normal_list: Box<[TermId]> = normal_caps.into_iter().collect();
    for &t in &normal_list {
        let v = &prepared_normal[&t];
        let ext = capture_extent(arena, t, false, v);
        ps.push(ParamKey {
            ty: v.ty.clone(),
            domain: Domain::PARAM,
            bounds: ext,
        });
        vs.push(v.clone());
    }

    // 3. Reciprocal captures (`binding.egg:100-105`).
    let inv_list: Box<[TermId]> = inv_caps.into_iter().collect();
    for &t in &inv_list {
        let v = &prepared_inv[&t];
        let ext = capture_extent(arena, t, true, v);
        ps.push(ParamKey {
            ty: v.ty.clone(),
            domain: Domain::PARAM,
            bounds: ext,
        });
        vs.push(v.clone());
    }

    let interface_env = arena.intern_env(EnvSpec::Interface {
        params: ps.into_boxed_slice(),
    });

    let proj_key = (call.root, call.env, interface_env, normal_list, inv_list);
    let stenciled = if let Some(&cached) = cache.package_proj.get(&proj_key) {
        cached
    } else {
        let mut normal_map: HashMap<TermId, u32> = HashMap::new();
        let mut inv_map: HashMap<TermId, u32> = HashMap::new();
        let mut slot = 0u32;
        for i in 0..call.frame.len() {
            let pk = arena.param_key(call.env, i as u32);
            if pk.domain == Domain::TIME || pk.domain == Domain::INPUT {
                let p_term = arena.intern(Op::Param(call.env, i as u32));
                normal_map.insert(p_term, slot);
                slot += 1;
            }
        }
        for &t in &proj_key.3 {
            normal_map.insert(t, slot);
            slot += 1;
        }
        for &t in &proj_key.4 {
            inv_map.insert(t, slot);
            slot += 1;
        }
        let mut proj_memo = HashMap::new();
        let projected = project_rec(
            arena,
            call.root,
            interface_env,
            &normal_map,
            &inv_map,
            &mut proj_memo,
        );
        let normalized = normalize(arena, projected, true);
        let res = recognize_stencils(arena, normalized);
        cache.package_proj.insert(proj_key, res);
        res
    };

    PackagedCall {
        root: stenciled,
        env: interface_env,
        arity: call.arity,
        values: vs,
    }
}

fn capture_extent(arena: &Arena, t: TermId, inv: bool, v: &Constant) -> Band {
    let mut ext = Band::ANY;
    if inv {
        return ext.intersect(Band::real());
    }
    let vb = Band::datum(&v.value);
    if v.ty == Type::Float && vb.is_finite() {
        ext = ext.intersect(Band::real());
    }
    if matches!(v.ty, Type::Float | Type::Color) && vb.covers(0.0, 1.0) {
        ext = ext.intersect(Band::scalar(0.0, 1.0, false));
    }
    if v.ty == Type::Float && vb.is_finite() && !vb.covers(0.0, 1.0) {
        let b = arena.bounds(t);
        if b.interior_range(vb) {
            ext = ext.intersect(b.present_only());
        }
    }
    if profile_table(&v.value).is_some_and(|p| p.is_unit_table()) {
        ext = ext.intersect(Band::scalar(0.0, 1.0, false));
    }
    ext
}

fn project_rec(
    arena: &mut Arena,
    id: TermId,
    env: EnvId,
    normal_map: &HashMap<TermId, u32>,
    inv_map: &HashMap<TermId, u32>,
    memo: &mut HashMap<TermId, TermId>,
) -> TermId {
    if let Some(&mapped) = memo.get(&id) {
        return mapped;
    }
    if let Some(&slot) = normal_map.get(&id) {
        let p = arena.intern(Op::Param(env, slot));
        memo.insert(id, p);
        return p;
    }
    let op = arena.op(id).clone();
    let out = match op {
        Op::Absent
        | Op::Const(_)
        | Op::Param(..)
        | Op::Integral(..)
        | Op::Context(_)
        | Op::Neighbor(_) => id,
        Op::Binary(Binary::Divide, a, b) => {
            if let Some(&inv_slot) = inv_map.get(&b) {
                let na = project_rec(arena, a, env, normal_map, inv_map, memo);
                let k = arena.intern(Op::Param(env, inv_slot));
                arena.intern(Op::Binary(Binary::Multiply, na, k))
            } else {
                let na = project_rec(arena, a, env, normal_map, inv_map, memo);
                let nb = project_rec(arena, b, env, normal_map, inv_map, memo);
                if na == a && nb == b {
                    id
                } else {
                    arena.intern(Op::Binary(Binary::Divide, na, nb))
                }
            }
        }
        Op::Unary(k, a) => {
            let na = project_rec(arena, a, env, normal_map, inv_map, memo);
            if na == a {
                id
            } else {
                arena.intern(Op::Unary(k, na))
            }
        }
        Op::Binary(k, a, b) => {
            let na = project_rec(arena, a, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, b, env, normal_map, inv_map, memo);
            if na == a && nb == b {
                id
            } else {
                arena.intern(Op::Binary(k, na, nb))
            }
        }
        Op::Ternary(k, a, b, c) => {
            let na = project_rec(arena, a, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, b, env, normal_map, inv_map, memo);
            let nc = project_rec(arena, c, env, normal_map, inv_map, memo);
            if na == a && nb == b && nc == c {
                id
            } else {
                arena.intern(Op::Ternary(k, na, nb, nc))
            }
        }
        Op::Quaternary(k, a, b, c, d) => {
            let na = project_rec(arena, a, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, b, env, normal_map, inv_map, memo);
            let nc = project_rec(arena, c, env, normal_map, inv_map, memo);
            let nd = project_rec(arena, d, env, normal_map, inv_map, memo);
            if na == a && nb == b && nc == c && nd == d {
                id
            } else {
                arena.intern(Op::Quaternary(k, na, nb, nc, nd))
            }
        }
        Op::Choose(c, a, b) => {
            let nc = project_rec(arena, c, env, normal_map, inv_map, memo);
            let na = project_rec(arena, a, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, b, env, normal_map, inv_map, memo);
            if nc == c && na == a && nb == b {
                id
            } else {
                arena.intern(Op::Choose(nc, na, nb))
            }
        }
        Op::Switch(i, xs) => {
            let ni = project_rec(arena, i, env, normal_map, inv_map, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| project_rec(arena, x, env, normal_map, inv_map, memo))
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
                .map(|&x| project_rec(arena, x, env, normal_map, inv_map, memo))
                .collect();
            if nxs == xs {
                id
            } else {
                arena.intern(Op::Items(nxs))
            }
        }
        Op::Pick(i, xs) => {
            let ni = project_rec(arena, i, env, normal_map, inv_map, memo);
            let nxs: Box<[TermId]> = xs
                .iter()
                .map(|&x| project_rec(arena, x, env, normal_map, inv_map, memo))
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
            let ns = project_rec(arena, start, env, normal_map, inv_map, memo);
            let ne = project_rec(arena, end, env, normal_map, inv_map, memo);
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
            let nj = project_rec(arena, index, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, body, env, normal_map, inv_map, memo);
            let nf = project_rec(arena, filter, env, normal_map, inv_map, memo);
            let nd = project_rec(arena, default, env, normal_map, inv_map, memo);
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
            env: r_env,
            port,
            mode,
            index,
        } => {
            let ni = project_rec(arena, index, env, normal_map, inv_map, memo);
            if ni == index {
                id
            } else {
                arena.intern(Op::Read {
                    env: r_env,
                    port,
                    mode,
                    index: ni,
                })
            }
        }
        Op::Scan {
            env: s_env,
            port,
            direction,
            decay,
            body,
        } => {
            let nd = project_rec(arena, decay, env, normal_map, inv_map, memo);
            let nb = project_rec(arena, body, env, normal_map, inv_map, memo);
            if nd == decay && nb == body {
                id
            } else {
                arena.intern(Op::Scan {
                    env: s_env,
                    port,
                    direction,
                    decay: nd,
                    body: nb,
                })
            }
        }
        Op::Tap {
            env: t_env,
            port,
            mode,
            index,
            weight,
            shift,
            value,
        } => {
            let ni = project_rec(arena, index, env, normal_map, inv_map, memo);
            let nw = project_rec(arena, weight, env, normal_map, inv_map, memo);
            let ns = project_rec(arena, shift, env, normal_map, inv_map, memo);
            let nv = project_rec(arena, value, env, normal_map, inv_map, memo);
            if ni == index && nw == weight && ns == shift && nv == value {
                id
            } else {
                arena.intern(Op::Tap {
                    env: t_env,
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

/// Recognize neighborhood stencils (`stencil.egg`).
fn recognize_stencils(arena: &mut Arena, root: TermId) -> TermId {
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
