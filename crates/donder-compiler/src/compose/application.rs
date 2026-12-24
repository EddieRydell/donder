//! Map the checked invocation and its external data to egglog slots.
//! Only the calling convention and values cross this interface.
use super::shape::Shapes;
use crate::equations::checked;
use crate::lower::{Body, Database};
use crate::optimize::native::{self, Datum, Name, code};
use crate::show::{Binding, LiveInput};
use donder_language::{
    AutomationBinding, AutomationMapping, AutomationSource, Shared,
    ir::{Domain, Param},
    surface::CheckedDefinition,
    values::{Curve, CurvePoint, Type, Value},
};
use egglog::prelude::*;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
/// Context values shared by every sample of a prepared invocation. An absent
/// value remains a context read (for example, differently sized fixtures).
#[derive(Clone, Copy, Debug, Default)]
pub struct ProgramConstants {
    pub pixel_count: Option<i32>,
    pub duration_seconds: Option<f32>,
}

impl ProgramConstants {
    /// Bitwise equality.
    pub fn same(&self, other: &Self) -> bool {
        self.pixel_count == other.pixel_count
            && self.duration_seconds.map(f32::to_bits) == other.duration_seconds.map(f32::to_bits)
    }

    /// A hash consistent with [`Self::same`].
    pub fn hash_same<H: std::hash::Hasher>(&self, state: &mut H) {
        use std::hash::Hash;
        self.pixel_count.hash(state);
        self.duration_seconds.map(f32::to_bits).hash(state);
    }
}

/// Checked invocation for memoization across module lifetimes.
/// Only stable typed values, never e-class IDs or target addresses.
pub(crate) struct Call {
    pub(crate) definition: CheckedDefinition,
    pub(crate) values: Vec<Value>,
    pub(crate) automation: Vec<AutomationBinding>,
    pub(crate) constants: ProgramConstants,
    pub(crate) live: Vec<LiveInput>,
}
impl PartialEq for Call {
    fn eq(&self, b: &Self) -> bool {
        self.definition == b.definition
            && self.constants.same(&b.constants)
            && self.live == b.live
            && self.values.len() == b.values.len()
            && self.values.iter().zip(&b.values).all(|(a, b)| a.same(b))
            && self.automation.len() == b.automation.len()
            && self
                .automation
                .iter()
                .zip(&b.automation)
                .all(|(a, b)| a.same(b))
    }
}
impl Eq for Call {}
impl Hash for Call {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.definition.name().hash(h);
        self.constants.hash_same(h);
        self.live.hash(h);
        for v in &self.values {
            v.hash_same(h);
        }
        for a in &self.automation {
            a.hash_same(h);
        }
    }
}

impl Call {
    pub(crate) fn new(b: Binding<'_>) -> Self {
        Self {
            definition: b.invocation.definition(),
            values: b.invocation.params().values().to_vec(),
            automation: b.invocation.automation().to_vec(),
            constants: b.constants,
            live: b.live,
        }
    }
}
#[derive(PartialEq)]
struct Layout {
    duration: Option<u32>,
    pixel_count: Option<u32>,
    driven: Vec<Driven>,
    shapes: Shapes,
}

/// An automated parameter, the slots of its range and what drives it.
#[derive(PartialEq)]
struct Driven {
    param: u32,
    mapping: AutomationMapping,
    min: u32,
    max: u32,
    source: Source,
}

/// The time a curve runs over.
#[derive(Clone, Copy, PartialEq)]
enum Span {
    /// Its start and duration in show seconds, and the inverse of the
    /// duration.
    Show {
        start: u32,
        inverse: u32,
        duration: u32,
    },
    /// The invocation's own time, from its origin through its duration.
    Own,
}

/// The slots of a binding's source.
#[derive(PartialEq)]
enum Source {
    /// The time it runs over, and its curve, which a curve parameter's window
    /// holds already in its range.
    Curve { span: Span, curve: u32 },
    /// The slots naming observations of this live control.
    Live {
        value: u32,
        base: u32,
        since: u32,
        snapshot: Option<u32>,
    },
}

impl Layout {
    /// What drives parameter `param`; the last binding of a parameter wins.
    fn driven(&self, param: u32) -> Option<&Driven> {
        self.driven
            .iter()
            .rev()
            .find(|driven| driven.param == param)
    }
}

