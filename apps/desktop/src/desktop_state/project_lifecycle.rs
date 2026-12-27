use super::workspace_state::WorkingDocument;
use super::{
    DesktopState, LoadedProject, descriptor_for_path, lock_unpoisoned, recovery_workspace_entries,
    workspace_entries,
};
use camino::{Utf8Path, Utf8PathBuf};
use donder_editor::dto::{
    AppSnapshot, GuiDocument, GuiDocumentRequest, ProjectHealth, SequenceAudio,
};
use donder_project_io::{ProjectCheckReport, ProjectSession};
use std::sync::Arc;

impl DesktopState {
    pub(super) fn load_working_copy(&self, root: &Utf8Path) -> AppSnapshot {
        self.record_playhead();
        self.stop_performing();
        if let Err(error) = self
            .devices
            .playback
            .stop_for_source(self.snapshot().project_epoch, None)
        {
            return self.device_transport_error(error);
        }
        self.checks.working_copy.invalidate_pending();
        let root = root.to_path_buf();
        self.set_devices_live(false);
        self.stop_live_output();
        self.invalidate_prepared_project();
        lock_unpoisoned(&self.gui_history).clear();
        let sources: Arc<donder_project_io::SharedSources> =
            match donder_project_io::project_source_texts(&root) {
                Ok(sources) => sources.into(),
                Err(error) => {
                    return self.snapshot_with_error(&error.to_string());
                }
            };
        // Open from a single captured source input, including project configuration.
        let report = {
            let mut cache = lock_unpoisoned(&self.checks.check_cache);
            *cache = Default::default();
            donder_project_io::check_editor_project(&root, &sources, &mut cache)
        };
        let valid_paths = report
            .recovery
            .documents
            .keys()
            .map(ToString::to_string)
            .collect();
        let restore = self
            .persistence
            .restore_for_project(root.as_str(), &valid_paths);
        let mut paths = restore
            .as_ref()
            .map(|value| value.session.tabs.clone())
            .unwrap_or_default();
        if paths.is_empty() {
            paths.push(donder_project_io::PROJECT_ROOT_FILE.into());
        }
        let mut documents = sources
            .iter()
            .map(|(path, text)| (path.clone(), WorkingDocument::new(path, text.clone())))
            .collect::<std::collections::BTreeMap<_, _>>();
        for path in &paths {
            if !documents.contains_key(Utf8Path::new(path))
                && let Ok(text) = fs_err::read_to_string(root.join(path))
            {
                documents.insert(
                    Utf8PathBuf::from(path),
                    WorkingDocument::new(Utf8Path::new(path), text),
                );
            }
        }
        let tabs: Vec<_> = paths
            .into_iter()
            .map(Utf8PathBuf::from)
            .filter(|path| documents.contains_key(path))
            .collect();
        let active = restore
            .as_ref()
            .and_then(|value| value.session.active_file.clone())
            .filter(|path| tabs.contains(&Utf8PathBuf::from(path)))
            .or_else(|| tabs.first().map(ToString::to_string));
        {
            let mut workspace = lock_unpoisoned(&self.workspace);
            workspace.view.project_epoch += 1;
            workspace.mark_checking();
            workspace.view.project_root = Some(root.to_string());
            workspace.documents = documents;
            workspace.render_target = None;
            workspace.tabs = tabs;
            workspace.view.active_file = active;
            workspace.view.workspace_explorer = restore
                .as_ref()
                .map(|value| value.session.workspace_explorer.clone())
                .unwrap_or_default();
        }
        self.accept_check(&root, sources, report);
        self.start_filesystem_watcher(&root);
        if self.snapshot().project_health == ProjectHealth::Invalid {
            self.focus_first_diagnostic();
        }
        if let Some(restore) = restore.filter(|restore| !restore.stale_tabs.is_empty()) {
            self.update_snapshot(|snapshot| {
                snapshot.status = format!("Skipped missing tabs: {}", restore.stale_tabs.join(", "))
            });
        }
        self.snapshot()
    }

    pub(super) fn apply_analysis(&self, report: ProjectCheckReport) {
        let diagnostics = report.diagnostics.clone();
        let session = report.session.map(Arc::new);
        let entries = session.as_ref().map_or_else(
            || recovery_workspace_entries(&report.recovery),
            |session| workspace_entries(session),
        );
        let conflicted = lock_unpoisoned(&self.workspace)
            .documents
            .values()
            .any(|doc| {
                doc.buffer.external_state != donder_editor::dto::BufferExternalState::Current
            });
        let session = session.filter(|_| !conflicted);
        let active = self.snapshot().active_file;
        let descriptor = session.as_ref().and_then(|session| {
            active
                .as_deref()
                .and_then(|path| descriptor_for_path(session, Utf8Path::new(path)))
        });
        {
            let mut workspace = lock_unpoisoned(&self.workspace);
            workspace.typed_revision = session.as_ref().map(|_| workspace.view.project_revision);
            workspace.project = match &session {
                Some(session) => LoadedProject::Ready(Arc::clone(session)),
                None => LoadedProject::Invalid,
            };
        }
        if session.is_none() {
            self.invalidate_prepared_project();
        }
        let deferred = session.as_ref().map_or(0, |s| s.deferred_sequences().len());
        self.update_snapshot(|snapshot| {
            snapshot.project_health = if session.is_some() {
                ProjectHealth::Ready
            } else {
                ProjectHealth::Invalid
            };
            snapshot.project_entries = entries;
            snapshot.active_document_descriptor = descriptor;
            snapshot.diagnostics = diagnostics;
            snapshot.status = if deferred > 0 {
                format!("{deferred} sequences will be checked when opened")
            } else if session.is_some() {
                "Project checked".into()
            } else {
                "Fix the project errors in Text to use GUI editing".into()
            };
            if session.is_none() {
                super::show_problems(&mut snapshot.settings, &mut snapshot.workspace_layout);
            }
        });
        if let Some(session) = session {
            self.schedule_derivations(&session);
            self.schedule_render_refresh(session);
        }
    }

