use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use camino::{Utf8Path, Utf8PathBuf};
use donder_project_io::{ProjectCheckReport, ProjectSession, SharedSources, SourceTextWrite};

use super::workspace_state::WorkingDocument;
use super::{DesktopState, LoadedProject, absolute_root_path, lock_unpoisoned};
use crate::state_tasks::WorkingCopyPayload;
use donder_editor::dto::{
    AppSnapshot, BufferExternalState, DocumentSaveState, DocumentText, DocumentTextEdit,
    DocumentTextEdits, DocumentUpdate, EditorBuffer, ExternalConflictDecision, ProjectHealth,
};

/// A rewrite of one document's text.
pub(super) type DocumentChange = Box<dyn FnOnce(&str) -> Result<String, String>>;

/// One edit replacing the whole text: a range past the last line ends at the
/// text's end.
#[cfg(test)]
pub(crate) fn whole_text(text: impl Into<String>) -> Vec<Vec<DocumentTextEdit>> {
    let position = |line| donder_editor::dto::TextPosition { line, character: 0 };
    vec![vec![DocumentTextEdit {
        range: donder_editor::dto::TextRange {
            start: position(0),
            end: position(u32::MAX),
        },
        text: text.into(),
    }]]
}

/// Edits as the language server applies them.
fn language_server_edits(edits: &[DocumentTextEdit]) -> Vec<lsp_types::TextEdit> {
    let position = |position: &donder_editor::dto::TextPosition| {
        lsp_types::Position::new(position.line, position.character)
    };
    edits
        .iter()
        .map(|edit| lsp_types::TextEdit {
            range: lsp_types::Range::new(position(&edit.range.start), position(&edit.range.end)),
            new_text: edit.text.clone(),
        })
        .collect()
}

/// Retain invalid UTF-8 too, so a conflicting external write can still be
/// compared byte-for-byte before the user chooses how to resolve it.
#[derive(Clone, PartialEq)]
pub(super) enum DiskContents {
    Text(Arc<String>),
    Invalid(Vec<u8>),
}

impl std::ops::Deref for DiskContents {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Invalid(bytes) => bytes,
        }
    }
}

impl WorkingDocument {
    pub(super) fn new(path: &Utf8Path, text: impl Into<Arc<String>>) -> Self {
        let text = text.into();
        Self {
            observed: Some(DiskContents::Text(Arc::clone(&text))),
            buffer: EditorBuffer {
                path: path.to_string(),
                name: path.file_name().unwrap_or(path.as_str()).to_string(),
                syntax: donder_project_io::source_document_format(path).into(),
                text,
                dirty: false,
                document_revision: 0,
                saved_revision: 0,
                save_state: DocumentSaveState::Saved,
                external_state: BufferExternalState::Current,
            },
        }
    }

    pub(super) fn edit(&mut self, text: String) {
        if *self.buffer.text == text {
            return;
        }
        self.buffer.document_revision += 1;
        self.buffer.text = Arc::new(text);
        self.buffer.dirty = self.observed.as_deref() != Some(self.buffer.text.as_bytes());
        if !self.buffer.dirty {
            self.buffer.saved_revision = self.buffer.document_revision;
        }
        self.buffer.save_state = if self.buffer.external_state != BufferExternalState::Current {
            DocumentSaveState::Conflict
        } else if self.buffer.dirty {
            DocumentSaveState::Dirty
        } else {
            DocumentSaveState::Saved
        };
    }
}

impl DesktopState {
    /// Source commands share the text editor's working copy and autosave policy.
    /// Hold the authoring gate across validation so a newer edit cannot be lost.
    pub(crate) fn source_command(
        &self,
        command: donder_editor::source_commands::Command,
    ) -> Result<serde_json::Value, String> {
        use donder_editor::source_commands::{Outcome, revision};
        use donder_project_io::{agent_sources, check_shared_project, check_source_path};
        use serde_json::json;
        let _authoring = self.settled_authoring();
        let root = self.project_root_path().ok_or("Open a project first.")?;
        let mut sources = agent_sources(&root)?;
        {
            let workspace = lock_unpoisoned(&self.workspace);
            for (path, doc) in &workspace.documents {
                check_source_path(&root, path)?;
                sources.insert(path.clone(), Arc::clone(&doc.buffer.text));
            }
        }
        let candidate = match command.run(&sources)? {
            Outcome::Result(result) => return Ok(result),
            Outcome::Check => {
                let report = check_shared_project(&root, &sources, &mut Default::default());
                return Ok(
                    json!({"revision":revision(&sources),"valid":report.session.is_some(),"diagnostics":report.diagnostics}),
                );
            }
            Outcome::Validate(candidate) => candidate,
        };
        let mut changes = Vec::new();
        for (path, text) in &candidate {
            if sources.get(path) == Some(text) {
                continue;
            }
            check_source_path(&root, path)?;
            let mut document =
                WorkingDocument::new(path, sources.get(path).cloned().unwrap_or_default());
            if !sources.contains_key(path) {
                document.observed = None;
            }
            changes.push((path.clone(), document, text.as_ref().clone()));
        }
        let report = check_shared_project(&root, &candidate, &mut Default::default());
        if report.session.is_none() {
            return Err(report
                .diagnostics
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"));
        }
        {
            let mut workspace = lock_unpoisoned(&self.workspace);
            for (path, document, text) in changes {
                if !workspace.tabs.contains(&path) {
                    workspace.tabs.push(path.clone());
                }
                workspace
                    .documents
                    .entry(path)
                    .or_insert(document)
                    .edit(text);
            }
            workspace.mark_checking();
        }
        self.recheck();
        self.update_snapshot(|snapshot| snapshot.status = "Checking project".into());
        Ok(json!({"revision":revision(&candidate),"diagnostics":report.diagnostics}))
    }

    /// Check the changed sources; history from the stale project no longer applies.
    pub(super) fn recheck(&self) {
        lock_unpoisoned(&self.gui_history).clear();
        self.invalidate_prepared_project();
        self.schedule_working_copy(false);
    }

    pub(super) fn settled_authoring(&self) -> std::sync::MutexGuard<'_, ()> {
        loop {
            self.checks.working_copy.finish_pending();
            let guard = lock_unpoisoned(&self.authoring);
            if self.checks.working_copy.is_idle() {
                return guard;
            }
            drop(guard);
        }
    }

