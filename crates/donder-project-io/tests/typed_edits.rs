//! Typed document operations, pending buffers and clipboard boundaries.
use donder_model::{
    data::{Binding, ClipContent, Curve, Declaration, Duration, Placement, Target},
    edit::{Edit, Site},
};
use donder_project_io::{DocumentId, ProjectSession, ROOT, encode, load, load_documents};
use std::{collections::BTreeMap, path::Path};

const BASE: &str = "Project show { format: 10, description: none, layout: stage, routes: [] }\nLayout stage { description: none, root: [], items: [] }\n";
fn disk() -> (tempfile::TempDir, ProjectSession) {
    let dir =
        tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")).unwrap();
    fs_err::write(dir.path().join(ROOT), BASE).unwrap();
    let project = load(dir.path()).unwrap();
    (dir, project)
}
fn curve() -> Declaration {
    Declaration::Curve(Curve {
        description: None,
        points: vec![(0., 0.), (1., 1.)],
    })
}

#[test]
fn registration_relocation_and_deletion_do_not_recycle_addresses() {
    let (dir, mut s) = disk();
    let a = s
        .create_document("curves/first.data.donder".into())
        .unwrap();
    let x = s.insert(a, "first".into(), curve()).unwrap();
    let b = s
        .create_document("curves/second.data.donder".into())
        .unwrap();
    let y = s.insert(b, "second".into(), curve()).unwrap();
    assert_eq!(s.search("FIRST"), [x]);
    assert!(s.save_subset(&[a]).is_err());
    assert!(!dir.path().join("curves/first.data.donder").exists());
    assert_eq!(s.save().unwrap().len(), 3);
    s.apply(&[Edit::Describe(Site::object(x), Some("one".into()))])
        .unwrap();
    s.apply(&[Edit::Describe(Site::object(y), Some("two".into()))])
        .unwrap();
    assert_eq!(s.save_subset(&[a]).unwrap(), ["curves/first.data.donder"]);
    assert!(s.document(b).unwrap().dirty());
    s.relocate(y, a).unwrap();
    s.remove_document(b).unwrap();
    s.save().unwrap();
    assert_eq!(s.owner(y), Some(a));
    assert!(s.document(b).is_none());
    assert!(!dir.path().join("curves/second.data.donder").exists());
    s.remove(x).unwrap();
    assert_eq!(s.owner(x), None);
    s.rename(y, "moved".into()).unwrap();
    assert_eq!(s.find_address("curves/moved.data.donder", "moved"), Some(y));
    s.save().unwrap();
    assert_eq!(
        encode(&s).unwrap(),
        encode(&load(dir.path()).unwrap()).unwrap()
    );
    s.remove(y).unwrap();
    s.save().unwrap();
    assert_eq!(load(dir.path()).unwrap().documents().count(), 1);
    let c = s.create_document("curves/new.data.donder".into()).unwrap();
    let z = s.insert(c, "new".into(), curve()).unwrap();
    assert!(c > b && z > y);
}

#[test]
fn stale_writes_new_paths_moves_and_removals_never_replace_external_edits() {
    let (dir, mut s) = disk();
    let path = "new.data.donder";
    let d = s.create_document(path.into()).unwrap();
    s.insert(d, "first".into(), curve()).unwrap();
    fs_err::write(dir.path().join(path), "external").unwrap();
    assert_eq!(s.external_changes().unwrap(), [path]);
    assert!(s.save().is_err());
    assert!(s.document(d).unwrap().dirty());
    assert_eq!(fs_err::read_to_string(dir.path().join(ROOT)).unwrap(), BASE);
    assert_eq!(
        fs_err::read_to_string(dir.path().join(path)).unwrap(),
        "external"
    );
    fs_err::remove_file(dir.path().join(path)).unwrap();
    s.save().unwrap();
    s.move_document(d, "moved.data.donder".into()).unwrap();
    assert!(s.save_subset(&[DocumentId(0)]).is_err());
    assert!(s.save_subset(&[d]).is_err());
    s.save().unwrap();
    s.remove_document(d).unwrap();
    fs_err::write(dir.path().join("moved.data.donder"), "another edit").unwrap();
    assert!(s.save().is_err());
    assert_eq!(
        fs_err::read_to_string(dir.path().join("moved.data.donder")).unwrap(),
        "another edit"
    );
}

