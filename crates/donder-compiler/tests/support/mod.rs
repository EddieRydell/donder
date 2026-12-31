use donder_frontend::check_script;
use donder_language::surface::CheckedDefinition;
use donder_model::{
    CompositionGraphNode, CompositionGraphNodeId, CompositionGraphNodeKind, EffectGraphEdge,
    GraphNodePosition, SequenceId,
};
use donder_model::{DonderProject, ProjectEdit};
use donder_model::{GraphOperatorNode, ScriptDefinition, ScriptId};

pub(crate) fn append_operator(
    project: &mut DonderProject,
    id: &SequenceId,
    compiled: CheckedDefinition,
) {
    let definition = ScriptId(project.new_id());
    let input = compiled.inputs()[0].name.clone();
    let mut sequence = project.get::<donder_model::Sequence>(*id).unwrap().clone();
    let graph = &mut sequence.composition.graph;
    let output = graph
        .nodes
        .iter()
        .find(|node| matches!(node.kind, CompositionGraphNodeKind::Root))
        .unwrap()
        .id
        .clone();
    let next = graph.nodes.iter().map(|node| node.id.0).max().unwrap() + 1;
    let count = graph.edges.iter().filter(|edge| edge.to == output).count();
    assert!(count > 0);
    let declarations = (0..count)
        .map(|index| format!("input s{index};"))
        .collect::<String>();
    let expression = (1..count).fold("s0".to_owned(), |value, index| {
        format!("max({value}, s{index})")
    });
    let mixer = check_script(&format!(
        "operator TestMix {{ {declarations} sample {{ {expression} }} }}"
    ))
    .unwrap()
    .script
    .into_definitions()
    .remove(0);
    let mixer_id = ScriptId(project.new_id());
    // Preserve the existing output mix as the new operator's sole input.
    let mix = CompositionGraphNodeId(next);
    let operator = CompositionGraphNodeId(next + 1);
    for node in &mut graph.nodes {
        if node.id == output {
            node.id = mix.clone();
            node.kind = CompositionGraphNodeKind::Operator(GraphOperatorNode {
                name: donder_language::object_name("mix"),
                operator: mixer_id,
                params: Default::default(),
                raw_params: Default::default(),
                param_error: None,
            });
        }
    }
    for (index, edge) in graph
        .edges
        .iter_mut()
        .filter(|edge| edge.to == output)
        .enumerate()
    {
        edge.to = mix.clone();
        edge.input = Some(donder_language::values::Identifier::new(format!("s{index}")).unwrap());
    }
    graph.nodes.extend([
        CompositionGraphNode {
            id: operator.clone(),
            position: GraphNodePosition { x: 0.0, y: 0.0 },
            kind: CompositionGraphNodeKind::Operator(GraphOperatorNode {
                name: donder_language::object_name("operator"),
                operator: definition,
                params: Default::default(),
                raw_params: Default::default(),
                param_error: None,
            }),
        },
        CompositionGraphNode {
            id: output.clone(),
            position: GraphNodePosition { x: 0.0, y: 0.0 },
            kind: CompositionGraphNodeKind::Root,
        },
    ]);
    graph.edges.extend([
        EffectGraphEdge {
            from: mix,
            to: operator.clone(),
            input: Some(input),
        },
        EffectGraphEdge {
            from: operator,
            to: output,
            input: None,
        },
    ]);
    project
        .apply_edits([
            ProjectEdit::Put(donder_model::Object::Script(
                mixer_id,
                ScriptDefinition::new(mixer),
            )),
            ProjectEdit::Put(donder_model::Object::Script(
                definition,
                ScriptDefinition::new(compiled),
            )),
            ProjectEdit::Put((*id, sequence).into()),
        ])
        .unwrap();
}
