//! The global signal graph of one sequence: layers, operator instances and the
//! output. Several sources into one port, the output's included, combine by
//! their native channel-wise maximum. Before lowering, black signals are
//! folded into their consumers and an operator consumed once is fused into its
//! consumer, so the boundary between them disappears from the prepared
//! programs.
use crate::Instantiate;
use crate::{Instance, LiveWords};
use donder_model::CompositionGraphNodeId;
use donder_model::{CompositionGraphNodeKind, LayerId};
use donder_runtime::{ShowBuilder, SignalHandle};
use donder_runtime_types::Color;
use indexmap::IndexMap;
use std::collections::HashSet;

enum Signal<'a> {
    /// Black at every time and pixel.
    Black,
    Layer(&'a LayerId),
    Operator {
        instance: Box<Instance>,
        inputs: Vec<usize>,
    },
    /// Several signals into one port.
    Mix(Vec<usize>),
}

/// The optimized show graph. Layer references remain symbolic until clip
/// programs and playback handles have been emitted.
pub(crate) struct SignalPlan<'a> {
    nodes: Vec<Option<Signal<'a>>>,
    order: Vec<usize>,
    output: usize,
}

impl<'a> SignalPlan<'a> {
    pub(crate) fn build(
        show: donder_model::AcceptedShow<'a>,
        dependencies: &HashSet<CompositionGraphNodeId>,
        active: &HashSet<&LayerId>,
        live_words: &dyn Fn(&CompositionGraphNodeId) -> Vec<LiveWords>,
    ) -> Option<Self> {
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
        let mut canonical: Vec<_> = (0..graph.nodes.len()).collect();
        for edge in &graph.edges {
            let from = indexes[&edge.from];
            let to = indexes[&edge.to];
            incoming[to].push((edge.input.as_ref(), from));
            outgoing[from].push(to);
            indegree[to] += 1;
        }
        let mut output = None;
        let mut ready = indegree
            .iter()
            .enumerate()
            .filter_map(|(index, &count)| (count == 0).then_some(index))
            .collect::<Vec<_>>();
        let mut pending: Vec<Option<Signal<'a>>> = (0..graph.nodes.len()).map(|_| None).collect();
        let mut order = Vec::new();
        let duration = donder_runtime_types::sample_duration_seconds_f32(show.timing().duration());
        // Admission guarantees one output and an acyclic graph; an input with no
        // edge is black.
        // Mixes follow the graph's nodes in `pending`.
        while let Some(index) = ready.pop() {
            let node = &graph.nodes[index];
            if dependencies.contains(&node.id) {
                pending[index] = match &node.kind {
                    CompositionGraphNodeKind::Layer { layer_id } if !active.contains(layer_id) => {
                        Some(Signal::Black)
                    }
                    CompositionGraphNodeKind::Layer { layer_id } => Some(Signal::Layer(layer_id)),
                    CompositionGraphNodeKind::Operator(_) => {
                        let operator = operators[&node.id];
                        let mut instance = operator.invocation().instance(
                            crate::ProgramConstants {
                                duration_seconds: Some(duration),
                                ..Default::default()
                            },
                            &live_words(&node.id),
                        );
                        let mut inputs = operator
                            .definition()
                            .inputs()
                            .map(|input| {
                                let sources = incoming[index]
                                    .iter()
                                    .filter(|(port, _)| *port == Some(input))
                                    .map(|(_, source)| canonical[*source])
                                    .collect();
                                fan_in(sources, &mut pending, &mut order)
                            })
                            .collect::<Vec<_>>();
                        for port in (0..inputs.len()).rev() {
                            if matches!(pending[inputs[port]], Some(Signal::Black)) {
                                inputs.remove(port);
                                instance = instance.with_black_input(port);
                            }
                        }
                        let instance = instance.canonicalize_inputs(&mut inputs);
                        if let Some(port) = instance.direct_input() {
                            canonical[index] = inputs[port];
                            None
                        } else if instance.fixed_color() == Some(Color::BLACK) {
                            Some(Signal::Black)
                        } else {
                            Some(Signal::Operator {
                                instance: Box::new(instance),
                                inputs,
                            })
                        }
                    }
                    CompositionGraphNodeKind::Root => {
                        let sources = incoming[index]
                            .iter()
                            .map(|(_, source)| canonical[*source])
                            .collect();
                        output = Some(fan_in(sources, &mut pending, &mut order));
                        None
                    }
                };
                order.push(index);
            }
            for &next in &outgoing[index] {
                indegree[next] -= 1;
                if indegree[next] == 0 {
                    ready.push(next);
                }
            }
        }
        // Count uses after specialization. A disconnected consumer must
        // neither keep its ancestors alive nor prevent single-use fusion.
        let mut consumers = vec![0usize; pending.len()];
        let output = output?;
        consumers[output] = 1;
        for &index in order.iter().rev() {
            if consumers[index] == 0 {
                continue;
            }
            if let Some(Signal::Mix(inputs) | Signal::Operator { inputs, .. }) = &pending[index] {
                for &source in inputs {
                    consumers[source] += 1;
                }
            }
        }
        for &index in &order {
            if consumers[index] == 0 {
                pending[index] = None;
                continue;
            }
            if matches!(pending[index], Some(Signal::Operator { .. }))
                && let Some(Signal::Operator { instance, inputs }) = pending[index].take()
            {
                pending[index] = Some(fuse(*instance, inputs, &mut pending, &consumers));
            }
        }
        Some(Self {
            nodes: pending,
            order,
            output,
        })
    }

