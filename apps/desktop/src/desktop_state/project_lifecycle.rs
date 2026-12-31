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
        self.load_project_usage_cache(&root);
        lock_unpoisoned(&self.gui_history).clear();
        let sources: Arc<donder_project_io::SharedSources> =
            match donder_project_io::project_editor_source_texts(&root) {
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
        let documents = sources
            .iter()
            .map(|(path, text)| (path.clone(), WorkingDocument::new(path, text.clone())))
            .collect::<std::collections::BTreeMap<_, _>>();
        let mut tabs: Vec<_> = paths
            .into_iter()
            .map(Utf8PathBuf::from)
            .filter(|path| {
                documents.contains_key(path)
                    || super::absolute_root_path(&root, path)
                        .is_some_and(|absolute| absolute.is_file())
            })
            .collect();
        let active = restore
            .as_ref()
            .and_then(|value| value.session.active_file.clone())
            .filter(|path| tabs.contains(&Utf8PathBuf::from(path)))
            .or_else(|| tabs.first().map(ToString::to_string));
        let is_text_mode = matches!(
            lock_unpoisoned(&self.workspace)
                .view
                .settings
                .editor_view_mode,
            donder_editor::dto::EditorViewMode::Text
        );
        // GUI mode has no tab strip; keep only the restored active document so
        // previously visited files do not accumulate across sessions.
        if !is_text_mode {
            tabs.retain(|path| active.as_deref() == Some(path.as_str()));
        }
        let mut documents = documents;
        if let Some(active_path) = active.as_deref().map(Utf8Path::new)
            && !documents.contains_key(active_path)
            && (is_text_mode
                || donder_project_io::source_document_format(active_path)
                    != donder_project_io::SourceDocumentFormat::Data)
            && let Ok(text) = fs_err::read_to_string(root.join(active_path))
        {
            documents.insert(
                active_path.to_path_buf(),
                WorkingDocument::new(active_path, text),
            );
        }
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
        let current = self.snapshot();
        if current.project_health == ProjectHealth::Invalid
            && matches!(
                current.settings.editor_view_mode,
                donder_editor::dto::EditorViewMode::Text
            )
        {
            self.focus_first_diagnostic();
        }
        if let Some(restore) = restore.filter(|restore| !restore.stale_tabs.is_empty()) {
            self.update_snapshot(|snapshot| {
                snapshot.status = format!("Skipped missing tabs: {}", restore.stale_tabs.join(", "))
            });
        }
        crate::memory::reclaim_allocator_memory();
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
        let deferred_report = self.refresh_deferred_usage(session.as_deref());
        let mut diagnostics = diagnostics;
        if let Some(session) = &session {
            super::repair::merge_deferred_diagnostics(
                &mut diagnostics,
                session,
                deferred_report.diagnostics(),
            );
        }
        let script_impact = self.compute_script_impact(session.as_deref(), active.as_deref());
        let deferred_broken = deferred_report.issues.len();
        let quarantined = session.as_ref().map_or(0, |s| s.quarantined().len());
        let snapshot = self.update_snapshot(|snapshot| {
            snapshot.project_health = if session.is_some() {
                ProjectHealth::Ready
            } else {
                ProjectHealth::Invalid
            };
            snapshot.project_entries = entries;
            snapshot.active_document_descriptor = descriptor;
            snapshot.script_impact = script_impact;
            snapshot.diagnostics = diagnostics;
            snapshot.status = if quarantined > 0 {
                if quarantined == 1 {
                    "1 file has errors and was isolated".into()
                } else {
                    format!("{quarantined} files have errors and were isolated")
                }
            } else if deferred_broken > 0 {
                if deferred_broken == 1 {
                    "1 sequence needs repair".into()
                } else {
                    format!("{deferred_broken} sequences need repair")
                }
            } else if session.is_some() {
                "Project checked".into()
            } else {
                "Project has errors that need repair".into()
            };
            if session.is_none() {
                super::show_problems(&mut snapshot.settings, &mut snapshot.workspace_layout);
            }
        });
        if let Some(check) = lock_unpoisoned(&self.checks.project_check).as_mut() {
            Arc::make_mut(check).set_diagnostics(&snapshot.diagnostics);
        }
        if let Some(session) = session {
            if let Some(root) = self.project_root_path() {
                self.schedule_usage_scan(&root, snapshot.project_epoch, &session);
            }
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
        let (failed_paths, diagnostics) = candidate.load_sequences_quarantining(paths);
        let failed = !failed_paths.is_empty();
        // A failed body must continue to be checked until it is fixed.
        let mut cache = lock_unpoisoned(&self.checks.check_cache);
        for path in paths {
            cache.request_document(path);
        }
        drop(cache);
        let session = Arc::new(candidate);
        let entries = workspace_entries(&session);
        let active = self.snapshot().active_file;
        let descriptor = active
            .as_deref()
            .and_then(|path| descriptor_for_path(&session, Utf8Path::new(path)));
        {
            let mut workspace = lock_unpoisoned(&self.workspace);
            workspace.project = LoadedProject::Ready(Arc::clone(&session));
        }
        if failed {
            lock_unpoisoned(&self.pending_gui_edit).take();
        }
        let deferred_report = self.refresh_deferred_usage(Some(&session));
        let script_impact = self.compute_script_impact(Some(&session), active.as_deref());
        let has_diagnostics = !diagnostics.is_empty();
        let snapshot = self.update_snapshot(|snapshot| {
            // Drop any summary diagnostics that were synthesized while these paths were deferred.
            snapshot
                .diagnostics
                .retain(|diag| !(paths.contains(&diag.path) && diag.range.is_none()));
            for diagnostic in diagnostics {
                if !snapshot.diagnostics.contains(&diagnostic) {
                    snapshot.diagnostics.push(diagnostic);
                }
            }
            super::repair::merge_deferred_diagnostics(
                &mut snapshot.diagnostics,
                &session,
                deferred_report.diagnostics(),
            );
            snapshot.project_entries = entries;
            snapshot.active_document_descriptor = descriptor;
            snapshot.script_impact = script_impact;
            let quarantined = session.quarantined().len();
            let deferred_broken = deferred_report.issues.len();
            snapshot.status = if quarantined > 0 {
                if quarantined == 1 {
                    "1 file has errors and was isolated".into()
                } else {
                    format!("{quarantined} files have errors and were isolated")
                }
            } else if deferred_broken > 0 {
                if deferred_broken == 1 {
                    "1 sequence needs repair".into()
                } else {
                    format!("{deferred_broken} sequences need repair")
                }
            } else {
                "Project checked".into()
            };
            if failed {
                super::show_problems(&mut snapshot.settings, &mut snapshot.workspace_layout);
            }
        });
        if let Some(check) = lock_unpoisoned(&self.checks.project_check).as_mut() {
            let check = Arc::make_mut(check);
            check.set_session(Some(Arc::clone(&session)));
            if has_diagnostics {
                check.set_diagnostics(&snapshot.diagnostics);
            }
        }
        self.schedule_derivations(&session);
        crate::memory::reclaim_allocator_memory();
        if failed {
            return Err("This sequence has errors and was isolated. Repair it in Text.".into());
        }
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
