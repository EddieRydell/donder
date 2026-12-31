use super::LoadedProject;
use camino::{Utf8Path, Utf8PathBuf};
use donder_editor::dto::{
    AppSnapshot, BufferExternalState, DocumentSaveState, DocumentSaveStatus, EditorBuffer,
    EditorTab, ProjectHealth,
};
use std::collections::BTreeMap;

pub(super) struct WorkingDocument {
    pub buffer: EditorBuffer,
    pub observed: Option<super::working_copy::DiskContents>,
}

/// The rendered sequence and the project it renders on, by address: a text
/// reload assigns new ids, so each session resolves them again.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RenderTarget {
    pub sequence: donder_project_io::SourceIdentity,
}

impl RenderTarget {
    pub(super) fn new(
        session: &donder_project_io::ProjectSession,
        sequence: donder_model::SequenceId,
    ) -> Option<Self> {
        Some(Self {
            sequence: session.source_identity(sequence.into())?,
        })
    }

    pub(super) fn resolve(
        &self,
        session: &donder_project_io::ProjectSession,
    ) -> Option<donder_model::SequenceId> {
        session.declared_id(&self.sequence)?.try_into().ok()
    }
}

pub(super) struct WorkspaceState {
    /// The snapshot's view state. Its tabs, active buffer and pending saves
    /// come from `documents` when a snapshot is taken.
    pub view: AppSnapshot,
    pub project: LoadedProject,
    pub documents: BTreeMap<Utf8PathBuf, WorkingDocument>,
    pub tabs: Vec<Utf8PathBuf>,
    pub typed_revision: Option<u32>,
    pub close_authorization: Option<(u32, u32)>,
    pub render_target: Option<RenderTarget>,
    /// Persistence key of the sequence the transport has loaded.
    pub transport_view_key: Option<String>,
}

impl WorkspaceState {
    pub(super) fn new(snapshot: AppSnapshot) -> Self {
        Self {
            view: snapshot,
            project: LoadedProject::Closed,
            documents: BTreeMap::new(),
            tabs: Vec::new(),
            typed_revision: None,
            close_authorization: None,
            render_target: None,
            transport_view_key: None,
        }
    }

    /// The sources changed: the typed project is stale until the next check.
    pub(super) fn mark_checking(&mut self) {
        self.view.state_revision += 1;
        self.view.project_revision += 1;
        self.typed_revision = None;
        self.project = LoadedProject::Checking;
        self.view.project_health = ProjectHealth::Checking;
        self.view.active_document_descriptor = None;
    }

    fn is_dirty_or_conflicted(doc: &WorkingDocument) -> bool {
        doc.buffer.dirty || doc.buffer.external_state != BufferExternalState::Current
    }

    fn is_evictable_large_data(path: &Utf8Path, doc: &WorkingDocument) -> bool {
        path.as_str() != donder_project_io::PROJECT_ROOT_FILE
            && donder_project_io::source_document_format(path)
                == donder_project_io::SourceDocumentFormat::Data
            && !Self::is_dirty_or_conflicted(doc)
            && (doc.buffer.text.len() as u64) >= donder_project_io::MIN_DEFER_BYTES
    }

    /// GUI mode has no tab strip; drop clean non-active tabs when navigating away
    /// so visited documents do not silently accumulate across sessions.
    pub(super) fn prune_gui_tabs(&mut self, active: Option<&Utf8Path>) {
        self.tabs.retain(|path| {
            active.is_some_and(|current| current == path.as_path())
                || self
                    .documents
                    .get(path)
                    .is_some_and(Self::is_dirty_or_conflicted)
        });
    }

    /// Evict clean large data document texts from memory unless `keep_active_text`
    /// is set and the document is currently active (Text mode).
    pub(super) fn evict_inactive_large_data(&mut self, keep_active_text: bool) -> bool {
        let active = self.view.active_file.as_deref();
        let before = self.documents.len();
        self.documents.retain(|path, doc| {
            if !Self::is_evictable_large_data(path, doc) {
                return true;
            }
            keep_active_text && active == Some(path.as_str())
        });
        self.documents.len() < before
    }

    pub(super) fn snapshot(&self) -> AppSnapshot {
        AppSnapshot {
            pending_saves: self
                .documents
                .values()
                .filter(|document| document.buffer.save_state != DocumentSaveState::Saved)
                .map(|document| DocumentSaveStatus {
                    path: document.buffer.path.clone(),
                    state: document.buffer.save_state.clone(),
                })
                .collect(),
            tabs: self
                .tabs
                .iter()
                .map(|path| {
                    self.documents.get(path).map_or_else(
                        || EditorTab::unloaded(path),
                        |doc| EditorTab::from(&doc.buffer),
                    )
                })
                .collect(),
            active_buffer: self.view.active_file.as_deref().map(|path| {
                let path = Utf8Path::new(path);
                self.documents.get(path).map_or_else(
                    || EditorTab::unloaded(path),
                    |doc| EditorTab::from(&doc.buffer),
                )
            }),
            ..self.view.clone()
        }
    }

    /// Adopt `snapshot`'s view state. Buffers belong to `documents`; a snapshot
    /// only names the open tabs.
    pub(super) fn apply_view(&mut self, snapshot: AppSnapshot) {
        self.tabs = snapshot
            .tabs
            .iter()
            .map(|tab| Utf8PathBuf::from(&tab.path))
            .collect();
        self.view = snapshot;
    }
}