    pub(crate) fn emit<'id>(
        self,
        builder: &mut ShowBuilder<'id>,
        layers: &IndexMap<&LayerId, SignalHandle<'id>>,
    ) -> Option<SignalHandle<'id>> {
        let Self {
            nodes: mut pending,
            order,
            output,
        } = self;
        // Assemble only retained nodes/programs. Building an upstream node and then
        // bypassing it would leave its bindings and workspace requirements resident.
        let mut signals = IndexMap::new();
        for index in order {
            match pending[index].take() {
                Some(Signal::Layer(layer)) => {
                    signals.insert(index, layers[layer]);
                }
                Some(Signal::Operator { instance, inputs }) => {
                    let program = instance.bind();
                    let signal =
                        builder.operator(&program, instance.black_input_color(), |input| {
                            signals[&inputs[input]]
                        });
                    signals.insert(index, signal);
                }
                Some(Signal::Mix(inputs)) => {
                    let signal = builder.mix(inputs.iter().map(|input| signals[input]));
                    signals.insert(index, signal);
                }
                Some(Signal::Black) | None => {}
            }
        }
        signals.get(&output).copied()
    }
}

/// The one signal the `sources` into a port make: their maximum, without
/// the black ones.
fn fan_in(
    sources: Vec<usize>,
    pending: &mut Vec<Option<Signal<'_>>>,
    order: &mut Vec<usize>,
) -> usize {
    let mixing = sources.len() > 1;
    let mut lit = sources
        .into_iter()
        .filter(|&source| !matches!(pending[source], Some(Signal::Black)))
        .collect::<Vec<_>>();
    // Keep the black seed of a mix even when one live input remains.
    if !mixing && lit.len() == 1 {
        return lit.remove(0);
    }
    pending.push(Some(if lit.is_empty() {
        Signal::Black
    } else {
        Signal::Mix(lit)
    }));
    order.push(pending.len() - 1);
    pending.len() - 1
}

/// Fuse sources consumed only by this operator.
fn fuse<'a>(
    mut instance: Instance,
    mut inputs: Vec<usize>,
    pending: &mut [Option<Signal<'a>>],
    consumers: &[usize],
) -> Signal<'a> {
    let mut fused_any = false;
    let mut input = 0;
    while input < inputs.len() {
        let source = inputs[input];
        match &pending[source] {
            Some(Signal::Operator {
                instance: upstream,
                inputs: upstream_inputs,
            }) if consumers[source] == 1 => {
                if let Some(fused) = instance.fuse_input(input, upstream) {
                    let upstream_inputs = upstream_inputs.clone();
                    instance = fused;
                    fused_any = true;
                    inputs.remove(input);
                    inputs.extend(upstream_inputs);
                    pending[source] = None;
                    continue;
                }
            }
            _ => {}
        }
        input += 1;
    }
    if fused_any {
        instance = instance.canonicalize_inputs(&mut inputs);
    }
    Signal::Operator {
        instance: Box::new(instance),
        inputs,
    }
}
