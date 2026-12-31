use crate::dto::*;
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AppSnapshot {
    pub state_revision: u32,
    pub project_epoch: u32,
    pub settings: AppSettings,
    pub workspace_layout: WorkspaceLayoutState,
    pub workspace_explorer: WorkspaceExplorerState,
    pub project_root: Option<String>,
    pub project_health: ProjectHealth,
    pub project_revision: u32,
    pub project_entries: Vec<WorkspaceEntry>,
    pub tabs: Vec<EditorTab>,
    pub pending_saves: Vec<DocumentSaveStatus>,
    pub active_file: Option<String>,
    pub active_buffer: Option<EditorTab>,
    pub active_document_descriptor: Option<DocumentDescriptor>,
    pub diagnostics: Vec<IoDiagnostic>,
    pub status: String,
    pub render_error: Option<String>,
    pub preview_error: Option<String>,
    pub preview_open: bool,
    pub audio_transport: AudioTransportSnapshot,
    pub live_output: LiveOutputSnapshot,
    pub devices: Vec<DonderDeviceStatus>,
    pub history: EditHistoryState,
    /// When the active `.donder` script currently breaks one or more shows
    /// (loaded or deferred), names how many shows are affected so the editor
    /// can offer a direct Repair action.
    pub script_impact: Option<ScriptImpactNotice>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScriptImpactNotice {
    pub path: String,
    pub affected_count: u32,
}

/// Whether the GUI edit history has a step to undo or redo.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Type, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EditHistoryState {
    pub can_undo: bool,
    pub can_redo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ProjectHealth {
    Closed,
    Ready,
    Checking,
    Invalid,
}
