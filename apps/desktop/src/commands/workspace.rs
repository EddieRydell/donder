use super::*;

/// Replace the editor settings. Start with the current snapshot settings to preserve unrelated preferences.
#[tauri::command]
#[specta::specta]
pub(crate) fn update_app_settings(
    settings: AppSettings,
    preview: State<'_, crate::preview::PreviewWindowService>,
    state: State<'_, DesktopState>,
) -> AppSnapshot {
    let snapshot = state.update_app_settings(settings);
    if let Err(error) = preview
        .set_three_d(snapshot.settings.preview_three_d)
        .and_then(|()| preview.set_compute_backend(snapshot.settings.compute_backend))
    {
        return state.update_snapshot(|snapshot| {
            snapshot.preview_error = Some(format!("Preview failed: {error}"));
        });
    }
    snapshot
}

/// Find text in project files, including working edits. Use requestId to match the response to the query.
#[tauri::command]
#[specta::specta]
pub(crate) fn search_project(
    request: ProjectSearchRequest,
    state: State<'_, DesktopState>,
) -> Result<ProjectSearchResponse, String> {
    state.search_project(request)
}

/// Preview the files, imports and open tabs affected by moving or renaming a project path.
#[tauri::command]
#[specta::specta]
pub(crate) fn plan_workspace_path_change(
    request: WorkspacePathChangeRequest,
    state: State<'_, DesktopState>,
) -> Result<WorkspacePathChangePlan, String> {
    state.plan_workspace_path_change(request)
}

/// Move or rename a project file or folder and update references. Use the reviewed plan's request at the same revision.
#[tauri::command]
#[specta::specta]
pub(crate) fn apply_workspace_path_change(
    request: WorkspacePathChangeRequest,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    state.apply_workspace_path_change(request)
}

/// Read saved editor, graph, spatial and timeline views for the project.
#[tauri::command]
#[specta::specta]
pub(crate) fn get_restored_view_state(state: State<'_, DesktopState>) -> ProjectRestoreState {
    state.restored_view_state()
}

/// Create a file with the given name under the project-relative parent directory.
#[tauri::command]
#[specta::specta]
pub(crate) fn create_file(
    parent: String,
    name: String,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    state.create_file(&parent, &name)
}

/// Create a folder under the project-relative parent directory.
#[tauri::command]
#[specta::specta]
pub(crate) fn create_directory(
    parent: String,
    name: String,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    state.create_directory(&parent, &name)
}

/// Delete a project file or directory. Review affected references with planDeletePath first.
#[tauri::command]
#[specta::specta]
pub(crate) fn delete_path(path: String, state: State<'_, DesktopState>) -> AppSnapshot {
    state.delete_path(&path)
}

/// What deleting `path` also changes in the documents that stay, to confirm
/// first; why it cannot be deleted.
#[tauri::command]
#[specta::specta]
pub(crate) fn plan_delete_path(
    path: String,
    state: State<'_, DesktopState>,
) -> Result<Vec<String>, String> {
    state.plan_delete_path(&path)
}

/// Show or hide the workspace sidebar without closing any files.
#[tauri::command]
#[specta::specta]
pub(crate) fn toggle_project_tree(state: State<'_, DesktopState>) -> AppSnapshot {
    state.update_snapshot(|snapshot| {
        snapshot.workspace_layout.sidebar_collapsed = !snapshot.workspace_layout.sidebar_collapsed;
    })
}
