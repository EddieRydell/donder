//! Every member in one edit batch refers to the revision the caller saw.
use donder_editor::{
    Focus, Workspace,
    dto::{
        CompositionGuiEdit as GraphEdit, GraphConnection, GuiEdit, GuiField, GuiMember as M,
        GuiSite, GuiValue, GuiWindow, SequenceAutomationTarget, SequenceGuiEdit, SequenceMarkRef,
        SequenceSelection,
    },
    projection::GuiContent,
};
use donder_model::data::{Id, Target};
use donder_project_io::{ROOT, load, load_documents};
use std::{collections::BTreeMap, path::Path, sync::Arc};

const PROJECT: &str = r##"
import fx from <fx.donder>;
Project p { format:10, description:none, layout:plan, routes:[] }
Layout plan { description:none, root:[lights], items:[Group { name:lights, description:none, members:[] }] }
Sequence demo {
  description:none, duration:8s, frame_rate:100, audio:none,
  marks:[MarkCollection { name:beat,description:none,color:#ffffff,times:[(1s,0s),(2s,0s),(3s,0s)] }],
  layers:[
    Layer { name:first, description:none, color:#ff0000, enabled:true },
    Layer { name:second, description:none, color:#00ff00, enabled:true },
    Layer { name:third, description:none, color:#0000ff, enabled:true },
  ],
  clips:[
    Clip { name:lamp,description:none,target:lights,placement:Timed { start:0s,duration:8s },
      content:Effect { layer:first,scope:WholeTarget,effect:fx.Glow,params:{} } },
    Clip { name:driver,description:none,target:lights,placement:Timed { start:0s,duration:8s },
      content:Automation { curve:Curve { points:[(0,0),(1,1)] }, bindings:[
        Bound { binding:ClipParam { clip:lamp, param:red }, window:(0,1) },
        Bound { binding:ClipParam { clip:lamp, param:green }, window:(0,1) },
        Bound { binding:ClipParam { clip:lamp, param:blue }, window:(0,1) },
      ] } },
  ],
  graph:Graph {
    nodes:[
      LayerNode { layer:first,position:(0,0) },LayerNode { layer:second,position:(0,1) },
      LayerNode { layer:third,position:(0,2) }, RootNode { position:(1,1) },
    ],
    edges:[Edge { from:layers.first,to:root },Edge { from:layers.second,to:root },Edge { from:layers.third,to:root }],
  },
}
"##;
const SCRIPT: &str = "effect Glow {
  param red: float in 0.0..1.0 = 0.0;
  param green: float in 0.0..1.0 = 0.0;
  param blue: float in 0.0..1.0 = 0.0;
  sample { #ff0000 * red + #00ff00 * green + #0000ff * blue }
}";
fn demo() -> (Workspace, Id) {
    let data = load_documents(&BTreeMap::from([
        (ROOT.into(), PROJECT.into()),
        ("fx.donder".into(), SCRIPT.into()),
    ]))
    .unwrap();
    let id = data.find(Target::Sequence, "demo").unwrap();
    let mut w = Workspace::new(data);
    w.set_focus(Focus {
        object: Some(id),
        ..Default::default()
    })
    .unwrap();
    (w, id)
}
fn site(member: M) -> GuiSite {
    GuiSite {
        member: Some(member),
        field: GuiField::Whole,
        object: None,
    }
}
fn remove(members: impl IntoIterator<Item = M>) -> GuiEdit {
    GuiEdit::Remove {
        sites: members.into_iter().map(site).collect(),
    }
}
fn graph(edit: GraphEdit) -> GuiEdit {
    GuiEdit::Sequence {
        edit: SequenceGuiEdit::Composition { edit },
    }
}
fn delete_edge(connection: GraphConnection) -> GuiEdit {
    graph(GraphEdit::DeleteGraphItems {
        node_ids: vec![],
        layer_ids: vec![],
        edges: vec![connection],
        move_to_layer: None,
    })
}
fn binding(param: &str) -> GuiSite {
    GuiSite {
        field: GuiField::Binding {
            target: SequenceAutomationTarget::ClipParam {
                clip_id: 1,
                param: param.into(),
            },
        },
        ..site(M::Clip { id: 2 })
    }
}
fn commit(w: &mut Workspace, edits: &[GuiEdit]) {
    let proposal = w.gui_edits(w.revision(), edits).unwrap();
    assert!(proposal.repairs().is_empty());
    w.accept(proposal, false).unwrap();
}
#[test]
fn mixed_gestures_delete_the_original_edges_marks_and_bindings() {
    let (mut w, id) = demo();
    let before = w.sequence_view(id).unwrap();
    let original = &before.composition.composition_graph.edges;
    commit(
        &mut w,
        &[
            remove([
                M::Edge { id: 1 },
                M::Mark {
                    collection: 1,
                    index: 0,
                },
                M::Binding { clip: 2, index: 0 },
            ]),
            GuiEdit::Remove {
                sites: vec![binding("green")],
            },
            GuiEdit::Sequence {
                edit: SequenceGuiEdit::DeleteSelection {
                    selection: SequenceSelection::Marks {
                        marks: vec![SequenceMarkRef {
                            collection_id: 1,
                            index: 1,
                        }],
                    },
                },
            },
            delete_edge(original[1].clone()),
            GuiEdit::Put {
                sites: vec![binding("blue")],
                value: GuiValue::Window {
                    window: GuiWindow {
                        low: 0.1,
                        high: 0.9,
                    },
                },
            },
        ],
    );
    let after = w.sequence_view(id).unwrap().composition;
    assert_eq!(after.composition_graph.edges, original[2..]);
    assert_eq!(after.mark_collections[0].marks_seconds, [3.]);
    let GuiContent::Automation { bindings, .. } = &after.clips[1].content else {
        panic!()
    };
    assert_eq!(bindings.len(), 1);
    assert_eq!(
        bindings[0].target,
        SequenceAutomationTarget::ClipParam {
            clip_id: 1,
            param: "blue".into()
        }
    );
    assert_eq!(
        bindings[0].window,
        GuiWindow {
            low: 0.1,
            high: 0.9
        }
    );
    assert_eq!(w.history(), (1, 0));
    w.undo().unwrap();
    assert_eq!(w.sequence_view(id).unwrap(), before);
}
#[test]
fn duplicates_and_explicit_conflicts_cannot_delete_a_neighbor() {
    let (w, id) = demo();
    let before = w.snapshot();
    let edges = w
        .sequence_view(id)
        .unwrap()
        .composition
        .composition_graph
        .edges;
    let delete = delete_edge(edges[0].clone());
    let reconnect = graph(GraphEdit::ReconnectGraphEdge {
        previous: edges[0].clone(),
        connection: edges[1].clone(),
    });
    for edits in [
        vec![remove([M::Edge { id: 1 }]), delete.clone()],
        vec![delete.clone(), reconnect.clone()],
        vec![reconnect, delete],
        vec![remove([
            M::Mark {
                collection: 1,
                index: 0,
            },
            M::Mark {
                collection: 1,
                index: 0,
            },
        ])],
        vec![
            remove([M::Binding { clip: 2, index: 2 }]),
            GuiEdit::Remove {
                sites: vec![binding("blue")],
            },
        ],
    ] {
        assert!(w.gui_edits(w.revision(), &edits).is_err());
        assert!(Arc::ptr_eq(&before, &w.snapshot()));
        assert_eq!(w.history(), (0, 0));
    }
}
#[test]
fn removing_multiple_events_uses_the_displayed_ids() {
    let session =
        load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter")).unwrap();
    let id = session.find(Target::Console, "jam").unwrap();
    let mut w = Workspace::new(session);
    w.set_focus(Focus {
        object: Some(id),
        ..Default::default()
    })
    .unwrap();
    let before = w.console(id).unwrap();
    commit(&mut w, &[remove([M::Event { id: 5 }, M::Event { id: 6 }])]);
    let now = w.console(id).unwrap();
    assert_eq!(now.events, before.events[..4]);
    w.undo().unwrap();
    assert_eq!(w.console(id).unwrap(), before);
}
