//! Surface composition -> expressions. Preserve port order and mix arity.
//! A unary port is a wire. Multi-source maximum has an implicit black seed.
use crate::{AcceptedShow, CompositionGraphNodeId, CompositionGraphNodeKind, LayerId};
use donder_language::surface::show::{Driver, ShowBuilder, Signal};

use indexmap::IndexMap;
use std::collections::HashSet;

pub(super) fn output<'a>(
    builder: &mut ShowBuilder<'a>,
    show: AcceptedShow<'a>,
    dependencies: &HashSet<CompositionGraphNodeId>,
    layers: &IndexMap<LayerId, usize>,
    mut live_inputs: impl FnMut(&CompositionGraphNodeId) -> Vec<Driver>,
) -> usize {
    let graph = &show.composition().graph;
    let indexes = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (&node.id, index))
        .collect::<IndexMap<_, _>>();
    let operators = show
        .operators()
        .map(|operator| (&operator.node().id, operator))
        .collect::<IndexMap<_, _>>();
    let mut incoming = vec![Vec::new(); graph.nodes.len()];
    let mut outgoing = vec![Vec::new(); graph.nodes.len()];
    let mut indegree = vec![0usize; graph.nodes.len()];
    let black = builder.signals.len();
    builder.signals.push(Signal::Black);
    let mut sources = vec![black; graph.nodes.len()];
    for edge in &graph.edges {
        let from = indexes[&edge.from];
        let to = indexes[&edge.to];
        incoming[to].push((edge.input.as_ref(), from));
        outgoing[from].push(to);
        indegree[to] += 1;
    }

    let mut ready = indegree
        .iter()
        .enumerate()
        .filter_map(|(index, &count)| (count == 0).then_some(index))
        .collect::<Vec<_>>();

    // Admission guarantees one output and an acyclic graph; an input with no
    // edge is black.

    while let Some(index) = ready.pop() {
        let node = &graph.nodes[index];
        if dependencies.contains(&node.id) {
            let mut port = |input| {
                let mut values = incoming[index]
                    .iter()
                    .filter(|(name, _)| *name == input)
                    .map(|(_, source)| sources[*source])
                    .collect::<Vec<_>>();
                match values.len() {
                    0 => black,
                    1 => values.remove(0),
                    _ => {
                        builder.signals.push(Signal::Mix(values));
                        builder.signals.len() - 1
                    }
                }
            };
            sources[index] = match &node.kind {
                CompositionGraphNodeKind::Layer { layer_id } => layers[layer_id],
                CompositionGraphNodeKind::Operator(_) => match operators.get(&node.id) {
                    Some(operator) => {
                        let inputs = operator
                            .definition()
                            .inputs()
                            .map(|name| port(Some(name)))
                            .collect();
                        builder.signals.push(Signal::Operator(
                            operator.invocation(),
                            live_inputs(&node.id),
                            inputs,
                        ));
                        builder.signals.len() - 1
                    }
                    // A broken operator script in editor mode outputs black.
                    None => black,
                },
                CompositionGraphNodeKind::Root => return port(None),
            };
        }
        for &next in &outgoing[index] {
            indegree[next] -= 1;
            if indegree[next] == 0 {
                ready.push(next);
            }
        }
    }
    unreachable!("checked composition has a root")
}
