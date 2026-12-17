//! Lowering an instance to a portable program. Values fixed for the instance
//! are computed now and become parameter slots; scheduling places every other
//! node in a stage and region; the backend emits strip bytecode.
mod affine;
mod cull;
mod emit;
mod extract;
mod fields;
mod kernel;
mod plan;
mod pointwise;
mod rules;
mod saturate;
mod search;
mod slots;
mod templates;
pub(crate) use extract::savings;
pub(crate) use templates::{Templates, Variant};

use super::instance::Instance;
use donder_language::ir::interval::{Bounds, interval};
use donder_language::ir::{
    Binary, Domain, Evaluator, Graph, Node, Op, Param, Rebuild, Substitute, TooManyLoops,
    reachable, structural_operands,
};
use donder_runtime_types::Program;
use donder_runtime_types::{Type, Value};
use std::collections::{HashMap, HashSet};

/// A lowered program and the parameter values it reads, not yet bound: preparation shares equal programs before binding them.
#[derive(Clone, Debug)]
pub struct Lowered {
    pub program: Program,
    pub values: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LowerError {
    /// Bytes of per-pixel rows the program needs, beyond the limit.
    Rows(u32),
    /// Selections the program holds open at once, beyond the limit.
    Depth(u16),
    /// More whole-frame scans than an instruction names.
    Scans,
    /// More slots of one bank, or more code, than the format addresses.
    Slots,
    Code,
    Loops,
}

impl From<TooManyLoops> for LowerError {
    fn from(_: TooManyLoops) -> Self {
        Self::Loops
    }
}

impl Instance {
    /// The reusable program and its parameter values. Numeric identities
    /// remain ordinary slots, so callers can share the same template.
    pub fn lower(&self) -> Lowered {
        let Prepared {
            graph,
            root,
            values,
        } = self.prepared();
        Lowered {
            program: templates::generic(graph, root),
            values,
        }
    }

    fn prepared(&self) -> Prepared {
        prepare(self).unwrap_or_else(|_| unreachable!("checked loop count"))
    }

