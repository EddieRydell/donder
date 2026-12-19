//! Application and observation rules. Each substitution rewrites the same
//! scoped IR, preserving the order of the remaining free variables.
use super::shape::{Shapes, coefficient_type};
use crate::CompileError;
use crate::optimize::rebuild::{CurveQuery, Rebuild, Substitute};
use crate::show::Head;
use crate::show::{Binding, Module};
use donder_language::checked::CheckedDefinition;
use donder_language::checked::{Body, Invocation};
use donder_language::ir::{
    Binary, Context, Domain, Graph, Node, Op, Param, Ternary, TooManyLoops, Unary,
};
use egg::Id;
use std::hash::{Hash, Hasher};

use donder_language::Color;
use donder_language::SignalPixel;
use donder_language::{
    AutomationMapping, AutomationSource, Curve, CurvePoint, PreparedAutomation, Shared,
};
use donder_language::{Type, Value};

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

use crate::LiveWords;
use crate::show::LiveInput;

/// A scoped IR expression with residual parameters and ordered signal ports.
#[derive(Clone, Debug)]
pub struct Residual {
    pub(crate) graph: Graph,
    pub(crate) root: Node,
    /// The value of every parameter slot. A slot left to playback holds its
    /// bound value, which playback reads in place.
    pub(crate) values: Vec<Value>,
}

/// Projection of an Apply node for memoization across module lifetimes.
/// Only stable typed values, never e-class IDs or target addresses.
pub(crate) struct Call {
    pub(crate) definition: CheckedDefinition,
    pub(crate) values: Vec<Value>,
    pub(crate) automation: Vec<PreparedAutomation>,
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
    pub(super) fn residual_term(&mut self, r: &Residual, domain: Id, inputs: Vec<Id>) -> Id {
        let f = self.function(&r.graph, r.root);
        let mut arguments = vec![domain];
        arguments.extend(r.values.iter().cloned().map(|v| self.literal(v)));
        let pack = self.add(Head::Arguments, arguments);
        self.add(
            Head::Apply,
            [f, pack].into_iter().chain(inputs).collect::<Vec<_>>(),
        )
    }

    pub(super) fn ports(&mut self, n: u32) -> Vec<Id> {
        (0..n).map(|i| self.add(Head::Port(i), [])).collect()
    }

    pub(crate) fn application(&self, id: Id) -> Shared<Call> {
        let Head::BoundArguments(index, _) = self.node(self.node(id).children[1]).head else {
            unreachable!("expected checked arguments")
        };
        self.calls[index].clone()
    }
}

impl Residual {
    /// Reduce a standalone application. Signal ports remain open.
    pub fn apply(
        invocation: &Invocation,
        constants: ProgramConstants,
        live: &[LiveWords],
    ) -> Result<Self, CompileError> {
        Self::partial(invocation, constants, live, &[])
    }

    /// Leave the listed argument positions dynamic, in declaration order.
    pub fn partial(
        invocation: &Invocation,
        constants: ProgramConstants,
        live: &[LiveWords],
        dynamic: &[usize],
    ) -> Result<Self, CompileError> {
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
            return Err(CompileError::Arguments);
        }
        Call::from(Binding {
            invocation,
            constants,
            live: live.iter().map(|w| w.fields(|id| id)).collect(),
        })
        .reduce_with(dynamic)
    }
}

impl From<Binding<'_>> for Call {
    fn from(b: Binding<'_>) -> Self {
        Self {
            definition: b.invocation.definition(),
            values: b.invocation.params().values().to_vec(),
            automation: b.invocation.automation().to_vec(),
            constants: b.constants,
            live: b.live,
        }
    }
}
impl Call {
    pub(crate) fn reduce(&self) -> Result<Residual, CompileError> {
        self.reduce_with(&[])
    }
    fn reduce_with(&self, dynamic: &[usize]) -> Result<Residual, CompileError> {
        let playback = |i: usize| {
            dynamic.contains(&i)
                || self.automation.iter().any(|a| {
                    usize::from(a.param_index) == i && a.mapping == AutomationMapping::LiveMarks
                })
        };
        Residual::substitute(
            self.definition.body(),
            self.values.clone(),
            &self.automation,
            self.constants,
            &self.live,
            playback,
        )
        .map_err(|_| CompileError::limit(&self.definition, crate::LowerError::Loops))
    }
}

