use std::collections::BTreeSet;
use std::sync::Arc;

use donder_editor::GuiMutationError;
use donder_editor::dto::GuiProblem;
use donder_project_io::ProjectSession;

use super::{DesktopState, generated_source_texts, lock_unpoisoned};
use crate::state_tasks::GuiHistoryEntry;
use donder_editor::dto::{
    AppSnapshot, GuiDocumentChange, GuiDocumentRequest, GuiEdit, GuiEditUpdate,
    WorkspacePathChangeRequest,
};

impl DesktopState {
    pub(crate) fn resolve_gui_source(
        &self,
        path: &str,
        object_key: &str,
    ) -> Result<GuiDocumentRequest, String> {
        let _authoring = self.settled_authoring();
        let session = self.project_session().ok_or("No project is loaded.")?;
        let identity = donder_editor::source_identity_from_gui(path, object_key);
        let object = session
            .source()
            .documents()
            .get(identity.document_id())
            .and_then(|document| {
                document
                    .objects()
                    .iter()
                    .find(|object| object.name().as_str() == object_key)
            })
            .ok_or("Source object was not found.")?;
        let path = identity.document().to_path_buf();
        let workspace = lock_unpoisoned(&self.workspace);
        // Camino compares equivalent Windows separators, while the frontend
        // uses the buffer's exact path string as its editor identity.
        let path = match workspace.documents.get(&path) {
            Some(document) => document.buffer.path.clone(),
            None => path.to_string(),
        };
        Ok(GuiDocumentRequest {
            project_revision: workspace.view.project_revision,
            path,
            object_key: object.name().as_str().to_string(),
        })
    }

    /// The inspector's view of selected clips in the newest project snapshot.
    pub(crate) fn get_sequence_clip_details(
        &self,
        request: GuiDocumentRequest,
        clip_ids: Vec<u32>,
    ) -> Result<donder_editor::dto::SequenceClipDetailsResult, String> {
        let project_revision = self.snapshot().project_revision;
        let project = self
            .project_session()
            .ok_or("The current project source is not ready for GUI editing.")?;
        Ok(donder_editor::dto::SequenceClipDetailsResult {
            project_revision,
            details: donder_editor::sequence_clip_details(&project, &request, &clip_ids)?,
        })
    }

    /// "Select Matching" against the newest project snapshot.
    pub(crate) fn match_sequence_clips(
        &self,
        request: GuiDocumentRequest,
        query: donder_editor::dto::SequenceClipMatchRequest,
    ) -> Result<donder_editor::dto::SequenceSelection, String> {
        let project = self
            .project_session()
            .ok_or("The current project source is not ready for GUI editing.")?;
        donder_editor::matching_sequence_clips(&project, &request, &query)
    }

    pub(crate) fn get_gui_document(
        &self,
        request: GuiDocumentRequest,
    ) -> donder_editor::dto::GuiDocumentResult {
        let _authoring = lock_unpoisoned(&self.authoring);
        let revision = self.snapshot().project_revision;
        let document = if revision != request.project_revision {
            donder_editor::blocked(
                "The project changed. Request the current GUI document.",
                Vec::new(),
            )
        } else if let Err(error) = self.load_for_path(camino::Utf8Path::new(&request.path)) {
            donder_editor::blocked(error, self.snapshot().diagnostics)
        } else if let Some(project) = self.project_session() {
            let mut document = donder_editor::project_gui_document(Some(&project), &request);
            if let donder_editor::dto::GuiDocument::Project {
                document: project_doc,
            } = &mut document
            {
                for deferred in self.deferred_usage_partial_errors() {
                    if !project_doc.partial_errors.iter().any(|existing| {
                        existing.path == deferred.path && existing.object_key == deferred.object_key
                    }) {
                        project_doc.partial_errors.push(deferred);
                    }
                }
            }
            document
        } else {
            donder_editor::blocked(
                "The current project source is not ready for GUI editing.",
                self.snapshot().diagnostics,
            )
        };
        donder_editor::dto::GuiDocumentResult {
            request,
            project_revision: revision,
            document,
        }
    }

