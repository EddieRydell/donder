use super::files::WorkspaceEntry;
use super::*;
use crate::persistence::{AppSettings, RestoreState, WorkspaceExplorerState, WorkspaceLayoutState};
use donder_editor::dto::IoDiagnostic;

#[derive(Clone, Copy, Serialize, Type, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ProjectHealth {
    Closed,
    Ready,
    Invalid,
    Checking,
}
#[derive(Clone, Copy, Serialize, Type, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ExternalState {
    Current,
    ChangedOnDisk,
    DeletedOnDisk,
}
#[derive(Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum TextDocumentSyntax {
    Data,
    Script,
    Plain,
}
#[derive(Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EditorTab {
    path: String,
    name: String,
    dirty: bool,
    external_state: ExternalState,
}
#[derive(Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EditorBuffer {
    path: String,
    document_revision: String,
    external_state: ExternalState,
    syntax: TextDocumentSyntax,
    dirty: bool,
}
#[derive(Clone, Serialize, Type)]
#[serde(tag = "type", rename_all = "camelCase")]
enum SaveState {
    Dirty,
    Saving,
    Failed { message: String },
    Conflict,
}
#[derive(Clone, Serialize, Type)]
struct PendingSave {
    path: String,
    state: SaveState,
}
#[derive(Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectSnapshot {
    pub project_epoch: String,
    pub project_revision: String,
    pub project_root: Option<String>,
    pub project_health: ProjectHealth,
    pub active_file: Option<String>,
    pub active_buffer: Option<EditorBuffer>,
    pub tabs: Vec<EditorTab>,
    pub diagnostics: Vec<IoDiagnostic>,
    pub project_entries: Vec<WorkspaceEntry>,
    pending_saves: Vec<PendingSave>,
    pub workspace_layout: WorkspaceLayoutState,
    pub workspace_explorer: WorkspaceExplorerState,
    pub settings: AppSettings,
    pub restore_state: RestoreState,
    pub status: String,
}
impl ProjectUi {
    fn external(&self, path: &str) -> ExternalState {
        let changed = self
            .conflicts
            .get(path)
            .map(|c| c.change.source().is_some())
            .or_else(|| {
                self.loose
                    .get(path)
                    .and_then(|b| b.external.as_ref().map(Option::is_some))
            });
        match changed {
            Some(true) => ExternalState::ChangedOnDisk,
            Some(false) => ExternalState::DeletedOnDisk,
            None => ExternalState::Current,
        }
    }
    pub(super) fn pending(&self) -> BTreeSet<String> {
        let mut paths = BTreeSet::new();
        if let Some(w) = &self.workspace {
            paths.extend(w.buffers().keys().cloned());
            paths.extend(
                w.session()
                    .documents()
                    .filter(|(_, d)| d.dirty())
                    .map(|(_, d)| d.path.clone()),
            );
            paths.extend(w.session().pending_removals().map(String::from));
        }
        paths.extend(
            self.loose
                .iter()
                .filter(|(_, b)| b.dirty())
                .map(|(p, _)| p.clone()),
        );
        paths
    }
    pub(crate) fn snapshot(&self, p: &Preferences) -> Result<ProjectSnapshot> {
        let mut diagnostics = self
            .diagnostics
            .iter()
            .map(IoDiagnostic::from)
            .collect::<Vec<_>>();
        let mut health = if self.root.is_some() {
            ProjectHealth::Invalid
        } else {
            ProjectHealth::Closed
        };
        if let Some(w) = &self.workspace {
            diagnostics.extend(
                w.session()
                    .warnings
                    .iter()
                    .filter(|d| d.code != donder_project_io::Code::UnreachableDocument)
                    .chain(w.diagnostics())
                    .map(IoDiagnostic::from),
            );
            for (path, dir) in &self.files {
                if !dir && let Some(issue) = w.session().unreachable_warning(path) {
                    diagnostics.push(IoDiagnostic::from(&issue));
                }
            }
            health = if !w.diagnostics().is_empty() {
                ProjectHealth::Invalid
            } else if !w.buffers().is_empty() {
                ProjectHealth::Checking
            } else {
                ProjectHealth::Ready
            };
        }
        let dirty = self.pending();
        let active_buffer = if let Some(path) = self.active_file() {
            Some(EditorBuffer {
                path: path.into(),
                document_revision: self.document_revision(path)?,
                external_state: self.external(path),
                dirty: dirty.contains(path),
                syntax: if path.ends_with(".data.donder") {
                    TextDocumentSyntax::Data
                } else if path.ends_with(".donder") {
                    TextDocumentSyntax::Script
                } else {
                    TextDocumentSyntax::Plain
                },
            })
        } else {
            None
        };
        let tabs = self
            .view
            .tabs
            .iter()
            .map(|path| EditorTab {
                path: path.clone(),
                name: path.rsplit('/').next().unwrap_or(path).into(),
                dirty: dirty.contains(path),
                external_state: self.external(path),
            })
            .collect();
        let error = self
            .save_error
            .as_deref()
            .or_else(|| self.workspace.as_ref().and_then(Workspace::save_error));
        let pending_saves = dirty
            .into_iter()
            .map(|path| {
                let state = if self.external(&path) != ExternalState::Current {
                    SaveState::Conflict
                } else if self.saving {
                    SaveState::Saving
                } else if let Some(msg) = error {
                    SaveState::Failed {
                        message: msg.into(),
                    }
                } else {
                    SaveState::Dirty
                };
                PendingSave { path, state }
            })
            .collect();
        Ok(ProjectSnapshot {
            project_epoch: self.epoch.clone(),
            project_revision: self.revision().into(),
            project_root: self.root.as_deref().map(files::display_path),
            active_file: self.view.active.clone(),
            active_buffer,
            tabs,
            pending_saves,
            project_entries: self.entries(),
            diagnostics,
            project_health: health,
            workspace_layout: self.view.layout.clone(),
            workspace_explorer: self.view.explorer.clone(),
            settings: p.settings.clone(),
            restore_state: self.view.restore.clone(),
            status: self.status.clone(),
        })
    }
}