impl Residual {
    fn substitute(
        definition: Body<'_>,
        mut values: Vec<Value>,
        automation: &[PreparedAutomation],
        constants: ProgramConstants,
        live: &[LiveInput],
        playback: impl Fn(usize) -> bool,
    ) -> Result<Self, TooManyLoops> {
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
                matches!(value, Value::Curve(_) | Value::Gradient(_))
                    && !playback(index)
                    && !automation
                        .iter()
                        .any(|binding| usize::from(binding.param_index) == index)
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
        let mut graph = crate::optimize::normalize::graph(slots, definition.graph.inputs());
        let driven_param =
            |index: usize| driven.iter().any(|driven| driven.param as usize == index);
        let mut substitute = Bind {
            values: values
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    (!(playback(index) || driven_param(index))).then(|| value.clone())
                })
                .collect(),
            duration,
            pixel_count,
            driven,
            shapes,
        };
        let root =
            Rebuild::new(definition.graph).node(&mut graph, definition.root, &mut substitute)?;
        Ok(Self {
            graph,
            root,
            values,
        })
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
    pub fn constant_color(&self) -> Option<Color> {
        use donder_language::ir::interval::{Interval, assuming};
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
        match donder_language::ir::evaluate(&self.graph, self.root, &self.known_values())? {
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
        let mut m = Module::default();
        let domain = m.add(Head::Domain(None, None, None), []);
        let ports = m.ports(self.graph.inputs() - 1);
        let mut before = ports.clone();
        before.insert(input, m.add(Head::Black, []));
        let call = m.residual_term(self, domain, before);
        m.rewrite(call, "black-input", |m, id| {
            let result = self.black_input(input);
            let other = m.residual_term(&result, domain, ports);
            m.equate(id, other);
            result
        })
    }

    pub(super) fn black_input(&self, input: usize) -> Self {
        // Tighten the bounds of fixed integers before refolding. This can
        // prove a normalizing sum positive even at a fixture boundary.
        let mut params = self.graph.params().to_vec();
        for (param, value) in params.iter_mut().zip(&self.values) {
            if param.domain.is_instance_fixed()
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
            graph,
            root,
            values: self.values.clone(),
        }
    }

    /// Substitute `upstream` into this instance's only read of `input`, on
    /// the current pixel; the upstream instance runs at the consumer's query
    /// and its inputs follow the consumer's remaining inputs. `None` keeps the
    /// boundary for multiple read sites and addressed pixels. Target limits
    /// are a property of the resulting term at extraction.
    pub fn fuse_input(&self, input: usize, upstream: &Self) -> Option<Self> {
        let mut m = Module::default();
        let domain = m.add(Head::Domain(None, None, None), []);
        let remaining = self.graph.inputs().checked_sub(1)?;
        if input > remaining as usize {
            return None;
        }
        let ports = m.ports(remaining + upstream.graph.inputs());
        let mut before = ports[..remaining as usize].to_vec();
        let producer = m.residual_term(upstream, domain, ports[remaining as usize..].to_vec());
        before.insert(input, producer);
        let call = m.residual_term(self, domain, before);
        m.rewrite(call, "fuse-input", |m, id| {
            let result = self.fuse(input as u32, upstream)?;
            let other = m.residual_term(&result, domain, ports);
            m.equate(id, other);
            Some(result)
        })
    }

    pub(super) fn fuse(&self, input: u32, upstream: &Self) -> Option<Self> {
        let sites: Vec<Node> = donder_language::ir::reachable(&self.graph, self.root)
            .into_iter()
            .filter(|&node| self.graph.op(node).input() == Some(input))
            .collect();
        // One sample at the current pixel; a scan or a stencil reads its input
        // at other pixels of the fixture too.
        let [site] = sites.as_slice() else {
            return None;
        };
        let Op::Read {
            pixel: SignalPixel::Current,
            ..
        } = *self.graph.op(*site)
        else {
            return None;
        };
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
            graph,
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
            if live && index == sources.len() {
                sources.push(value);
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
            graph,
            root,
            values: self.values,
        }
    }
}