    /// Rasters always follow the newest accepted project snapshot and share
    /// the sequence's compiled `PreparedShow` from `render_refresh`.
    pub(crate) fn request_sequence_clip_rasters(
        &self,
        request: donder_editor::dto::SequenceClipRasterRequest,
    ) -> donder_editor::dto::SequenceClipRasterResponse {
        let settings = self.snapshot().settings.clip_raster;
        let project = self.project_session();
        let sequence_id = self.resolve_sequence_id(&request.document);
        let prepared = match (&project, sequence_id) {
            (Some(project), Some(sequence_id)) => {
                let existing = lock_unpoisoned(&self.playback.sequence)
                    .as_ref()
                    .filter(|playing| playing.id == donder_model::ShowId::Sequence(sequence_id))
                    .and_then(|playing| playing.show.cpu_prepared().cloned());
                if existing.is_none()
                    && lock_unpoisoned(&self.workspace)
                        .render_target
                        .as_ref()
                        .and_then(|target| target.resolve(project))
                        != Some(sequence_id)
                {
                    self.schedule_sequence_render_prepare(Arc::clone(project), sequence_id);
                }
                existing
            }
            _ => None,
        };
        lock_unpoisoned(&self.sequence_clip_raster).request(
            settings,
            project,
            sequence_id,
            prepared,
            request,
        )
    }

    pub(crate) fn take_sequence_clip_raster_results(
        &self,
        request: GuiDocumentRequest,
        since_revision: u32,
    ) -> donder_editor::dto::SequenceClipRasterResultBatch {
        lock_unpoisoned(&self.sequence_clip_raster).take_results(request, since_revision)
    }

    pub(crate) fn sequence_clip_raster_pixels(&self, token: &str) -> Option<Vec<u8>> {
        lock_unpoisoned(&self.sequence_clip_raster).pixels_rgba_for_token(token)
    }

    /// Apply one GUI edit. An edit that also changes objects it left alone,
    /// or removes an object, waits for [`Self::confirm_gui_edit`]. Renaming
    /// an object alone in its file renames the file first, which clears undo
    /// as moving a file does.
    pub(crate) fn edit_gui_document(
        &self,
        request: GuiDocumentRequest,
        edit: GuiEdit,
    ) -> GuiEditUpdate {
        let (request, edit) = match self.move_renamed_file(request, edit) {
            Ok(moved) => moved,
            Err(problem) => return self.gui_edit_error(problem),
        };
        let _authoring = lock_unpoisoned(&self.authoring);
        let prepared = self.prepare_gui_edit(&request, Some(&edit), |session| {
            donder_editor::apply_edit(session, &request, edit.clone())
        });
        let (mut prepared, mut outcome) = match prepared {
            Ok(prepared) => prepared,
            Err(problem) => return self.gui_edit_error(problem),
        };
        let deleted_document = outcome.deleted.take().map(|deleted| {
            prepared.changes.insert(
                0,
                match &deleted.document {
                    Some(document) => {
                        format!("Delete {} and its file {}", deleted.name, document.path())
                    }
                    None => format!("Delete {}", deleted.name),
                },
            );
            deleted.document
        });
        if !prepared.changes.is_empty() {
            let changes = prepared.changes.clone();
            *lock_unpoisoned(&self.pending_gui_edit) = Some(PendingGuiEdit {
                prepared,
                outcome,
                deleted_document: deleted_document.flatten(),
            });
            return gui_update(
                self.snapshot(),
                GuiDocumentChange::NeedsConfirmation { changes },
            );
        }
        match self.commit_gui_edit(prepared) {
            Ok(update) => with_outcome(update, outcome),
            Err(problem) => self.gui_edit_error(problem),
        }
    }