    /// Authoring is locked. Loading is not an edit: keep the revision,
    /// history and any in-flight playback of other admitted shows.
    pub(super) fn load_for_path(&self, path: &Utf8Path) -> Result<(), String> {
        if let Some(session) = self.project_session()
            && session.is_deferred(path)
        {
            self.load_bodies(&session, &[path.to_owned()])?;
        }
        Ok(())
    }

    /// A structural change can touch references in any sequence.
    pub(super) fn complete_project(&self) -> Result<Arc<ProjectSession>, String> {
        let session = self.project_session().ok_or("No project is loaded.")?;
        let paths = session.deferred_sequences().cloned().collect::<Vec<_>>();
        if paths.is_empty() {
            return Ok(session);
        }
        self.load_bodies(&session, &paths)
    }

    fn load_bodies(
        &self,
        current: &ProjectSession,
        paths: &[Utf8PathBuf],
    ) -> Result<Arc<ProjectSession>, String> {
        let mut candidate = current.clone();
        let result = candidate.load_sequences(paths);
        let failed = result.is_err();
        let diagnostics = result.unwrap_or_else(|errors| errors);
        // A failed body must continue to be checked until it is fixed.
        let mut cache = lock_unpoisoned(&self.checks.check_cache);
        for path in paths {
            cache.request_document(path);
        }
        drop(cache);
        let session = Arc::new(candidate);
        {
            let mut workspace = lock_unpoisoned(&self.workspace);
            if failed {
                workspace.typed_revision = None;
                workspace.project = LoadedProject::Invalid;
            } else {
                workspace.project = LoadedProject::Ready(Arc::clone(&session));
            }
        }
        if failed {
            self.invalidate_prepared_project();
            lock_unpoisoned(&self.pending_gui_edit).take();
        }
        let has_diagnostics = !diagnostics.is_empty();
        let snapshot = self.update_snapshot(|snapshot| {
            for diagnostic in diagnostics {
                if !snapshot.diagnostics.contains(&diagnostic) {
                    snapshot.diagnostics.push(diagnostic);
                }
            }
            if failed {
                snapshot.active_document_descriptor = None;
                snapshot.project_health = ProjectHealth::Invalid;
                super::show_problems(&mut snapshot.settings, &mut snapshot.workspace_layout);
                snapshot.status = "Fix the sequence errors in Text to use GUI editing".into();
            } else {
                let remaining = session.deferred_sequences().len();
                snapshot.status = if remaining == 0 {
                    "Project checked".into()
                } else {
                    format!("{remaining} sequences will be checked when opened")
                };
            }
        });
        if has_diagnostics && let Some(check) = lock_unpoisoned(&self.checks.project_check).as_mut()
        {
            Arc::make_mut(check).set_diagnostics(&snapshot.diagnostics);
        }
        if failed {
            return Err(snapshot.status);
        }
        self.schedule_derivations(&session);
        Ok(session)
    }

    pub(super) fn focus_first_diagnostic(&self) {
        let snapshot = self.snapshot();
        if let Some(diagnostic) = snapshot.diagnostics.iter().find(|item| {
            matches!(
                item.severity,
                donder_project_io::IoDiagnosticSeverity::Error
            )
        }) {
            let path = Utf8Path::new(&diagnostic.path);
            let relative = snapshot
                .project_root
                .as_ref()
                .and_then(|root| path.strip_prefix(root).ok())
                .unwrap_or(path);
            self.open_file_path(relative.as_str());
        }
    }

    pub(super) fn project_session(&self) -> Option<Arc<ProjectSession>> {
        let workspace = lock_unpoisoned(&self.workspace);
        if workspace.typed_revision != Some(workspace.view.project_revision) {
            return None;
        }
        match &workspace.project {
            LoadedProject::Ready(session) => Some(Arc::clone(session)),
            _ => None,
        }
    }

    pub(super) fn project_root_path(&self) -> Option<Utf8PathBuf> {
        lock_unpoisoned(&self.workspace)
            .view
            .project_root
            .as_ref()
            .map(Utf8PathBuf::from)
    }

    pub(super) fn project_revision(&self) -> u64 {
        self.snapshot().project_revision.into()
    }
    pub(super) fn resolve_sequence_audio(
        &self,
        request: &GuiDocumentRequest,
    ) -> Option<SequenceAudio> {
        let project = self.project_session();
        match donder_editor::project_gui_document(project.as_deref(), request) {
            GuiDocument::Sequence { document } => document.audio,
            _ => None,
        }
    }

    pub(super) fn resolve_sequence_id(
        &self,
        request: &GuiDocumentRequest,
    ) -> Option<donder_model::SequenceId> {
        if request.project_revision != self.snapshot().project_revision {
            return None;
        }
        let project = self.project_session()?;
        let resolved = donder_editor::resolve_request(&project, request).ok()?;
        donder_model::SequenceId::try_from(resolved.object).ok()
    }
}
