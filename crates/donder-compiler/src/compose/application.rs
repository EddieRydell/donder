//! Application and observation rules. Each substitution rewrites the same
//! scoped IR, preserving the order of the remaining free variables.
use super::shape::{Shapes, coefficient_type};
use crate::TargetError;
use crate::lower::Body;
use crate::optimize::directed::{Arg, Fact, Kind, Plan};
use crate::optimize::rebuild::{CurveQuery, Rebuild, Substitute};
use crate::optimize::{Projection, Projections, Scope};
use crate::semantics::{Graph, Literal};
use crate::show::Head;
use crate::show::Id;
use crate::show::{Binding, Module};
use donder_language::ir::{Context, Domain, Node, Op, Param, TooManyLoops};
use donder_language::surface::CheckedDefinition;
#[cfg(any(test, feature = "tooling"))]
use donder_language::surface::Invocation;
use std::hash::{Hash, Hasher};

use donder_language::SignalPixel;
use donder_language::values::Color;
use donder_language::{
    AutomationBinding, AutomationMapping, AutomationSource, Shared, values::Curve,
    values::CurvePoint,
};
use donder_language::{values::Type, values::Value};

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

#[cfg(any(test, feature = "tooling"))]
use crate::LiveWords;
use crate::show::LiveInput;

/// A scoped IR expression with residual parameters and ordered signal ports.
#[derive(Clone, Debug)]
pub struct Residual {
    pub(crate) graph: Shared<Graph>,
    pub(crate) root: Node,
    /// The value of every parameter slot. A slot left to playback holds its
    /// bound value, which playback reads in place.
    pub(crate) values: Vec<Value>,
}

/// Checked invocation for memoization across module lifetimes.
/// Only stable typed values, never e-class IDs or target addresses.
pub(crate) struct Call {
    function: Shared<crate::lower::Function>,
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

impl Module {
    pub(crate) fn application(&self, id: Id) -> Shared<Call> {
        let Head::BoundArguments(index, _) = self.node(self.node(id).children[1]).head else {
            unreachable!("expected checked arguments")
        };
        self.calls[index].clone()
    }
}

impl Residual {
    /// Reduce a standalone application. Signal ports remain open.
    #[cfg(any(test, feature = "tooling"))]
    pub fn apply(
        invocation: &Invocation,
        constants: ProgramConstants,
        live: &[LiveWords],
    ) -> Result<Self, TargetError> {
        Self::partial(invocation, constants, live, &[])
    }

    /// Leave the listed argument positions dynamic, in declaration order.
    #[cfg(any(test, feature = "tooling"))]
    pub fn partial(
        invocation: &Invocation,
        constants: ProgramConstants,
        live: &[LiveWords],
        dynamic: &[usize],
    ) -> Result<Self, TargetError> {
        let drivers = invocation.automation();
        let invalid_live = drivers.iter().any(|a| match a.source {
            AutomationSource::Live(i) if a.mapping != AutomationMapping::LiveMarks => live
                .get(usize::from(i))
                .is_none_or(|word| word.value.checked_add(2).is_none()),
            _ => false,
        });
        let invalid_dynamic = dynamic.iter().any(|&i| {
            i >= invocation.params().values().len()
                || drivers.iter().any(|a| usize::from(a.param_index) == i)
        });
        if invalid_live || invalid_dynamic {
            return Err(TargetError::Arguments);
        }
        Call::new(
            Binding {
                invocation,
                constants,
                live: live.iter().map(|w| w.fields(|id| id)).collect(),
            },
            crate::lower::lower(&invocation.definition()),
        )
        .reduce_with(dynamic, &mut Bindings::default())
        .map(|(expr, _)| expr)
    }
}

impl Call {
    pub(crate) fn new(b: Binding<'_>, function: Shared<crate::lower::Function>) -> Self {
        Self {
            function,
            definition: b.invocation.definition(),
            values: b.invocation.params().values().to_vec(),
            automation: b.invocation.automation().to_vec(),
            constants: b.constants,
            live: b.live,
        }
    }
}
impl Call {
    pub(crate) fn reduce(&self) -> Result<Residual, TargetError> {
        self.reduce_with(&[], &mut Bindings::default())
            .map(|(expr, _)| expr)
    }
    fn reduce_with<'a>(
        &self,
        dynamic: &[usize],
        bindings: &'a mut Bindings,
    ) -> Result<(Residual, &'a mut Projections), TargetError> {
        let playback = |i: usize| {
            dynamic.contains(&i)
                || self.automation.iter().any(|a| {
                    usize::from(a.param_index) == i && a.mapping == AutomationMapping::LiveMarks
                })
        };
        Residual::substitute(
            self.function.body(),
            self.values.clone(),
            &self.automation,
            self.constants,
            &self.live,
            playback,
            bindings,
        )
        .map_err(|_| TargetError::limit(&self.definition, crate::LowerError::Loops))
    }
}

