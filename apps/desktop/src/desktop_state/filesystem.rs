use fs_err as fs;

use camino::Utf8Path;

use super::{
    DesktopState, absolute_project_path, lock_unpoisoned, path_matches_or_is_child,
    valid_child_name, workspace_entries,
};
use donder_editor::dto::{AppSnapshot, WorkspaceEntryKind};

impl DesktopState {
    pub(super) fn create_fs_entry(
        &self,
        parent: &str,
        name: &str,
        kind: WorkspaceEntryKind,
    ) -> Result<AppSnapshot, String> {
        let _authoring = self.settled_authoring();
        let project = self
            .project_session()
            .ok_or("Fix project errors before creating files or folders.")?;
        if !valid_child_name(name) {
            return Err("Name must be a single path segment".to_string());
        }
        // Workspace paths use forward slashes on every platform, including Windows.
        let relative_path = if parent.is_empty() {
            name.to_owned()
        } else {
            format!("{parent}/{name}")
        };
        let path = absolute_project_path(&project, Utf8Path::new(&relative_path))
            .ok_or("Path is outside the loaded project")?;
        let result = {
            let _filesystem = lock_unpoisoned(&self.filesystem);
            match kind {
                WorkspaceEntryKind::File => fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .map(|_| ()),
                WorkspaceEntryKind::Directory => fs::create_dir(&path),
            }
        };
        result.map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => format!("{name} already exists."),
            _ => error.to_string(),
        })?;
        Ok(self.after_workspace_changed(None, Some(&relative_path)))
    }

    pub(super) fn after_workspace_changed(
        &self,
        old_path: Option<&str>,
        new_active_path: Option<&str>,
    ) -> AppSnapshot {
        let project = self.project_session();
        let entries = project.as_ref().map(|project| workspace_entries(project));
        if let Err(error) = self.reconcile_external_files_locked() {
            return self.snapshot_with_error(&error);
        }
        self.update_snapshot(|snapshot| {
            if let Some(entries) = entries {
                snapshot.project_entries = entries;
            }
            if let Some(old_path) = old_path {
                snapshot
                    .tabs
                    .retain(|tab| !path_matches_or_is_child(&tab.path, old_path));
                if snapshot
                    .active_file
                    .as_deref()
                    .is_some_and(|active| path_matches_or_is_child(active, old_path))
                {
                    snapshot.active_file = None;
                    snapshot.active_buffer = None;
                    snapshot.active_document_descriptor = None;
                }
            }
            snapshot.status = "Project files updated".to_string();
        });
        if let Some(path) = new_active_path
            && self
                .project_root_path()
                .and_then(|root| super::absolute_root_path(&root, Utf8Path::new(path)))
                .is_some_and(|path| path.is_file())
        {
            return self.open_file_path(path);
        }
        self.snapshot()
    }

    pub(super) fn snapshot_with_error(&self, message: &str) -> AppSnapshot {
        self.update_snapshot(|snapshot| {
            snapshot.status = message.to_string();
        })
    }
}