    /// A whole attached edit has one candidate, one source write and one
    /// history entry. Object renames, deletions and repairs require GUI review.
    pub(crate) fn edit_sequence_batch(
        &self,
        epoch: u32,
        request: GuiDocumentRequest,
        edits: Vec<GuiEdit>,
    ) -> GuiEditUpdate {
        let _authoring = lock_unpoisoned(&self.authoring);
        let result = (|| {
            let snapshot = self
                .reconcile_external_files_locked()
                .map_err(GuiProblem::without_site)?;
            if snapshot.project_epoch != epoch
                || snapshot.project_health != donder_editor::dto::ProjectHealth::Ready
                || snapshot.active_file.as_deref() != Some(&request.path)
                || lock_unpoisoned(&self.pending_gui_edit).is_some()
                || snapshot.pending_saves.iter().any(|save| {
                    matches!(
                        save.state,
                        donder_editor::dto::DocumentSaveState::Conflict
                            | donder_editor::dto::DocumentSaveState::Failed { .. }
                    )
                })
            {
                return Err(GuiProblem::without_site(
                    "The active file changed, is checking, or has unresolved edits. Refresh context.",
                ));
            }
            if edits.is_empty() || !edits.iter().all(GuiEdit::is_sequence_member_edit) {
                return Err(GuiProblem::without_site(
                    "Use sequence edits or fields of sequence members.",
                ));
            }
            let (prepared, outcome) = self.prepare_gui_edit(&request, None, |candidate| {
                let object = donder_editor::resolve_request(candidate, &request)
                    .map_err(GuiMutationError::Invalid)?;
                if !matches!(object.object, donder_model::ObjectId::Sequence(_)) {
                    return Err(GuiMutationError::Invalid("Open a sequence first.".into()));
                }
                let mut result = donder_editor::GuiEditOutcome::default();
                for edit in edits {
                    let outcome = donder_editor::apply_edit(candidate, &request, edit)?;
                    result.created.extend(outcome.created);
                    result.selection = outcome.selection;
                }
                Ok(result)
            })?;
            if !prepared.changes.is_empty() {
                return Err(GuiProblem::without_site(
                    "This edit requires confirmation in the editor.",
                ));
            }
            self.commit_gui_edit(prepared)
                .map(|update| with_outcome(update, outcome))
        })();
        result.unwrap_or_else(|problem| self.gui_edit_error(problem))
    }

    /// Move the file of the object `edit` renames to match its new name, and
    /// the request and edit with it.
    fn move_renamed_file(
        &self,
        request: GuiDocumentRequest,
        edit: GuiEdit,
    ) -> Result<(GuiDocumentRequest, GuiEdit), GuiProblem> {
        let moved = {
            let _authoring = self.settled_authoring();
            let project = self
                .project_session()
                .ok_or_else(|| GuiProblem::without_site("No project is loaded."))?;
            donder_editor::renamed_file(&project, &request, &edit).map_err(|error| {
                donder_editor::refusal(&project, &project, &request, edit.site(), error)
            })?
        };
        let Some((from, to)) = moved else {
            return Ok((request, edit));
        };
        self.apply_workspace_path_change(WorkspacePathChangeRequest {
            source: from.clone(),
            destination: to.clone(),
            project_revision: request.project_revision,
        })
        .map_err(GuiProblem::without_site)?;
        let project_revision = self.snapshot().project_revision;
        let path = if request.path == from {
            to.clone()
        } else {
            request.path
        };
        Ok((
            GuiDocumentRequest {
                project_revision,
                path,
                ..request
            },
            edit.with_object_path(to),
        ))
    }

