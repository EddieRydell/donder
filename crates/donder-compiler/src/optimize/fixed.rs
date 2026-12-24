//! Partial evaluation and residual parameters.
use super::directed::{Fact, Kind, Plan};
use crate::Residual;
use crate::optimize::Scope;
use crate::optimize::rebuild::{Rebuild, Span, Substitute};
use crate::semantics::{Evaluator, Graph, interval::index_span};
use donder_language::ir::{Domain, Node, Op, Param, TooManyLoops, reachable, structural_operands};
use donder_language::{values::Type, values::Value};

/// The fixed part of a binding and its potential uses by playback. Derive
/// this once per normal form. Each invocation still supplies its own
/// arguments and decides which evaluations and reciprocals succeed.
struct Inputs {
    automated: Vec<usize>,
    evaluate: Vec<Node>,
    uses: Vec<(Node, Node, Kind, bool)>,
}

impl Inputs {
    fn new(instance: &Residual) -> Self {
        let graph = &instance.graph;
        let automated = graph
            .params()
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                Fact::Automated {
                    time: p.domain == Domain::TIME,
                    input: p.domain == Domain::INPUT,
                }
                .admitted()
                .then_some(i)
            })
            .collect();
        let mut evaluate = Vec::new();
        let mut can_evaluate = vec![false; graph.nodes().len()];
        let mut uses = Vec::new();
        for node in reachable(graph, instance.root) {
            let op = graph.op(node);
            let fact = Fact::Partial {
                fixed: graph.domain(node).is_instance_fixed(),
                closed: graph.loops_of(node).is_empty(),
                constant: matches!(op, Op::Constant(_)),
                table: matches!(op, Op::Reduce(id) if graph.loop_(*id).reducer.tabulates()),
            };
            if matches!(*fact.plan(), Plan::Evaluate) {
                can_evaluate[node.index()] = true;
                evaluate.push(node);
            }
            for operand in structural_operands(graph, node) {
                if can_evaluate[operand.index()] {
                    let rhs = matches!(*op, Op::Binary(_,_,b) if b == operand);
                    uses.push((node, operand, Kind::of(graph, node), rhs));
                }
            }
        }
        Self {
            automated,
            evaluate,
            uses,
        }
    }

    fn evaluate(&self, instance: &Residual) -> (Arguments, Vec<Value>) {
        let graph = &instance.graph;
        let known = instance.known_values();
        let mut evaluator = Evaluator::new(graph, &known);
        let mut fixed = vec![None; graph.nodes().len()];
        for &node in &self.evaluate {
            fixed[node.index()] = evaluator.value(node);
        }
        let mut frontier = Vec::new();
        let mut reciprocals = Vec::new();
        let mut observe = |node: Node, op: Kind, rhs: bool| {
            let fact = Fact::Frontier {
                op,
                rhs,
                fixed: fixed[node.index()].is_some(),
                reciprocal: super::normalize::reciprocal(fixed[node.index()].as_ref()).is_some(),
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
        for &(parent, operand, op, rhs) in &self.uses {
            if fixed[parent.index()].is_none() {
                observe(operand, op, rhs);
            }
        }
        frontier.sort_unstable();
        frontier.dedup();
        reciprocals.sort_unstable();
        reciprocals.dedup();
        // Bind each value at its first projection. Reused calls already
        // have the declared type, even for arrays of float parameters.
        let count = self.automated.len() + frontier.len() + reciprocals.len();
        let mut slots = Vec::with_capacity(count);
        let mut values = Vec::with_capacity(count);
        let mut bind = |slot: Param, value| {
            values.push(
                slot.ty
                    .bind_value(value)
                    .unwrap_or_else(|| unreachable!("invalid residual parameter")),
            );
            slots.push(slot);
        };
        for &index in &self.automated {
            bind(
                graph.params()[index].clone(),
                instance.values[index].clone(),
            );
        }
        for &node in &frontier {
            let value = fixed[node.index()]
                .as_ref()
                .unwrap_or_else(|| unreachable!("frontier value"));
            let slot = Param {
                ty: graph.ty(node).clone(),
                domain: Domain::PARAM,
                range: shape(value, graph.annotation(node)),
            };
            bind(slot, value.clone());
        }
        for &node in &reciprocals {
            let slot = Param {
                ty: Type::Float,
                domain: Domain::PARAM,
                range: Some(FINITE),
            };
            let inverse = super::normalize::reciprocal(fixed[node.index()].as_ref())
                .unwrap_or_else(|| unreachable!("checked reciprocal"));
            bind(slot, Value::Float(inverse));
        }
        (
            Arguments {
                layout: Layout {
                    slots,
                    frontier,
                    reciprocals,
                },
                fixed,
            },
            values,
        )
    }
}

#[derive(PartialEq)]
struct Layout {
    slots: Vec<Param>,
    frontier: Vec<Node>,
    reciprocals: Vec<Node>,
}

struct Arguments {
    layout: Layout,
    fixed: Vec<Option<Value>>,
}

impl Arguments {
    fn apply(
        &self,
        instance: &Residual,
        values: &[Value],
        inputs: &Inputs,
    ) -> Result<(Scope, Node, Vec<LoopFact>), TooManyLoops> {
        let graph = &instance.graph;
        let mut target =
            crate::optimize::normalize::graph(self.layout.slots.clone(), graph.inputs());
        let mut substitute = Frontier {
            automated: &inputs.automated,
            slots: &self.layout.frontier,
            reciprocals: &self.layout.reciprocals,
            values,
            fixed: &self.fixed,
            facts: Vec::new(),
        };
        let root = Rebuild::new(graph).node(&mut target, instance.root, &mut substitute)?;
        Ok((target, root, substitute.facts))
    }
}

pub(crate) fn frontier(instance: &Residual) -> Result<(Scope, Node, Vec<Value>), TooManyLoops> {
    let inputs = Inputs::new(instance);
    let (args, values) = inputs.evaluate(instance);
    let (graph, root, _) = args.apply(instance, &values, &inputs)?;
    Ok((graph, root, values))
}

pub(crate) enum Projection {
    New(Box<(Scope, Node)>),
    Earlier(usize),
}

/// A worker sees a batch in source order. Identical projections have the
/// same parameter types, ranges, slots and reciprocal decisions. A loop
/// can also observe the actual values to tighten its iteration domain.
#[derive(Default)]
pub(crate) struct Projections {
    inputs: Option<Inputs>,
    seen: Vec<Seen>,
}

struct Seen {
    row: usize,
    layout: Layout,
    loops: Option<(Graph, Vec<LoopFact>)>,
}

impl Projections {
    pub(crate) fn project(
        &mut self,
        instance: &Residual,
        row: usize,
    ) -> Result<(Projection, Vec<Value>), TooManyLoops> {
        let inputs = self.inputs.get_or_insert_with(|| Inputs::new(instance));
        let (args, values) = inputs.evaluate(instance);
        for seen in &self.seen {
            if seen.layout != args.layout {
                continue;
            }
            if let Some((body, facts)) = &seen.loops
                && !facts.iter().all(|fact| match *fact {
                    LoopFact::Limit(node, limit) => {
                        upper(&instance.graph, node, &args.fixed) == limit
                    }
                    LoopFact::Span(start, end, result) => {
                        span(body, start, end, &values, inputs.automated.len()) == result
                    }
                })
            {
                continue;
            }
            return Ok((Projection::Earlier(seen.row), values));
        }
        let (graph, root, facts) = args.apply(instance, &values, inputs)?;
        // Only a loop proof needs to retain a view of the bound terms
        // for the rest of this batch. The argument values stay with the call.
        let loops = (!facts.is_empty()).then(|| ((*graph).clone(), facts));
        self.seen.push(Seen {
            row,
            layout: args.layout,
            loops,
        });
        Ok((Projection::New(Box::new((graph, root))), values))
    }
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

// Compare the proofs used by the loop rules. Different bounds can
// support the same decisions about sharing or binding the index.
enum LoopFact {
    Limit(Node, Option<i32>),
    Span(Node, Node, Span),
}

fn upper(graph: &Graph, bound: Node, fixed: &[Option<Value>]) -> Option<i32> {
    match graph
        .constant_value(bound)
        .or_else(|| fixed[bound.index()].as_ref())?
    {
        Value::Int(i) => Some(*i),
        Value::Float(f) if f.is_finite() => Some(f.ceil() as i32),
        _ => None,
    }
}

fn span(graph: &Graph, start: Node, end: Node, values: &[Value], automated: usize) -> Span {
    let width = index_span(graph, start, end, values, automated);
    Span {
        singleton: width <= 1.0,
        small: width <= donder_language::vm::STRIP as f64,
    }
}

/// Slots are ordered by source index within each section. A lookup
/// needs only the section offset and the position in that sorted slice.
struct Frontier<'a> {
    automated: &'a [usize],
    slots: &'a [Node],
    reciprocals: &'a [Node],
    fixed: &'a [Option<Value>],
    facts: Vec<LoopFact>,
    values: &'a [Value],
}

impl Substitute for Frontier<'_> {
    fn contribution(
        &mut self,
        target: &mut Scope,
        id: donder_language::ir::LoopId,
        reducer: donder_language::ir::Reducer,
        body: Node,
        filter: Option<Node>,
    ) -> Option<Node> {
        super::stencil::tap(target, id, reducer, body, filter)
    }

    fn replace(&mut self, target: &mut Scope, node: Node) -> Option<Node> {
        let slot = (self.automated.len() + self.slots.binary_search(&node).ok()?) as u32;
        Some(target.add(Op::Param(slot)))
    }

    fn param(&mut self, target: &mut Scope, index: u32) -> Node {
        let slot = self
            .automated
            .binary_search(&(index as usize))
            .unwrap_or_else(|_| unreachable!("unbound parameter")) as u32;
        target.add(Op::Param(slot))
    }

    fn reciprocal(&self, divisor: Node) -> Option<u32> {
        let index = self.reciprocals.binary_search(&divisor).ok()?;
        Some((self.automated.len() + self.slots.len() + index) as u32)
    }

    fn upper_limit(&mut self, graph: &Graph, bound: Node) -> Option<i32> {
        let limit = upper(graph, bound, self.fixed);
        self.facts.push(LoopFact::Limit(bound, limit));
        limit
    }

    fn index_span(&mut self, target: &Graph, start: Node, end: Node) -> Span {
        let result = span(target, start, end, self.values, self.automated.len());
        self.facts.push(LoopFact::Span(start, end, result));
        result
    }
}
