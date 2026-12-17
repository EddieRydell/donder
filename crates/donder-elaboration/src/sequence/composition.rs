//! The global signal graph of one sequence: layers, operator instances and the
//! output. Several sources into one port, the output's included, combine by
//! their native channel-wise maximum. Before lowering, black signals are
//! folded into their consumers and an operator consumed once is fused into its
//! consumer, so the boundary between them disappears from the prepared
//! programs.
use donder_language::compiler::{Instance, LiveWords};
use donder_model::CompositionGraphNodeId;
use donder_model::{CompositionGraphNodeKind, LayerId};
use donder_runtime::{ShowBuilder, SignalHandle};
use donder_runtime_types::Color;
use indexmap::IndexMap;
use std::collections::HashSet;

enum Pending<'id> {
    /// Black at every time and pixel.
    Black,
    Layer(SignalHandle<'id>),
    Operator {
        instance: Box<Instance>,
        inputs: Vec<usize>,
    },
    /// Several signals into one port.
    Mix(Vec<usize>),
}

/// The signal the show displays; none is black. An operator's live
/// bindings read the words `live_words` gives for its node.
pub(crate) fn prepare<'id>(
    builder: &mut ShowBuilder<'id>,
    show: donder_model::AcceptedShow<'_>,
    dependencies: &HashSet<CompositionGraphNodeId>,
    layers: &IndexMap<&LayerId, SignalHandle<'id>>,
    black: &HashSet<&LayerId>,
    programs: &mut super::programs::Programs,
    live_words: &dyn Fn(&CompositionGraphNodeId) -> Vec<LiveWords>,
) -> Option<SignalHandle<'id>> {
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
    let mut pending: Vec<Option<Pending<'id>>> = (0..graph.nodes.len()).map(|_| None).collect();
    let mut order = Vec::new();
    let duration = donder_runtime_types::sample_duration_seconds_f32(show.timing().duration());
    // Admission guarantees one output and an acyclic graph; an input with no
    // edge is black.
    // Mixes follow the graph's nodes in `pending`.
    while let Some(index) = ready.pop() {
        let node = &graph.nodes[index];
        if dependencies.contains(&node.id) {
            pending[index] = match &node.kind {
                CompositionGraphNodeKind::Layer { layer_id } if black.contains(layer_id) => {
                    Some(Pending::Black)
                }
                CompositionGraphNodeKind::Layer { layer_id } => {
                    Some(Pending::Layer(layers[layer_id]))
                }
                CompositionGraphNodeKind::Operator(_) => {
                    let operator = operators[&node.id];
                    let mut instance = operator.invocation().instance(
                        donder_language::compiler::ProgramConstants {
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
                        if matches!(pending[inputs[port]], Some(Pending::Black)) {
                            inputs.remove(port);
                            instance = instance.with_black_input(port);
                        }
                    }
                    let instance = instance.canonicalize_inputs(&mut inputs);
                    if let Some(port) = instance.direct_input() {
                        canonical[index] = inputs[port];
                        None
                    } else if instance.constant_color() == Some(Color::BLACK) {
                        Some(Pending::Black)
                    } else {
                        Some(Pending::Operator {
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
    consumers[output?] = 1;
    for &index in order.iter().rev() {
        if consumers[index] == 0 {
            continue;
        }
        if let Some(Pending::Mix(inputs) | Pending::Operator { inputs, .. }) = &pending[index] {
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
        if matches!(pending[index], Some(Pending::Operator { .. }))
            && let Some(Pending::Operator { instance, inputs }) = pending[index].take()
        {
            pending[index] = Some(fuse(*instance, inputs, &mut pending, &consumers));
        }
    }
    // Assemble only retained nodes/programs. Building an upstream node and then
    // bypassing it would leave its bindings and workspace requirements resident.
    let mut signals = IndexMap::new();
    for index in order {
        match pending[index].take() {
            Some(Pending::Layer(signal)) => {
                signals.insert(index, signal);
            }
            Some(Pending::Operator { instance, inputs }) => {
                let program = programs.lower(&instance);
                let signal = builder.operator(&program, instance.black_input_color(), |input| {
                    signals[&inputs[input]]
                });
                signals.insert(index, signal);
            }
            Some(Pending::Mix(inputs)) => {
                let signal = builder.mix(inputs.iter().map(|input| signals[input]));
                signals.insert(index, signal);
            }
            Some(Pending::Black) | None => {}
        }
    }
    output.and_then(|output| signals.get(&output).copied())
}

/// The one signal the `sources` into a port make: their maximum, without
/// the black ones.
fn fan_in(
    sources: Vec<usize>,
    pending: &mut Vec<Option<Pending<'_>>>,
    order: &mut Vec<usize>,
) -> usize {
    let mut lit = sources
        .into_iter()
        .filter(|&source| !matches!(pending[source], Some(Pending::Black)))
        .collect::<Vec<_>>();
    if lit.len() == 1 {
        return lit.remove(0);
    }
    pending.push(Some(if lit.is_empty() {
        Pending::Black
    } else {
        Pending::Mix(lit)
    }));
    order.push(pending.len() - 1);
    pending.len() - 1
}

/// Fuse sources consumed only by this operator.
fn fuse<'id>(
    mut instance: Instance,
    mut inputs: Vec<usize>,
    pending: &mut [Option<Pending<'id>>],
    consumers: &[usize],
) -> Pending<'id> {
    let mut fused_any = false;
    let mut input = 0;
    while input < inputs.len() {
        let source = inputs[input];
        match &pending[source] {
            Some(Pending::Operator {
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
    Pending::Operator {
        instance: Box::new(instance),
        inputs,
    }
}