    pub(crate) fn update_document(&self, update: DocumentUpdate) -> Result<AppSnapshot, String> {
        let _authoring = lock_unpoisoned(&self.authoring);
        let target = Utf8PathBuf::from(&update.path);
        let needs_load = {
            let workspace = lock_unpoisoned(&self.workspace);
            if workspace.view.project_epoch != update.project_epoch {
                return Err("The project changed before the text was received".into());
            }
            !workspace.documents.contains_key(&target)
                && (workspace.tabs.contains(&target)
                    || workspace.view.active_file.as_deref() == Some(update.path.as_str()))
        };
        if needs_load {
            self.ensure_document_loaded(&target)?;
        }
        {
            let mut workspace = lock_unpoisoned(&self.workspace);
            if workspace.view.project_epoch != update.project_epoch {
                return Err("The project changed before the text was received".into());
            }
            let document = workspace
                .documents
                .get_mut(target.as_path())
                .ok_or("Document is not open")?;
            if document.buffer.document_revision != update.expected_document_revision {
                return Err("The document changed before the edits were received".into());
            }
            let text =
                update
                    .changes
                    .iter()
                    .fold(document.buffer.text.as_ref().clone(), |text, batch| {
                        donder_language_server::apply_edits(&text, &language_server_edits(batch))
                    });
            if *document.buffer.text == text {
                return Ok(workspace.snapshot());
            }
            document.edit(text);
            workspace.mark_checking();
        }
        self.recheck();
        Ok(self.update_snapshot(|snapshot| snapshot.status = "Checking project".into()))
    }

    /// Apply language-server edits to project documents, loading any that are
    /// not open into unsaved buffers with tabs, as a rename across files does.
    pub(crate) fn apply_text_edits(
        &self,
        project_epoch: u32,
        edits: Vec<DocumentTextEdits>,
    ) -> Result<AppSnapshot, String> {
        let root = self.project_root_path().ok_or("No project is loaded.")?;
        let changes = edits
            .into_iter()
            .map(|document_edits| {
                let absolute = donder_language_server::uri_path(&document_edits.uri)
                    .ok_or("Edits name a document outside the project.")?;
                let relative = super::project_relative(&root, &absolute)
                    .ok_or("Edits name a document outside the project.")?;
                let edits = language_server_edits(&document_edits.edits);
                let change: DocumentChange =
                    Box::new(move |text| Ok(donder_language_server::apply_edits(text, &edits)));
                Ok((relative, change))
            })
            .collect::<Result<Vec<_>, String>>()?;
        self.change_documents(project_epoch, changes)
    }

    /// Import an unreferenced document from the project root, as the
    /// diagnostic on it proposes.
    pub(crate) fn include_document(
        &self,
        project_epoch: u32,
        inclusion: donder_project_io::Inclusion,
    ) -> Result<AppSnapshot, String> {
        let change: DocumentChange =
            Box::new(move |text| donder_project_io::include_document(text, &inclusion));
        self.change_documents(
            project_epoch,
            vec![(donder_project_io::PROJECT_ROOT_FILE.into(), change)],
        )
    }

    /// Rewrite project documents' text, loading any that are not open into
    /// unsaved buffers with tabs.
    fn change_documents(
        &self,
        project_epoch: u32,
        changes: Vec<(Utf8PathBuf, DocumentChange)>,
    ) -> Result<AppSnapshot, String> {
        let _authoring = lock_unpoisoned(&self.authoring);
        self.change_documents_locked(project_epoch, changes, "Checking project")
    }

    /// Rewrite project documents' text while the caller already holds `authoring`.
    pub(super) fn change_documents_locked(
        &self,
        project_epoch: u32,
        changes: Vec<(Utf8PathBuf, DocumentChange)>,
        status: &str,
    ) -> Result<AppSnapshot, String> {
        let root = self.project_root_path().ok_or("No project is loaded.")?;
        {
            let mut workspace = lock_unpoisoned(&self.workspace);
            if workspace.view.project_epoch != project_epoch {
                return Err("The project changed before the edits were received".into());
            }
            for (relative, change) in changes {
                if !workspace.documents.contains_key(&relative) {
                    let text = fs_err::read_to_string(root.join(&relative))
                        .map_err(|error| format!("{relative}: {error}"))?;
                    workspace
                        .documents
                        .insert(relative.clone(), WorkingDocument::new(&relative, text));
                }
                if !workspace.tabs.contains(&relative) {
                    workspace.tabs.push(relative.clone());
                }
                let document = workspace
                    .documents
                    .get_mut(&relative)
                    .ok_or("Document is not open")?;
                let text = change(&document.buffer.text)?;
                document.edit(text);
            }
            workspace.mark_checking();
        }
        self.recheck();
        Ok(self.update_snapshot(|snapshot| snapshot.status = status.into()))
    }

    /// An open document's working text, for an editor that shows it.
    pub(crate) fn document_text(
        &self,
        project_epoch: u32,
        path: &str,
    ) -> Result<DocumentText, String> {
        let target = Utf8PathBuf::from(path);
        let needs_load = {
            let workspace = lock_unpoisoned(&self.workspace);
            if workspace.view.project_epoch != project_epoch {
                return Err("The project changed before the text was read".into());
            }
            !workspace.documents.contains_key(&target)
                && (workspace.tabs.contains(&target)
                    || workspace.view.active_file.as_deref() == Some(path))
        };
        if needs_load {
            self.ensure_document_loaded(&target)?;
        }
        let workspace = lock_unpoisoned(&self.workspace);
        if workspace.view.project_epoch != project_epoch {
            return Err("The project changed before the text was read".into());
        }
        let document = workspace
            .documents
            .get(target.as_path())
            .ok_or("Document is not open")?;
        Ok(DocumentText {
            document_revision: document.buffer.document_revision,
            text: document.buffer.text.as_ref().clone(),
        })
    }