impl Residual {
    fn substitute<'a>(
        definition: Body<'_>,
        mut values: Vec<Value>,
        automation: &[AutomationBinding],
        constants: ProgramConstants,
        live: &[LiveInput],
        playback: impl Fn(usize) -> bool,
        bindings: &'a mut Bindings,
    ) -> Result<(Self, &'a mut Projections), TooManyLoops> {
        let mut slots: Vec<Param> = definition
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
                Fact::Resource {
                    curve: matches!(value, Value::Curve(_)),
                    gradient: matches!(value, Value::Gradient(_)),
                    playback: playback(index),
                    driven: automation
                        .iter()
                        .any(|binding| usize::from(binding.param_index) == index),
                }
                .admitted()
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
            shapes.add(*slot, value, &mut |coefficient| {
                let ty = coefficient_type(&coefficient);
                fixed(&mut slots, ty, coefficient)
            });
        }
        let layout = Layout {
            duration,
            pixel_count,
            driven,
            shapes,
        };
        let Bindings { forms, uses } = bindings;
        let mut substitute = Bind {
            uses,
            values: values
                .iter()
                .enumerate()
                .map(|(index, v)| {
                    (!(playback(index) || layout.driven(index as u32).is_some())).then(|| v.clone())
                })
                .collect(),
            layout: &layout,
            controls: Vec::new(),
        };
        // Slots describe the environment. Values affect construction only
        // where the binder actually observes a control or a loop bound.
        if let Some(index) = Form::find(forms, &slots, &layout, &substitute.values) {
            let form = &mut forms[index];
            return Ok((
                Self {
                    graph: form.graph.clone(),
                    root: form.root,
                    values,
                },
                &mut form.projections,
            ));
        }
        let mut graph = crate::optimize::normalize::graph(slots, definition.graph.inputs());
        let root =
            Rebuild::new(definition.graph).node(&mut graph, definition.root, &mut substitute)?;
        let graph = Shared::new(graph.close());
        let form = forms.push_mut(Form {
            graph: graph.clone(),
            root,
            controls: substitute.controls,
            layout,
            projections: Projections::default(),
        });
        Ok((
            Self {
                graph,
                root,
                values,
            },
            &mut form.projections,
        ))
    }

    pub fn inputs(&self) -> usize {
        self.graph.inputs() as usize
    }

    /// The color this instance produces at every time and pixel while every
    /// input is black, if the folds prove it is one color.
    pub fn black_input_color(&self) -> Option<Color> {
        (0..self.inputs())
            .fold(self.clone(), |instance, _| instance.with_black_input(0))
            .fixed_color()
    }

    /// A constant result for finite input signals. A black multiplier
    /// annihilates finite colors, even when their channels exceed one.
    #[cfg(any(test, feature = "tooling"))]
    pub fn constant_color(&self) -> Option<Color> {
        use crate::semantics::interval::{Interval, assuming};
        self.fixed_color().or_else(|| {
            if self.inputs() == 0 {
                return None;
            }
            let finite = Interval::new(f32::MIN.into(), f32::MAX.into(), false);
            let reads = self
                .graph
                .nodes()
                .filter(|&n| matches!(self.graph.op(n), Op::Read { .. }));
            let range = assuming(&self.graph, self.root, reads.map(|n| (n, finite)));
            (range.single() == Some(0.0)).then_some(Color::BLACK)
        })
    }

    /// Playback cannot assume upstream signals are finite.
    pub(crate) fn fixed_color(&self) -> Option<Color> {
        if let Some(Value::Color(color)) = self.graph.constant_value(self.root) {
            return Some(*color);
        }
        if !self.graph.domain(self.root).is_instance_fixed() {
            return None;
        }
        // After substituting black ports, a fixed expression may still
        // reference binding slots. Evaluate it with the actual values.
        match crate::semantics::evaluate(&self.graph, self.root, &self.known_values())? {
            Value::Color(color) => Some(color),
            _ => None,
        }
    }

    pub(crate) fn known_values(&self) -> Vec<Option<Value>> {
        self.graph
            .params()
            .iter()
            .zip(&self.values)
            .map(|(p, v)| p.domain.is_instance_fixed().then(|| v.clone()))
            .collect()
    }

    /// Replace every read of `input` with black, for a signal that is black
    /// everywhere. The input is removed and later inputs shift down.
    pub fn with_black_input(&self, input: usize) -> Self {
        self.black_input(input)
    }

    pub(super) fn black_input(&self, input: usize) -> Self {
        // Tighten the bounds of fixed integers before refolding. This can
        // prove a normalizing sum positive even at a fixture boundary.
        let mut params = self.graph.params().to_vec();
        for (param, value) in params.iter_mut().zip(&self.values) {
            let fact = Fact::Tighten {
                fixed: param.domain.is_instance_fixed(),
                ty: (&param.ty).into(),
            };
            if fact.admitted()
                && let Value::Int(n) = value
            {
                param.range = Some((f64::from(*n), f64::from(*n)));
            }
        }
        let mut graph = crate::optimize::normalize::graph(params, self.graph.inputs() - 1);
        let mut substitute = BlackInput {
            input: input as u32,
        };
        let root = Rebuild::new(&self.graph)
            .node(&mut graph, self.root, &mut substitute)
            .unwrap_or_else(|_| unreachable!("substitution keeps the reductions"));
        Self {
            graph: Shared::new(graph.close()),
            root,
            values: self.values.clone(),
        }
    }

    /// Substitute `upstream` into this instance's only read of `input`, on
    /// the current pixel; the upstream instance runs at the consumer's query
    /// and its inputs follow the consumer's remaining inputs. `None` keeps the
    /// boundary for multiple read sites and addressed pixels. Target limits
    /// are a property of the resulting term at extraction.
    #[cfg(any(test, feature = "tooling"))]
    pub fn fuse_input(&self, input: usize, upstream: &Self) -> Option<Self> {
        if input >= self.graph.inputs() as usize {
            return None;
        }
        self.fuse(input as u32, upstream)
    }

    pub(super) fn fuse(&self, input: u32, upstream: &Self) -> Option<Self> {
        let sites: Vec<Node> = donder_language::ir::reachable(&self.graph, self.root)
            .into_iter()
            .filter(|&node| self.graph.op(node).input() == Some(input))
            .collect();
        let fact = Fact::ReadSites {
            single: sites.len() == 1,
            current: sites.first().is_some_and(|&n| {
                matches!(
                    self.graph.op(n),
                    Op::Read {
                        pixel: SignalPixel::Current,
                        ..
                    }
                )
            }),
        };
        if !fact.admitted() {
            return None;
        }
        let offset = self.graph.params().len() as u32;
        let mut params = self.graph.params().to_vec();
        params.extend(upstream.graph.params().iter().cloned());
        let inputs = self.graph.inputs() - 1 + upstream.graph.inputs();
        let mut graph = crate::optimize::normalize::graph(params, inputs);
        let mut substitute = Fuse {
            input,
            remaining: self.graph.inputs() - 1,
            offset,
            upstream,
        };
        let root = Rebuild::new(&self.graph)
            .node(&mut graph, self.root, &mut substitute)
            .ok()?;
        let mut values = self.values.clone();
        values.extend(upstream.values.iter().cloned());
        Some(Self {
            graph: Shared::new(graph.close()),
            root,
            values,
        })
    }

    /// An identity after binding parameters and known signals.
    pub fn direct_input(&self) -> Option<usize> {
        match self.graph.op(self.root) {
            Op::Read {
                input,
                pixel: SignalPixel::Current,
            } => Some(*input as usize),
            _ => None,
        }
    }

    /// Keep one port per distinct live signal. Rebuilding with the same
    /// port for identical signals also interns equal addressed reads.
    pub(super) fn canonicalize_inputs<T: Eq>(self, inputs: &mut Vec<T>) -> Self {
        assert_eq!(inputs.len(), self.inputs());
        if inputs.is_empty() {
            return self;
        }
        let mut used = vec![false; inputs.len()];
        for node in donder_language::ir::reachable(&self.graph, self.root) {
            if let Some(port) = self.graph.op(node).input() {
                used[port as usize] = true;
            }
        }
        let mut sources = Vec::new();
        let mut map = Vec::new();
        for (value, live) in std::mem::take(inputs).into_iter().zip(used) {
            let index = sources
                .iter()
                .position(|v| v == &value)
                .unwrap_or(sources.len());
            match (Fact::PortMap {
                live,
                seen: index < sources.len(),
            })
            .plan()
            {
                Plan::Slot => sources.push(value),
                Plan::Drop | Plan::Reuse => {}
                _ => unreachable!("port mapping"),
            }
            map.push(index as u32);
        }
        *inputs = sources;
        if inputs.len() == self.inputs() {
            return self;
        }
        let mut graph =
            crate::optimize::normalize::graph(self.graph.params().to_vec(), inputs.len() as u32);
        let root = Rebuild::new(&self.graph)
            .node(&mut graph, self.root, &mut Ports(map))
            .unwrap_or_else(|_| unreachable!("port projection keeps the reductions"));
        Self {
            graph: Shared::new(graph.close()),
            root,
            values: self.values,
        }
    }
}

