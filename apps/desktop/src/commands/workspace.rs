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
    if let Err(error) = preview.set_three_d(snapshot.settings.preview_three_d) {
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
    state.mark_frontend_ready();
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

/// Analyze repairable issues across the project, optionally scanning deferred
/// sequences that import any of `extra_script_paths`.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn analyze_project_repairs(
    extra_script_paths: Vec<String>,
    state: State<'_, DesktopState>,
) -> Result<donder_editor::dto::ProjectRepairPlan, String> {
    state.analyze_project_repairs(extra_script_paths)
}

/// Apply selected project repairs and re-check the project.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn apply_project_repairs(
    project_epoch: u32,
    extra_script_paths: Vec<String>,
    choices: Vec<donder_editor::dto::RepairChoice>,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    state.apply_project_repairs(project_epoch, extra_script_paths, choices)
}

/// Choose a replacement file for a missing asset or document during repair,
/// returning its project-relative path (importing external assets when appropriate).
#[tauri::command]
#[specta::specta]
pub(crate) fn choose_repair_file(
    filter: Option<String>,
    state: State<'_, DesktopState>,
) -> Result<Option<String>, String> {
    let snapshot = state.snapshot();
    let project_root = snapshot
        .project_root
        .as_deref()
        .ok_or_else(|| "No project is loaded.".to_string())?;
    let mut dialog = rfd::FileDialog::new().set_directory(project_root);
    let asset_dir = match filter.as_deref() {
        Some("audio") => {
            dialog = dialog.add_filter("Audio", crate::audio::AUDIO_EXTENSIONS);
            Some("audio")
        }
        Some("font") => {
            dialog = dialog.add_filter("Font", &["ttf", "otf"]);
            Some("fonts")
        }
        Some("image") => {
            dialog = dialog.add_filter("Image", &["png", "jpg", "jpeg", "gif", "bmp", "webp"]);
            Some("images")
        }
        Some("donder") => {
            dialog = dialog.add_filter("Donder document", &["donder"]);
            None
        }
        _ => Some("assets"),
    };
    let Some(path) = dialog.pick_file() else {
        return Ok(None);
    };
    match asset_dir {
        Some(directory) => super::import_external_asset(&snapshot, &path, directory).map(Some),
        None => {
            let selected = fs::canonicalize(&path)
                .map_err(|error| format!("Could not read the selected file: {error}"))?;
            let root = fs::canonicalize(project_root)
                .map_err(|error| format!("Could not resolve project directory: {error}"))?;
            if !selected.starts_with(&root) {
                return Err("Choose a Donder document inside the current project.".into());
            }
            selected
                .strip_prefix(&root)
                .ok()
                .and_then(|rel| rel.to_str())
                .map(|rel| Some(rel.replace('\\', "/")))
                .ok_or_else(|| "The selected path is not valid UTF-8.".into())
        }
    }
}
