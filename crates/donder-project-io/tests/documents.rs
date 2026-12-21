use donder_model::data::{Declaration, Target};
use donder_project_io::{Code, ROOT, SaveError, State, create, encode, load, load_documents};
use std::{collections::BTreeMap, sync::Arc};

const SEQUENCE: &str = "sequences/sequence.data.donder";
const LAYOUT: &str = "layouts/layout.data.donder";
const LIBRARY: &str = "effects/standard.donder";
fn fixture() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    BTreeMap<String, String>,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("show");
    create(&root, [1, 2, 3]).unwrap();
    let session = load(&root).unwrap();
    let files = session
        .documents()
        .map(|(_, doc)| (doc.path.clone(), doc.source().to_owned()))
        .collect();
    (dir, root, files)
}
#[test]
fn standalone_threshold_defers_semantics_and_keeps_failed_capture() {
    let (_temp, root, mut files) = fixture();
    let mut bad = files[SEQUENCE].replace("144,", "0,");
    bad.push_str(&" ".repeat(65535 - bad.len()));
    files.insert(SEQUENCE.into(), bad.clone());
    assert!(load_documents(&files).is_err());
    bad.push(' ');
    fs_err::write(root.join(SEQUENCE), &bad).unwrap();
    let mut session = load(&root).unwrap();
    let id = session.find(Target::Sequence, "sequence").unwrap();
    let doc = session.owner(id).unwrap();
    assert_eq!(session.document(doc).unwrap().state, State::Deferred);
    assert!(!session.project.objects.contains_key(&id));
    assert!(matches!(encode(&session), Err(SaveError::Unloaded(_))));
    fs_err::write(
        root.join(SEQUENCE),
        bad.replace("0,\n  audio:", "144,\n  audio:"),
    )
    .unwrap();
    assert!(session.demand(id).is_err());
    assert!(session.check_all().is_err());
    assert_eq!(session.document(doc).unwrap().source(), bad);
    assert_eq!(session.document(doc).unwrap().state, State::Deferred);
    assert!(!session.project.objects.contains_key(&id));
    assert!(load(&root).unwrap().check_all().is_ok());
}
#[test]
fn imports_can_be_mutual_and_moves_rewrite_only_direct_imports() {
    let (_temp, root, files) = fixture();
    let layout = format!("import settings from <{ROOT}>;\n\n{}", files[LAYOUT]);
    fs_err::write(root.join(LAYOUT), layout).unwrap();
    let mut session = load(&root).unwrap();
    let id = session.project.settings().unwrap().layout.id;
    let doc = session.owner(id).unwrap();
    let dest = "new/place.data.donder";
    session.move_document(doc, dest.into()).unwrap();
    assert_eq!(session.documents().filter(|(_, d)| d.dirty()).count(), 2);
    assert_eq!(session.save().unwrap(), [dest, ROOT]);
    assert!(!root.join(LAYOUT).exists());
    assert_eq!(session.save().unwrap(), Vec::<String>::new());
    let mut next = load(&root).unwrap();
    assert!(next.warnings.is_empty());
    let Declaration::Layout(layout) = Arc::make_mut(next.project.objects.get_mut(&id).unwrap())
    else {
        panic!()
    };
    layout.description = Some("Typed change".into());
    next.mark_dirty(id).unwrap();
    assert_eq!(next.save().unwrap(), [dest]);
    assert_eq!(
        load(&root)
            .unwrap()
            .project
            .layout()
            .unwrap()
            .description
            .as_deref(),
        Some("Typed change")
    );
    assert_eq!(
        fs_err::read_to_string(root.join(LIBRARY)).unwrap(),
        files[LIBRARY]
    );
}
#[test]
fn recheck_shares_unchanged_values_but_rebinds_after_dependency_changes() {
    let (_temp, _root, mut files) = fixture();
    files
        .get_mut(SEQUENCE)
        .unwrap()
        .insert_str(0, &format!("import effects from <{LIBRARY}>;\n\n"));
    let first = load_documents(&files).unwrap();
    let same = first.recheck(&files).unwrap();
    let id = first.find(Target::Sequence, "sequence").unwrap();
    let layout = first.project.settings().unwrap().layout.id;
    assert!(Arc::ptr_eq(
        &first.project.objects[&id],
        &same.project.objects[&id]
    ));
    files.get_mut(LIBRARY).unwrap().push('\n');
    let changed = first.recheck(&files).unwrap();
    assert!(!Arc::ptr_eq(
        &first.project.objects[&id],
        &changed.project.objects[&id]
    ));
    assert!(Arc::ptr_eq(
        &first.project.objects[&layout],
        &changed.project.objects[&layout]
    ));
    files.get_mut(LIBRARY).unwrap().push('!');
    assert!(changed.recheck(&files).is_err());
    assert_eq!(encode(&first).unwrap(), encode(&same).unwrap());
}
#[test]
fn missing_asset_diagnostic_points_to_the_value_and_failed_move_keeps_dirty_documents() {
    let (_temp, root, files) = fixture();
    fs_err::write(
        root.join(SEQUENCE),
        files[SEQUENCE].replace("audio: none", "audio: <missing.wav>"),
    )
    .unwrap();
    let mut session = load(&root).unwrap();
    let issue = session
        .warnings
        .iter()
        .find(|x| x.code == Code::MissingAsset)
        .unwrap();
    assert_eq!(issue.path, SEQUENCE);
    assert!(
        issue.start.line > 0
            && issue.start.character > 0
            && issue.end.character > issue.start.character
    );
    let id = session.find(Target::Sequence, "sequence").unwrap();
    let doc = session.owner(id).unwrap();
    session
        .move_document(doc, "another.data.donder".into())
        .unwrap();
    fs_err::write(root.join(SEQUENCE), "external change").unwrap();
    assert!(session.save().is_err());
    assert!(session.document(doc).unwrap().dirty());
    assert!(!root.join("another.data.donder").exists());
    assert_eq!(
        fs_err::read_to_string(root.join(ROOT)).unwrap(),
        files[ROOT]
    );
}

#[test]
fn changed_media_is_reindexed_after_typed_save() {
    let (_temp, root, _files) = fixture();
    let mut session = load(&root).unwrap();
    let id = session.find(Target::Sequence, "sequence").unwrap();
    let Declaration::Sequence(s) = Arc::make_mut(session.project.objects.get_mut(&id).unwrap())
    else {
        panic!()
    };
    s.audio = Some(donder_model::data::Path("new recording.wav".into()));
    session.mark_dirty(id).unwrap();
    session.save().unwrap();
    let next = session.recheck(&encode(&session).unwrap()).unwrap();
    let issue = next
        .warnings
        .iter()
        .find(|w| w.code == Code::MissingAsset)
        .unwrap();
    assert_eq!(issue.path, SEQUENCE);
    assert!(issue.message.contains("new recording.wav"));
    assert!(issue.start.character > 0);
}