struct Ports(Vec<u32>);
impl Substitute for Ports {
    fn read(
        &mut self,
        target: &mut Graph,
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
struct Bind {
    values: Vec<Option<Value>>,
    duration: Option<u32>,
    pixel_count: Option<u32>,
    driven: Vec<Driven>,
    shapes: Shapes,
}

/// An automated parameter, the slots of its range and what drives it.
struct Driven {
    param: u32,
    mapping: AutomationMapping,
    min: u32,
    max: u32,
    source: Source,
}

/// The time a curve runs over.
#[derive(Clone, Copy)]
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
    fn range(&self, target: &mut Graph) -> (Node, Node) {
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

    /// Observe the live input named by this parameter.
    fn live(target: &mut Graph, slot: u32) -> Node {
        let word = target.add(Op::Param(slot));
        target.unary(Unary::Live, word)
    }

    /// Where an automation is at `time` after the invocation's origin, and
    /// where it was at the origin.
    fn positions(target: &mut Graph, span: Span) -> (Node, Node) {
        let Span::Show { start, inverse, .. } = span else {
            let time = target.add(Op::Context(Context::Time));
            let duration = target.add(Op::Context(Context::Duration));
            let position = target.binary(Binary::Divide, time, duration);
            return (position, target.float(0.0));
        };
        let origin = target.add(Op::Context(Context::Origin));
        let start = target.add(Op::Param(start));
        let inverse = target.add(Op::Param(inverse));
        let offset = target.binary(Binary::Subtract, origin, start);
        let time = target.add(Op::Context(Context::Time));
        let elapsed = target.binary(Binary::Add, time, offset);
        (
            target.binary(Binary::Multiply, elapsed, inverse),
            target.binary(Binary::Multiply, offset, inverse),
        )
    }

    /// The binding's amount now, in 0..1.
    fn amount(&self, target: &mut Graph) -> Node {
        match self.source {
            Source::Curve { span, curve } => {
                let (position, _) = Self::positions(target, span);
                let curve = target.add(Op::Param(curve));
                target.binary(Binary::CurveSample, curve, position)
            }
            Source::Live { value, .. } => Self::live(target, value),
        }
    }

    /// The parameter's value now.
    fn value(&self, target: &mut Graph, ty: &Type) -> Node {
        let amount = self.amount(target);
        let (min, max) = self.range(target);
        match &self.mapping {
            AutomationMapping::Int { .. } => {
                let value = target.ternary(Ternary::Mix, min, max, amount);
                let rounded = target.unary(Unary::Round, value);
                target.unary(Unary::FloatToInt, rounded)
            }
            AutomationMapping::Bool => {
                let half = target.float(0.5);
                target.binary(Binary::GreaterEqual, amount, half)
            }
            AutomationMapping::Enum { values } => {
                let count = target.float(values.len() as f32);
                let scaled = target.binary(Binary::Multiply, amount, count);
                let floor = target.unary(Unary::Floor, scaled);
                let index = target.unary(Unary::FloatToInt, floor);
                let last = target.int(values.len() as i32 - 1);
                let index = target.binary(Binary::Min, index, last);
                let items = values
                    .iter()
                    .map(|value| target.typed_constant(Value::Enum(value.clone()), ty.clone()))
                    .collect();
                target.add(Op::Pick { index, items })
            }
            _ => target.ternary(Ternary::Mix, min, max, amount),
        }
    }

    /// The parameter's integral from the origin to now: its least value
    /// for the time since, plus its range times the amount's integral.
    fn integral(&self, target: &mut Graph) -> Node {
        let time = target.add(Op::Context(Context::Time));
        let area = match self.source {
            Source::Curve { span, curve } => {
                let (position, origin) = Self::positions(target, span);
                let curve = target.add(Op::Param(curve));
                let now = target.binary(Binary::CurveIntegral, curve, position);
                let before = target.binary(Binary::CurveIntegral, curve, origin);
                let area = target.binary(Binary::Subtract, now, before);
                let duration = match span {
                    Span::Show { duration, .. } => target.add(Op::Param(duration)),
                    Span::Own => target.add(Op::Context(Context::Duration)),
                };
                target.binary(Binary::Multiply, duration, area)
            }
            // The amount's integral over the session is its base plus the
            // amount times the time since that base.
            Source::Live {
                value,
                base,
                since,
                snapshot,
            } => {
                let (value, base, since) = (
                    Self::live(target, value),
                    Self::live(target, base),
                    Self::live(target, since),
                );
                let origin = target.add(Op::Context(Context::Origin));
                let offset = target.binary(Binary::Subtract, origin, since);
                let held = target.binary(Binary::Add, offset, time);
                let rest = target.binary(Binary::Multiply, value, held);
                let now = target.binary(Binary::Add, base, rest);
                match snapshot {
                    Some(snapshot) => {
                        let start = Self::live(target, snapshot);
                        target.binary(Binary::Subtract, now, start)
                    }
                    None => now,
                }
            }
        };
        let (min, max) = self.range(target);
        let span = target.binary(Binary::Subtract, max, min);
        let varying = target.binary(Binary::Multiply, span, area);
        let least = target.binary(Binary::Multiply, min, time);
        target.binary(Binary::Add, least, varying)
    }

    /// `query` of its curve parameter: an automation's window, its curve from
    /// where it is now on, or a live value's constant.
    fn query(&self, target: &mut Graph, query: CurveQuery, shapes: &Shapes) -> Node {
        let Source::Curve { span, curve } = self.source else {
            let value = self.value(target, &Type::Float);
            let (zero, missing) = (target.float(0.0), target.float(f32::NAN));
            return match query {
                CurveQuery::Sample(_) => value,
                CurveQuery::Integral(at) => target.binary(Binary::Multiply, value, at),
                CurveQuery::FirstCrossing(reached, after) => {
                    let after = target.binary(Binary::Max, after, zero);
                    let equal = target.binary(Binary::Equal, reached, value);
                    target.select(equal, after, missing)
                }
                CurveQuery::LastCrossing(reached, before) => {
                    let equal = target.binary(Binary::Equal, reached, value);
                    let started = target.binary(Binary::GreaterEqual, before, zero);
                    let at = target.select(started, zero, missing);
                    target.select(equal, at, missing)
                }
            };
        };
        let (position, _) = Self::positions(target, span);
        let curve = target.add(Op::Param(curve));
        let shift = |target: &mut Graph, at| target.binary(Binary::Add, at, position);
        match query {
            CurveQuery::Sample(at) => {
                let at = shift(target, at);
                shapes.curve_query(target, curve, CurveQuery::Sample(at))
            }
            CurveQuery::Integral(at) => {
                let at = shift(target, at);
                let now = target.binary(Binary::CurveIntegral, curve, at);
                let start = target.binary(Binary::CurveIntegral, curve, position);
                target.binary(Binary::Subtract, now, start)
            }
            CurveQuery::FirstCrossing(value, after) => {
                // The window starts at its position.
                let zero = target.float(0.0);
                let after = target.binary(Binary::Max, after, zero);
                let after = shift(target, after);
                let at = shapes.curve_query(target, curve, CurveQuery::FirstCrossing(value, after));
                target.binary(Binary::Subtract, at, position)
            }
            CurveQuery::LastCrossing(value, before) => {
                let before = shift(target, before);
                let at = shapes.curve_query(target, curve, CurveQuery::LastCrossing(value, before));
                target.binary(Binary::Subtract, at, position)
            }
        }
    }
}

impl Bind {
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
    fn query(&self, target: &mut Graph, curve: Node, query: CurveQuery) -> Node {
        match target.op(curve).clone() {
            Op::Param(slot) => match self.curve(slot) {
                Some(driven) => driven.query(target, query, &self.shapes),
                None => self.shapes.curve_query(target, curve, query),
            },
            Op::Select(condition, yes, no) => {
                let yes = self.query(target, yes, query);
                let no = self.query(target, no, query);
                target.select(condition, yes, no)
            }
            Op::Pick { index, items } => {
                let items = items
                    .iter()
                    .map(|&item| self.query(target, item, query))
                    .collect();
                target.add(Op::Pick { index, items })
            }
            Op::Switch { index, arms } => {
                let arms = arms
                    .iter()
                    .map(|&arm| self.query(target, arm, query))
                    .collect();
                target.switch(index, arms)
            }
            _ => query.of(target, curve),
        }
    }
}

pub(crate) fn constant_integral(target: &mut Graph, index: u32) -> Node {
    let value = target.add(Op::Param(index));
    let time = target.add(Op::Context(Context::Time));
    target.binary(Binary::Multiply, value, time)
}

impl Substitute for Bind {
    fn contribution(
        &mut self,
        target: &mut Graph,
        id: donder_language::ir::LoopId,
        reducer: donder_language::ir::Reducer,
        body: Node,
        filter: Option<Node>,
    ) -> Option<Node> {
        crate::backend::tap(target, id, reducer, body, filter)
    }
    fn param(&mut self, target: &mut Graph, index: u32) -> Node {
        match self.driven(index) {
            Some(driven) if matches!(driven.mapping, AutomationMapping::Curve { .. }) => {
                target.add(Op::Param(driven.curve_slot()))
            }
            Some(driven) => {
                let ty = target.params()[index as usize].ty.clone();
                driven.value(target, &ty)
            }
            None => target.add(Op::Param(index)),
        }
    }

    /// A parameter without automation integrates to `parameter * time`.
    fn param_integral(&mut self, target: &mut Graph, index: u32) -> Node {
        if let Some(driven) = self.driven(index) {
            return driven.integral(target);
        }
        constant_integral(target, index)
    }

    fn curve_query(&mut self, target: &mut Graph, curve: Node, query: CurveQuery) -> Option<Node> {
        self.reaches_curve(target, curve)
            .then(|| self.query(target, curve, query))
    }

    fn gradient_sample(&mut self, target: &mut Graph, gradient: Node, at: Node) -> Option<Node> {
        self.shapes.gradient_sample(target, gradient, at)
    }

    fn context(&mut self, target: &mut Graph, context: Context) -> Node {
        match (context, self.duration, self.pixel_count) {
            (Context::Duration, Some(slot), _) | (Context::TargetCount, _, Some(slot)) => {
                target.add(Op::Param(slot))
            }
            _ => target.add(Op::Context(context)),
        }
    }

    fn decide(&mut self, target: &Graph, node: Node) -> Option<Value> {
        if !target.domain(node).is_instance_fixed() || !target.loops_of(node).is_empty() {
            return None;
        }
        donder_language::ir::evaluate(target, node, &self.values)
    }
}

struct BlackInput {
    input: u32,
}

impl Substitute for BlackInput {
    fn read(
        &mut self,
        target: &mut Graph,
        input: u32,
        pixel: SignalPixel<Node>,
    ) -> Result<Node, TooManyLoops> {
        Ok(match input.cmp(&self.input) {
            core::cmp::Ordering::Equal => target.color(Color::BLACK),
            core::cmp::Ordering::Less => target.add(Op::Read { input, pixel }),
            core::cmp::Ordering::Greater => target.add(Op::Read {
                input: input - 1,
                pixel,
            }),
        })
    }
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
        target: &mut Graph,
        input: u32,
        pixel: SignalPixel<Node>,
    ) -> Result<Node, TooManyLoops> {
        if input != self.input {
            let input = if input > self.input { input - 1 } else { input };
            return Ok(target.add(Op::Read { input, pixel }));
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
    fn param(&mut self, target: &mut Graph, index: u32) -> Node {
        target.add(Op::Param(index + self.offset))
    }

    fn read(
        &mut self,
        target: &mut Graph,
        input: u32,
        pixel: SignalPixel<Node>,
    ) -> Result<Node, TooManyLoops> {
        Ok(target.add(Op::Read {
            input: input + self.first_input,
            pixel,
        }))
    }
}
