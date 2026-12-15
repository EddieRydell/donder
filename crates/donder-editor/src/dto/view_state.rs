use crate::dto::*;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedEditorViewState {
    pub cursor_anchor: u32,
    pub cursor_head: u32,
    pub scroll_top: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedSequenceViewportState {
    pub px_per_second: f32,
    pub left_gutter_width_px: f32,
    #[serde(default = "default_audio_strip_height_px")]
    pub audio_strip_height_px: f32,
    #[serde(default = "default_mark_ruler_height_px")]
    pub mark_ruler_height_px: f32,
    pub row_heights: BTreeMap<String, f32>,
    pub scroll_x_seconds: f64,
    pub scroll_y: f32,
    pub active_mark_collection_key: Option<String>,
    pub visible_mark_collection_keys: Vec<String>,
}

fn default_audio_strip_height_px() -> f32 {
    38.0
}

fn default_mark_ruler_height_px() -> f32 {
    18.0
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedGraphViewport {
    pub x: f32,
    pub y: f32,
    pub zoom: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedGraphNodeSize {
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedGraphViewState {
    pub viewport: Option<PersistedGraphViewport>,
    pub node_sizes: BTreeMap<String, PersistedGraphNodeSize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedGraphViewStateUpdate {
    pub path: String,
    pub object_key: String,
    pub state: PersistedGraphViewState,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedWindowState {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedPreviewWindowState {
    pub open: bool,
    pub geometry: Option<PersistedWindowState>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedEditorViewStateUpdate {
    pub path: String,
    pub state: PersistedEditorViewState,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedSequenceViewportStateUpdate {
    pub path: String,
    pub object_key: String,
    pub state: PersistedSequenceViewportState,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRestoreState {
    pub editor_states: BTreeMap<String, PersistedEditorViewState>,
    pub sequence_viewports: BTreeMap<String, PersistedSequenceViewportState>,
    pub spatial_views: BTreeMap<String, PersistedSpatialViewState>,
    pub graph_views: BTreeMap<String, PersistedGraphViewState>,
    /// Collapsed group occurrences shared across sequences, each a root-to-group fixture path.
    pub collapsed_group_paths: Vec<Vec<u32>>,
    /// Open state of project overview sections and sequence folders.
    pub project_sections: BTreeMap<String, bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SpatialGuideAxis {
    X,
    Y,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SpatialGuide {
    pub axis: SpatialGuideAxis,
    pub position_meters: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedSpatialViewState {
    pub guides: Vec<SpatialGuide>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PersistedSpatialViewStateUpdate {
    pub path: String,
    pub object_key: String,
    pub state: PersistedSpatialViewState,
}

/// One piece of view state the workbench or an editor keeps between sessions.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(tag = "type", content = "state", rename_all = "camelCase")]
pub enum ViewStateUpdate {
    WorkspaceLayout(WorkspaceLayoutState),
    WorkspaceExplorer(WorkspaceExplorerState),
    Editor(PersistedEditorViewStateUpdate),
    SequenceViewport(PersistedSequenceViewportStateUpdate),
    Graph(PersistedGraphViewStateUpdate),
    Spatial(PersistedSpatialViewStateUpdate),
    CollapsedGroupPaths(Vec<Vec<u32>>),
    ProjectSections(BTreeMap<String, bool>),
}
