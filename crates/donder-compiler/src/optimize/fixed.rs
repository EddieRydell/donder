//! Partial evaluation and residual parameters.

use super::directed::{Fact, Kind, Plan};
use crate::Residual;
use crate::optimize::rebuild::{Rebuild, Substitute};
use crate::semantics::interval::{Bounds, interval};
use donder_language::ir::{Domain, Node, Op, Param, TooManyLoops, reachable, structural_operands};
use donder_language::{values::Type, values::Value};
use std::collections::HashMap;

use crate::semantics::{Evaluator, Graph};
/// Evaluate every value fixed for the instance. Those that a playback-time
/// value reads (the frontier) become parameter slots, after the automated
/// parameters; nothing else fixed survives.
pub(crate) fn frontier(instance: &Residual) -> Result<Residual, TooManyLoops> {
    let graph = &instance.graph;
    // Parameters left to playback keep their slots, first.
    let automated = graph
        .params()
        .iter()
        .enumerate()
        .filter(|(_, param)| {
            Fact::Automated {
                time: param.domain == Domain::TIME,
                input: param.domain == Domain::INPUT,
            }
            .admitted()
        })
        .map(|(index, _)| index as u32);
    let known = instance.known_values();
    let reachable = reachable(graph, instance.root);
    let mut evaluator = Evaluator::new(graph, &known);
    let mut fixed: HashMap<Node, Value> = HashMap::new();
    for &node in &reachable {
        let fact = Fact::Partial {
            fixed: graph.domain(node).is_instance_fixed(),
            closed: graph.loops_of(node).is_empty(),
            constant: matches!(graph.op(node), Op::Constant(_)),
            table: matches!(graph.op(node), Op::Reduce(id) if graph.loop_(*id).reducer.tabulates()),
        };
        if matches!(*fact.plan(), Plan::Evaluate)
            && let Some(value) = evaluator.value(node)
        {
            fixed.insert(node, value);
        }
    }
    let mut frontier = Vec::new();
    let mut reciprocals = Vec::new();
    let mut observe = |node: Node, op: Kind, rhs: bool| {
        let fact = Fact::Frontier {
            op,
            rhs,
            fixed: fixed.contains_key(&node),
            reciprocal: super::normalize::reciprocal(fixed.get(&node)).is_some(),
        };
        let slots = match fact.plan() {
            Plan::Slot => &mut frontier,
            Plan::Reciprocal => &mut reciprocals,
            Plan::Keep => return,
            _ => unreachable!("fixed frontier"),
        };
        slots.push(node);
    };
    observe(instance.root, Kind::Other, false);
    for &node in &reachable {
        if fixed.contains_key(&node) {
            continue;
        }
        for operand in structural_operands(graph, node) {
            let rhs = matches!(*graph.op(node),Op::Binary(_,_,b) if b==operand);
            observe(operand, Kind::of(graph, node), rhs);
        }
    }
    frontier.sort_unstable();
    frontier.dedup();
    reciprocals.sort_unstable();
    reciprocals.dedup();
    let mut slots = Vec::new();
    let mut values = Vec::new();
    let mut remap = HashMap::new();
    for index in automated {
        remap.insert(index, slots.len() as u32);
        slots.push(graph.params()[index as usize].clone());
        values.push(instance.values[index as usize].clone());
    }
    let mut frontier_slots = HashMap::new();
    for &node in &frontier {
        frontier_slots.insert(node, slots.len() as u32);
        slots.push(Param {
            ty: graph.ty(node).clone(),
            domain: Domain::PARAM,
            range: shape(&fixed[&node], graph.annotation(node)),
        });
        values.push(fixed[&node].clone());
    }
    let mut reciprocal_slots = HashMap::new();
    for &node in &reciprocals {
        reciprocal_slots.insert(node, slots.len() as u32);
        slots.push(Param {
            ty: Type::Float,
            domain: Domain::PARAM,
            range: Some(FINITE),
        });
        values.push(Value::Float(
            crate::optimize::normalize::reciprocal(fixed.get(&node))
                .unwrap_or_else(|| unreachable!("checked reciprocal")),
        ));
    }
    // Fixed slots hold known values; automated ones change during playback.
    let ranges: Vec<Option<(f64, f64)>> = values
        .iter()
        .enumerate()
        .map(|(slot, value)| match value {
            _ if slot < remap.len() => None,
            Value::Int(value) => Some((f64::from(*value), f64::from(*value))),
            Value::Float(value) if value.is_finite() => {
                Some((f64::from(*value), f64::from(*value)))
            }
            _ => None,
        })
        .collect();
    // Automated slots change during playback, and so may their lengths.
    let lengths: Vec<Option<usize>> = values
        .iter()
        .enumerate()
        .map(|(slot, value)| match value {
            _ if slot < remap.len() => None,
            Value::Array(items) => Some(items.len()),
            Value::Marks(marks) => Some(marks.len()),
            _ => None,
        })
        .collect();
    let mut target = crate::optimize::normalize::graph(slots, graph.inputs());
    let mut substitute = Frontier {
        slots: frontier_slots,
        reciprocals: reciprocal_slots,
        remap,
        ranges,
        lengths,
        fixed,
    };
    let root = Rebuild::new(graph).node(&mut target, instance.root, &mut substitute)?;
    Ok(Residual {
        graph: target,
        root,
        values,
    })
}