    /// Apply the edit of `request` that waits for confirmation, unless the
    /// project changed since.
    pub(crate) fn confirm_gui_edit(&self, request: GuiDocumentRequest) -> GuiEditUpdate {
        let _authoring = lock_unpoisoned(&self.authoring);
        let pending = lock_unpoisoned(&self.pending_gui_edit).take();
        let Some(PendingGuiEdit {
            prepared,
            outcome,
            deleted_document,
        }) = pending.filter(|pending| {
            pending.prepared.request == request
                && self.snapshot().project_revision == request.project_revision
        })
        else {
            return self.gui_edit_error(GuiProblem::without_site(
                "The project changed before the edit was confirmed.",
            ));
        };
        let committed = match deleted_document {
            Some(document) => self.commit_file_deletion(prepared, &document),
            None => self.commit_gui_edit(prepared),
        };
        match committed {
            Ok(update) => with_outcome(update, outcome),
            Err(problem) => self.gui_edit_error(problem),
        }
    }

    /// Apply a prepared edit that removed `document`, and delete its file.
    /// Undo cannot bring the file back, so the history clears.
    fn commit_file_deletion(
        &self,
        prepared: PreparedGuiEdit,
        document: &donder_project_io::DocumentId,
    ) -> Result<GuiEditUpdate, GuiProblem> {
        let path = document.path().to_string();
        if lock_unpoisoned(&self.workspace)
            .documents
            .get(document.path())
            .is_some_and(|document| document.buffer.dirty)
        {
            return Err(GuiProblem::without_site(format!(
                "Save or discard the edits to {path} before deleting it."
            )));
        }
        let PreparedGuiEdit {
            request,
            before,
            edited,
            ..
        } = prepared;
        let paths = edited
            .source()
            .documents()
            .keys()
            .map(|document| document.path().to_string())
            .collect();
        let texts = generated_source_texts(
            &edited,
            &paths,
            &mut lock_unpoisoned(&self.checks.document_texts),
        )
        .map_err(GuiProblem::without_site)?;
        {
            let _filesystem = lock_unpoisoned(&self.filesystem);
            fs_err::remove_file(edited.source().absolute_path(document))
                .map_err(|error| GuiProblem::without_site(error.to_string()))?;
        }
        lock_unpoisoned(&self.gui_history).clear();
        let edited = Arc::new(edited);
        self.accept_gui_sources(Arc::clone(&edited), texts, &format!("Deleted {path}"), None)
            .map_err(GuiProblem::without_site)?;
        let snapshot = self.after_workspace_changed(Some(&path), None);
        let change = donder_editor::project_gui_document_change(&before, &edited, &request);
        Ok(gui_update(snapshot, change))
    }

    /// Remove a sequence selection as one edit, with its clipboard text: none
    /// when nothing was copied.
    pub(crate) fn cut_sequence_selection(
        &self,
        request: GuiDocumentRequest,
        selection: donder_editor::dto::SequenceSelection,
    ) -> (GuiEditUpdate, Option<String>) {
        let _authoring = lock_unpoisoned(&self.authoring);
        match self.mutate_gui_project_locked(&request, None, |session| {
            donder_editor::cut_selection(session, &request, &selection)
        }) {
            Ok((update, (text, outcome))) => (with_outcome(update, outcome), text),
            Err(problem) => (
                self.clipboard_failed(&request, Some(selection), problem.message()),
                None,
            ),
        }
    }

    /// Paste the clipboard's `text` into the sequence `request` opens, as one
    /// edit.
    pub(crate) fn paste_sequence(
        &self,
        request: GuiDocumentRequest,
        anchor: donder_editor::dto::SequencePasteAnchor,
        text: &str,
    ) -> GuiEditUpdate {
        let _authoring = lock_unpoisoned(&self.authoring);
        let Some(current) = self.project_session() else {
            return self.unchanged_gui_update(&request);
        };
        let pasted = match donder_project_io::read_sequence_clipboard(&current, text) {
            Ok(Some(pasted)) => pasted,
            Ok(None) => return self.unchanged_gui_update(&request),
            Err(message) => return self.clipboard_failed(&request, None, &message),
        };
        match self.mutate_gui_project_locked(&request, None, |session| {
            donder_editor::paste(session, &request, anchor, &pasted)
        }) {
            Ok((update, outcome)) => with_outcome(update, outcome),
            Err(problem) => self.clipboard_failed(&request, None, problem.message()),
        }
    }