struct Ports(Vec<u32>);
impl Substitute for Ports {
    fn read(
        &mut self,
        target: &mut Scope,
        input: u32,
        pixel: SignalPixel<Node>,
    ) -> Result<Node, TooManyLoops> {
        Ok(target.add(Op::Read {
            input: self.0[input as usize],
            pixel,
        }))
    }
}

/// Fixed values decide control flow; context values known to the instance
/// become their slots; automated parameters become their bindings' values.
struct Bind<'a> {
    uses: &'a mut Vec<usize>,
    values: Vec<Option<Value>>,
    layout: &'a Layout,
    controls: Vec<(Node, Option<Literal>)>,
}

#[derive(PartialEq)]
struct Layout {
    duration: Option<u32>,
    pixel_count: Option<u32>,
    driven: Vec<Driven>,
    shapes: Shapes,
}

/// One normal form can serve distinct calls in a batch. Recheck exactly
/// the observations made during substitution, including missing results.
/// A form never captures another invocation's operands.
struct Form {
    layout: Layout,
    projections: Projections,
    controls: Vec<(Node, Option<Literal>)>,
    graph: Shared<Graph>,
    root: Node,
}

impl Form {
    /// Matching observations imply identical substitutions up to the next
    /// query. Evaluate that query once for the whole remaining prefix.
    fn find(
        forms: &[Self],
        slots: &[Param],
        layout: &Layout,
        values: &[Option<Value>],
    ) -> Option<usize> {
        let mut possible = forms
            .iter()
            .enumerate()
            .filter(|(_, form)| form.graph.params() == slots && form.layout == *layout)
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        let mut step = 0;
        while let Some(&first) = possible.first() {
            let form = &forms[first];
            let Some(&(n, _)) = form.controls.get(step) else {
                return Some(first);
            };
            let result = crate::semantics::evaluate(&form.graph, n, values).map(Literal);
            possible.retain(|&i| {
                let (node, expected) = &forms[i].controls[step];
                assert_eq!(*node, n);
                &result == expected
            });
            step += 1;
        }
        None
    }
}

