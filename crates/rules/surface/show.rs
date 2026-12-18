//! Surface composition -> expressions. Preserve port order and mix arity.
//! A unary port is a wire. Multi-source maximum has an implicit black seed.
use crate::ir::{Binding, Module};
use crate::{LiveWords, ProgramConstants};
use donder_language::ir::Head;
use donder_model::{AcceptedShow, CompositionGraphNodeId, CompositionGraphNodeKind, LayerId};
use egg::Id;
use indexmap::IndexMap;
use std::collections::HashSet;

impl<'p> Module<'p, '_> {
    pub(crate) fn output(
        &mut self,
        show: AcceptedShow<'p>,
        dependencies: &HashSet<CompositionGraphNodeId>,
        layers: &IndexMap<LayerId, Id>,
        live_words: impl Fn(&CompositionGraphNodeId) -> Vec<LiveWords>,
    ) -> Id {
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
        let black = self.add(Head::Black, []);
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
        let duration = donder_runtime_types::sample_duration_seconds_f32(show.timing().duration());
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
                        _ => self.add(Head::Mix, values),
                    }
                };
                sources[index] = match &node.kind {
                    CompositionGraphNodeKind::Layer { layer_id } => layers[layer_id],
                    CompositionGraphNodeKind::Operator(_) => {
                        let operator = operators[&node.id];
                        let inputs = operator
                            .definition()
                            .inputs()
                            .map(|name| port(Some(name)))
                            .collect();
                        self.apply(
                            Binding {
                                invocation: operator.invocation(),
                                constants: ProgramConstants {
                                    duration_seconds: Some(duration),
                                    ..Default::default()
                                },
                                live: live_words(&node.id),
                            },
                            None,
                            inputs,
                        )
                    }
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
}