    /// What would refuse `edit` of the object `request` opens; none when it
    /// would be accepted. A draft form checks its edit before applying it.
    pub(crate) fn check_gui_edit(
        &self,
        request: &GuiDocumentRequest,
        edit: GuiEdit,
    ) -> Option<GuiProblem> {
        let project = self.project_session()?;
        donder_editor::check_edit(&project, request, edit)
    }

    /// `request`'s document as it is, after a clipboard action that changed
    /// nothing.
    pub(crate) fn unchanged_gui_update(&self, request: &GuiDocumentRequest) -> GuiEditUpdate {
        self.unchanged_gui_update_with(self.snapshot(), request)
    }

    /// `request`'s document as it is, with `message` in the status bar: a
    /// clipboard action that failed, which keeps `selection`. Clipboard
    /// failures are not document errors, so the document stays open.
    fn clipboard_failed(
        &self,
        request: &GuiDocumentRequest,
        selection: Option<donder_editor::dto::SequenceSelection>,
        message: &str,
    ) -> GuiEditUpdate {
        let snapshot = self.update_snapshot(|snapshot| snapshot.status = message.to_string());
        GuiEditUpdate {
            selection,
            ..self.unchanged_gui_update_with(snapshot, request)
        }
    }

    fn unchanged_gui_update_with(
        &self,
        snapshot: AppSnapshot,
        request: &GuiDocumentRequest,
    ) -> GuiEditUpdate {
        match self.project_session() {
            Some(project) => gui_update(
                snapshot,
                donder_editor::project_gui_document_change(&project, &project, request),
            ),
            None => self.gui_edit_error(GuiProblem::without_site("No project is loaded.")),
        }
    }

    /// [`Self::edit_gui_document`] with the whole edited document.
    #[cfg(test)]
    pub(crate) fn apply_gui_edit(
        &self,
        request: GuiDocumentRequest,
        edit: GuiEdit,
    ) -> GuiEditResult {
        let update = self.edit_gui_document(request.clone(), edit);
        let document = match update.change {
            GuiDocumentChange::Document { document } => document,
            GuiDocumentChange::SequenceClips { .. } => {
                let request = GuiDocumentRequest {
                    project_revision: update.snapshot.project_revision,
                    ..request
                };
                self.get_gui_document(request).document
            }
            GuiDocumentChange::Refused { problem } => {
                donder_editor::blocked(problem.message(), Vec::new())
            }
            GuiDocumentChange::NeedsConfirmation { changes } => {
                donder_editor::blocked(changes.join(". "), Vec::new())
            }
        };
        GuiEditResult { document }
    }

    /// Apply `mutate`, an edit of the object `request` opens that sets the
    /// field `edit_site` when it names one, as one undo step; a refused edit
    /// changes nothing. An edit that would also change objects it left alone
    /// is refused: only [`Self::edit_gui_document`] asks to confirm one.
    pub(super) fn mutate_gui_project_locked<T>(
        &self,
        request: &GuiDocumentRequest,
        edit: Option<&GuiEdit>,
        mutate: impl FnOnce(&mut ProjectSession) -> Result<T, GuiMutationError>,
    ) -> Result<(GuiEditUpdate, T), GuiProblem> {
        let (prepared, value) = self.prepare_gui_edit(request, edit, mutate)?;
        if !prepared.changes.is_empty() {
            return Err(GuiProblem::without_site(format!(
                "This edit would also change other objects. {}.",
                prepared.changes.join(". ")
            )));
        }
        Ok((self.commit_gui_edit(prepared)?, value))
    }