#[derive(Default)]
struct Bindings {
    forms: Vec<Form>,
    uses: Vec<usize>,
}

#[derive(Default)]
pub(crate) struct Applications(std::collections::HashMap<CheckedDefinition, Bindings>);
impl Applications {
    pub(crate) fn bind(
        &mut self,
        call: &Call,
        row: usize,
    ) -> Result<(Projection, Vec<Value>), TargetError> {
        let (instance, projections) =
            call.reduce_with(&[], self.0.entry(call.definition.clone()).or_default())?;
        projections
            .project(&instance, row)
            .map_err(|e| TargetError::limit(&call.definition, e.into()))
    }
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

impl Driven {
    fn range(&self, target: &mut Scope) -> (Node, Node) {
        (
            target.add(Op::Param(self.min)),
            target.add(Op::Param(self.max)),
        )
    }

    /// The slot a query of the curve parameter reads: an automation's curve,
    /// or for a live value the parameter itself.
    fn curve_slot(&self) -> u32 {
        match self.source {
            Source::Curve { curve, .. } => curve,
            Source::Live { .. } => self.param,
        }
    }

    fn positions(target: &mut Scope, span: Span) -> (Node, Node) {
        let fact = Fact::Position {
            own: matches!(span, Span::Own),
        };
        let plan = fact.plan();
        let Plan::Positions(offset, now, start) = plan else {
            unreachable!("automation time")
        };
        match span {
            Span::Own => {
                let time = offset.build(target, &[]);
                (now.build(target, &[time]), start.build(target, &[time]))
            }
            Span::Show {
                start: slot,
                inverse,
                ..
            } => {
                let origin = target.add(Op::Context(Context::Origin));
                let slot = target.add(Op::Param(slot));
                let inverse = target.add(Op::Param(inverse));
                let delta = offset.build(target, &[origin, slot]);
                let args = [origin, slot, inverse, delta];
                (now.build(target, &args), start.build(target, &args))
            }
        }
    }

