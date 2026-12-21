//! Preferences are kept outside project files and transaction history.
//! Addresses use document paths and names, independent of session IDs.
use crate::Result;
use donder_editor::{dto::Reference, matching::SequenceClipMatch};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Type, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum EditorViewMode {
    #[default]
    Gui,
    Text,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SequenceFollowMode {
    Off,
    Page,
    Continuous,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SequenceInitialZoomMode {
    FitToWidth,
    FixedPxPerSecond,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SpatialUnit {
    Meters,
    Centimeters,
    Millimeters,
    Inches,
    Feet,
}
#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpatialSnapSettings {
    enabled: bool,
    spacing_meters: f64,
    unit: SpatialUnit,
}

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Shortcut {
    key: String,
    primary: bool,
    shift: bool,
    alt: bool,
}
#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeyBinding {
    command: String,
    shortcuts: Vec<Shortcut>,
}
#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClipRasterSettings {
    pub max_rows: u32,
}

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppSettings {
    pub editor_view_mode: EditorViewMode,
    pub reopen_last_project: bool,
    pub reopen_preview_window: bool,
    pub autosave_project_edits: bool,
    pub sequence_focus_preview: bool,
    pub sequence_initial_zoom_mode: SequenceInitialZoomMode,
    pub sequence_initial_px_per_second: f64,
    pub sequence_initial_lane_height_px: f64,
    pub sequence_follow_mode: SequenceFollowMode,
    pub sequence_snap: bool,
    pub sequence_marks_lane_only: bool,
    pub sequence_spectrogram_enabled: bool,
    pub sequence_spectrogram_fft_size: u32,
    pub sequence_spectrogram_time_resolution_ms: f64,
    pub sequence_clip_match: SequenceClipMatch,
    pub clip_raster: ClipRasterSettings,
    pub spatial_snap: SpatialSnapSettings,
    pub keybindings: Vec<KeyBinding>,
}
impl Default for AppSettings {
    fn default() -> Self {
        Self {
            editor_view_mode: EditorViewMode::Gui,
            reopen_last_project: true,
            reopen_preview_window: false,
            autosave_project_edits: false,
            sequence_focus_preview: false,
            sequence_initial_zoom_mode: SequenceInitialZoomMode::FitToWidth,
            sequence_initial_px_per_second: 80.,
            sequence_initial_lane_height_px: 42.,
            sequence_follow_mode: SequenceFollowMode::Page,
            sequence_snap: true,
            sequence_marks_lane_only: false,
            sequence_spectrogram_enabled: false,
            sequence_spectrogram_fft_size: 2048,
            sequence_spectrogram_time_resolution_ms: 10.,
            sequence_clip_match: SequenceClipMatch::default(),
            clip_raster: ClipRasterSettings { max_rows: 24 },
            spatial_snap: SpatialSnapSettings {
                enabled: false,
                spacing_meters: 0.1,
                unit: SpatialUnit::Meters,
            },
            keybindings: vec![],
        }
    }
}
impl AppSettings {
    pub(crate) fn validate(&self) -> Result<()> {
        if !(20.0..=12000.).contains(&self.sequence_initial_px_per_second)
            || !(24.0..=120.).contains(&self.sequence_initial_lane_height_px)
            || !(0.5..=100.).contains(&self.sequence_spectrogram_time_resolution_ms)
            || !matches!(
                self.sequence_spectrogram_fft_size,
                512 | 1024 | 2048 | 4096 | 8192 | 16384
            )
            || !(1..=200).contains(&self.clip_raster.max_rows)
            || !(self.spatial_snap.spacing_meters > 0.
                && self.spatial_snap.spacing_meters.is_finite())
        {
            return Err("Settings contain an invalid scale or resolution".into());
        }
        Ok(())
    }
}

#[derive(Clone, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SidebarView {
    #[default]
    Explorer,
    Search,
    Problems,
}
#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceLayoutState {
    pub sidebar_width_px: f64,
    pub sidebar_collapsed: bool,
    pub active_sidebar_view: SidebarView,
    pub inspector_width_px: f64,
    pub inspector_collapsed: bool,
}
impl Default for WorkspaceLayoutState {
    fn default() -> Self {
        Self {
            sidebar_width_px: 280.,
            sidebar_collapsed: false,
            active_sidebar_view: SidebarView::Explorer,
            inspector_width_px: 320.,
            inspector_collapsed: false,
        }
    }
}
#[derive(Clone, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceExplorerState {
    pub expanded_paths: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersistedEditorViewState {
    cursor_anchor: u32,
    cursor_head: u32,
    scroll_top: f64,
}
#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersistedSequenceViewportState {
    px_per_second: f64,
    left_gutter_width_px: f64,
    audio_strip_height_px: f64,
    mark_ruler_height_px: f64,
    row_heights: BTreeMap<String, f64>,
    scroll_x_seconds: f64,
    scroll_y: f64,
    active_mark_collection_key: Option<String>,
    visible_mark_collection_keys: Vec<String>,
}
#[derive(Clone, Serialize, Deserialize, Type)]
pub(crate) struct GraphNodeSize {
    width: f64,
    height: f64,
}
#[derive(Clone, Serialize, Deserialize, Type)]
pub(crate) struct GraphViewport {
    x: f64,
    y: f64,
    zoom: f64,
}
#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersistedGraphViewState {
    viewport: Option<GraphViewport>,
    node_sizes: BTreeMap<String, GraphNodeSize>,
}

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum GuideAxis {
    X,
    Y,
}
#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpatialGuide {
    axis: GuideAxis,
    position_meters: f64,
}
#[derive(Clone, Serialize, Deserialize, Type)]
pub(crate) struct PersistedSpatialViewState {
    guides: Vec<SpatialGuide>,
}

