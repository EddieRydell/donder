use fs_err as fs;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use tauri::{AppHandle, Manager};

use super::model::*;
use crate::desktop_state::remap_workspace_path;
use donder_editor::dto::{AppSettings, AppSnapshot, WorkspaceLayoutState};

const FILE_NAME: &str = "desktop-state.json";
const MAX_RECENT_PROJECTS: usize = 10;

pub(crate) fn sequence_viewport_key(path: &str, object_key: &str) -> String {
    format!("{path}::{object_key}")
}

fn remap_object_views<T>(views: &mut BTreeMap<String, T>, source: &str, destination: &str) {
    *views = std::mem::take(views)
        .into_iter()
        .map(|(key, state)| {
            let remapped = key.split_once("::").map_or(key.clone(), |(path, object)| {
                format!(
                    "{}::{object}",
                    remap_workspace_path(path, source, destination)
                )
            });
            (remapped, state)
        })
        .collect();
}

#[derive(Debug, Default)]
pub(crate) struct PersistenceService {
    inner: Mutex<PersistenceInner>,
}

impl PersistenceService {
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(PersistenceInner::default()),
        }
    }

    pub(crate) fn load(&self, app: &AppHandle) -> Result<Option<String>, String> {
        let path = persistence_path(app)?;
        let mut inner = self.inner();
        inner.path = Some(path.clone());
        inner.write_allowed = true;
        if !path.exists() {
            inner.save_now()?;
            return Ok(None);
        }
        let text = fs::read_to_string(&path).map_err(|error| error.to_string())?;
        let store = match decode_store(&text) {
            Ok(store) => store,
            Err(error) => {
                eprintln!(
                    "Resetting invalid desktop state at {}: {error}",
                    path.display()
                );
                inner.store = PersistedStore::default();
                inner.last_saved_text = None;
                inner.save_now()?;
                return Ok(None);
            }
        };
        let last_project = store.last_project.clone();
        inner.store = store;
        Ok(last_project)
    }

    pub(crate) fn settings(&self) -> AppSettings {
        self.inner().store.settings.clone()
    }

    pub(crate) fn workspace_layout(&self) -> WorkspaceLayoutState {
        self.inner().store.workspace_layout.clone()
    }

    pub(crate) fn record_settings(&self, settings: AppSettings) -> Result<(), String> {
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        inner.store.settings = settings;
        inner.save_now()
    }

    pub(crate) fn record_workspace_layout(
        &self,
        state: WorkspaceLayoutState,
    ) -> Result<(), String> {
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        inner.store.workspace_layout = state;
        inner.save_now()
    }

    pub(crate) fn live_output(&self) -> bool {
        self.inner().store.live_output
    }

    pub(crate) fn load_usage_cache(
        &self,
        project_root: &str,
    ) -> donder_project_io::ProjectUsageCache {
        let Some(path) = self.usage_cache_path(project_root) else {
            return donder_project_io::ProjectUsageCache::default();
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return donder_project_io::ProjectUsageCache::default();
        };
        serde_json::from_str::<donder_project_io::ProjectUsageCache>(&text)
            .ok()
            .filter(|cache| cache.version == donder_project_io::USAGE_CACHE_VERSION)
            .unwrap_or_default()
    }

    pub(crate) fn save_usage_cache(
        &self,
        project_root: &str,
        cache: &donder_project_io::ProjectUsageCache,
    ) {
        let Some(path) = self.usage_cache_path(project_root) else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        if fs::create_dir_all(parent).is_err() {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(cache) else {
            return;
        };
        if let Some(utf8) = camino::Utf8Path::from_path(&path) {
            let _ = donder_project_io::atomic_write(utf8, &bytes);
        }
    }

    fn usage_cache_path(&self, project_root: &str) -> Option<PathBuf> {
        let inner = self.inner();
        if !inner.write_allowed {
            return None;
        }
        let dir = inner.path.as_ref()?.parent()?.join("usage-cache");
        let hash = donder_project_io::content_fingerprint(project_root);
        Some(dir.join(format!("{hash:016x}.json")))
    }

    pub(crate) fn record_live_output(&self, enabled: bool) -> Result<(), String> {
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        inner.store.live_output = enabled;
        inner.save_now()
    }

    pub(crate) fn record_snapshot(&self, snapshot: &AppSnapshot) -> Result<(), String> {
        let Some(project_root) = snapshot.project_root.clone() else {
            return Ok(());
        };
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        let session = inner
            .store
            .projects
            .remove(&project_root)
            .unwrap_or_else(PersistedProjectSession::new);
        let session = session.with_snapshot(snapshot);
        inner.store.projects.insert(project_root.clone(), session);
        inner
            .store
            .recent_projects
            .retain(|entry| entry != &project_root);
        inner.store.recent_projects.push(project_root.clone());
        inner.store.last_project = Some(project_root);
        trim_recent_projects(&mut inner.store);
        inner.save_now()
    }

    pub(crate) fn record_editor_state(
        &self,
        project_root: &str,
        update: PersistedEditorViewStateUpdate,
    ) -> Result<(), String> {
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        let session = inner
            .store
            .projects
            .entry(project_root.to_string())
            .or_insert_with(PersistedProjectSession::new);
        session.editor_states.insert(update.path, update.state);
        inner.save_now()
    }

    pub(crate) fn sequence_transport(
        &self,
        project_root: &str,
        key: &str,
    ) -> PersistedSequenceTransport {
        self.inner()
            .store
            .projects
            .get(project_root)
            .and_then(|session| session.sequence_transports.get(key).copied())
            .unwrap_or_default()
    }

    pub(crate) fn record_sequence_transport(
        &self,
        project_root: &str,
        key: String,
        transport: PersistedSequenceTransport,
    ) -> Result<(), String> {
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        inner
            .store
            .projects
            .entry(project_root.to_string())
            .or_insert_with(PersistedProjectSession::new)
            .sequence_transports
            .insert(key, transport);
        inner.save_now()
    }

    pub(crate) fn record_sequence_viewport(
        &self,
        project_root: &str,
        update: PersistedSequenceViewportStateUpdate,
    ) -> Result<(), String> {
        if !update.state.px_per_second.is_finite()
            || update.state.px_per_second <= 0.0
            || !update.state.left_gutter_width_px.is_finite()
            || update.state.left_gutter_width_px <= 0.0
            || !update.state.audio_strip_height_px.is_finite()
            || update.state.audio_strip_height_px <= 0.0
            || !update.state.mark_ruler_height_px.is_finite()
            || update.state.mark_ruler_height_px <= 0.0
            || !update.state.scroll_x_seconds.is_finite()
            || update.state.scroll_x_seconds < 0.0
            || !update.state.scroll_y.is_finite()
            || update.state.scroll_y < 0.0
            || update
                .state
                .row_heights
                .values()
                .any(|height| !height.is_finite() || *height <= 0.0)
        {
            return Err(
                "Sequence viewport geometry must be finite with positive row heights and zoom."
                    .into(),
            );
        }
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        let session = inner
            .store
            .projects
            .entry(project_root.to_string())
            .or_insert_with(PersistedProjectSession::new);
        session.sequence_viewports.insert(
            sequence_viewport_key(&update.path, &update.object_key),
            update.state,
        );
        inner.save_now()
    }

    pub(crate) fn record_graph_view(
        &self,
        project_root: &str,
        update: PersistedGraphViewStateUpdate,
    ) -> Result<(), String> {
        if update.state.viewport.as_ref().is_some_and(|view| {
            !view.x.is_finite() || !view.y.is_finite() || !view.zoom.is_finite() || view.zoom <= 0.0
        }) || update.state.node_sizes.values().any(|size| {
            !size.width.is_finite()
                || !size.height.is_finite()
                || size.width <= 0.0
                || size.height <= 0.0
        }) {
            return Err("Graph view geometry must be finite with positive sizes and zoom.".into());
        }
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        let session = inner
            .store
            .projects
            .entry(project_root.to_string())
            .or_insert_with(PersistedProjectSession::new);
        session.graph_views.insert(
            sequence_viewport_key(&update.path, &update.object_key),
            update.state,
        );
        inner.save_now()
    }

    pub(crate) fn record_spatial_view(
        &self,
        project_root: &str,
        update: PersistedSpatialViewStateUpdate,
    ) -> Result<(), String> {
        if update.state.guides.len() > 1000
            || update.state.guides.iter().any(|guide| {
                !guide.position_meters.is_finite() || guide.position_meters.abs() > 2000.0
            })
        {
            return Err(
                "Use at most 1,000 guides with positions between -2,000 and 2,000 meters.".into(),
            );
        }
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        let session = inner
            .store
            .projects
            .entry(project_root.to_string())
            .or_insert_with(PersistedProjectSession::new);
        session.spatial_views.insert(
            sequence_viewport_key(&update.path, &update.object_key),
            update.state,
        );
        inner.save_now()
    }

    pub(crate) fn update_project_view(
        &self,
        project_root: &str,
        update: impl FnOnce(&mut PersistedProjectSession),
    ) -> Result<(), String> {
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        let session = inner
            .store
            .projects
            .entry(project_root.to_string())
            .or_insert_with(PersistedProjectSession::new);
        update(session);
        inner.save_now()
    }

    pub(crate) fn remap_project_paths(
        &self,
        project_root: &str,
        source: &str,
        destination: &str,
    ) -> Result<(), String> {
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        let Some(session) = inner.store.projects.get_mut(project_root) else {
            return Ok(());
        };
        for path in &mut session.tabs {
            *path = remap_workspace_path(path, source, destination);
        }
        if let Some(path) = &mut session.active_file {
            *path = remap_workspace_path(path, source, destination);
        }
        session.editor_states = std::mem::take(&mut session.editor_states)
            .into_iter()
            .map(|(path, state)| (remap_workspace_path(&path, source, destination), state))
            .collect();
        remap_object_views(&mut session.sequence_viewports, source, destination);
        remap_object_views(&mut session.graph_views, source, destination);
        remap_object_views(&mut session.spatial_views, source, destination);
        remap_object_views(&mut session.sequence_transports, source, destination);
        session.workspace_explorer.expanded_paths = session
            .workspace_explorer
            .expanded_paths
            .iter()
            .map(|path| remap_workspace_path(path, source, destination))
            .collect();
        inner.save_now()
    }

    pub(crate) fn restore_for_project(
        &self,
        project_root: &str,
        valid_paths: &std::collections::BTreeSet<String>,
    ) -> Option<ProjectSessionRestore> {
        let inner = self.inner();
        let session = inner.store.projects.get(project_root)?.clone();
        let stale_tabs = session
            .tabs
            .iter()
            .filter(|path| !valid_paths.contains(*path))
            .cloned()
            .collect::<Vec<_>>();
        Some(ProjectSessionRestore {
            session,
            stale_tabs,
        })
    }

    pub(crate) fn restore_view_state(&self, project_root: &str) -> ProjectRestoreState {
        let inner = self.inner();
        let Some(session) = inner.store.projects.get(project_root) else {
            return ProjectRestoreState::default();
        };
        ProjectRestoreState {
            editor_states: session.editor_states.clone(),
            sequence_viewports: session.sequence_viewports.clone(),
            spatial_views: session.spatial_views.clone(),
            graph_views: session.graph_views.clone(),
            collapsed_group_paths: session.collapsed_group_paths.clone(),
            project_sections: session.project_sections.clone(),
        }
    }

    pub(crate) fn record_main_window(&self, geometry: PersistedWindowState) -> Result<(), String> {
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        inner.store.main_window = Some(geometry);
        inner.save_now()
    }

    pub(crate) fn main_window(&self) -> Option<PersistedWindowState> {
        self.inner().store.main_window.clone()
    }

    pub(crate) fn record_preview_window(
        &self,
        state: PersistedPreviewWindowState,
    ) -> Result<(), String> {
        let mut inner = self.inner();
        if !inner.write_allowed {
            return Ok(());
        }
        inner.store.preview_window = state;
        inner.save_now()
    }

    pub(crate) fn preview_window(&self) -> PersistedPreviewWindowState {
        self.inner().store.preview_window.clone()
    }

    fn inner(&self) -> MutexGuard<'_, PersistenceInner> {
        match self.inner.lock() {
            Ok(inner) => inner,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct PersistenceInner {
    path: Option<PathBuf>,
    store: PersistedStore,
    write_allowed: bool,
    last_saved_text: Option<String>,
}

impl PersistenceInner {
    fn save_now(&mut self) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        let parent = path
            .parent()
            .ok_or_else(|| "Persistence path has no parent directory.".to_string())?;
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let text = serde_json::to_string_pretty(&self.store).map_err(|error| error.to_string())?;
        if self.last_saved_text.as_ref() == Some(&text) {
            return Ok(());
        }
        let path = camino::Utf8Path::from_path(&path)
            .ok_or_else(|| "Persistence path is not valid UTF-8.".to_string())?;
        donder_project_io::atomic_write(path, text.as_bytes())
            .map_err(|error| error.to_string())?;
        self.last_saved_text = Some(text);
        Ok(())
    }
}

fn decode_store(text: &str) -> Result<PersistedStore, String> {
    serde_json::from_str(text).map_err(|error| error.to_string())
}

fn persistence_path(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_config_dir()
        .map(|path| path.join(FILE_NAME))
        .map_err(|error| error.to_string())
}

fn trim_recent_projects(store: &mut PersistedStore) {
    store
        .recent_projects
        .retain(|project| store.projects.contains_key(project));
    if store.projects.len() <= MAX_RECENT_PROJECTS {
        return;
    }
    let protected = store.last_project.clone();
    let excess = store.projects.len().saturating_sub(MAX_RECENT_PROJECTS);
    let mut remove = Vec::with_capacity(excess);
    // Evict untracked entries first, then least-recently-used entries.
    for project in store.projects.keys() {
        if remove.len() >= excess {
            break;
        }
        if Some(project.as_str()) != protected.as_deref()
            && !store.recent_projects.iter().any(|entry| entry == project)
        {
            remove.push(project.clone());
        }
    }
    for project in &store.recent_projects {
        if remove.len() >= excess {
            break;
        }
        if Some(project.as_str()) != protected.as_deref() {
            remove.push(project.clone());
        }
    }
    for project in &remove {
        store.projects.remove(project);
    }
    store
        .recent_projects
        .retain(|project| store.projects.contains_key(project));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_sequence_row_heights_reach_disk_and_reopen_without_index_reassignment() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE_NAME);
        let service = PersistenceService::new();
        {
            let mut inner = service.inner();
            inner.path = Some(path.clone());
            inner.write_allowed = true;
        }
        let settings = AppSettings::default();
        let height = settings.sequence_initial_lane_height_px;
        let mut state = PersistedSequenceViewportState {
            px_per_second: settings.sequence_initial_px_per_second,
            left_gutter_width_px: height * 3.0,
            audio_strip_height_px: height,
            mark_ruler_height_px: height,
            row_heights: BTreeMap::from([
                ("1001:row:0".into(), height),
                ("1001:row:1".into(), height * 2.0),
                ("1:row:0".into(), height * 2.0),
                ("1:row:1".into(), height),
            ]),
            scroll_x_seconds: 0.0,
            scroll_y: 0.0,
            active_mark_collection_key: None,
            visible_mark_collection_keys: Vec::new(),
        };
        let update = |state| PersistedSequenceViewportStateUpdate {
            path: "show.data.donder".into(),
            object_key: "show".into(),
            state,
        };
        service
            .record_sequence_viewport("project", update(state.clone()))
            .unwrap();
        // Resizing one row preserves the other kind, including an empty hidden row.
        state.row_heights.insert("1001:row:0".into(), height * 2.0);
        service
            .record_sequence_viewport("project", update(state.clone()))
            .unwrap();
        let saved = fs_err::read_to_string(&path).unwrap();
        let reopened = decode_store(&saved).unwrap();
        let key = sequence_viewport_key("show.data.donder", "show");
        assert_eq!(
            reopened.projects["project"].sequence_viewports[&key].row_heights,
            state.row_heights
        );
        state.row_heights.insert("1001:row:1".into(), f32::NAN);
        assert!(
            service
                .record_sequence_viewport("project", update(state))
                .is_err()
        );
        assert_eq!(fs_err::read_to_string(&path).unwrap(), saved);
    }

    #[test]
    fn spatial_guides_persist_per_object_and_remap_with_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE_NAME);
        let service = PersistenceService::new();
        {
            let mut inner = service.inner();
            inner.path = Some(path.clone());
            inner.write_allowed = true;
        }
        let update = |object: &str, value| PersistedSpatialViewStateUpdate {
            path: "show.donder".into(),
            object_key: object.into(),
            state: PersistedSpatialViewState {
                guides: vec![SpatialGuide {
                    axis: SpatialGuideAxis::X,
                    position_meters: value,
                }],
            },
        };
        service
            .record_spatial_view("project", update("first", 0.0254))
            .unwrap();
        service
            .record_spatial_view("project", update("second", -2.0))
            .unwrap();
        assert!(
            service
                .record_spatial_view("project", update("first", f64::NAN))
                .is_err()
        );
        service
            .remap_project_paths("project", "show.donder", "folder/show.donder")
            .unwrap();
        let stored = decode_store(&fs::read_to_string(path).unwrap()).unwrap();
        let views = &stored.projects["project"].spatial_views;
        assert_eq!(views.len(), 2);
        for (object, value) in [("first", 0.0254), ("second", -2.0)] {
            let key = sequence_viewport_key("folder/show.donder", object);
            assert_eq!(views[&key].guides[0].position_meters, value);
        }
    }

    #[test]
    fn current_desktop_state_roundtrips() {
        let mut original = serde_json::to_value(PersistedStore::default()).unwrap();
        original["settings"]["autosaveProjectEdits"] = serde_json::json!(false);
        original["workspaceLayout"]["sidebarWidthPx"] = serde_json::json!(345.0);
        original["lastProject"] = serde_json::json!("C:/project");
        let loaded = decode_store(&original.to_string()).unwrap();
        assert_eq!(serde_json::to_value(loaded).unwrap(), original);
    }

    #[test]
    fn rapid_persisted_changes_reach_disk_without_a_throttle() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE_NAME);
        let service = PersistenceService::new();
        {
            let mut inner = service.inner();
            inner.path = Some(path.clone());
            inner.write_allowed = true;
        }
        service
            .record_workspace_layout(WorkspaceLayoutState::default())
            .unwrap();
        for cursor in [1, 41] {
            service
                .record_editor_state(
                    "C:/project",
                    PersistedEditorViewStateUpdate {
                        path: "project.data.donder".into(),
                        state: PersistedEditorViewState {
                            cursor_anchor: cursor,
                            cursor_head: cursor,
                            scroll_top: cursor as f32,
                        },
                    },
                )
                .unwrap();
        }
        let stored = decode_store(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            stored.projects["C:/project"].editor_states["project.data.donder"].cursor_head,
            41
        );
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
