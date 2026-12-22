use super::*;

/// Read the open project, active file, tabs, diagnostics, playback state and current revisions before editing.
#[tauri::command]
#[specta::specta]
pub(crate) fn get_snapshot(state: State<'_, DesktopState>) -> AppSnapshot {
    state.snapshot()
}
