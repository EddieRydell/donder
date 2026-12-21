use donder_editor::{Focus, Workspace, dto::SequenceParamValue, projection::GuiContent};
use donder_model::{
    data::{Declaration, Id, LayoutItem, Member, Name, Target},
    edit::{Edit, Item, Member as Key, Site},
};
use donder_project_io::load;
use serde_json::{Value, json};
use std::path::Path;

fn starter() -> (Workspace, Id) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
    let session = load(root).unwrap();
    let id = session.find(Target::Sequence, "layer_test").unwrap();
    let mut w = Workspace::new(session);
    w.set_focus(Focus {
        object: Some(id),
        ..Default::default()
    })
    .unwrap();
    (w, id)
}
fn change(w: &mut Workspace, msg: Value) {
    let edit = serde_json::from_value(msg).unwrap();
    let proposal = w.gui_edits(w.revision(), &[edit]).unwrap();
    w.accept(proposal, false).unwrap();
}
fn gesture(w: &mut Workspace, msg: Value) {
    change(w, json!({"type":"sequence","edit":msg}));
}

#[test]
fn choosing_an_effect_only_initializes_clips_that_change_definition() {
    let (mut w, id) = starter();
    let before = w.snapshot();
    let Declaration::Sequence(original) = before.project.get(id).unwrap() else {
        panic!()
    };
    let view = w.sequence_view(id).unwrap().composition;
    let GuiContent::Effect { effect, .. } = &view.clips[0].content else {
        panic!()
    };
    let site = |id| json!({"member":{"type":"clip","id":id},"field":{"type":"definition"}});
    let select = |sites: Vec<Value>| {
        json!({"type":"put","sites":sites,"value":{
            "type":"effect","initialColor":"#ffffff","effect":effect
        }})
    };
    change(&mut w, select(vec![site(1)]));
    assert_eq!(w.session().project.get(id), before.project.get(id));
    change(&mut w, select(vec![site(1), site(2)]));
    let Declaration::Sequence(updated) = w.session().project.get(id).unwrap() else {
        panic!()
    };
    assert_eq!(updated.clips[0], original.clips[0]);
    assert_ne!(updated.clips[1], original.clips[1]);
    let view = w.sequence_view(id).unwrap().composition;
    assert!(
        matches!(&view.clips[1].content, GuiContent::Effect {effect: changed,..} if changed == effect)
    );
    let details = w.clip_details(id, &[2]).unwrap();
    let shape = details[0]
        .params
        .iter()
        .find(|p| p.name == "pulse_shape")
        .unwrap();
    let SequenceParamValue::Curve { value } = &shape.value else {
        panic!()
    };
    assert_eq!(
        value
            .points
            .iter()
            .map(|p| (p.time, p.value))
            .collect::<Vec<_>>(),
        [(0., 1.), (1., 0.)]
    );
}