    /// The latest project check, for the language server.
    pub(crate) fn project_check(&self) -> Option<Arc<donder_language_server::ProjectCheck>> {
        lock_unpoisoned(&self.checks.project_check).clone()
    }

    /// Keep a check's diagnostics, index and texts for the language server,
    /// then apply it.
    pub(super) fn accept_check(
        &self,
        root: &Utf8Path,
        sources: Arc<SharedSources>,
        mut report: ProjectCheckReport,
    ) {
        // A restored active tab (or a tab selected during a background
        // check) must already have a body when the GUI sees Ready.
        if let Some(session) = &mut report.session {
            let paths = self.visible_deferred(session);
            if !paths.is_empty() {
                let mut cache = lock_unpoisoned(&self.checks.check_cache);
                for path in &paths {
                    cache.request_document(path);
                }
                drop(cache);
                let (_, loaded_diagnostics) = session.load_sequences_quarantining(&paths);
                report.diagnostics.extend(loaded_diagnostics);
            }
        }
        let check = donder_language_server::ProjectCheck::new(
            root,
            sources,
            report.diagnostics.clone(),
            std::mem::take(&mut report.index),
            report.session.clone().map(Arc::new),
        );
        *lock_unpoisoned(&self.checks.project_check) = Some(Arc::new(check));
        self.apply_analysis(report);
    }

    /// The working text of the active document.
    #[cfg(test)]
    pub(crate) fn active_working_text(&self) -> String {
        let path = self.snapshot().active_file.expect("a document is active");
        self.working_text(Utf8Path::new(&path))
            .expect("the active document is open")
    }

    pub(crate) fn has_working_text(&self, path: &Utf8Path) -> bool {
        let root = {
            let workspace = lock_unpoisoned(&self.workspace);
            if workspace.documents.contains_key(path) {
                return true;
            }
            workspace.view.project_root.as_ref().map(Utf8PathBuf::from)
        };
        let Some(root) = root else {
            return false;
        };
        super::absolute_root_path(&root, path).is_some_and(|absolute| absolute.is_file())
    }

    pub(crate) fn working_text(&self, path: &Utf8Path) -> Option<String> {
        let root = {
            let workspace = lock_unpoisoned(&self.workspace);
            if let Some(document) = workspace.documents.get(path) {
                return Some(document.buffer.text.as_ref().clone());
            }
            workspace.view.project_root.as_ref().map(Utf8PathBuf::from)
        };
        let root = root?;
        let absolute = super::absolute_root_path(&root, path)?;
        fs_err::read_to_string(absolute).ok()
    }

    pub(super) fn invalidate_prepared_project(&self) {
        self.checks.render_refresh.invalidate_pending();
        self.stop_live_output();
        *lock_unpoisoned(&self.playback.sequence) = None;
    }

    pub(super) fn schedule_working_copy(&self, save: bool) {
        let request = {
            let workspace = lock_unpoisoned(&self.workspace);
            let Some(root) = workspace.view.project_root.as_ref() else {
                return;
            };
            WorkingCopyPayload {
                root: Utf8PathBuf::from(root),
                epoch: workspace.view.project_epoch,
                revision: workspace.view.project_revision,
                sources: if matches!(workspace.project, LoadedProject::Ready(_)) {
                    Arc::default()
                } else {
                    Arc::new(
                        workspace
                            .documents
                            .iter()
                            .map(|(path, doc)| (path.clone(), doc.buffer.text.clone()))
                            .collect(),
                    )
                },
                typed: match &workspace.project {
                    LoadedProject::Ready(session) => Some(Arc::clone(session)),
                    _ => None,
                },
                save,
                autosave_generation: self.autosave_generation.load(Ordering::Acquire),
            }
        };
        self.checks.working_copy.schedule(request);
    }

    pub(super) fn complete_working_copy(
        &self,
        request: WorkingCopyPayload,
        report: Option<ProjectCheckReport>,
    ) {
        let had_report = report.is_some();
        {
            let report = report;
            let _authoring = lock_unpoisoned(&self.authoring);
            let current = self.snapshot();
            if current.project_epoch == request.epoch
                && current.project_revision == request.revision
            {
                if let Some(report) = report {
                    self.accept_check(&request.root, Arc::clone(&request.sources), report);
                }
                if request.save
                    || (current.settings.autosave_project_edits
                        && request.autosave_generation
                            == self.autosave_generation.load(Ordering::Acquire))
                {
                    let _ = self.write_working_sources();
                }
                self.update_snapshot(|_| {});
            }
        }
        if had_report {
            crate::memory::reclaim_allocator_memory();
        }
    }