    fn amount(&self, target: &mut Scope) -> Node {
        let plan = Fact::Amount {
            live: matches!(self.source, Source::Live { .. }),
        }
        .plan();
        match self.source {
            Source::Curve { span, curve } => {
                let (at, _) = Self::positions(target, span);
                plan.apply(target, &[Arg::Slot(curve), at.into()])
            }
            Source::Live { value, .. } => plan.apply(target, &[Arg::Slot(value)]),
        }
    }

    fn value(&self, target: &mut Scope, ty: &Type) -> Node {
        let amount = self.amount(target);
        let (min, max) = self.range(target);
        let mapping = match self.mapping {
            AutomationMapping::Int { .. } => Kind::Int,
            AutomationMapping::Bool => Kind::Bool,
            AutomationMapping::Enum { .. } => Kind::Enum,
            _ => Kind::Float,
        };
        let plan = Fact::Mapping { ty: mapping }.plan();
        match plan {
            Plan::Enumerate(expr) => {
                let AutomationMapping::Enum { values } = &self.mapping else {
                    unreachable!("enumeration binding")
                };
                let index = expr.apply(
                    target,
                    &[
                        amount.into(),
                        Arg::Float(values.len() as f32),
                        Arg::Int(values.len() as i32 - 1),
                    ],
                );
                let items = values
                    .iter()
                    .map(|v| target.typed_constant(Value::Enum(v.clone()), ty.clone()))
                    .collect();
                target.add(Op::Pick { index, items })
            }
            expr => expr.build(target, &[amount, min, max]),
        }
    }

    fn integral(&self, target: &mut Scope) -> Node {
        let plan = Fact::Integral {
            driven: true,
            live: matches!(self.source, Source::Live { .. }),
            snapshot: matches!(
                self.source,
                Source::Live {
                    snapshot: Some(_),
                    ..
                }
            ),
        }
        .plan();
        let Plan::Area(expr, result) = plan else {
            unreachable!("driven integral")
        };
        let time = target.add(Op::Context(Context::Time));
        let area = match self.source {
            Source::Curve { span, curve } => {
                let (at, origin) = Self::positions(target, span);
                let duration = match span {
                    Span::Show { duration, .. } => Arg::Slot(duration),
                    Span::Own => Arg::Context(Context::Duration),
                };
                expr.apply(
                    target,
                    &[Arg::Slot(curve), at.into(), origin.into(), duration],
                )
            }
            Source::Live {
                value,
                base,
                since,
                snapshot,
            } => expr.apply(
                target,
                &[
                    Arg::Slot(value),
                    Arg::Slot(base),
                    Arg::Slot(since),
                    snapshot.map_or(Arg::Node(time), Arg::Slot),
                    time.into(),
                ],
            ),
        };
        let (min, max) = self.range(target);
        result.build(target, &[min, max, time, area])
    }