#[test]
fn every_clip_inspector_roundtrips_typed_option_and_library_values() {
    let (mut w, id) = starter();
    let view = w.sequence_view(id).unwrap().composition;
    let all = view.clips.iter().map(|c| c.id).collect::<Vec<_>>();
    let details = w.clip_details(id, &all).unwrap();
    let mut with_library = false;
    for detail in details {
        for p in detail.params {
            let value = serde_json::to_value(&p.value).unwrap();
            with_library |= value["value"]["link"]["type"] == "library";
            let edit=serde_json::from_value(json!({"type":"put","sites":[{"member":{"type":"clip","id":detail.id},"field":{"type":"param","name":p.name}}],"value":{"type":"param","value":value}})).unwrap();
            let proposal = w.gui_edits(w.revision(), &[edit]).unwrap();
            assert!(proposal.repairs().is_empty());
        }
    }
    assert!(with_library);
    let initial = w.snapshot();
    gesture(
        &mut w,
        json!({"type":"moveClips","ids":[1,2],"timeDeltaSeconds":0.25,"anchorLane":0,"laneDelta":1}),
    );
    let next = w.sequence_view(id).unwrap().composition;
    assert_eq!(next.clips[0].target, next.targets[1].target);
    w.undo().unwrap();
    assert_eq!(w.session().project.get(id), initial.project.get(id));
}
#[test]
fn move_uses_occurrence_nearest_to_the_grabbed_lane() {
    let (mut w, id) = starter();
    let layout = w.session().project.settings().unwrap().layout.id;
    let group = LayoutItem::Group {
        name: Name("again".into()),
        description: None,
        members: vec![
            Member::Name(Name("output_01".into())),
            Member::Name(Name("output_03".into())),
        ],
    };
    let mut data = w.session().project.layout().unwrap().clone();
    data.items.push(group);
    data.root.push(Name("again".into()));
    let edit = Edit::Put(
        Site::object(layout),
        Item::Object(Declaration::Layout(data)),
    );
    let proposal = w.edits(w.revision(), &[edit]).unwrap();
    w.accept(proposal, false).unwrap();
    let lanes = w.sequence_view(id).unwrap().composition.targets;
    let last = lanes.iter().rposition(|l| l.label == "output_01").unwrap();
    assert_eq!(lanes[last].occurrences, 2);
    gesture(
        &mut w,
        json!({"type":"moveClips","ids":[1],"timeDeltaSeconds":0.0,"anchorLane":0,"laneDelta":1}),
    );
    gesture(
        &mut w,
        json!({"type":"moveClips","ids":[1],"timeDeltaSeconds":0.0,"anchorLane":last,"laneDelta":1}),
    );
    let after = w.sequence_view(id).unwrap().composition;
    assert_eq!(after.clips[0].target, lanes[last + 1].target);
    assert_eq!(lanes[last + 1].label, "output_03");
}
#[test]
fn split_automation_exposes_each_window_for_independent_editing() {
    let (mut w, id) = starter();
    let target = json!({"type":"clipParam","clipId":1,"param":"revolutions"});
    gesture(&mut w, json!({"type":"addAutomationFor","target":target}));
    let first = w.sequence_view(id).unwrap().composition.clips.len();
    gesture(
        &mut w,
        json!({"type":"splitClips","ids":[first],"timeSeconds":59.5}),
    );
    let windows = |w: &Workspace| {
        w.clip_details(id, &[1])
            .unwrap()
            .pop()
            .unwrap()
            .params
            .into_iter()
            .find(|p| p.name == "revolutions")
            .unwrap()
            .automations
            .into_iter()
            .map(|a| (a.clip_id, a.window.low, a.window.high))
            .collect::<Vec<_>>()
    };
    let second = first + 1;
    assert_eq!(windows(&w), [(first, 0., 1.), (second, 0., 1.)]);
    let site =
        json!({"member":{"type":"clip","id":second},"field":{"type":"binding","target":target}});
    change(
        &mut w,
        json!({"type":"put","sites":[site],"value":{"type":"window","window":{"low":0.75,"high":0.25}}}),
    );
    assert_eq!(windows(&w), [(first, 0., 1.), (second, 0.75, 0.25)]);
    change(&mut w, json!({"type":"remove","sites":[site]}));
    assert_eq!(windows(&w), [(first, 0., 1.)]);
    w.undo().unwrap();
    assert_eq!(windows(&w), [(first, 0., 1.), (second, 0.75, 0.25)]);
}

#[test]
fn automation_window_mark_order_and_clip_splitting_use_the_same_history() {
    let (mut w, id) = starter();
    let target = json!({"type":"clipParam","clipId":1,"param":"revolutions"});
    gesture(&mut w, json!({"type":"addAutomationFor","target":target}));
    let clip = w.sequence_view(id).unwrap().composition.clips.len();
    let site =
        json!({"member":{"type":"clip","id":clip},"field":{"type":"binding","target":target}});
    change(
        &mut w,
        json!({"type":"put","sites":[site],"value":{"type":"window","window":{"low":0.75,"high":0.25}}}),
    );
    let p = w
        .clip_details(id, &[1])
        .unwrap()
        .pop()
        .unwrap()
        .params
        .into_iter()
        .find(|p| p.name == "revolutions")
        .unwrap();
    assert_eq!(p.automations[0].window.high, 0.25);
    assert!(matches!(p.value, SequenceParamValue::Float { .. }));
    change(&mut w, json!({"type":"remove","sites":[site]}));
    gesture(
        &mut w,
        json!({"type":"addMarks","collectionId":1,"timesSeconds":[5,3,1]}),
    );
    gesture(
        &mut w,
        json!({"type":"moveMarks","marks":[{"collectionId":1,"index":2}],"timeDeltaSeconds":-3.0}),
    );
    gesture(
        &mut w,
        json!({"type":"splitClips","ids":[clip],"timeSeconds":59.5}),
    );
    let view = w.sequence_view(id).unwrap().composition;
    assert_eq!(view.mark_collections[0].marks_seconds, vec![1., 2., 3.]);
    assert_eq!(view.clips.len(), clip + 1);
    assert!(
        matches!(&view.clips[clip].content,GuiContent::Automation{bindings,..} if bindings.is_empty())
    );
    assert_eq!(w.history(), (6, 0));
}
#[test]
fn default_layer_is_positional_and_moving_preserves_its_clips() {
    let (mut w, id) = starter();
    let site = Site::member(id, Key::Layer("default".into()));
    let proposal = w
        .edits(w.revision(), &[Edit::Rename(site, "base".into())])
        .unwrap();
    w.accept(proposal, false).unwrap();
    assert!(
        w.edits(
            w.revision(),
            &[Edit::Remove(Site::member(id, Key::Layer("base".into())))]
        )
        .is_err()
    );
    let before = w.sequence_view(id).unwrap().composition;
    let p = w
        .edits(
            w.revision(),
            &[Edit::RemoveLayer {
                site: Site::member(id, Key::Layer("afterglow".into())),
                move_to: "base".into(),
            }],
        )
        .unwrap();
    w.accept(p, true).unwrap();
    let view = w.sequence_view(id).unwrap().composition;
    assert_eq!(view.layers.len(), 1);
    assert_eq!(view.clips.len(), before.clips.len());
}