    /// The caller owns the authoring gate. An accepted revision cannot change
    /// between disk preconditions, the write, and the saved acknowledgement.
    pub(super) fn write_working_sources(&self) -> Result<(), String> {
        let _filesystem = lock_unpoisoned(&self.filesystem);
        let (root, writes) = {
            let mut workspace = lock_unpoisoned(&self.workspace);
            let root = Utf8PathBuf::from(
                workspace
                    .view
                    .project_root
                    .as_ref()
                    .ok_or("No project is open")?,
            );
            let mut writes = BTreeMap::new();
            for (path, document) in &mut workspace.documents {
                if !document.buffer.dirty {
                    continue;
                }
                let actual = match read_disk(&root.join(path)) {
                    Ok(actual) => actual,
                    Err(message) => {
                        document.buffer.save_state = DocumentSaveState::Failed {
                            message: message.clone(),
                        };
                        return Err(message);
                    }
                };
                if actual != document.observed
                    || document.buffer.external_state != BufferExternalState::Current
                {
                    document.buffer.external_state = if actual.is_some() {
                        BufferExternalState::ChangedOnDisk
                    } else {
                        BufferExternalState::DeletedOnDisk
                    };
                    document.observed = actual;
                    document.buffer.save_state = DocumentSaveState::Conflict;
                    let message = format!("Resolve the external conflict in {path} before saving");
                    workspace.typed_revision = None;
                    workspace.project = LoadedProject::Invalid;
                    workspace.view.project_health = ProjectHealth::Invalid;
                    workspace.view.active_document_descriptor = None;
                    let view = &mut workspace.view;
                    super::show_problems(&mut view.settings, &mut view.workspace_layout);
                    drop(workspace);
                    self.invalidate_prepared_project();
                    self.update_snapshot(|snapshot| snapshot.status.clone_from(&message));
                    return Err(message);
                }
                writes.insert(
                    path.clone(),
                    SourceTextWrite {
                        text: document.buffer.text.as_ref().clone(),
                        expected: document.observed.as_deref().map(<[u8]>::to_vec),
                    },
                );
            }
            for path in writes.keys() {
                if let Some(document) = workspace.documents.get_mut(path) {
                    document.buffer.save_state = DocumentSaveState::Saving;
                }
            }
            (root, writes)
        };
        let result = donder_project_io::write_source_texts(&root, &writes)
            .map_err(|error| error.to_string());
        let mut workspace = lock_unpoisoned(&self.workspace);
        for path in writes.keys() {
            let Some(document) = workspace.documents.get_mut(path) else {
                continue;
            };
            match &result {
                Ok(_) => {
                    document.observed = Some(DiskContents::Text(Arc::clone(&document.buffer.text)));
                    document.buffer.saved_revision = document.buffer.document_revision;
                    document.buffer.dirty = false;
                    document.buffer.save_state = DocumentSaveState::Saved;
                    document.buffer.external_state = BufferExternalState::Current;
                }
                Err(message) => {
                    document.buffer.save_state = DocumentSaveState::Failed {
                        message: message.clone(),
                    }
                }
            }
        }
        if let Err(message) = &result {
            workspace.view.status = format!("Save failed: {message}");
        }
        result.map(|_| ())
    }

    pub(crate) fn save_all(&self) -> Result<AppSnapshot, String> {
        let _authoring = self.settled_authoring();
        let result = self.write_working_sources();
        let snapshot = self.update_snapshot(|snapshot| {
            snapshot.status = match &result {
                Ok(()) => "Saved all files".into(),
                Err(error) => format!("Save failed: {error}"),
            };
        });
        result.map(|_| snapshot)
    }

    fn visible_deferred(&self, session: &ProjectSession) -> Vec<Utf8PathBuf> {
        let workspace = lock_unpoisoned(&self.workspace);
        let active = workspace.view.active_file.as_deref().map(Utf8Path::new);
        let rendered = workspace
            .render_target
            .as_ref()
            .map(|target| target.sequence.document());
        [active, rendered]
            .into_iter()
            .flatten()
            .filter(|path| session.is_deferred(path))
            .map(Utf8Path::to_owned)
            .collect()
    }

    pub(super) fn accept_gui_sources(
        &self,
        mut session: Arc<ProjectSession>,
        texts: BTreeMap<String, String>,
        status: &str,
        undo: Option<crate::state_tasks::GuiHistoryEntry>,
    ) -> Result<AppSnapshot, String> {
        // Undo can restore a snapshot from before another show was opened.
        let paths = self.visible_deferred(&session);
        if !paths.is_empty() {
            let _ = Arc::make_mut(&mut session).load_sequences_quarantining(&paths);
        }
        let mut new_documents = BTreeMap::new();
        {
            let workspace = lock_unpoisoned(&self.workspace);
            for path in texts.keys() {
                let path = Utf8PathBuf::from(path);
                if !workspace.documents.contains_key(&path) {
                    let mut document = WorkingDocument::new(&path, String::new());
                    document.observed = read_disk(&session.source().project_root().join(&path))?;
                    new_documents.insert(path, document);
                }
            }
        }
        {
            let mut workspace = lock_unpoisoned(&self.workspace);
            // Publish the history state with this revision. All fallible
            // preflight work has completed, and no observer can see half an edit.
            if let Some(entry) = undo {
                lock_unpoisoned(&self.gui_history).push_undo(entry);
            }
            workspace.documents.extend(new_documents);
            for (path, text) in texts {
                let path = Utf8PathBuf::from(path);
                if let Some(document) = workspace.documents.get_mut(&path) {
                    document.edit(text);
                }
            }
            workspace.view.project_revision += 1;
            workspace.typed_revision = Some(workspace.view.project_revision);
            workspace.view.state_revision += 1;
            workspace.project = LoadedProject::Ready(Arc::clone(&session));
            workspace.view.project_health = ProjectHealth::Ready;
        }
        let entries = super::workspace_entries(&session);
        let descriptor = self
            .snapshot()
            .active_file
            .as_deref()
            .and_then(|path| super::descriptor_for_path(&session, Utf8Path::new(path)));
        self.invalidate_prepared_project();
        let performed = Arc::clone(&session);
        self.schedule_derivations(&session);
        self.schedule_render_refresh(session);
        self.schedule_working_copy(false);
        self.update_snapshot(|snapshot| {
            snapshot.project_entries = entries;
            snapshot.active_document_descriptor = descriptor;
            snapshot.status = status.into();
        });
        // A console being performed follows the edit.
        self.rearm_performance(&performed);
        Ok(self.snapshot())
    }

    pub(crate) fn reconcile_external_files(&self) -> Result<AppSnapshot, String> {
        let _authoring = lock_unpoisoned(&self.authoring);
        self.reconcile_external_files_locked()
    }