#[test]
fn saved_baselines_follow_undo_and_redo_without_text_replacement() {
    let (dir, mut s) = disk();
    let mut initial = s.clone();
    let d = s.create_document("added.data.donder".into()).unwrap();
    let x = s.insert(d, "x".into(), curve()).unwrap();
    let mut added = s.clone();
    s.save().unwrap();
    s.apply(&[Edit::Describe(Site::object(x), Some("change".into()))])
        .unwrap();
    let mut changed = s.clone();
    s.save().unwrap();
    added.rebase_saved(&s).unwrap();
    assert!(added.document(d).unwrap().dirty());
    changed.rebase_saved(&added).unwrap();
    assert!(!changed.document(d).unwrap().dirty());
    added.save().unwrap();
    changed.rebase_saved(&added).unwrap();
    assert!(changed.document(d).unwrap().dirty());
    changed.save().unwrap();
    initial.rebase_saved(&changed).unwrap();
    initial.save().unwrap();
    assert!(!dir.path().join("added.data.donder").exists());
    assert_eq!(load(dir.path()).unwrap().documents().count(), 1);
    changed.rebase_saved(&initial).unwrap();
    changed.save().unwrap();
    assert_eq!(load(dir.path()).unwrap().search("added").len(), 1);
}

#[test]
fn invalid_buffers_repair_without_losing_the_accepted_text_or_other_ids() {
    let (dir, s) = disk();
    let root = s.project.root;
    let layout = s.project.settings().unwrap().layout.id;
    let mut buffers = BTreeMap::from([(ROOT.to_owned(), "Project ?".to_owned())]);
    assert!(s.with_text(&buffers).is_err());
    assert_eq!(s.text(DocumentId(0)).unwrap(), BASE);
    buffers.insert(
        ROOT.into(),
        format!("import scripts from <fx.donder>;\n{BASE}"),
    );
    buffers.insert(
        "fx.donder".into(),
        "effect Blue { sample { #0000ff } }\n".into(),
    );
    let mut added = s.with_text(&buffers).unwrap();
    let fx = added.find(Target::Effect, "Blue").unwrap();
    assert_eq!(added.project.root, root);
    assert_eq!(added.project.settings().unwrap().layout.id, layout);
    added.save().unwrap();
    let script = dir.path().join("fx.donder");
    fs_err::write(&script, "effect invalid").unwrap();
    let paths = added.external_changes().unwrap();
    assert_eq!(paths, ["fx.donder"]);
    assert!(added.reload(&paths).is_err());
    let fresh = "effect Cyan { sample { #00ffff } }\n";
    fs_err::write(&script, fresh).unwrap();
    let admitted = added.reload(&paths).unwrap();
    assert_eq!(admitted.find(Target::Effect, "Cyan"), Some(fx));
    assert!(admitted.external_changes().unwrap().is_empty());
    let mut edit = admitted
        .with_text(&BTreeMap::from([(
            "fx.donder".into(),
            format!("{fresh}\n"),
        )]))
        .unwrap();
    fs_err::write(&script, "external").unwrap();
    assert!(edit.reload(&paths).is_err());
    assert!(edit.save().is_err());
    assert_eq!(fs_err::read_to_string(&script).unwrap(), "external");
}