#[test]
fn copy_rebinds_the_graph_and_paste_is_undoable() {
    use donder_editor::dto::{GuiDocument, SequenceSelection};
    let (mut w, id) = starter();
    let source = w.snapshot();
    let text = w
        .copy_selection(&SequenceSelection::Clips { ids: vec![1] })
        .unwrap();
    let proposal = w
        .duplicate(
            w.revision(),
            id,
            "sequences/copy.data.donder".into(),
            "copy".into(),
        )
        .unwrap();
    w.accept(proposal, false).unwrap();
    let new = w.focus().object.unwrap();
    assert_ne!(id, new);
    assert!(
        w.session()
            .project
            .references(new)
            .iter()
            .all(|r| r.link.id != id)
    );
    let proposal = w.paste(w.revision(), &text, 0., &[]).unwrap();
    w.accept(proposal, false).unwrap();
    assert_eq!(w.focus().clips.len(), 1);
    assert_eq!(
        w.sequence_view(new).unwrap().composition.clips.len(),
        w.sequence_view(id).unwrap().composition.clips.len() + 1
    );
    w.undo().unwrap();
    w.undo().unwrap();
    assert_eq!(w.focus().object, Some(id));
    assert!(w.session().owner(new).is_none());
    for &key in source.project.objects.keys() {
        let doc = w.gui_document(key).unwrap();
        assert!(!matches!(doc, GuiDocument::Blocked { .. }));
        let encoded = serde_json::to_string(&doc).unwrap();
        let decoded = serde_json::from_str::<GuiDocument>(&encoded).unwrap();
        assert!(decoded == doc, "DTO round trip changed {key:?}");
    }
}

#[test]
fn invalid_name_marks_only_its_field_without_publishing() {
    use donder_editor::dto::{GuiEdit, GuiField, GuiMember, GuiSite, GuiValue};
    let (w, _) = starter();
    let site = GuiSite {
        object: None,
        member: Some(GuiMember::Clip { id: 2 }),
        field: GuiField::Name,
    };
    let edit = GuiEdit::Put {
        sites: vec![site.clone()],
        value: GuiValue::Text {
            text: "not a name".into(),
        },
    };
    let before = w.snapshot();
    let batch = [edit];
    let Err(error) = w.gui_edits(w.revision(), &batch) else {
        panic!("accepted invalid clip name")
    };
    assert!(matches!(error, donder_project_io::SaveError::Rejected(_)));
    let problem = w.gui_problem(&batch, &error);
    assert_eq!(problem.site, Some(site));
    assert!(!problem.message.is_empty());
    assert!(std::sync::Arc::ptr_eq(&before, &w.snapshot()));
    assert_eq!(w.history(), (0, 0));
}

#[test]
fn timeline_selection_tracks_reordered_marks_and_moved_clips() {
    let (mut w, id) = starter();
    gesture(
        &mut w,
        json!({"type":"addMarks","collectionId":1,"timesSeconds":[1,3,5,7,9]}),
    );
    let edit=serde_json::from_value(json!({"type":"sequence","edit":{"type":"moveMarks",
        "marks":[{"collectionId":1,"index":0},{"collectionId":1,"index":2}],"timeDeltaSeconds":3.0}})).unwrap();
    let proposal = w.gui_edits(w.revision(), &[edit]).unwrap();
    assert_eq!(
        serde_json::to_value(proposal.selection()).unwrap(),
        json!({"type":"marks","marks":[
            {"collectionId":1,"index":1},{"collectionId":1,"index":3}
        ]})
    );
    w.accept(proposal, false).unwrap();
    assert_eq!(
        w.sequence_view(id).unwrap().composition.mark_collections[0].marks_seconds,
        vec![3., 4., 7., 8., 9.]
    );
    for operation in [
        json!({"type":"moveClips","ids":[1,2],"timeDeltaSeconds":0.25,"anchorLane":0,"laneDelta":1}),
        json!({"type":"resizeClips","ids":[1,2],"edge":"right","automation":"crop","timeDeltaSeconds":0.1}),
    ] {
        let edit = serde_json::from_value(json!({"type":"sequence","edit":operation})).unwrap();
        let proposal = w.gui_edits(w.revision(), &[edit]).unwrap();
        assert_eq!(
            serde_json::to_value(proposal.selection()).unwrap(),
            json!({"type":"clips","ids":[1,2]})
        );
    }
}