    pub(crate) fn check_limits(&self) -> Result<(), LowerError> {
        let prepared = prepare(self)?;
        allocate(prepared.graph, prepared.root).map(drop)
    }
}

/// A generic translation of the original Core with all parameters left
/// in declaration order. The same target rules and allocator serve both paths.
pub(crate) fn baseline(body: donder_language::script::Body<'_>) -> Result<Program, LowerError> {
    struct Generic;
    impl Substitute for Generic {
        fn param_integral(&mut self, target: &mut Graph, index: u32) -> Node {
            super::instance::constant_integral(target, index)
        }
    }
    let inputs = body.graph.inputs();
    let mut graph = Graph::baseline(body.graph.params().to_vec(), inputs);
    let root = Rebuild::new(body.graph).node(&mut graph, body.root, &mut Generic)?;
    let plan = plan::Plan::derive(&graph, root, HashMap::new(), plan::Policy::Baseline);
    let bytecode = emit::emit(&graph, root, &plan)?.encode();
    Ok(Program {
        inputs: inputs as usize,
        bytecode,
    })
}

/// Extraction ranks the arithmetic DAGs first. Allocation decides
/// feasibility, including choices that extend live ranges or add words.
fn allocate(mut graph: Graph, root: Node) -> Result<emit::Allocated, LowerError> {
    if let Some((candidate, result)) = saturate::optimize(&mut graph, root)?
        && let Ok(code) = schedule(&candidate, result)
    {
        return Ok(code);
    }
    schedule(&graph, root)
}

fn schedule(graph: &Graph, root: Node) -> Result<emit::Allocated, LowerError> {
    let searches: HashMap<_, _> = graph
        .nodes()
        .filter_map(|n| search::find(graph, n).map(|s| (n, s)))
        .collect();
    if !searches.is_empty() {
        let plan = plan::Plan::derive(graph, root, searches, plan::Policy::Stored);
        if let Ok(code) = emit::emit(graph, root, &plan) {
            return Ok(code);
        }
    }
    if let Some((filtered, result)) = cull::cull(graph, root)?
        && let Ok(code) = direct(&filtered, result)
    {
        return Ok(code);
    }
    direct(graph, root)
}

fn direct(graph: &Graph, root: Node) -> Result<emit::Allocated, LowerError> {
    let mut plan = plan::Plan::derive(graph, root, HashMap::new(), plan::Policy::Stored);
    let compile = |plan: &mut plan::Plan| match emit::emit(graph, root, plan) {
        Err(_) if !plan.products.is_empty() => {
            plan.products.clear();
            emit::emit(graph, root, plan)
        }
        result => result,
    };
    let stored = compile(&mut plan);
    if !plan.fields.iter().any(|field| {
        !matches!(field.binding, fields::Binding::Value)
            && !matches!(graph.op(graph.loop_(field.index).body), Op::Tap { .. })
    }) {
        return stored;
    }
    let mut inline = plan::Plan::derive(graph, root, HashMap::new(), plan::Policy::Inline);
    emit::choose(stored, compile(&mut inline))
}

/// An instance whose preparation-time values are computed.
pub(crate) struct Prepared {
    graph: Graph,
    root: Node,
    values: Vec<Value>,
}

/// Evaluate every value fixed for the instance. Those that a playback-time
/// value reads (the frontier) become parameter slots, after the automated
/// parameters; nothing else fixed survives.
fn prepare(instance: &Instance) -> Result<Prepared, TooManyLoops> {
    let graph = &instance.graph;
    // Parameters left to playback keep their slots, first.
    let automated: HashSet<u32> = graph
        .params()
        .iter()
        .enumerate()
        .filter(|(_, param)| param.domain == Domain::TIME)
        .map(|(index, _)| index as u32)
        .collect();
    let known = instance.known_values();
    let reachable = reachable(graph, instance.root);
    let mut evaluator = Evaluator::new(graph, &known);
    let mut fixed: HashMap<Node, Value> = HashMap::new();
    for &node in &reachable {
        if graph.domain(node).is_instance_fixed()
            && graph.loops_of(node).is_empty()
            && !matches!(graph.op(node), Op::Constant(_))
            // Pixels read a table by its row, so playback fills it.
            && !matches!(graph.op(node), Op::Reduce(id) if graph.loop_(*id).reducer.tabulates())
            && let Some(value) = evaluator.value(node)
        {
            fixed.insert(node, value);
        }
    }
    // Fixed values read by playback-time nodes, or produced as the result.
    let mut frontier: Vec<Node> = Vec::new();
    let add = |node: Node, frontier: &mut Vec<Node>| {
        if fixed.contains_key(&node) && !frontier.contains(&node) {
            frontier.push(node);
        }
    };
    add(instance.root, &mut frontier);
    // Division by a fixed value multiplies by its prepared reciprocal.
    let mut reciprocals: Vec<Node> = Vec::new();
    for &node in &reachable {
        if fixed.contains_key(&node) {
            continue;
        }
        let divisor = match graph.op(node) {
            Op::Binary(Binary::Divide, _, divisor) => Some(*divisor),
            _ => None,
        };
        for operand in structural_operands(graph, node) {
            if Some(operand) == divisor
                && donder_language::ir::reciprocal(fixed.get(&operand)).is_some()
            {
                if !reciprocals.contains(&operand) {
                    reciprocals.push(operand);
                }
            } else {
                add(operand, &mut frontier);
            }
        }
    }
    frontier.sort();
    reciprocals.sort();
    let mut slots = Vec::new();
    let mut values = Vec::new();
    let mut remap = HashMap::new();
    let mut ordered: Vec<u32> = automated.iter().copied().collect();
    ordered.sort();
    for index in ordered {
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
            range: shape(&fixed[&node], graph.interval(node)),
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
            donder_language::ir::reciprocal(fixed.get(&node))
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
    let mut target = Graph::new(slots, graph.inputs());
    let mut substitute = Frontier {
        slots: frontier_slots,
        reciprocals: reciprocal_slots,
        remap,
        ranges,
        lengths,
        fixed,
    };
    let root = Rebuild::new(graph).node(&mut target, instance.root, &mut substitute)?;
    Ok(Prepared {
        graph: target,
        root,
        values,
    })
}

const FINITE: (f64, f64) = (-(f32::MAX as f64), f32::MAX as f64);

/// Retain coarse facts across the fixed frontier. Two templates of the
/// same shape share code regardless of the particular coefficients.
fn shape(v: &Value, bounds: donder_language::ir::interval::Interval) -> Option<(f64, f64)> {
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
    fn replace(&mut self, target: &mut Graph, node: Node) -> Option<Node> {
        let slot = *self.slots.get(&node)?;
        Some(target.add(Op::Param(slot)))
    }

    fn param(&mut self, target: &mut Graph, index: u32) -> Node {
        let slot = self.remap[&index];
        target.add(Op::Param(slot))
    }

    fn reciprocal(&mut self, target: &mut Graph, divisor: Node) -> Option<Node> {
        let slot = *self.reciprocals.get(&divisor)?;
        Some(target.add(Op::Param(slot)))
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

    fn index_plan(&self, target: &Graph, start: Node, end: Node) -> donder_language::ir::IndexPlan {
        let bounds = Bounds {
            ranges: &self.ranges,
            lengths: &self.lengths,
        };
        let (first, last) = (
            interval(target, start, &bounds).min,
            interval(target, end, &bounds).max,
        );
        let span = last - first;
        donder_language::ir::IndexPlan {
            singleton: span <= 1.0,
            shared: span <= donder_runtime_types::bytecode::STRIP as f64
                && target
                    .domain(start)
                    .union(target.domain(end))
                    .contains(donder_language::ir::Domain::PIXEL),
        }
    }
}