    pub(super) fn reconcile_external_files_locked(&self) -> Result<AppSnapshot, String> {
        let Some(root) = self.project_root_path() else {
            return Ok(self.snapshot());
        };
        let disk_sources: Arc<SharedSources> =
            donder_project_io::project_editor_source_texts(&root)
                .map_err(|error| error.to_string())?
                .into();
        let mut changed = false;
        {
            let mut workspace = lock_unpoisoned(&self.workspace);
            let mut deleted_clean = Vec::new();
            // Validate every observation before changing any working document.
            let observations = workspace
                .documents
                .iter()
                .map(|(path, document)| {
                    let actual = if let Some(text) = disk_sources.get(path) {
                        Some(DiskContents::Text(Arc::clone(text)))
                    } else {
                        read_disk(&root.join(path))?
                    };
                    let text = if !document.buffer.dirty && actual != document.observed {
                        actual
                            .as_ref()
                            .map(|bytes| {
                                String::from_utf8(bytes.to_vec()).map_err(|error| error.to_string())
                            })
                            .transpose()?
                    } else {
                        None
                    };
                    Ok((path.clone(), actual, text))
                })
                .collect::<Result<Vec<_>, String>>()?;
            for (path, actual, text) in observations {
                let Some(document) = workspace.documents.get_mut(&path) else {
                    continue;
                };
                if actual == document.observed {
                    continue;
                }
                if actual.as_deref() == Some(document.buffer.text.as_bytes()) {
                    document.observed = actual;
                    document.buffer.dirty = false;
                    document.buffer.saved_revision = document.buffer.document_revision;
                    document.buffer.save_state = DocumentSaveState::Saved;
                    document.buffer.external_state = BufferExternalState::Current;
                } else if document.buffer.dirty {
                    document.buffer.external_state = if actual.is_some() {
                        BufferExternalState::ChangedOnDisk
                    } else {
                        BufferExternalState::DeletedOnDisk
                    };
                    document.observed = actual;
                    document.buffer.save_state = DocumentSaveState::Conflict;
                } else {
                    document.observed = actual.clone();
                    if let Some(text) = text {
                        document.buffer.external_state = BufferExternalState::Current;
                        document.edit(text);
                    } else {
                        deleted_clean.push(path.clone());
                    }
                }
                changed = true;
            }
            for path in deleted_clean {
                workspace.documents.remove(&path);
                workspace.tabs.retain(|tab| tab != &path);
                if workspace.view.active_file.as_deref() == Some(path.as_str()) {
                    workspace.view.active_file = workspace.tabs.first().map(ToString::to_string);
                }
            }
            for (path, text) in disk_sources.iter() {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    workspace.documents.entry(path.clone())
                {
                    entry.insert(WorkingDocument::new(path, Arc::clone(text)));
                    changed = true;
                }
            }
            if !changed && let LoadedProject::Ready(session) = &workspace.project {
                let deferred_paths: Vec<Utf8PathBuf> =
                    session.deferred_sequences().cloned().collect();
                if !deferred_paths.is_empty()
                    && lock_unpoisoned(&self.checks.usage_cache)
                        .has_disk_changes(&root, &deferred_paths)
                {
                    changed = true;
                }
            }
            if changed {
                workspace.mark_checking();
            }
        }
        if changed {
            self.recheck();
            Ok(self.update_snapshot(|snapshot| {
                snapshot.status = "Project files changed; checking project".into()
            }))
        } else {
            Ok(self.snapshot())
        }
    }

    pub(crate) fn resolve_external_conflict(
        &self,
        epoch: u32,
        path: String,
        revision: u32,
        decision: ExternalConflictDecision,
    ) -> Result<AppSnapshot, String> {
        let _authoring = self.settled_authoring();
        let mut workspace = lock_unpoisoned(&self.workspace);
        if workspace.view.project_epoch != epoch {
            return Err("The project changed".into());
        }
        let root = Utf8PathBuf::from(
            workspace
                .view
                .project_root
                .as_ref()
                .ok_or("No project is open")?,
        );
        let absolute =
            absolute_root_path(&root, Utf8Path::new(&path)).ok_or("Invalid source path")?;
        let document = workspace
            .documents
            .get_mut(Utf8Path::new(&path))
            .ok_or("Document is not open")?;
        if document.buffer.document_revision != revision {
            return Err("The document changed".into());
        }
        let disk = read_disk(&absolute)?;
        match decision {
            ExternalConflictDecision::Reload => {
                let bytes =
                    disk.ok_or("The file was deleted. Keep your working copy to recreate it.")?;
                let text = String::from_utf8(bytes.to_vec()).map_err(|error| error.to_string())?;
                document.observed = Some(bytes);
                document.edit(text);
                document.buffer.dirty = false;
                document.buffer.saved_revision = document.buffer.document_revision;
                document.buffer.save_state = DocumentSaveState::Saved;
            }
            ExternalConflictDecision::KeepWorkingCopy => {
                document.observed = disk;
                document.buffer.dirty =
                    document.observed.as_deref() != Some(document.buffer.text.as_bytes());
                document.buffer.save_state = if document.buffer.dirty {
                    DocumentSaveState::Dirty
                } else {
                    DocumentSaveState::Saved
                };
            }
        }
        document.buffer.external_state = BufferExternalState::Current;
        workspace.mark_checking();
        drop(workspace);
        self.recheck();
        Ok(self.update_snapshot(|_| {}))
    }
}