    /// Make an edit on a copy of the project, as
    /// [`Self::mutate_gui_project_locked`], without applying it. A new edit
    /// drops the one waiting for confirmation.
    fn prepare_gui_edit<T>(
        &self,
        request: &GuiDocumentRequest,
        edit: Option<&GuiEdit>,
        mutate: impl FnOnce(&mut ProjectSession) -> Result<T, GuiMutationError>,
    ) -> Result<(PreparedGuiEdit, T), GuiProblem> {
        lock_unpoisoned(&self.pending_gui_edit).take();
        if self.snapshot().project_revision != request.project_revision {
            return Err(GuiProblem::without_site(
                "The project changed before the edit arrived.",
            ));
        }
        let before = self
            .project_session()
            .ok_or_else(|| GuiProblem::without_site("No project is loaded."))?;
        let object =
            donder_editor::resolve_request(&before, request).map_err(GuiProblem::without_site)?;
        let before = if object.needs_all_sequences(&before, edit) {
            self.complete_project().map_err(GuiProblem::without_site)?
        } else {
            before
        };
        let mut edited = (*before).clone();
        let edit_site = edit.and_then(GuiEdit::site);
        let refused = |edited: &ProjectSession, error| {
            donder_editor::refusal(&before, edited, request, edit_site.clone(), error)
        };
        let value = mutate(&mut edited).map_err(|error| refused(&edited, error))?;
        let affected_paths = donder_editor::affected_paths(&before, &edited);
        let repairs = edited.take_repairs();
        let changes = donder_editor::repair_changes(&before, &repairs);
        Ok((
            PreparedGuiEdit {
                request: request.clone(),
                before,
                edited,
                affected_paths,
                changes,
            },
            value,
        ))
    }

    /// Apply a prepared edit as one undo step.
    fn commit_gui_edit(&self, prepared: PreparedGuiEdit) -> Result<GuiEditUpdate, GuiProblem> {
        let PreparedGuiEdit {
            request,
            before,
            edited,
            affected_paths,
            changes,
        } = prepared;
        let generated_text = generated_source_texts(
            &edited,
            &affected_paths,
            &mut lock_unpoisoned(&self.checks.document_texts),
        )
        .map_err(GuiProblem::without_site)?;
        let status = if changes.is_empty() {
            "GUI edit applied".to_string()
        } else {
            format!("GUI edit applied. {}.", changes.join(". "))
        };
        let edited = Arc::new(edited);
        let undo = GuiHistoryEntry {
            before: Arc::clone(&before),
            after: Arc::clone(&edited),
            affected_paths,
        };
        let snapshot = self
            .accept_gui_sources(Arc::clone(&edited), generated_text, &status, Some(undo))
            .map_err(GuiProblem::without_site)?;
        let change = donder_editor::project_gui_document_change(&before, &edited, &request);
        Ok(gui_update(snapshot, change))
    }

    fn gui_edit_error(&self, problem: GuiProblem) -> GuiEditUpdate {
        gui_update(self.snapshot(), GuiDocumentChange::Refused { problem })
    }

    pub(crate) fn finish_composition_graph_editing(&self) -> AppSnapshot {
        let _authoring = lock_unpoisoned(&self.authoring);
        if let Some(session) = self.project_session() {
            self.schedule_render_refresh(session);
        }
        self.snapshot()
    }

    /// A sequence selection's clipboard text, none when nothing was copied;
    /// the project does not change.
    pub(crate) fn copy_sequence_selection(
        &self,
        request: GuiDocumentRequest,
        selection: donder_editor::dto::SequenceSelection,
    ) -> (GuiEditUpdate, Option<String>) {
        let _authoring = lock_unpoisoned(&self.authoring);
        let copied = (|| {
            if self.snapshot().project_revision != request.project_revision {
                return Err(GuiProblem::without_site(
                    "The project changed before copying.",
                ));
            }
            let project = self
                .project_session()
                .ok_or_else(|| GuiProblem::without_site("No project is loaded."))?;
            let (text, outcome) = donder_editor::copy_selection(&project, &request, &selection)
                .map_err(|error| {
                    donder_editor::refusal(&project, &project, &request, None, error)
                })?;
            let update = gui_update(
                self.snapshot(),
                donder_editor::project_gui_document_change(&project, &project, &request),
            );
            Ok((
                with_outcome(
                    update,
                    donder_editor::GuiEditOutcome {
                        selection: Some(selection.clone()),
                        ..outcome
                    },
                ),
                text,
            ))
        })();
        copied.unwrap_or_else(|problem| {
            (
                self.clipboard_failed(&request, Some(selection), problem.message()),
                None,
            )
        })
    }

