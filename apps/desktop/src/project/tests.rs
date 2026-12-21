use super::*;
use donder_model::data::{Declaration, Target};

fn dir() -> tempfile::TempDir {
    tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")).unwrap()
}

#[test]
fn tab_preferences_track_source_addresses_and_dirty_text_wins_search() {
    let t = dir();
    let root = t.path().join("show");
    donder_project_io::create(&root, [4, 5, 6]).unwrap();
    let mut p = Preferences::open(t.path().join("prefs")).unwrap();
    let mut ui = ProjectUi::open(&root, &p).unwrap();
    let path = "sequences/sequence.data.donder";
    ui.open_file(path, Some("sequence"), EditorViewMode::Gui)
        .unwrap();
    let focus = ui.workspace.as_ref().unwrap().focus().object.unwrap();
    assert_eq!(
        ui.workspace.as_ref().unwrap().session().project.names[&focus],
        "sequence"
    );
    ui.view.layout.sidebar_collapsed = true;
    ui.remember(&mut p);
    p.save().unwrap();
    let prefs = Preferences::open(t.path().join("prefs")).unwrap();
    let mut ui = ProjectUi::open(&root, &prefs).unwrap();
    assert_eq!(ui.active_file(), Some(path));
    assert!(ui.view.layout.sidebar_collapsed);
    let rev = ui.document_revision(path).unwrap();
    ui.update_text(path, &rev, "\u{1f4a1}\u{130} Testing".into())
        .unwrap();
    assert!(ui.update_text(path, &rev, String::new()).is_err());
    let request =
        serde_json::from_str(r#"{"requestId":1,"query":"testing","matchCase":false}"#).unwrap();
    let response =
        serde_json::to_value(ui.search_inputs().unwrap().search(request).unwrap()).unwrap();
    assert!(
        response["matches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["path"] == path && r["column"] == 4)
    );
    ui.check(EditorViewMode::Text).unwrap();
    assert!(
        ui.workspace
            .as_ref()
            .unwrap()
            .session()
            .project
            .objects
            .contains_key(&focus)
    );
    assert_eq!(ui.text(path).unwrap(), "\u{1f4a1}\u{130} Testing");
    let conflict = ui.document_revision(path).unwrap();
    fs_err::write(root.join(path), "elsewhere").unwrap();
    ui.reconcile(EditorViewMode::Text).unwrap();
    assert_ne!(ui.document_revision(path).unwrap(), conflict);
    ui.resolve(
        path,
        ConflictResolution::KeepWorkingCopy,
        EditorViewMode::Text,
    )
    .unwrap();
    assert_eq!(ui.text(path).unwrap(), "\u{1f4a1}\u{130} Testing");
}
#[test]
fn repair_initial_admission_does_not_replace_a_changed_disk_file() {
    let t = dir();
    let path = t.path().join(ROOT);
    fs_err::write(&path, "broken").unwrap();
    let mut ui = ProjectUi::open(t.path(), &Preferences::default()).unwrap();
    assert!(ui.workspace.is_none());
    let version = ui.document_revision(ROOT).unwrap();
    ui.update_text(ROOT,&version,"Project show { format:10, description:none, layout:empty, routes:[] } Layout empty { description:none, root:[], items:[] }".into()).unwrap();
    fs_err::write(&path, "changed").unwrap();
    ui.check(EditorViewMode::Text).unwrap();
    assert!(ui.workspace.is_none());
    fs_err::write(&path, "broken").unwrap();
    ui.check(EditorViewMode::Text).unwrap();
    assert!(ui.workspace.is_some());
    assert!(ui.pending().contains(ROOT));
    assert_eq!(fs_err::read_to_string(path).unwrap(), "broken");
}

#[test]
fn folder_move_preserves_real_media_and_document_links_and_deletion_is_guarded() {
    let t = dir();
    let root = t.path().join("show");
    donder_project_io::create(&root, [0; 3]).unwrap();
    let path = "sequences/sequence.data.donder";
    let old = fs_err::read_to_string(root.join(path)).unwrap();
    fs_err::write(
        root.join(path),
        old.replace("audio: none", "audio: <sequences/song.wav>"),
    )
    .unwrap();
    fs_err::write(root.join("sequences/song.wav"), b"audio").unwrap();
    let mut ui = ProjectUi::open(&root, &Preferences::default()).unwrap();
    ui.open_file(path, None, EditorViewMode::Gui).unwrap();
    let request=serde_json::from_value(serde_json::json!({"source":"sequences","destination":"timelines","projectRevision":ui.revision()})).unwrap();
    ui.apply_move(request, EditorViewMode::Gui).unwrap();
    assert_eq!(ui.active_file(), Some("timelines/sequence.data.donder"));
    let s = donder_project_io::load(&root).unwrap();
    let id = s.find(Target::Sequence, "sequence").unwrap();
    let Declaration::Sequence(sequence) = s.project.get(id).unwrap() else {
        panic!()
    };
    assert_eq!(sequence.audio.as_ref().unwrap().0, "timelines/song.wav");
    assert_eq!(
        fs_err::read(root.join("timelines/song.wav")).unwrap(),
        b"audio"
    );
    assert!(!root.join("sequences").exists());
    ui.plan_delete("timelines").unwrap();
    let revision = ui.revision().to_owned();
    fs_err::write(root.join("timelines/newfile"), "new").unwrap();
    assert!(
        ui.delete("timelines", &revision, EditorViewMode::Gui)
            .is_err()
    );
    assert!(root.join("timelines/newfile").exists());
    assert!(ui.plan_delete("../show").is_err());
    assert!(ui.plan_delete(ROOT).is_err());
}

#[test]
fn admission_preserves_text_while_typing_and_close_discards_only_the_reviewed_tab() {
    let t = dir();
    let root = t.path().join("show");
    donder_project_io::create(&root, [1, 2, 3]).unwrap();
    let mut ui = ProjectUi::open(&root, &Preferences::default()).unwrap();
    let path = "sequences/sequence.data.donder";
    let mode = EditorViewMode::Text;
    ui.open_file(path, None, mode).unwrap();
    let source = ui.text(path).unwrap();
    let changed = format!("\n\n{source}\n");
    ui.update_text(path, &ui.document_revision(path).unwrap(), changed.clone())
        .unwrap();
    let rev = ui.document_revision(path).unwrap();
    ui.check(mode).unwrap();
    assert!(ui.workspace.as_ref().unwrap().buffers().is_empty());
    assert_eq!(ui.document_revision(path).unwrap(), rev);
    assert_eq!(ui.text(path).unwrap(), changed);
    let root_edit = format!("\n{}", ui.text(ROOT).unwrap());
    ui.update_text(
        ROOT,
        &ui.document_revision(ROOT).unwrap(),
        root_edit.clone(),
    )
    .unwrap();
    ui.check(mode).unwrap();
    assert_eq!(ui.document_revision(path).unwrap(), rev);
    ui.update_text(path, &rev, "unfinished".into()).unwrap();
    ui.check(mode).unwrap();
    assert!(!ui.workspace.as_ref().unwrap().diagnostics().is_empty());
    ui.file_transition(path, true, mode).unwrap();
    assert_eq!(ui.active_file(), Some(ROOT));
    assert_eq!(ui.text(ROOT).unwrap(), root_edit);
    assert_eq!(ui.text(path).unwrap(), source);
    assert!(!ui.pending().contains(path));
    assert!(ui.pending().contains(ROOT));
}

#[test]
fn newly_saved_loose_files_can_be_included_without_reopening_the_project() {
    let t = dir();
    let root = t.path().join("show");
    donder_project_io::create(&root, [1, 2, 3]).unwrap();
    let prefs = Preferences::default();
    let mut ui = ProjectUi::open(&root, &prefs).unwrap();
    let path = "extra.data.donder";
    ui.create("", path, false, EditorViewMode::Text).unwrap();
    let orphan =
        |ui: &ProjectUi| {
            ui.snapshot(&prefs).unwrap().diagnostics.iter().any(|d| {
                d.code == "UnreachableDocument" && d.related.iter().any(|r| r.path == path)
            })
        };
    assert!(orphan(&ui));
    fs_err::write(
        root.join(path),
        "FixtureDefinition side { description:none, shapes:[] }",
    )
    .unwrap();
    ui.reconcile(EditorViewMode::Text).unwrap();
    ui.include(path)
        .unwrap_or_else(|e| panic!("{e}: {:?}", ui.workspace.as_ref().unwrap().diagnostics()));
    assert!(!orphan(&ui));
    assert!(ui.pending().contains(ROOT));
    let w = ui.workspace.as_mut().unwrap();
    assert!(
        w.session()
            .find(Target::FixtureDefinition, "side")
            .is_some()
    );
    w.undo().unwrap();
    ui.sync_focus();
    assert!(orphan(&ui));
    let w = ui.workspace.as_mut().unwrap();
    let job = w.prepare_save_all().unwrap().run();
    w.finish_save(job).unwrap();
    assert!(root.join(path).is_file());
    w.redo().unwrap();
    let job = w.prepare_save_all().unwrap().run();
    w.finish_save(job).unwrap();
    assert!(
        donder_project_io::load(&root)
            .unwrap()
            .find(Target::FixtureDefinition, "side")
            .is_some()
    );
}

#[test]
fn saving_reuses_the_prepared_show_and_never_hides_a_concurrent_edit() {
    use crate::playback::same_input;
    use donder_model::edit::{Edit, Site};
    let t = dir();
    let root = t.path().join("show");
    donder_project_io::create(&root, [0; 3]).unwrap();
    let mut w = Workspace::new(donder_project_io::load(&root).unwrap());
    let id = w.session().find(Target::Sequence, "sequence").unwrap();
    let describe = |w: &mut Workspace, text: &str| {
        let edit = Edit::Describe(Site::object(id), Some(text.into()));
        let proposal = w.edits(w.revision(), &[edit]).unwrap();
        w.accept(proposal, false).unwrap();
    };

    let initial = w.snapshot();
    w.finish_save(w.prepare_save_all().unwrap().run()).unwrap();
    assert!(same_input(&initial, w.session()));
    describe(&mut w, "on disk");
    let changed = w.snapshot();
    assert!(!same_input(&initial, &changed));
    let saved = w.prepare_save_all().unwrap().run();
    describe(&mut w, "newer");
    let newer = w.snapshot();
    w.finish_save(saved).unwrap();
    assert!(!same_input(&changed, w.session()));
    assert!(same_input(&newer, w.session()));
    w.finish_save(w.prepare_save_all().unwrap().run()).unwrap();
    assert!(same_input(&newer, w.session()));
    w.undo().unwrap();
    assert!(same_input(&changed, w.session()));
}