pub(super) fn read_disk(path: &Utf8Path) -> Result<Option<DiskContents>, String> {
    match fs_err::read(path) {
        Ok(bytes) => Ok(Some(match String::from_utf8(bytes) {
            Ok(text) => DiskContents::Text(Arc::new(text)),
            Err(error) => DiskContents::Invalid(error.into_bytes()),
        })),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{path}: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_foundation_tests::tests::starter_copy;
    use donder_editor::dto::EditorViewMode;
    use donder_editor::dto::{
        GuiDocument, GuiDocumentRequest, GuiEdit, GuiField, GuiSite, GuiValue, ProjectGuiEdit,
        TransitionDecision, TransitionRequest, TransitionResult, WorkspaceTransition,
    };
    const SEQUENCE: &str = "sequences/layer_test.data.donder";

    fn project() -> (tempfile::TempDir, Utf8PathBuf, DesktopState) {
        let (temporary, root) = starter_copy();
        let state = DesktopState::new(|_| {});
        state.open_project_path(root.as_str());
        *lock_unpoisoned(&state.watcher) = None;
        let mut settings = state.snapshot().settings;
        settings.autosave_project_edits = false;
        state.update_app_settings(settings);
        state.open_file_path(SEQUENCE);
        (temporary, root, state)
    }

    fn edit(state: &DesktopState, text: String) -> AppSnapshot {
        let snapshot = state.snapshot();
        let buffer = snapshot
            .tabs
            .iter()
            .find(|buffer| buffer.path == SEQUENCE)
            .unwrap();
        state
            .update_document(DocumentUpdate {
                project_epoch: snapshot.project_epoch,
                path: SEQUENCE.into(),
                expected_document_revision: buffer.document_revision,
                changes: whole_text(text),
            })
            .unwrap()
    }

    fn gui_request(state: &DesktopState) -> GuiDocumentRequest {
        GuiDocumentRequest {
            project_revision: state.snapshot().project_revision,
            path: SEQUENCE.into(),
            object_key: "layer_test".into(),
        }
    }

    fn transition(
        state: &DesktopState,
        action: WorkspaceTransition,
        decision: Option<TransitionDecision>,
    ) -> Result<TransitionResult, String> {
        let snapshot = state.snapshot();
        state.request_transition(TransitionRequest {
            transition: action,
            project_epoch: snapshot.project_epoch,
            project_revision: snapshot.project_revision,
            decision,
        })
    }

    #[test]
    fn unsaved_text_is_the_gui_baseline_and_gui_edits_share_autosave() {
        let (_temporary, root, state) = project();
        let original = fs_err::read_to_string(root.join(SEQUENCE)).unwrap();
        edit(
            &state,
            original.replace("frame_rate: 144", "frame_rate: 90"),
        );
        state.set_editor_view_mode(EditorViewMode::Gui);
        assert_eq!(state.snapshot().project_health, ProjectHealth::Ready);
        assert_eq!(
            fs_err::read_to_string(root.join(SEQUENCE)).unwrap(),
            original
        );
        let request = gui_request(&state);
        let GuiDocument::Sequence { document } = state.get_gui_document(request.clone()).document
        else {
            panic!("GUI unavailable");
        };
        assert_eq!(document.frame_rate, 90.0);
        let result = state.apply_gui_edit(
            request,
            GuiEdit::put(
                GuiSite::object(GuiField::Duration),
                GuiValue::Seconds { seconds: 300.0 },
            ),
        );
        assert!(!matches!(result.document, GuiDocument::Blocked { .. }));
        let GuiDocument::Sequence { document } = &result.document else {
            panic!("The edit omitted the sequence projection");
        };
        assert_eq!(document.duration_seconds, 300.0);
        state.checks.working_copy.finish_pending();
        assert!(state.snapshot().active_buffer.unwrap().dirty);
        assert_eq!(
            fs_err::read_to_string(root.join(SEQUENCE)).unwrap(),
            original
        );
        let mut settings = state.snapshot().settings;
        settings.autosave_project_edits = true;
        state.update_app_settings(settings);
        state.checks.working_copy.finish_pending();
        let buffer = state.snapshot().active_buffer.unwrap();
        assert!(!buffer.dirty);
        assert_eq!(buffer.document_revision, buffer.saved_revision);
        assert_eq!(
            fs_err::read_to_string(root.join(SEQUENCE)).unwrap(),
            state.active_working_text()
        );
    }

    #[test]
    fn invalid_source_saves_raw_text_and_never_projects_a_previous_gui() {
        let (_temporary, root, state) = project();
        let previous = gui_request(&state);
        let mut settings = state.snapshot().settings;
        settings.autosave_project_edits = true;
        state.update_app_settings(settings);
        let invalid = "layer_test: [".to_string();
        edit(&state, invalid.clone());
        let snapshot = state.set_editor_view_mode(EditorViewMode::Gui);
        // Breaking one standalone sequence quarantines it while keeping the rest of the project healthy.
        assert_eq!(snapshot.project_health, ProjectHealth::Ready);
        assert!(
            state
                .project_session()
                .unwrap()
                .is_quarantined(Utf8Path::new(SEQUENCE))
        );
        assert!(matches!(
            state.get_gui_document(previous).document,
            GuiDocument::Blocked { .. }
        ));
        assert!(lock_unpoisoned(&state.playback.sequence).is_none());
        assert_eq!(
            fs_err::read_to_string(root.join(SEQUENCE)).unwrap(),
            invalid
        );
        assert!(
            !snapshot
                .tabs
                .iter()
                .find(|tab| tab.path == SEQUENCE)
                .unwrap()
                .dirty
        );
    }

    #[test]
    fn new_gui_documents_remain_unsaved_and_are_available_to_text_analysis() {
        let (_temporary, root, state) = project();
        let session = state.project_session().unwrap();
        let owner = session
            .source_identity(session.project().root().id.into())
            .unwrap();
        let project = GuiDocumentRequest {
            project_revision: state.snapshot().project_revision,
            path: owner.document().to_string(),
            object_key: owner.object().to_string(),
        };
        state.open_file_path(owner.document().as_str());
        let created = state.apply_gui_edit(
            project,
            GuiEdit::Project {
                edit: ProjectGuiEdit::AddConsole {
                    initial_color: "#38bdf8".into(),
                    name: "gui_console".into(),
                },
            },
        );
        assert!(matches!(created.document, GuiDocument::Project { .. }));
        let session = state.project_session().unwrap();
        let console = *session
            .project()
            .reusable::<donder_model::Console>()
            .keys()
            .last()
            .unwrap();
        let path = session
            .source_identity(console.into())
            .unwrap()
            .document()
            .to_string();
        let path = path.as_str();
        state.open_file_path(path);
        state.checks.working_copy.finish_pending();
        let snapshot = state.snapshot();
        assert_eq!(snapshot.project_health, ProjectHealth::Ready);
        assert!(
            snapshot
                .project_entries
                .iter()
                .any(|entry| entry.path == path)
        );
        assert!(!root.join(path).exists());
        let buffer = snapshot.active_buffer.unwrap();
        assert_eq!(buffer.path, path);
        state
            .update_document(DocumentUpdate {
                project_epoch: snapshot.project_epoch,
                path: path.into(),
                expected_document_revision: buffer.document_revision,
                changes: whole_text(
                    state
                        .active_working_text()
                        .replace("frame_rate: 100", "frame_rate: 30"),
                ),
            })
            .unwrap();
        state.checks.working_copy.finish_pending();
        assert_eq!(
            state.snapshot().project_health,
            ProjectHealth::Ready,
            "{:?}",
            state.snapshot().diagnostics
        );
        assert!(!root.join(path).exists());
        state.save_all().unwrap();
        assert!(
            donder_project_io::check_project(&root, &Default::default(), &mut Default::default())
                .session
                .is_some()
        );
    }

    #[test]
    fn source_and_epoch_guards_reject_old_commands_and_completion_results() {
        let (_temporary, root, state) = project();
        let initial = state.snapshot();
        let initial_text = state.active_working_text();
        let request = gui_request(&state);
        let old = WorkingCopyPayload {
            root: root.clone(),
            epoch: initial.project_epoch,
            revision: initial.project_revision,
            sources: donder_project_io::project_source_texts(&root)
                .unwrap()
                .into(),
            typed: None,
            save: true,
            autosave_generation: 0,
        };
        let report = crate::state_tasks::analyze_working_copy(&old, &mut Default::default());
        edit(&state, format!("{}\n# newest\n", initial_text));
        state.checks.working_copy.finish_pending();
        state.complete_working_copy(old, report);
        assert!(state.snapshot().active_buffer.as_ref().unwrap().dirty);
        assert_eq!(
            state.snapshot().project_revision,
            initial.project_revision + 1
        );
        let error = state.update_document(DocumentUpdate {
            project_epoch: initial.project_epoch,
            path: SEQUENCE.into(),
            expected_document_revision: 0,
            changes: whole_text("stale"),
        });
        assert!(error.is_err());
        let before = state.snapshot().state_revision;
        assert!(matches!(
            state
                .apply_gui_edit(
                    request,
                    GuiEdit::put(
                        GuiSite::object(GuiField::Duration),
                        GuiValue::Seconds { seconds: 100.0 },
                    )
                )
                .document,
            GuiDocument::Blocked { .. }
        ));
        assert_eq!(state.snapshot().state_revision, before);
        state.open_project_path(root.as_str());
        assert!(
            state
                .update_document(DocumentUpdate {
                    project_epoch: initial.project_epoch,
                    path: SEQUENCE.into(),
                    expected_document_revision: 0,
                    changes: whole_text("old project")
                })
                .is_err()
        );
    }

    #[test]
    fn navigation_and_save_all_preserve_latest_text() {
        let (_temporary, root, state) = project();
        let text = format!(
            "{}\n# latest before navigation\n",
            state.active_working_text()
        );
        edit(&state, text.clone());
        state.open_file_path(donder_project_io::PROJECT_ROOT_FILE);
        state.set_active_file_path(SEQUENCE);
        assert_eq!(state.active_working_text(), text);
        let snapshot = state.save_all().unwrap();
        assert_eq!(fs_err::read_to_string(root.join(SEQUENCE)).unwrap(), text);
        assert!(!snapshot.active_buffer.unwrap().dirty);
    }

    #[test]
    fn clean_external_changes_reload_and_dirty_changes_and_deletions_conflict() {
        let (_temporary, root, state) = project();
        let original = state.active_working_text();
        let external = format!("{original}\n# external\n");
        fs_err::write(root.join(SEQUENCE), &external).unwrap();
        state.reconcile_external_files().unwrap();
        state.checks.working_copy.finish_pending();
        assert_eq!(state.active_working_text(), external);
        let mine = format!("{original}\n# mine\n");
        edit(&state, mine.clone());
        state.checks.working_copy.finish_pending();
        fs_err::write(root.join(SEQUENCE), &original).unwrap();
        // No watcher event: the save boundary must still detect the conflict.
        assert!(state.save_all().is_err());
        let snapshot = state.snapshot();
        assert_eq!(
            snapshot.active_buffer.as_ref().unwrap().external_state,
            BufferExternalState::ChangedOnDisk
        );
        assert_eq!(state.active_working_text(), mine);
        fs_err::remove_file(root.join(SEQUENCE)).unwrap();
        state.reconcile_external_files().unwrap();
        assert_eq!(
            state.snapshot().active_buffer.unwrap().external_state,
            BufferExternalState::DeletedOnDisk
        );
        let snapshot = state.snapshot();
        state
            .resolve_external_conflict(
                snapshot.project_epoch,
                SEQUENCE.into(),
                snapshot.active_buffer.unwrap().document_revision,
                ExternalConflictDecision::KeepWorkingCopy,
            )
            .unwrap();
        state.save_all().unwrap();
        assert_eq!(fs_err::read_to_string(root.join(SEQUENCE)).unwrap(), mine);
    }

    #[test]
    fn every_destructive_transition_requires_a_decision_and_cancel_preserves_text() {
        let (_temporary, root, state) = project();
        let text = format!(
            "{}\n# must survive cancellation\n",
            state.active_working_text()
        );
        edit(&state, text.clone());
        for action in [
            WorkspaceTransition::CloseFile {
                path: SEQUENCE.into(),
            },
            WorkspaceTransition::ReloadFile {
                path: SEQUENCE.into(),
            },
            WorkspaceTransition::ReloadProject,
            WorkspaceTransition::OpenProject {
                path: root.to_string(),
            },
            WorkspaceTransition::CloseApplication,
        ] {
            assert!(matches!(
                transition(&state, action.clone(), None).unwrap(),
                TransitionResult::NeedsDecision { .. }
            ));
            assert!(matches!(
                transition(&state, action, Some(TransitionDecision::Cancel)).unwrap(),
                TransitionResult::Cancelled { .. }
            ));
            assert_eq!(state.active_working_text(), text);
        }
        assert!(matches!(
            transition(
                &state,
                WorkspaceTransition::CloseFile {
                    path: SEQUENCE.into()
                },
                Some(TransitionDecision::SaveAll)
            )
            .unwrap(),
            TransitionResult::Applied { .. }
        ));
        assert_eq!(fs_err::read_to_string(root.join(SEQUENCE)).unwrap(), text);
        state.open_file_path(SEQUENCE);
        edit(&state, format!("{text}\n# discard me\n"));
        transition(
            &state,
            WorkspaceTransition::ReloadFile {
                path: SEQUENCE.into(),
            },
            Some(TransitionDecision::Discard),
        )
        .unwrap();
        assert_eq!(state.active_working_text(), text);
    }

    #[test]
    fn stale_render_completion_cannot_restore_output_after_invalid_text() {
        let (_temporary, _root, state) = project();
        let project = state.project_session().unwrap();
        let sequence_id = state.resolve_sequence_id(&gui_request(&state)).unwrap();
        let snapshot = state.snapshot();
        let request = crate::state_tasks::RenderRefreshPayload {
            project_epoch: snapshot.project_epoch,
            project_revision: snapshot.project_revision,
            sequence_id,
            project,
            compute_backend: donder_editor::dto::ComputeBackend::Cpu,
        };
        let result = donder_compiler::Compiler::default().compile(
            request
                .project
                .project()
                .show(
                    donder_model::ShowId::Sequence(request.sequence_id),
                    donder_model::Retain::All,
                )
                .unwrap()
                .program(),
        );
        assert!(result.is_ok());
        edit(&state, "invalid: [".into());
        state.checks.working_copy.finish_pending();
        state.complete_render_refresh(
            &request,
            result
                .map(crate::playing::CompiledShow::Cpu)
                .map_err(|e| e.to_string()),
        );
        assert_eq!(state.snapshot().project_health, ProjectHealth::Ready);
        assert!(
            state
                .project_session()
                .unwrap()
                .is_quarantined(Utf8Path::new(SEQUENCE))
        );
        assert!(lock_unpoisoned(&state.playback.sequence).is_none());
    }

    #[test]
    fn close_requires_the_exact_reviewed_revision_and_preserves_later_edits() {
        let (_temporary, _root, state) = project();
        let initial = state.snapshot();
        let initial_text = state.active_working_text();
        assert!(
            state
                .finish_close(initial.project_epoch, initial.project_revision, || Ok(()))
                .is_err()
        );
        transition(&state, WorkspaceTransition::CloseApplication, None).unwrap();
        edit(&state, format!("{}\n# after close request\n", initial_text));
        assert!(
            state
                .finish_close(initial.project_epoch, initial.project_revision, || panic!(
                    "stale close must not destroy the window"
                ))
                .is_err()
        );
        assert!(state.snapshot().active_buffer.unwrap().dirty);
        let result = transition(
            &state,
            WorkspaceTransition::CloseApplication,
            Some(TransitionDecision::SaveAll),
        )
        .unwrap();
        let TransitionResult::Applied { snapshot, .. } = result else {
            panic!("close should be ready")
        };
        state
            .finish_close(snapshot.project_epoch, snapshot.project_revision, || Ok(()))
            .unwrap();
    }

    #[test]
    fn disabling_autosave_cancels_a_captured_save_and_failed_writes_stay_dirty() {
        let (_temporary, root, state) = project();
        let original = state.active_working_text();
        let text = format!("{original}\n# unsaved\n");
        edit(&state, text.clone());
        state.checks.working_copy.finish_pending();
        let request = {
            let _authoring = lock_unpoisoned(&state.authoring);
            let mut settings = state.snapshot().settings;
            settings.autosave_project_edits = true;
            let snapshot = state.update_app_settings_locked(settings.clone());
            let sources = Arc::new(
                lock_unpoisoned(&state.workspace)
                    .documents
                    .iter()
                    .map(|(path, document)| (path.clone(), document.buffer.text.clone()))
                    .collect(),
            );
            let request = WorkingCopyPayload {
                root: root.clone(),
                epoch: snapshot.project_epoch,
                revision: snapshot.project_revision,
                sources,
                typed: state.project_session(),
                save: false,
                autosave_generation: state.autosave_generation.load(Ordering::Acquire),
            };
            settings.autosave_project_edits = false;
            state.update_app_settings_locked(settings);
            request
        };
        state.checks.working_copy.finish_pending();
        state.complete_working_copy(request, None);
        assert_eq!(
            fs_err::read_to_string(root.join(SEQUENCE)).unwrap(),
            original
        );
        fs_err::remove_file(root.join(SEQUENCE)).unwrap();
        fs_err::create_dir(root.join(SEQUENCE)).unwrap();
        assert!(state.save_all().is_err());
        let failed = state.snapshot().active_buffer.unwrap();
        assert!(failed.dirty);
        assert!(matches!(
            failed.save_state,
            DocumentSaveState::Failed { .. }
        ));
        assert_ne!(failed.document_revision, failed.saved_revision);
        edit(&state, format!("{text}\n# newer\n"));
        assert!(state.snapshot().active_buffer.unwrap().dirty);
    }

    #[test]
    fn filesystem_notifications_publish_reloaded_clean_source() {
        let (_temporary, root) = starter_copy();
        let (sender, receiver) = std::sync::mpsc::channel();
        let state = DesktopState::new(move |snapshot| {
            let _ = sender.send(snapshot);
        });
        state.open_project_path(root.as_str());
        state.open_file_path(SEQUENCE);
        let original = state.active_working_text();
        let updated = original.replace("frame_rate: 144", "frame_rate: 90");
        assert_ne!(updated, original);
        fs_err::write(root.join(SEQUENCE), &updated).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let snapshot = receiver
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("watcher should publish a complete snapshot");
            if snapshot.project_health == ProjectHealth::Ready
                && let Some(buffer) = &snapshot.active_buffer
                && state.active_working_text() == updated
            {
                assert!(!buffer.dirty);
                break;
            }
        }
    }

    #[test]
    fn conflict_cancels_save_and_close_without_clearing_dirty_text() {
        let (_temporary, root, state) = project();
        let original = state.active_working_text();
        edit(&state, format!("{original}\n# mine\n"));
        state.checks.working_copy.finish_pending();
        fs_err::write(root.join(SEQUENCE), format!("{original}\n# theirs\n")).unwrap();
        state.reconcile_external_files().unwrap();
        state.checks.working_copy.finish_pending();
        assert!(
            transition(
                &state,
                WorkspaceTransition::CloseApplication,
                Some(TransitionDecision::SaveAll)
            )
            .is_err()
        );
        assert!(state.snapshot().active_buffer.unwrap().dirty);
    }
}