/// Instance values never participate in structural equality of bodies.
#[derive(Clone, Debug)]
pub(crate) struct Bound {
    pub(crate) body: Body,
    pub(crate) values: Vec<Value>,
}

pub(crate) struct Arguments {
    slots: Vec<Param>,
    values: Vec<Value>,
    layout: Layout,
}
impl Arguments {
    pub(crate) fn new(call: &Call, dynamic: &[usize]) -> Self {
        let mut values = call.values.clone();
        let automation = &call.automation;
        let constants = call.constants;
        let live = &call.live;
        let playback = |i: usize| {
            dynamic.contains(&i)
                || automation.iter().any(|a| {
                    usize::from(a.param_index) == i && a.mapping == AutomationMapping::LiveMarks
                })
        };
        let mut slots: Vec<Param> = call
            .definition
            .body()
            .graph
            .params()
            .iter()
            .enumerate()
            .map(|(index, param)| Param {
                ty: param.ty.clone(),
                domain: if playback(index) {
                    Domain::TIME
                } else {
                    Domain::PARAM
                },
                range: param.range,
            })
            .collect();

        // Fixed curves and gradients, whose shapes make their queries
        // arithmetic; an automated parameter's value is its binding's.
        let mut resources: Vec<(u32, Value)> = values
            .iter()
            .enumerate()
            .filter(|&(index, value)| {
                matches!(value, Value::Curve(_) | Value::Gradient(_))
                    && !playback(index)
                    && !automation
                        .iter()
                        .any(|a| usize::from(a.param_index) == index)
            })
            .map(|(index, value)| (index as u32, value.clone()))
            .collect();
        // Context values fixed for this instance become slots too.
        let mut fixed = |slots: &mut Vec<Param>, ty, value| {
            slots.push(Param {
                ty,
                domain: Domain::PARAM,
                range: None,
            });
            values.push(value);
            slots.len() as u32 - 1
        };
        let duration = constants
            .duration_seconds
            .map(|seconds| fixed(&mut slots, Type::Float, Value::Float(seconds)));
        let pixel_count = constants
            .pixel_count
            .map(|count| fixed(&mut slots, Type::Int, Value::Int(count)));
        // A binding's timing, range, curve and live inputs are slots, so
        // instances that differ only in them share a program.
        let mut driven = Vec::new();
        for binding in automation {
            if binding.mapping == AutomationMapping::LiveMarks {
                continue;
            }
            let (min, max) = match binding.mapping {
                AutomationMapping::Float { min, max } | AutomationMapping::Curve { min, max } => {
                    (min, max)
                }
                AutomationMapping::Int { min, max } => (min as f32, max as f32),
                _ => (0.0, 1.0),
            };
            let mut float =
                |slots: &mut Vec<Param>, value: f32| fixed(slots, Type::Float, Value::Float(value));
            let (min, max) = (float(&mut slots, min), float(&mut slots, max));
            let in_range = |curve: &Shared<Curve>| -> Value {
                Value::Curve(match binding.mapping {
                    // A window of a curve reads it already in its range.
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
                    let span = Span::Show {
                        start: float(&mut slots, seconds(start.as_ticks())),
                        inverse: float(&mut slots, 1.0 / span),
                        duration: float(&mut slots, span),
                    };
                    let curve = in_range(curve);
                    let slot = fixed(&mut slots, Type::Curve, curve.clone());
                    resources.push((slot, curve));
                    Source::Curve { span, curve: slot }
                }
                AutomationSource::Own(curve) => {
                    let curve = in_range(curve);
                    let slot = fixed(&mut slots, Type::Curve, curve.clone());
                    resources.push((slot, curve));
                    Source::Curve {
                        span: Span::Own,
                        curve: slot,
                    }
                }
                AutomationSource::Live(index) => {
                    let input = live[usize::from(*index)];
                    let mut port = |slots: &mut Vec<Param>, id: u32| {
                        let slot = fixed(slots, Type::Int, Value::Int(id as i32));
                        slots[slot as usize].domain = Domain::INPUT;
                        slot
                    };
                    Source::Live {
                        value: port(&mut slots, input.value),
                        base: port(&mut slots, input.base),
                        since: port(&mut slots, input.since),
                        snapshot: input.snapshot.map(|id| port(&mut slots, id)),
                    }
                }
            };
            driven.push(Driven {
                param: u32::from(binding.param_index),
                mapping: binding.mapping.clone(),
                min,
                max,
                source,
            });
        }
        let mut shapes = Shapes::default();
        for (slot, value) in &resources {
            shapes.add(*slot, value, &mut slots, &mut values);
        }
        let layout = Layout {
            duration,
            pixel_count,
            driven,
            shapes,
        };

        Self {
            slots,
            values,
            layout,
        }
    }
}

impl Layout {
    fn insert(
        &self,
        db: &mut FullState<'_, '_>,
        e: i64,
        params: &[Param],
    ) -> Result<(), egglog::Error> {
        db.add(
            "Constants",
            (
                e,
                self.duration.map_or(-1, i64::from),
                self.pixel_count.map_or(-1, i64::from),
            ),
        )?;
        self.shapes.insert(db, e)?;
        for (i, p) in params.iter().enumerate() {
            let Some(driver) = self.driven(i as u32) else {
                db.add("Plain", (e, i as i64))?;
                continue;
            };
            let index = i as i64;
            let kind = match &driver.mapping {
                AutomationMapping::Curve { .. } => Name::Curve,
                AutomationMapping::Int { .. } => Name::Int,
                AutomationMapping::Bool => Name::Bool,
                AutomationMapping::Enum { values } => {
                    let options = values
                        .iter()
                        .map(|x| {
                            let datum = Datum::typed(Value::Enum(x.clone()), p.ty.clone());
                            db.add("Const", (db.base_to_value(datum),))
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    let options = native::vector(db, options);
                    db.add("Options", (e, index, options))?;
                    Name::Enum
                }
                AutomationMapping::Float { .. } => Name::Float,
                AutomationMapping::LiveMarks => unreachable!("live marks are input resources"),
            };
            db.add(
                "Driver",
                (
                    e,
                    index,
                    code(kind),
                    i64::from(driver.min),
                    i64::from(driver.max),
                ),
            )?;
            match driver.source {
                Source::Curve {
                    span: Span::Own,
                    curve,
                } => {
                    db.add("OwnCurve", (e, index, i64::from(curve)))?;
                }
                Source::Curve {
                    span:
                        Span::Show {
                            start,
                            inverse,
                            duration,
                        },
                    curve,
                } => {
                    db.add(
                        "ShowCurve",
                        (
                            e,
                            index,
                            i64::from(curve),
                            i64::from(start),
                            i64::from(inverse),
                            i64::from(duration),
                        ),
                    )?;
                }
                Source::Live {
                    value,
                    base,
                    since,
                    snapshot,
                } => {
                    db.add(
                        "LiveInput",
                        (
                            e,
                            index,
                            i64::from(value),
                            i64::from(base),
                            i64::from(since),
                            snapshot.map_or(-1, i64::from),
                        ),
                    )?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Applications(HashMap<CheckedDefinition, Vec<(Layout, i64, native::Term)>>);
impl Applications {
    pub(crate) fn bind(&mut self, db: &mut Database, call: &Call, args: Arguments) -> Bound {
        self.bind_all(db, [(call, args)])
            .pop()
            .unwrap_or_else(|| unreachable!("one invocation"))
    }
    pub(crate) fn bind_all<'a>(
        &mut self,
        db: &mut Database,
        requests: impl IntoIterator<Item = (&'a Call, Arguments)>,
    ) -> Vec<Bound> {
        let mut calls = Vec::new();
        let mut jobs = Vec::new();
        for (
            call,
            Arguments {
                slots,
                values,
                layout,
            },
        ) in requests
        {
            let forms = self.0.entry(call.definition.clone()).or_default();
            let raw = db.definition(&call.definition);
            let (env, pass) = if let Some((_, env, pass)) = forms
                .iter()
                .find(|(key, e, _)| *key == layout && db.params(*e) == slots)
            {
                (*env, *pass)
            } else {
                let env = db.signature(slots);
                let pass = checked(db.eg.update(|mut state| {
                    layout.insert(&mut state, env, call.definition.body().graph.params())?;
                    state.add("Instantiate", (env,))
                }));
                forms.push((layout, env, pass));
                (env, pass)
            };
            jobs.push((pass, raw.root));
            calls.push(Bound {
                body: Body { env, ..raw },
                values,
            });
        }
        let roots = native::traverse::run(&mut db.eg, "instantiate", &jobs);
        for (call, root) in calls
            .iter_mut()
            .zip(native::normalize_all(&mut db.eg, &roots, true))
        {
            call.body.root = root;
        }
        db.prepare(&mut calls);
        calls
    }
}