    fn query(&self, target: &mut Scope, query: CurveQuery, shapes: &Shapes) -> Node {
        let plan = Fact::WindowQuery {
            live: matches!(self.source, Source::Live { .. }),
            query: query.kind(),
        }
        .plan();
        match self.source {
            Source::Live { .. } => {
                let value = self.value(target, &Type::Float);
                let (zero, missing) = (target.float(0.0), target.float(f32::NAN));
                let x = match query {
                    CurveQuery::FirstCrossing(v, _) | CurveQuery::LastCrossing(v, _) => v,
                    _ => query.position(),
                };
                plan.build(target, &[value, x, query.position(), zero, missing])
            }
            Source::Curve { span, curve } => {
                let (position, _) = Self::positions(target, span);
                let curve = target.add(Op::Param(curve));
                let args = [curve, position, query.position()];
                match plan {
                    Plan::Window(shift, result) => {
                        let shifted = shift.build(target, &args);
                        let answer = shapes.curve_query(target, curve, query.at(shifted));
                        result.build(target, &[curve, position, query.position(), answer])
                    }
                    expr => expr.build(target, &args),
                }
            }
        }
    }
}

impl Layout {
    /// What drives parameter `param`; the last binding of a parameter wins.
    fn driven(&self, param: u32) -> Option<&Driven> {
        self.driven
            .iter()
            .rev()
            .find(|driven| driven.param == param)
    }

    /// The automated curve parameter a query of slot `slot` reads.
    fn curve(&self, slot: u32) -> Option<&Driven> {
        self.driven.iter().find(|driven| {
            driven.curve_slot() == slot && matches!(driven.mapping, AutomationMapping::Curve { .. })
        })
    }

    /// Whether `curve` is an automated curve, or a choice of curves that may
    /// be one.
    fn reaches_curve(&self, target: &Graph, curve: Node) -> bool {
        match target.op(curve) {
            Op::Param(slot) => self.curve(*slot).is_some() || self.shapes.has_curve(target, curve),
            Op::Select(_, yes, no) => {
                self.reaches_curve(target, *yes) || self.reaches_curve(target, *no)
            }
            Op::Pick { items, .. } | Op::Switch { arms: items, .. } => {
                items.iter().any(|&item| self.reaches_curve(target, item))
            }
            _ => false,
        }
    }

    /// `query` of `curve`, pushed through choices into each automated curve.
    fn query(&self, target: &mut Scope, curve: Node, query: CurveQuery) -> Node {
        let driver = match *target.op(curve) {
            Op::Param(slot) => self.curve(slot),
            _ => None,
        };
        let fact = Fact::CurveRoute {
            op: Kind::of(target, curve),
            driven: driver.is_some(),
        };
        match (fact.plan(), driver, target.op(curve).clone()) {
            (Plan::Keep, _, _) => query.of(target, curve),
            (Plan::Drive, Some(driver), _) => driver.query(target, query, &self.shapes),
            (Plan::Shape, _, _) => self.shapes.curve_query(target, curve, query),
            (Plan::Distribute, _, Op::Select(condition, yes, no)) => {
                let yes = self.query(target, yes, query);
                let no = self.query(target, no, query);
                target.select(condition, yes, no)
            }
            (Plan::Distribute, _, Op::Pick { index, items }) => {
                let items = items
                    .iter()
                    .map(|&item| self.query(target, item, query))
                    .collect();
                target.add(Op::Pick { index, items })
            }
            (Plan::Distribute, _, Op::Switch { index, arms }) => {
                let arms = arms
                    .iter()
                    .map(|&arm| self.query(target, arm, query))
                    .collect();
                target.switch(index, arms)
            }
            _ => unreachable!("curve traversal"),
        }
    }
}

pub(crate) fn constant_integral(target: &mut Scope, index: u32) -> Node {
    Fact::Integral {
        driven: false,
        live: false,
        snapshot: false,
    }
    .plan()
    .apply(target, &[Arg::Slot(index)])
}

impl Substitute for Bind<'_> {
    fn shared(&mut self, source: &Graph, node: Node) -> bool {
        if self.uses.is_empty() {
            self.uses.resize(source.nodes().len(), 0);
            for n in source.nodes() {
                for child in source.op(n).children(source) {
                    self.uses[child.index()] += 1;
                }
            }
        }
        self.uses[node.index()] > 1
    }