const SEQUENCE: &str = r#"
Sequence song {
 description: none, duration: 20s, frame_rate: 100, audio: none,
 marks: [MarkCollection { name: beats, description: none, color: #ffffff, times: [(1s,0s), (2s,0s)] }],
 layers: [Layer { name: main, description: none, color: #ff0000, enabled: true }],
 clips: [
   Clip { name: light, description: none, target: band, placement: Timed { start: 1s, duration: 2s },
     content: Effect { layer: main, scope: WholeTarget, effect: fx.Glow, params: { amount: 0.5 } } },
   Clip { name: level, description: none, target: band, placement: Timed { start: 1.25s, duration: 1s },
     content: Automation { curve: Curve { points: [(0.0,0.0),(1.0,1.0)] },
       bindings: [Bound { binding: ClipParam { clip: light, param: amount }, window: (0.0,1.0) }] } },
 ],
 graph: Graph {
   nodes: [LayerNode {layer:main,position:(0,0)},RootNode {position:(1,0)}],
   edges:[Edge {from:layers.main,to:root}],
 },
}
"#;
fn clips(other: bool) -> ProjectSession {
    let base = BASE.replace(
        "root: [], items: []",
        "root: [band], items: [Group {name:band,description:none,members:[]}]",
    );
    let extra = if other {
        "Curve test {description:none,points:[(0,0),(1,1)]}"
    } else {
        ""
    };
    let root = format!("import fx from <glow.donder>;\n{extra}\n{base}\n{SEQUENCE}");
    load_documents(&BTreeMap::from([
        (
            ROOT.into(),
            if other {
                root.replace("band", "other")
            } else {
                root
            },
        ),
        (
            "glow.donder".into(),
            "effect Glow { param amount: float in 0.0..1.0 = 0.5; sample { rgb(amount,0.0,0.0) } }"
                .into(),
        ),
    ]))
    .unwrap()
}
#[test]
fn clipboard_maps_document_names_targets_time_and_local_automation() {
    let a = clips(false);
    let id = a.find(Target::Sequence, "song").unwrap();
    let text = a
        .export_clipboard(
            id,
            &["light".into(), "level".into()],
            &[("beats".into(), 1)],
        )
        .unwrap();
    assert!(text.contains("Sequence clipboard"));
    let mut b = clips(true);
    let song = b.find(Target::Sequence, "song").unwrap();
    assert_ne!(song, id);
    let previous = b.project.objects[&song].clone();
    let map = [("band".into(), "other".into())];
    let at = Duration(4_000_000_000);
    for invalid in [
        text.replace("glow.donder", "missing.donder"),
        text.replace("Glow", "Wrong"),
        text.replace("Sequence clipboard", "Sequence stray"),
    ] {
        assert!(b.paste_clipboard(song, &invalid, at, &map).is_err());
    }
    assert!(b.paste_clipboard(song, &text, at, &[]).is_err());
    assert!(
        b.paste_clipboard(song, &text, Duration(19_000_000_000), &map)
            .is_err()
    );
    assert_eq!(b.project.objects[&song], previous);
    assert_eq!(
        b.paste_clipboard(song, &text, at, &map).unwrap(),
        ["light_2", "level_2"]
    );
    let Declaration::Sequence(seq) = b.project.get(song).unwrap() else {
        panic!()
    };
    assert_eq!(seq.marks[0].times[2].0, Duration(5_000_000_000));
    assert_eq!(seq.clips[2].target.name(), Some("other"));
    assert!(matches!(
        seq.clips[3].placement,
        Placement::Timed {
            start: Duration(4_250_000_000),
            ..
        }
    ));
    let ClipContent::Automation { bindings, .. } = &seq.clips[3].content else {
        panic!()
    };
    let Binding::ClipParam { clip, .. } = &bindings[0].binding else {
        panic!()
    };
    assert_eq!(clip.name(), Some("light_2"));
    assert_eq!(clip.id, song);
    let automation = a.export_clipboard(id, &["level".into()], &[]).unwrap();
    assert!(!automation.contains("ClipParam"));
    assert!(load_documents(&encode(&b).unwrap()).is_ok());
}
