use crate::common;
use crate::common::starter_copy as starter;
use camino::Utf8Path;
use donder_project_io::{IoDiagnosticSeverity, PROJECT_ROOT_FILE, check_project, plan_path_change};
use fs_err as fs;

#[test]
fn local_audio_needs_no_inventory_or_configuration_update() {
    let (_temp, root) = starter();
    let config = fs::read(root.join(PROJECT_ROOT_FILE)).unwrap();
    let sequence = root.join("sequences/layer_test.data.donder");
    let text = fs::read_to_string(&sequence).unwrap().replace(
        "frame_rate: 144,\n",
        "frame_rate: 144,\n  audio: <audio/test.wav>,\n",
    );
    fs::write(&sequence, text).unwrap();
    let missing = check_project(&root, &Default::default(), &mut Default::default());
    let unresolved = missing.session.as_ref().unwrap();
    assert_eq!(missing.diagnostics.len(), 1);
    assert_eq!(
        missing.diagnostics[0].severity,
        IoDiagnosticSeverity::Warning
    );
    assert!(missing.diagnostics[0].message.contains("audio/test.wav"));
    assert_eq!(unresolved.source().referenced_assets().len(), 1);
    assert!(!unresolved.source().referenced_assets()[0].is_available());
    assert!(!missing.recovery.documents.is_empty());
    fs::create_dir_all(root.join("audio")).unwrap();
    fs::write(
        root.join("audio/test.wav"),
        b"asset bytes; decoding belongs to playback",
    )
    .unwrap();
    let session = check_project(&root, &Default::default(), &mut Default::default())
        .into_session()
        .unwrap();
    assert_eq!(session.source().referenced_assets().len(), 1);
    assert!(session.source().referenced_assets()[0].is_available());
    assert_eq!(fs::read(root.join(PROJECT_ROOT_FILE)).unwrap(), config);
}

#[test]
fn unused_broken_download_does_not_invalidate_the_show() {
    let (_temp, root) = starter();
    fs::write(root.join("download.data.donder"), "Curve broken {\n").unwrap();
    let report = check_project(&root, &Default::default(), &mut Default::default());
    assert!(report.session.is_some(), "{:?}", report.diagnostics);
    assert!(
        report
            .recovery
            .documents
            .contains_key(Utf8Path::new("download.data.donder"))
    );
    assert!(
        !common::document_diagnostics(Utf8Path::new("download.data.donder"), "Curve broken {\n")
            .is_empty()
    );
}

#[test]
fn root_stays_fixed() {
    let (_temp, root) = starter();
    let session = check_project(&root, &Default::default(), &mut Default::default())
        .into_session()
        .unwrap();
    let error = plan_path_change(
        &session,
        Utf8Path::new("project.data.donder"),
        Utf8Path::new("show.data.donder"),
    )
    .unwrap_err();
    assert!(error.contains("must remain at the project root"));
}