    fn param(&mut self, target: &mut Scope, index: u32) -> Node {
        let driver = self.layout.driven(index);
        let fact = Fact::Parameter {
            automated: driver.is_some(),
            curve: driver.is_some_and(|d| matches!(d.mapping, AutomationMapping::Curve { .. })),
        };
        match (fact.plan(), driver) {
            (Plan::CurveSlot, Some(d)) => target.add(Op::Param(d.curve_slot())),
            (Plan::Drive, Some(d)) => {
                let ty = target.params()[index as usize].ty.clone();
                d.value(target, &ty)
            }
            (Plan::Keep, None) => target.add(Op::Param(index)),
            _ => unreachable!("application parameter"),
        }
    }

    /// A parameter without automation integrates to `parameter * time`.
    fn param_integral(&mut self, target: &mut Scope, index: u32) -> Node {
        if let Some(driven) = self.layout.driven(index) {
            return driven.integral(target);
        }
        constant_integral(target, index)
    }

    fn curve_query(&mut self, target: &mut Scope, curve: Node, query: CurveQuery) -> Option<Node> {
        Fact::CurveTraversal {
            reaches: self.layout.reaches_curve(target, curve),
        }
        .admitted()
        .then(|| self.layout.query(target, curve, query))
    }

    fn gradient_sample(&mut self, target: &mut Scope, gradient: Node, at: Node) -> Option<Node> {
        self.layout.shapes.gradient_sample(target, gradient, at)
    }

    fn context(&mut self, target: &mut Scope, context: Context) -> Node {
        let fact = Fact::ContextSlot {
            context: context.into(),
            duration: self.layout.duration.is_some(),
            count: self.layout.pixel_count.is_some(),
        };
        match (fact.plan(), self.layout.duration, self.layout.pixel_count) {
            (Plan::DurationSlot, Some(slot), _) | (Plan::CountSlot, _, Some(slot)) => {
                target.add(Op::Param(slot))
            }
            (Plan::Keep, _, _) => target.add(Op::Context(context)),
            _ => unreachable!("context parameter"),
        }
    }

    fn decide(&mut self, target: &Graph, node: Node) -> Option<Value> {
        let result = crate::semantics::evaluate(target, node, &self.values);
        self.controls.push((node, result.clone().map(Literal)));
        result
    }
}

struct BlackInput {
    input: u32,
}

impl Substitute for BlackInput {
    fn read(
        &mut self,
        target: &mut Scope,
        input: u32,
        pixel: SignalPixel<Node>,
    ) -> Result<Node, TooManyLoops> {
        match (Fact::Connect {
            same: input == self.input,
            black: true,
        })
        .plan()
        {
            Plan::Black => Ok(target.color(Color::BLACK)),
            Plan::Keep => Ok(remaining_port(target, input, self.input, pixel)),
            _ => unreachable!("black input"),
        }
    }
}

fn remaining_port(target: &mut Scope, input: u32, removed: u32, pixel: SignalPixel<Node>) -> Node {
    target.add(Op::Read {
        input: input - u32::from(input > removed),
        pixel,
    })
}

struct Fuse<'a> {
    input: u32,
    /// The consumer's inputs other than the fused one.
    remaining: u32,
    offset: u32,
    upstream: &'a Residual,
}

impl Substitute for Fuse<'_> {
    fn read(
        &mut self,
        target: &mut Scope,
        input: u32,
        pixel: SignalPixel<Node>,
    ) -> Result<Node, TooManyLoops> {
        match (Fact::Connect {
            same: input == self.input,
            black: false,
        })
        .plan()
        {
            Plan::Keep => return Ok(remaining_port(target, input, self.input, pixel)),
            Plan::Inline => {}
            _ => unreachable!("upstream input"),
        }
        let mut leaves = Leaves {
            offset: self.offset,
            first_input: self.remaining,
        };
        Rebuild::new(&self.upstream.graph).node(target, self.upstream.root, &mut leaves)
    }
}

/// A fused upstream instance's leaves: its parameters after the consumer's, and its
/// inputs after the consumer's remaining inputs.
struct Leaves {
    offset: u32,
    first_input: u32,
}

impl Substitute for Leaves {
    fn param(&mut self, target: &mut Scope, index: u32) -> Node {
        target.add(Op::Param(index + self.offset))
    }

    fn read(
        &mut self,
        target: &mut Scope,
        input: u32,
        pixel: SignalPixel<Node>,
    ) -> Result<Node, TooManyLoops> {
        Ok(target.add(Op::Read {
            input: input + self.first_input,
            pixel,
        }))
    }
}
