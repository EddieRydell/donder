use super::*;

/// Apply text changes to an open document at its expected document revision. Read documentText before editing.
#[tauri::command]
#[specta::specta]
pub(crate) fn update_document(
    update: donder_editor::dto::DocumentUpdate,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    state.update_document(update)
}

/// An open document's working text and revision.
#[tauri::command]
#[specta::specta]
pub(crate) fn document_text(
    project_epoch: u32,
    path: String,
    state: State<'_, DesktopState>,
) -> Result<donder_editor::dto::DocumentText, String> {
    state.document_text(project_epoch, &path)
}

/// Send one JSON-RPC message to the language server; replies arrive as
/// [`LanguageServerMessage`](crate::events::LanguageServerMessage) events.
#[tauri::command]
#[specta::specta]
pub(crate) fn language_server_send(
    message: String,
    host: State<'_, crate::language_server::LanguageServerHost>,
) -> Result<(), String> {
    host.send(&message)
}

/// Apply language-server edits, such as a rename, to project documents.
#[tauri::command]
#[specta::specta]
pub(crate) fn apply_text_edits(
    project_epoch: u32,
    edits: Vec<donder_editor::dto::DocumentTextEdits>,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    state.apply_text_edits(project_epoch, edits)
}

/// Import an unreferenced document from the project root.
#[tauri::command]
#[specta::specta]
pub(crate) fn include_document(
    project_epoch: u32,
    inclusion: donder_project_io::Inclusion,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    state.include_document(project_epoch, inclusion)
}

/// Save pending project changes and inspect the returned snapshot for save failures or conflicts.
#[tauri::command]
#[specta::specta]
pub(crate) fn save_all(state: State<'_, DesktopState>) -> Result<AppSnapshot, String> {
    state.save_all()
}

/// Open, create, import, reload or close a project or file. Use the snapshot epoch and revision with a null decision first. The browser opens saved projects through My projects.
#[tauri::command]
#[specta::specta]
pub(crate) async fn request_transition(
    request: donder_editor::dto::TransitionRequest,
    state: State<'_, DesktopState>,
) -> Result<donder_editor::dto::TransitionResult, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.request_transition(request))
        .await
        .map_err(|error| error.to_string())?
}

/// Check the project on disk for changes made outside Donder and report conflicts with local edits.
#[tauri::command]
#[specta::specta]
pub(crate) fn reconcile_external_files(
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    state.reconcile_external_files()
}

/// Resolve one file's disk conflict with the selected decision and the matching project epoch and revision.
#[tauri::command]
#[specta::specta]
pub(crate) fn resolve_external_conflict(
    epoch: u32,
    path: String,
    revision: u32,
    decision: donder_editor::dto::ExternalConflictDecision,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    state.resolve_external_conflict(epoch, path, revision, decision)
}

/// Shut down live output and exit the desktop editor after requestTransition approves closing the application.
#[tauri::command]
#[specta::specta]
pub(crate) fn complete_close(
    epoch: u32,
    revision: u32,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<(), String> {
    state.finish_close(epoch, revision, || {
        if let Some(window) = app.get_window("main")
            && let Some(geometry) = crate::persistence::read_window_state(&window)
            && let Err(error) = state.persistence().record_main_window(geometry)
        {
            eprintln!("Could not save main window state before exit: {error}");
        }
        let preview = app.state::<crate::preview::PreviewWindowService>();
        if let Err(error) = preview.close_for_main_shutdown(state.persistence()) {
            eprintln!("Could not close preview window before exit: {error}");
        }
        state.record_playhead();
        state.shutdown_live_output();
        if !app
            .state::<crate::authoring::Connection>()
            .finish_attached_close()
        {
            app.exit(0);
        }
        Ok(())
    })
}

/// Open or activate a project-relative file. Read activeDocumentDescriptor.guiObjects for its editable object keys.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn open_file(path: String, state: State<'_, DesktopState>) -> AppSnapshot {
    state.set_active_file_path(&path)
}

/// Move an open file's tab to a zero-based position in the tab strip.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn move_tab(path: String, index: u32, state: State<'_, DesktopState>) -> AppSnapshot {
    state.move_tab(&path, index)
}

/// Get a revision-bound document request for a project-relative path and object key. Use it for inspection and editing.
#[tauri::command]
#[specta::specta]
pub(crate) fn resolve_gui_source(
    path: String,
    object_key: String,
    state: State<'_, DesktopState>,
) -> Result<GuiDocumentRequest, String> {
    state.resolve_gui_source(&path, &object_key)
}

/// Switch the editor between the graphical and source views.
#[tauri::command]
#[specta::specta]
pub(crate) fn set_editor_view_mode(
    mode: EditorViewMode,
    state: State<'_, DesktopState>,
) -> AppSnapshot {
    state.set_editor_view_mode(mode)
}

/// Record one workspace layout, editor view, timeline viewport or other view preference.
#[tauri::command]
#[specta::specta]
pub(crate) fn save_view_state(
    update: ViewStateUpdate,
    state: State<'_, DesktopState>,
) -> AppSnapshot {
    state.save_view_state(update)
}

/// Undo the latest available edit in the active editor and return the updated snapshot.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn undo_active_edit(state: State<'_, DesktopState>) -> AppSnapshot {
    state.undo_active_edit()
}

/// Reapply the next undone edit in the active editor and return the updated snapshot.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn redo_active_edit(state: State<'_, DesktopState>) -> AppSnapshot {
    state.redo_active_edit()
}
