use fs_err as fs;
use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};

use donder_editor::dto::{WorkspaceEntry, WorkspaceEntryKind};
use donder_project_io::{ProjectRecovery, ProjectSession};

fn canonical_relative_path(path: &Utf8Path) -> Utf8PathBuf {
    Utf8PathBuf::from(path.as_str().replace(std::path::MAIN_SEPARATOR, "/"))
}

fn collect_workspace_paths(
    root: &Utf8Path,
    relative: &Utf8Path,
    paths: &mut BTreeMap<Utf8PathBuf, WorkspaceEntryKind>,
) {
    let absolute = root.join(relative);
    let Ok(entries) = fs::read_dir(absolute) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = canonical_relative_path(&relative.join(name));
        let kind = if entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
            WorkspaceEntryKind::Directory
        } else {
            WorkspaceEntryKind::File
        };
        paths.insert(path.clone(), kind);
        if kind == WorkspaceEntryKind::Directory {
            collect_workspace_paths(root, &path, paths);
        }
    }
}

fn inventory(root: &Utf8Path) -> BTreeMap<Utf8PathBuf, WorkspaceEntryKind> {
    let mut paths = BTreeMap::new();
    collect_workspace_paths(root, Utf8Path::new(""), &mut paths);
    paths
}
pub(crate) fn workspace_entries(session: &ProjectSession) -> Vec<WorkspaceEntry> {
    donder_editor::workspace_entries(
        session,
        inventory(session.source().project_root()),
        crate::audio::AUDIO_EXTENSIONS,
    )
}
pub(crate) fn recovery_workspace_entries(recovery: &ProjectRecovery) -> Vec<WorkspaceEntry> {
    donder_editor::recovery_workspace_entries(
        recovery,
        inventory(&recovery.root),
        crate::audio::AUDIO_EXTENSIONS,
    )
}
