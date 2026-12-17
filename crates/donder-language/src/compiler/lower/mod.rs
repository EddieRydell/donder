//! Lowering an instance to a portable program. Values fixed for the instance
//! are computed now and become parameter slots; scheduling places every other
//! node in a stage and region; the backend emits strip bytecode.
mod affine;
mod cost;
mod cull;
mod emit;
mod fields;
mod kernel;
mod plan;
mod search;
mod slots;

use super::instance::Instance;
use super::ir::interval::{Bounds, interval};
use super::ir::{
    Binary, Domain, Evaluator, Graph, Node, Op, Param, Rebuild, Substitute, TooManyLoops,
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
    /// The program and its parameter values.
    pub fn lower(&self) -> Lowered {
        self.try_lower()
            .unwrap_or_else(|error| unreachable!("checked definitions fit their banks: {error:?}"))
    }

    pub(crate) fn try_lower(&self) -> Result<Lowered, LowerError> {
        let prepared = prepare(self)?;
        let (graph, root) = affine::normalize(prepared.graph, prepared.root)?;
        // A search uses the source predicate. The conventional loop
        // instead inserts strip bounds and can fit a smaller workspace.
        let searches: HashMap<_, _> = graph
            .nodes()
            .filter_map(|n| search::find(&graph, n).map(|s| (n, s)))
            .collect();
        let tiled = if searches.is_empty() {
            None
        } else {
            let plan = plan::Plan::derive(&graph, root, searches);
            emit::emit(&graph, root, &plan).ok()
        };
        let bytecode = if let Some(code) = tiled {
            code
        } else {
            let (graph, root) = cull::cull(graph, root)?;
            let mut plan = plan::Plan::derive(&graph, root, HashMap::new());
            match emit::emit(&graph, root, &plan) {
                Err(error) if !plan.products.is_empty() || error == LowerError::Code => {
                    // Pairing extends live ranges. Pack headers also take words.
                    plan.products.clear();
                    plan.pack = false;
                    emit::emit(&graph, root, &plan)?
                }
                result => result?,
            }
        };
        Ok(Lowered {
            program: Program {
                bytecode,
                inputs: self.inputs(),
            },
            values: prepared.values,
        })
    }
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
    let known: Vec<Option<Value>> = instance
        .values
        .iter()
        .enumerate()
        .map(|(index, value)| (!automated.contains(&(index as u32))).then(|| value.clone()))
        .collect();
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
            if Some(operand) == divisor && reciprocal(fixed.get(&operand)).is_some() {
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
            range: None,
        });
        values.push(fixed[&node].clone());
    }
    let mut reciprocal_slots = HashMap::new();
    for &node in &reciprocals {
        reciprocal_slots.insert(node, slots.len() as u32);
        slots.push(Param {
            ty: Type::Float,
            domain: Domain::PARAM,
            range: None,
        });
        values.push(Value::Float(
            reciprocal(fixed.get(&node)).unwrap_or_else(|| unreachable!("checked reciprocal")),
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

struct Frontier {
    fixed: HashMap<Node, Value>,
    slots: HashMap<Node, u32>,
    reciprocals: HashMap<Node, u32>,
    remap: HashMap<u32, u32>,
    /// What the instance knows about each slot, for reduction bounds.
    ranges: Vec<Option<(f64, f64)>>,
    lengths: Vec<Option<usize>>,
}

/// The reciprocal of a fixed float divisor, when multiplying by it is exact
/// enough: a finite nonzero divisor with a normal reciprocal.
fn reciprocal(value: Option<&Value>) -> Option<f32> {
    let Some(Value::Float(divisor)) = value else {
        return None;
    };
    let inverse = 1.0 / divisor;
    (divisor.is_finite() && *divisor != 0.0 && inverse.is_normal()).then_some(inverse)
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

    fn index_span(&self, target: &Graph, start: Node, end: Node) -> Option<usize> {
        let bounds = Bounds {
            ranges: &self.ranges,
            lengths: &self.lengths,
        };
        let (first, last) = (
            interval(target, start, &bounds).min,
            interval(target, end, &bounds).max,
        );
        (first.is_finite() && last.is_finite()).then(|| (last - first).max(0.0).ceil() as usize)
    }
}

/// Nodes reachable from `root`, through reductions, in node order.
pub(crate) fn reachable(graph: &Graph, root: Node) -> Vec<Node> {
    let mut live = vec![false; graph.nodes().len()];
    live[root.index()] = true;
    let mut nodes = Vec::new();
    for node in graph.nodes().rev() {
        if live[node.index()] {
            nodes.push(node);
            for arg in structural_operands(graph, node) {
                live[arg.index()] = true;
            }
        }
    }
    nodes.reverse();
    nodes
}

/// A node's operands, including a reduction's bounds and parts and a loop
/// index's bounds.
pub(crate) fn structural_operands(graph: &Graph, node: Node) -> Vec<Node> {
    match graph.op(node) {
        Op::Reduce(id) => {
            let data = graph.loop_(*id);
            let mut operands = vec![data.start, data.end];
            operands.extend(data.parts());
            operands
        }
        Op::LoopIndex(id) => {
            let data = graph.loop_(*id);
            vec![data.start, data.end]
        }
        op => op.operands(),
    }
}
