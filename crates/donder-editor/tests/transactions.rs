use donder_editor::{Command, Context, Focus, Response, Workspace, dto::SequenceParamValue};
use donder_model::{
    data::{Declaration, Id, Sequence, Target},
    edit::{Edit, Member, Site},
};
use donder_project_io::{ProjectSession, create, load};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

fn open(data: ProjectSession, name: &str) -> (Workspace, Id) {
    let id = data.find(Target::Sequence, name).unwrap();
    let mut w = Workspace::new(data);
    w.set_focus(Focus {
        object: Some(id),
        ..Default::default()
    })
    .unwrap();
    (w, id)
}
fn starter() -> (Workspace, Id) {
    open(
        load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter")).unwrap(),
        "layer_test",
    )
}
fn sequence(data: &ProjectSession, id: Id) -> &Sequence {
    let Declaration::Sequence(s) = data.project.get(id).unwrap() else {
        panic!()
    };
    s
}
fn invoke(w: &mut Workspace, c: Command) -> Value {
    let Response::Data(v) = w.command(c).unwrap() else {
        panic!()
    };
    v
}
#[test]
fn selection_revisions_and_atomic_edits_share_untouched_clips() {
    let (mut w, id) = starter();
    let initial = w.snapshot();
    let ctx = invoke(
        &mut w,
        Command::Context(Context {
            from: Some(58.),
            to: Some(61.),
            effects: true,
            graph: true,
        }),
    );
    let spin = ctx["clips"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "spin")
        .unwrap();
    let revision = w.revision().to_owned();
    let sel = invoke(
        &mut w,
        Command::Select {
            revision: revision.clone(),
            ids: vec![spin["id"].as_u64().unwrap() as usize],
        },
    );
    assert_ne!(sel["revision"], revision);
    assert!(
        w.command(Command::Move {
            revision,
            seconds: 0.05
        })
        .is_err()
    );
    let moved = w
        .command(Command::Move {
            revision: w.revision().into(),
            seconds: 0.05,
        })
        .unwrap();
    let Response::Data(moved) = moved else {
        panic!()
    };
    assert!((moved["clips"][0]["start"].as_f64().unwrap() - 59.029683).abs() < 1e-8);
    assert!(!Arc::ptr_eq(
        &sequence(&initial, id).clips[0],
        &sequence(w.session(), id).clips[0]
    ));
    assert!(Arc::ptr_eq(
        &sequence(&initial, id).clips[1],
        &sequence(w.session(), id).clips[1]
    ));
    let cmd = Command::Set {
        revision: w.revision().into(),
        name: "reverse".into(),
        value: SequenceParamValue::Bool { value: false },
    };
    let set = invoke(&mut w, cmd);
    assert_eq!(set["clips"][0]["params"]["reverse"]["value"], false);
    let saved = w.snapshot();
    let edit = |name: &str| {
        Edit::Describe(
            Site::member(id, Member::Clip("spin".into())),
            Some(name.into()),
        )
    };
    assert!(w.edits(w.revision(), &[edit("one"), edit("two")]).is_err());
    assert!(Arc::ptr_eq(&saved, &w.snapshot()));
    w.undo().unwrap();
    w.undo().unwrap();
    assert_eq!(w.history(), (0, 2));
    assert!(Arc::ptr_eq(
        &sequence(&initial, id).clips[0],
        &sequence(w.session(), id).clips[0]
    ));
    w.redo().unwrap();
    assert!(Arc::ptr_eq(
        &sequence(&initial, id).clips[1],
        &sequence(w.session(), id).clips[1]
    ));
}
#[test]
fn cancellation_stale_approval_and_working_copies_preserve_authority() {
    let (mut w, id) = starter();
    let initial = w.snapshot();
    let remove = Edit::Remove(Site::member(id, Member::Layer("afterglow".into())));
    let proposal = w
        .edits(w.revision(), std::slice::from_ref(&remove))
        .unwrap();
    assert!(!proposal.repairs().is_empty());
    assert!(w.accept(proposal, false).is_err());
    assert!(Arc::ptr_eq(&initial, &w.snapshot()));
    let proposal = w.edits(w.revision(), &[remove]).unwrap();
    w.set_focus(Focus::default()).unwrap();
    assert!(w.accept(proposal, true).is_err());
    let path = initial
        .document(initial.owner(id).unwrap())
        .unwrap()
        .path
        .clone();
    w.buffer(path.clone(), Some("Sequence broken {".into()))
        .unwrap();
    assert!(w.apply_text().is_err());
    assert!(!w.diagnostics().is_empty());
    assert!(
        w.edits(w.revision(), &[Edit::Describe(Site::object(id), None)])
            .is_err()
    );
    assert_eq!(w.buffers()[&path], "Sequence broken {");
    assert!(Arc::ptr_eq(&initial, &w.snapshot()));
    w.buffer(path, None).unwrap();
    assert_eq!(w.history(), (0, 0));
}
#[test]
fn graph_and_automation_json_use_one_undo_step() {
    let (mut w, id) = starter();
    let initial = w.snapshot();
    let edits=serde_json::from_value(json!([
        {"type":"sequence","edit":{"type":"addAutomationFor","target":{"type":"clipParam","clipId":1,"param":"revolutions"}}},
        {"type":"sequence","edit":{"type":"composition","edit":{"type":"addGraphOperatorNode","initialColor":"#ffffff","operator":{"path":"operators/standard.donder","objectKey":"Dim"},"x":360,"y":180}}}
    ])).unwrap();
    w.command(Command::Edit {
        revision: w.revision().into(),
        edits,
    })
    .unwrap();
    let view = invoke(
        &mut w,
        Command::Context(Context {
            graph: true,
            ..Default::default()
        }),
    );
    let node = &view["graph"]["nodes"][3];
    assert_eq!(node["name"], "dim");
    let clip = sequence(w.session(), id).clips.len();
    let edits=serde_json::from_value(json!([
        {"type":"sequence","edit":{"type":"composition","edit":{"type":"connectGraphNodes","connection":{"fromNode":3,"toNode":node["id"],"input":"input"}}}},
        {"type":"sequence","edit":{"type":"bind","clip":clip,"target":{"type":"compositionNodeParam","nodeId":node["id"],"param":"amount"}}}
    ])).unwrap();
    w.command(Command::Edit {
        revision: w.revision().into(),
        edits,
    })
    .unwrap();
    assert_eq!(w.history(), (2, 0));
    w.undo().unwrap();
    w.undo().unwrap();
    assert_eq!(sequence(&initial, id), sequence(w.session(), id));
}
#[test]
fn delayed_save_never_overwrites_newer_edits_and_external_conflicts_remain_dirty() {
    let tmp =
        tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")).unwrap();
    let dir = tmp.path().join("project");
    create(&dir, [1, 2, 3]).unwrap();
    let (mut w, id) = open(load(&dir).unwrap(), "sequence");
    let doc = w.session().owner(id).unwrap();
    let describe = |w: &mut Workspace, name: &str| {
        let proposal = w
            .edits(
                w.revision(),
                &[Edit::Describe(Site::object(id), Some(name.into()))],
            )
            .unwrap();
        w.accept(proposal, false).unwrap();
    };
    describe(&mut w, "first");
    let job = w.prepare_save(vec![doc]).unwrap();
    describe(&mut w, "newer");
    w.finish_save(job.run()).unwrap();
    assert_eq!(
        sequence(w.session(), id).description.as_deref(),
        Some("newer")
    );
    assert!(w.session().document(doc).unwrap().dirty());
    w.undo().unwrap();
    assert!(!w.session().document(doc).unwrap().dirty());
    w.redo().unwrap();
    let path = dir.join(&w.session().document(doc).unwrap().path);
    fs_err::write(&path, "external").unwrap();
    let failed = w.prepare_save(vec![doc]).unwrap().run();
    assert!(w.finish_save(failed).is_err());
    assert!(w.save_error().is_some());
    assert!(w.session().document(doc).unwrap().dirty());
    assert_eq!(fs_err::read_to_string(&path).unwrap(), "external");
}