    pub(crate) fn undo_active_edit(&self) -> AppSnapshot {
        let _authoring = lock_unpoisoned(&self.authoring);
        let Some(entry) = lock_unpoisoned(&self.gui_history).peek_undo().cloned() else {
            return self.update_snapshot(|snapshot| {
                snapshot.status = "No GUI edit to undo".to_string();
            });
        };
        let generated_text = match generated_source_texts(
            &entry.before,
            &entry.affected_paths,
            &mut lock_unpoisoned(&self.checks.document_texts),
        ) {
            Ok(text) => text,
            Err(message) => {
                return self.snapshot_with_error(&message);
            }
        };
        let entry = {
            let mut history = lock_unpoisoned(&self.gui_history);
            let Some(entry) = history.pop_undo() else {
                return self.snapshot();
            };
            history.push_redo(entry.clone());
            entry
        };
        self.accept_gui_sources(entry.before, generated_text, "GUI edit undone", None)
            .unwrap_or_else(|error| self.snapshot_with_error(&error))
    }

    pub(crate) fn redo_active_edit(&self) -> AppSnapshot {
        let _authoring = lock_unpoisoned(&self.authoring);
        let Some(entry) = lock_unpoisoned(&self.gui_history).peek_redo().cloned() else {
            return self.update_snapshot(|snapshot| {
                snapshot.status = "No GUI edit to redo".to_string();
            });
        };
        let generated_text = match generated_source_texts(
            &entry.after,
            &entry.affected_paths,
            &mut lock_unpoisoned(&self.checks.document_texts),
        ) {
            Ok(text) => text,
            Err(message) => {
                return self.snapshot_with_error(&message);
            }
        };
        let entry = {
            let mut history = lock_unpoisoned(&self.gui_history);
            let Some(entry) = history.pop_redo() else {
                return self.snapshot();
            };
            history.push_undo_from_redo(entry.clone());
            entry
        };
        self.accept_gui_sources(entry.after, generated_text, "GUI edit redone", None)
            .unwrap_or_else(|error| self.snapshot_with_error(&error))
    }
}

/// An edit made on a copy of the project, not yet applied.
pub(super) struct PreparedGuiEdit {
    request: GuiDocumentRequest,
    before: Arc<ProjectSession>,
    edited: ProjectSession,
    affected_paths: BTreeSet<String>,
    /// The changes to objects the edit left alone that need confirmation, a
    /// sentence each.
    changes: Vec<String>,
}

/// An edit that waits for the person to confirm its changes to other objects.
pub(super) struct PendingGuiEdit {
    prepared: PreparedGuiEdit,
    outcome: donder_editor::GuiEditOutcome,
    /// The document a member deletion removes, whose file goes with it.
    deleted_document: Option<donder_project_io::DocumentId>,
}

/// An edit's update before its outcome is known.
pub(crate) fn gui_update(snapshot: AppSnapshot, change: GuiDocumentChange) -> GuiEditUpdate {
    GuiEditUpdate {
        snapshot,
        change,
        selection: None,
        created: Vec::new(),
    }
}

fn with_outcome(update: GuiEditUpdate, outcome: donder_editor::GuiEditOutcome) -> GuiEditUpdate {
    GuiEditUpdate {
        selection: outcome.selection,
        created: outcome.created,
        ..update
    }
}

/// A test's view of an edit: the whole edited document.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct GuiEditResult {
    pub(crate) document: donder_editor::dto::GuiDocument,
}
