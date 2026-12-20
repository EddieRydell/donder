//! Directed realization of a neighborhood fold. A stencil consumes its
//! own edge predicate. Any other mask stays on the ordinary ordered fold.
//! Keep the scalar operand intact: moving a multiply across a conditional
//! or regrouping factors can change which channels are missing.
use crate::semantics::Graph;
use donder_language::ir::{Binary, Domain, LoopId, Node, Op, Reducer};
use donder_language::values::Type;
use donder_language::{Edges, SignalPixel, vm::STRIP};
use std::collections::HashMap;

pub(crate) fn tap(
    graph: &mut Graph,
    id: LoopId,
    reducer: Reducer,
    body: Node,
    filter: Option<Node>,
) -> Option<Node> {
    if !matches!(reducer, Reducer::Sum | Reducer::Max) {
        return None;
    }
    let (sample, factor) = match *graph.op(body) {
        Op::Binary(Binary::Multiply, color, scale) if *graph.ty(scale) == Type::Float => {
            (color, Some(scale))
        }
        _ => (body, None),
    };
    let Op::Read {
        input,
        pixel: SignalPixel::Shifted(offset, edges),
    } = *graph.op(sample)
    else {
        return None;
    };
    let data = graph.loop_(id);
    if offset != data.index || graph.domain(offset).per_pixel() {
        return None;
    }
    let first = graph.annotation(data.start).min;
    let past = graph.annotation(data.end).max;
    let reach = (STRIP / 2) as f64;
    if past - first > STRIP as f64
        || (edges != Edges::Skip && (first < -reach || past - 1.0 > reach))
    {
        return None;
    }
    if edges == Edges::Skip {
        let present = graph.present(offset);
        if filter != Some(present)
            && !(filter.is_none()
                && graph.constant_value(present)
                    == Some(&donder_language::values::Value::Bool(true)))
        {
            return None;
        }
    } else if filter.is_some() {
        return None;
    }
    let (mut weight, mut scale, mut pixel) = (None, None, None);
    if let Some(node) = factor {
        let mut reads = Reads {
            sample,
            own: id,
            memo: HashMap::new(),
        };
        if reads.of(graph, node) {
            if !reads.source_only(graph, node) {
                return None;
            }
            weight = Some(weight_of(graph, node, &mut reads, &mut HashMap::new()));
        } else if graph.loops_of(node).contains(id) {
            if graph
                .domain(node)
                .intersects(Domain::PIXEL.union(Domain::SIGNAL))
            {
                return None;
            }
            scale = Some(node);
        } else {
            pixel = Some(node);
        }
    }
    Some(graph.add(Op::Tap {
        id,
        input,
        edges,
        weight,
        scale,
        pixel,
    }))
}

struct Reads {
    sample: Node,
    own: LoopId,
    memo: HashMap<Node, bool>,
}

impl Reads {
    fn of(&mut self, graph: &Graph, node: Node) -> bool {
        if node == self.sample {
            return true;
        }
        if let Some(&reads) = self.memo.get(&node) {
            return reads;
        }
        // Everything reading a signal sample depends on a signal.
        let reads = graph.domain(node).intersects(Domain::SIGNAL)
            && donder_language::ir::structural_operands(graph, node)
                .into_iter()
                .any(|operand| self.of(graph, operand));
        self.memo.insert(node, reads);
        reads
    }

    /// Whether `node` is arithmetic on the sample and query values.
    fn source_only(&mut self, graph: &Graph, node: Node) -> bool {
        if node == self.sample || !self.of(graph, node) {
            return node == self.sample
                || (!graph.loops_of(node).contains(self.own)
                    && !graph
                        .domain(node)
                        .intersects(Domain::PIXEL.union(Domain::SIGNAL).union(Domain::TARGET)));
        }
        matches!(
            graph.op(node),
            Op::Unary(..)
                | Op::Binary(..)
                | Op::Ternary(..)
                | Op::Quaternary(..)
                | Op::Select(..)
                | Op::Switch { .. }
        ) && graph
            .op(node)
            .operands()
            .into_iter()
            .all(|operand| self.source_only(graph, operand))
    }
}

/// `node` with the sample replaced by the stencil's or scan's neighbor.
fn weight_of(
    graph: &mut Graph,
    node: Node,
    reads: &mut Reads,
    memo: &mut HashMap<Node, Node>,
) -> Node {
    if node == reads.sample {
        return graph.add(Op::Neighbor);
    }
    if !reads.of(graph, node) {
        return node;
    }
    if let Some(&built) = memo.get(&node) {
        return built;
    }
    let built = match graph.op(node).clone() {
        Op::Unary(op, a) => {
            let a = weight_of(graph, a, reads, memo);
            graph.unary(op, a)
        }
        Op::Binary(op, a, b) => {
            let a = weight_of(graph, a, reads, memo);
            let b = weight_of(graph, b, reads, memo);
            graph.binary(op, a, b)
        }
        Op::Ternary(op, a, b, c) => {
            let a = weight_of(graph, a, reads, memo);
            let b = weight_of(graph, b, reads, memo);
            let c = weight_of(graph, c, reads, memo);
            graph.ternary(op, a, b, c)
        }
        Op::Quaternary(op, a, b, c, d) => {
            let [a, b, c, d] = [a, b, c, d].map(|v| weight_of(graph, v, reads, memo));
            graph.add(Op::Quaternary(op, a, b, c, d))
        }
        Op::Select(condition, yes, no) => {
            let condition = weight_of(graph, condition, reads, memo);
            let yes = weight_of(graph, yes, reads, memo);
            let no = weight_of(graph, no, reads, memo);
            graph.select(condition, yes, no)
        }
        Op::Switch { index, arms } => {
            let index = weight_of(graph, index, reads, memo);
            let arms = arms
                .iter()
                .map(|&arm| weight_of(graph, arm, reads, memo))
                .collect();
            graph.switch(index, arms)
        }
        _ => unreachable!("neighbor factors are arithmetic"),
    };
    memo.insert(node, built);
    built
}