const FINITE: (f64, f64) = (-(f32::MAX as f64), f32::MAX as f64);

/// Retain coarse facts across the fixed frontier. Two templates of the
/// same shape share code regardless of the particular coefficients.
fn shape(v: &Value, bounds: crate::semantics::interval::Interval) -> Option<(f64, f64)> {
    match v {
        Value::Color(c)
            if [c.red, c.green, c.blue]
                .iter()
                .all(|x| (0.0..=1.0).contains(x)) =>
        {
            Some((0.0, 1.0))
        }
        Value::Float(x) if (0.0..=1.0).contains(x) => Some((0.0, 1.0)),
        // A bounded coefficient remains bounded when prepared. Retain the
        // proof supplied by its expression, without specializing to x.
        Value::Float(x)
            if x.is_finite()
                && bounds.min < bounds.max
                && (bounds.min..=bounds.max).contains(&f64::from(*x)) =>
        {
            Some((bounds.min, bounds.max))
        }
        Value::Float(x) if x.is_finite() => Some(FINITE),
        Value::Gradient(g)
            if g.stops.iter().all(|s| (0.0..=1.0).contains(&s.position))
                && g.stops.windows(2).all(|p| p[0].position < p[1].position) =>
        {
            Some((0.0, 1.0))
        }
        Value::Curve(c)
            if c.points.iter().all(|p| (0.0..=1.0).contains(&p.value))
                && c.points.windows(2).all(|p| p[0].position < p[1].position) =>
        {
            Some((0.0, 1.0))
        }
        _ => None,
    }
}

struct Frontier {
    fixed: HashMap<Node, Value>,
    slots: HashMap<Node, u32>,
    reciprocals: HashMap<Node, u32>,
    remap: HashMap<u32, u32>,
    /// What the instance knows about each slot, for reduction bounds.
    ranges: Vec<Option<(f64, f64)>>,
    lengths: Vec<Option<usize>>,
}

impl Substitute for Frontier {
    fn contribution(
        &mut self,
        target: &mut Graph,
        id: donder_language::ir::LoopId,
        reducer: donder_language::ir::Reducer,
        body: Node,
        filter: Option<Node>,
    ) -> Option<Node> {
        super::stencil::tap(target, id, reducer, body, filter)
    }

    fn replace(&mut self, target: &mut Graph, node: Node) -> Option<Node> {
        let slot = *self.slots.get(&node)?;
        Some(target.add(Op::Param(slot)))
    }

    fn param(&mut self, target: &mut Graph, index: u32) -> Node {
        let slot = self.remap[&index];
        target.add(Op::Param(slot))
    }

    fn reciprocal(&self, divisor: Node) -> Option<u32> {
        self.reciprocals.get(&divisor).copied()
    }

    fn upper_limit(&self, graph: &Graph, bound: Node) -> Option<i32> {
        match graph
            .constant_value(bound)
            .or_else(|| self.fixed.get(&bound))?
        {
            Value::Int(i) => Some(*i),
            Value::Float(f) if f.is_finite() => Some(f.ceil() as i32),
            _ => None,
        }
    }

    fn index_span(&self, target: &Graph, start: Node, end: Node) -> Option<f64> {
        let bounds = Bounds {
            ranges: &self.ranges,
            lengths: &self.lengths,
        };
        let (first, last) = (
            interval(target, start, &bounds).min,
            interval(target, end, &bounds).max,
        );
        Some(last - first)
    }
}
