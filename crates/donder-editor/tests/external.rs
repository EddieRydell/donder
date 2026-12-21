use donder_editor::Workspace;
use donder_model::edit::Changes;
use donder_project_io::{ROOT, Resolution, load};
use std::path::Path;

const BASE: &str = "Project show { format: 10, description: none, layout: stage, routes: [] }\nLayout stage { description: none, root: [], items: [] }\n";

fn project() -> (tempfile::TempDir, Workspace) {
    let dir =
        tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")).unwrap();
    fs_err::write(dir.path().join(ROOT), BASE).unwrap();
    let w = Workspace::new(load(dir.path()).unwrap());
    (dir, w)
}

#[test]
fn decision_is_tied_to_disk_snapshot_buffer_and_accepted_revision() {
    let (dir, mut w) = project();
    let file = dir.path().join(ROOT);
    let mine = BASE.replacen("none", "\"mine\"", 1);
    let theirs = BASE.replacen("none", "\"theirs\"", 1);
    w.buffer(ROOT.into(), Some(mine)).unwrap();
    w.apply_text().unwrap();
    fs_err::write(&file, "invalid").unwrap();
    let first = w.session().external_conflicts().unwrap().remove(0);
    assert_eq!(first.path(), ROOT);
    let revision = w.revision().to_owned();
    assert!(
        w.resolve_external(&revision, &first, Resolution::Reload)
            .is_err()
    );
    assert_eq!(w.revision(), revision);
    fs_err::write(&file, &theirs).unwrap();
    assert!(
        w.resolve_external(&revision, &first, Resolution::KeepWorkingCopy)
            .is_err()
    );
    let latest = w.session().external_conflicts().unwrap().remove(0);
    assert_eq!(latest.source(), Some(theirs.as_str()));
    w.buffer(ROOT.into(), Some("unfinished".into())).unwrap();
    assert!(
        w.resolve_external(&revision, &latest, Resolution::Reload)
            .is_err()
    );
    assert_eq!(w.buffers()[ROOT], "unfinished");
    let revision = w.revision().to_owned();
    w.resolve_external(&revision, &latest, Resolution::Reload)
        .unwrap();
    assert!(w.buffers().is_empty());
    let label = |w: &Workspace| {
        w.session()
            .project
            .settings()
            .unwrap()
            .description
            .clone()
            .unwrap()
    };
    assert_eq!(label(&w), "theirs");
    assert!(w.session().external_conflicts().unwrap().is_empty());
    w.undo().unwrap();
    assert_eq!(label(&w), "mine");
    assert!(w.session().documents().any(|(_, d)| d.dirty()));
    assert_eq!(fs_err::read_to_string(file).unwrap(), theirs);
}

#[test]
fn keeping_mine_authorizes_only_the_observed_file_and_can_recreate_a_deletion() {
    let (dir, mut w) = project();
    let file = dir.path().join(ROOT);
    fs_err::write(&file, "external").unwrap();
    let change = w.session().external_conflicts().unwrap().remove(0);
    let revision = w.revision().to_owned();
    w.resolve_external(&revision, &change, Resolution::KeepWorkingCopy)
        .unwrap();
    assert!(
        w.session()
            .resolve_external(&change, Resolution::KeepWorkingCopy)
            .is_err()
    );
    assert_eq!(fs_err::read_to_string(&file).unwrap(), "external");
    fs_err::write(&file, "newer external").unwrap();
    let job = w.prepare_save_all().unwrap();
    assert!(w.finish_save(job.run()).is_err());
    assert_eq!(fs_err::read_to_string(&file).unwrap(), "newer external");
    fs_err::remove_file(&file).unwrap();
    let deleted = w.session().external_conflicts().unwrap().remove(0);
    let revision = w.revision().to_owned();
    assert!(deleted.source().is_none());
    assert!(
        w.resolve_external(&revision, &deleted, Resolution::Reload)
            .is_err()
    );
    w.resolve_external(&revision, &deleted, Resolution::KeepWorkingCopy)
        .unwrap();
    assert!(!file.exists());
    let job = w.prepare_save_all().unwrap();
    w.finish_save(job.run()).unwrap();
    assert!(w.save_error().is_none());
    assert!(load(dir.path()).is_ok());
    assert!(w.session().external_conflicts().unwrap().is_empty());
}

#[test]
fn empty_subset_is_a_noop_but_save_all_includes_retired_documents() {
    let (dir, mut w) = project();
    let path = "library.donder";
    let proposal = w
        .propose(w.revision(), |s, _| {
            s.create_document(path.into())?;
            Ok(Changes::default())
        })
        .unwrap();
    w.accept(proposal, false).unwrap();
    let run = w.prepare_save_all().unwrap().run();
    w.finish_save(run).unwrap();
    let doc = w.session().document_id(path).unwrap();
    let proposal = w
        .propose(w.revision(), |s, _| {
            s.remove_document(doc)?;
            Ok(Changes::default())
        })
        .unwrap();
    w.accept(proposal, false).unwrap();
    assert!(w.session().document(doc).is_none());
    let empty = w.prepare_save(vec![]).unwrap().run();
    assert!(w.finish_save(empty).unwrap().is_empty());
    assert!(dir.path().join(path).exists());
    let run = w.prepare_save_all().unwrap().run();
    w.finish_save(run).unwrap();
    assert!(!dir.path().join(path).exists());
    assert!(load(dir.path()).unwrap().document_id(path).is_none());
    w.undo().unwrap();
    let run = w.prepare_save_all().unwrap().run();
    w.finish_save(run).unwrap();
    assert!(load(dir.path()).unwrap().document_id(path).is_some());
}

#[test]
fn delayed_completion_cannot_restore_an_obsolete_disk_baseline_after_reload() {
    let (dir, mut w) = project();
    let completed = w.prepare_save_all().unwrap().run();
    fs_err::write(
        dir.path().join(ROOT),
        BASE.replacen("none", "\"external\"", 1),
    )
    .unwrap();
    w.reload(&[ROOT.into()]).unwrap();
    assert!(w.finish_save(completed).is_err());
    assert!(w.session().external_conflicts().unwrap().is_empty());
    assert!(w.session().documents().all(|(_, d)| !d.dirty()));
}