#[derive(Clone, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RestoreState {
    pub editor_states: BTreeMap<String, PersistedEditorViewState>,
    pub sequence_viewports: BTreeMap<String, PersistedSequenceViewportState>,
    pub graph_views: BTreeMap<String, PersistedGraphViewState>,
    pub spatial_views: BTreeMap<String, PersistedSpatialViewState>,
    pub project_sections: BTreeMap<String, bool>,
    pub collapsed_group_paths: Vec<Vec<u32>>,
}
#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EditorStateChange {
    path: String,
    state: PersistedEditorViewState,
}
#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum ViewStateChange {
    WorkspaceLayout {
        state: WorkspaceLayoutState,
    },
    WorkspaceExplorer {
        state: WorkspaceExplorerState,
    },
    Editor {
        state: EditorStateChange,
    },
    SequenceViewport {
        source: Reference,
        state: PersistedSequenceViewportState,
    },
    Spatial {
        source: Reference,
        state: PersistedSpatialViewState,
    },
    Graph {
        source: Reference,
        state: PersistedGraphViewState,
    },
    ProjectSection {
        section: String,
        open: bool,
    },
    CollapsedGroupPaths {
        paths: Vec<Vec<u32>>,
    },
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct ProjectView {
    pub tabs: Vec<String>,
    pub active: Option<String>,
    pub selected: BTreeMap<String, String>,
    pub layout: WorkspaceLayoutState,
    pub explorer: WorkspaceExplorerState,
    pub restore: RestoreState,
}
impl ProjectView {
    pub(crate) fn apply(&mut self, change: ViewStateChange) -> Result<()> {
        let key = |source: Reference| format!("{}::{}", source.path, source.object_key);
        let r = &mut self.restore;
        match change {
            ViewStateChange::WorkspaceLayout { state } => self.layout = state,
            ViewStateChange::WorkspaceExplorer { state } => self.explorer = state,
            ViewStateChange::Editor { state } => {
                r.editor_states.insert(state.path, state.state);
            }
            ViewStateChange::SequenceViewport { source, state } => {
                r.sequence_viewports.insert(key(source), state);
            }
            ViewStateChange::Graph { source, state } => {
                r.graph_views.insert(key(source), state);
            }
            ViewStateChange::Spatial { source, state } => {
                if state.guides.len() > 1000
                    || state.guides.iter().any(|g| g.position_meters.abs() > 2000.)
                {
                    return Err("Invalid guide position or count".into());
                }
                r.spatial_views.insert(key(source), state);
            }
            ViewStateChange::ProjectSection { section, open } => {
                r.project_sections.insert(section, open);
            }
            ViewStateChange::CollapsedGroupPaths { paths } => r.collapsed_group_paths = paths,
        }
        Ok(())
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Preferences {
    #[serde(skip)]
    file: Option<PathBuf>,
    pub settings: AppSettings,
    pub last_project: Option<PathBuf>,
    projects: BTreeMap<PathBuf, ProjectView>,
}
impl Preferences {
    pub(crate) fn open(dir: PathBuf) -> Result<Self> {
        let file = dir.join("preferences.json");
        let mut prefs = match fs_err::read(&file) {
            Ok(bytes) => serde_json::from_slice::<Self>(&bytes)
                .map_err(|e| format!("{}: {e}", file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e.to_string()),
        };
        prefs.settings.validate()?;
        prefs.file = Some(file);
        Ok(prefs)
    }
    pub(crate) fn restore(&self, root: &Path) -> Option<&ProjectView> {
        self.projects.get(root)
    }
    pub(crate) fn remember(&mut self, root: &Path, view: &ProjectView) {
        self.last_project = Some(root.into());
        self.projects.insert(root.into(), view.clone());
    }
    pub(crate) fn save(&self) -> Result<()> {
        let Some(path) = &self.file else {
            return Ok(());
        };
        let dir = path.parent().ok_or("Missing preferences folder")?;
        fs_err::create_dir_all(dir).map_err(|e| e.to_string())?;
        let mut f = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut f, self).map_err(|e| e.to_string())?;
        f.flush()
            .and_then(|_| f.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        f.persist(path).map_err(|e| e.to_string())?;
        Ok(())
    }
}
