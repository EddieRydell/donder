use super::*;

/// List the sequence's output ports and suggested FSEQ frame intervals in milliseconds.
#[tauri::command]
#[specta::specta]
pub(crate) fn sequence_export_options(
    request: GuiDocumentRequest,
    state: State<'_, DesktopState>,
) -> Result<donder_editor::dto::SequenceExportOptions, String> {
    state.sequence_export_options(&request)
}

/// Export selected output port indices as a .dondershow file. Get indices from sequenceExportOptions.
#[tauri::command]
#[specta::specta]
pub(crate) async fn export_show_file(
    request: GuiDocumentRequest,
    outputs: Vec<u32>,
    state: State<'_, DesktopState>,
) -> Result<Option<String>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let name = state.sequence_export_name(&request)?;
        let bytes = state.prepare_show_export(&request, &outputs)?;
        save_export_file("Export show", "Donder show", &name, "dondershow", &bytes)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Render selected port indices as FSEQ. stepMillis is the frame interval, for example 10 for 100 fps.
#[tauri::command]
#[specta::specta]
pub(crate) async fn export_fseq_file(
    request: GuiDocumentRequest,
    outputs: Vec<u32>,
    step_millis: u8,
    progress: tauri::ipc::Channel<donder_editor::dto::ExportProgress>,
    state: State<'_, DesktopState>,
) -> Result<Option<String>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // Rendering takes a while, so the destination is chosen before it starts.
        let name = state.sequence_export_name(&request)?;
        let Some(path) =
            choose_export_path("Export FSEQ sequence", "FSEQ sequence", &name, "fseq")?
        else {
            return Ok(None);
        };
        // A closed dialog must not stop the export.
        let send = |stage| {
            let _ = progress.send(stage);
        };
        let bytes = state.prepare_fseq_export(&request, &outputs, step_millis, send)?;
        send(donder_editor::dto::ExportProgress::Saving);
        write_export_file(&path, &bytes)?;
        Ok(Some(path.to_string()))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Save a preview frame as PNG or, on desktop, render a video as MP4 using the supplied preview appearance.
#[tauri::command]
#[specta::specta]
pub(crate) async fn export_preview_file(
    request: GuiDocumentRequest,
    appearance: donder_editor::dto::PreviewAppearance,
    options: donder_editor::dto::PreviewExport,
    progress: tauri::ipc::Channel<donder_editor::dto::ExportProgress>,
    state: State<'_, DesktopState>,
) -> Result<Option<String>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // Rendering takes a while, so the destination is chosen before it starts.
        let name = state.sequence_export_name(&request)?;
        let (title, format, extension) = match options {
            donder_editor::dto::PreviewExport::Frame { .. } => ("Save frame", "PNG image", "png"),
            donder_editor::dto::PreviewExport::Video { .. } => ("Export video", "MP4 video", "mp4"),
        };
        let Some(path) = choose_export_path(title, format, &name, extension)? else {
            return Ok(None);
        };
        donder_preview::save_preview(&path, |writer| {
            state.prepare_preview_export(&request, appearance, options, writer, |stage| {
                let _ = progress.send(stage);
            })
        })?;
        Ok(Some(path.to_string()))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Ask for a destination with `extension` and write `bytes` there.
fn save_export_file(
    title: &str,
    filter: &str,
    name: &str,
    extension: &str,
    bytes: &[u8],
) -> Result<Option<String>, String> {
    let Some(path) = choose_export_path(title, filter, name, extension)? else {
        return Ok(None);
    };
    write_export_file(&path, bytes)?;
    Ok(Some(path.to_string()))
}

/// Ask for a destination with `extension`, suggesting `name`; `None` when
/// the user cancels.
fn choose_export_path(
    title: &str,
    filter: &str,
    name: &str,
    extension: &str,
) -> Result<Option<camino::Utf8PathBuf>, String> {
    let Some(path) = rfd::FileDialog::new()
        .set_title(title)
        .add_filter(filter, &[extension])
        .set_file_name(format!("{name}.{extension}"))
        .save_file()
    else {
        return Ok(None);
    };
    let path = camino::Utf8PathBuf::from_path_buf(path).map_err(|_| "Choose a UTF-8 file path.")?;
    if path.extension() != Some(extension) {
        return Err(format!("Export files must use the .{extension} extension."));
    }
    Ok(Some(path))
}

fn write_export_file(path: &camino::Utf8Path, bytes: &[u8]) -> Result<(), String> {
    donder_project_io::atomic_write(path, bytes)
        .map_err(|error| format!("Could not save the export: {error}"))
}

/// Inspect the typed fields and editable contents of an object using a request from resolveGuiSource.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn get_gui_document(
    request: GuiDocumentRequest,
    state: State<'_, DesktopState>,
) -> donder_editor::dto::GuiDocumentResult {
    state.get_gui_document(request)
}

/// Read editable parameters and details for specific clip IDs in a sequence.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn get_sequence_clip_details(
    request: GuiDocumentRequest,
    clip_ids: Vec<u32>,
    state: State<'_, DesktopState>,
) -> Result<donder_editor::dto::SequenceClipDetailsResult, String> {
    state.get_sequence_clip_details(request, clip_ids)
}

/// Find clips matching the seed IDs by the requested criteria and parameters. Returns a selection without editing the sequence.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn match_sequence_clips(
    request: GuiDocumentRequest,
    query: donder_editor::dto::SequenceClipMatchRequest,
    state: State<'_, DesktopState>,
) -> Result<donder_editor::dto::SequenceSelection, String> {
    state.match_sequence_clips(request, query)
}

/// Queue timeline thumbnails for visible clip IDs. Use takeSequenceClipRasterResults to read completed previews.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn request_sequence_clip_rasters(
    request: SequenceClipRasterRequest,
    state: State<'_, DesktopState>,
) -> SequenceClipRasterResponse {
    state.request_sequence_clip_rasters(request)
}

/// Read timeline thumbnails changed since the supplied raster revision and the number still pending.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn take_sequence_clip_raster_results(
    request: GuiDocumentRequest,
    since_revision: u32,
    state: State<'_, DesktopState>,
) -> SequenceClipRasterResultBatch {
    state.take_sequence_clip_raster_results(request, since_revision)
}

/// Edit a typed object at the current project revision. Inspect change for success, refusal or required confirmation before continuing.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn apply_gui_edit(
    request: GuiDocumentRequest,
    edit: GuiEdit,
    state: State<'_, DesktopState>,
) -> GuiEditUpdate {
    state.edit_gui_document(request, edit)
}

/// Apply the edit that waits for the person to confirm its changes to other
/// objects.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn confirm_gui_edit(
    request: GuiDocumentRequest,
    state: State<'_, DesktopState>,
) -> GuiEditUpdate {
    state.confirm_gui_edit(request)
}

/// What would refuse `edit` of the open object, a draft form's edit; none
/// when it would be accepted. Nothing changes.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn check_gui_edit(
    request: GuiDocumentRequest,
    edit: GuiEdit,
    state: State<'_, DesktopState>,
) -> Option<donder_editor::dto::GuiProblem> {
    state.check_gui_edit(&request, edit)
}

/// Finish a graph editing session and refresh the composition preview.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn finish_composition_graph_editing(state: State<'_, DesktopState>) -> AppSnapshot {
    state.finish_composition_graph_editing()
}

/// Copy the selected clips or marks to the clipboard without modifying the sequence.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn copy_sequence_selection(
    request: GuiDocumentRequest,
    selection: SequenceSelection,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> GuiEditUpdate {
    let (update, text) = state.copy_sequence_selection(request, selection);
    write_clipboard(&app, &state, update, text)
}

/// Copy a sequence selection to the system clipboard and remove it.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn cut_sequence_selection(
    request: GuiDocumentRequest,
    selection: SequenceSelection,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> GuiEditUpdate {
    let (update, text) = state.cut_sequence_selection(request, selection);
    write_clipboard(&app, &state, update, text)
}

/// Paste the system clipboard into the open sequence; the pasted items become
/// the selection. A clipboard without Donder clips or marks pastes nothing.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn paste_sequence(
    request: GuiDocumentRequest,
    anchor: donder_editor::dto::SequencePasteAnchor,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> GuiEditUpdate {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    match app.clipboard().read_text() {
        Ok(text) => state.paste_sequence(request, anchor, &text),
        _ => state.unchanged_gui_update(&request),
    }
}

/// `update`, once `text` is on the system clipboard; the status bar says
/// when the clipboard refused it.
fn write_clipboard(
    app: &AppHandle,
    state: &DesktopState,
    update: GuiEditUpdate,
    text: Option<String>,
) -> GuiEditUpdate {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    match text.map(|text| app.clipboard().write_text(text)) {
        Some(Err(_)) => GuiEditUpdate {
            snapshot: state.update_snapshot(|snapshot| {
                snapshot.status = "Couldn't copy to the clipboard.".to_string();
            }),
            ..update
        },
        _ => update,
    }
}

/// Ask the user to choose an audio file, import it into the project and assign it to the sequence.
#[tauri::command]
#[specta::specta]
pub(crate) fn choose_sequence_audio(
    request: GuiDocumentRequest,
    state: State<'_, DesktopState>,
) -> GuiEditUpdate {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Audio", crate::audio::AUDIO_EXTENSIONS)
        .pick_file()
    else {
        return crate::desktop_state::gui_update(
            state.snapshot(),
            GuiDocumentChange::Document {
                document: state.get_gui_document(request).document,
            },
        );
    };
    let snapshot = state.snapshot();
    let import_path = match super::import_external_asset(&snapshot, &path, "audio") {
        Ok(path) => path,
        Err(message) => {
            let snapshot = state.update_snapshot(|snapshot| {
                snapshot.status = message;
            });
            return crate::desktop_state::gui_update(
                snapshot,
                GuiDocumentChange::Document {
                    document: state.get_gui_document(request).document,
                },
            );
        }
    };
    state.edit_gui_document(
        request,
        GuiEdit::put(
            GuiSite::object(GuiField::Audio),
            GuiValue::OptionalText {
                text: Some(import_path),
            },
        ),
    )
}

/// A font file the user chooses, by its project-relative path, copied into
/// the project's `fonts` directory when it is outside the project; `None`
/// when the user cancels.
#[tauri::command]
#[specta::specta]
pub(crate) fn choose_font_file(state: State<'_, DesktopState>) -> Result<Option<String>, String> {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Font", &["ttf", "otf"])
        .pick_file()
    else {
        return Ok(None);
    };
    super::import_external_asset(&state.snapshot(), &path, "fonts").map(Some)
}

/// An image file the user chooses, by its project-relative path, copied
/// into the project's `images` directory when it is outside the project;
/// `None` when the user cancels.
#[tauri::command]
#[specta::specta]
pub(crate) fn choose_image_file(state: State<'_, DesktopState>) -> Result<Option<String>, String> {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Image", &["png", "jpg", "jpeg", "gif", "bmp", "webp"])
        .pick_file()
    else {
        return Ok(None);
    };
    super::import_external_asset(&state.snapshot(), &path, "images").map(Some)
}

/// A view that lists Donder controllers opened (`true`) or closed (`false`);
/// discovery runs while one is open.
#[tauri::command]
#[specta::specta]
pub(crate) fn watch_devices(watching: bool, state: State<'_, DesktopState>) {
    state.watch_devices(watching);
}

/// Change the name on a physical Donder controller identified by its device ID.
#[tauri::command]
#[specta::specta]
pub(crate) async fn rename_device(
    id: String,
    name: String,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.rename_device(&id, &name))
        .await
        .map_err(|error| error.to_string())?
}

/// Configure a physical Donder controller's network by device ID. A change may disconnect the device.
#[tauri::command]
#[specta::specta]
pub(crate) async fn set_device_network(
    id: String,
    network: Option<donder_editor::dto::DonderDeviceNetworkRequest>,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.set_device_network(&id, network))
        .await
        .map_err(|error| error.to_string())?
}

/// Apply a nonempty list of sequence member edits to the active sequence as one undoable operation. Use applyGuiEdit for changes requiring review.
#[tauri::command(async)]
#[specta::specta]
pub(crate) fn apply_gui_batch(
    epoch: u32,
    request: GuiDocumentRequest,
    edits: Vec<GuiEdit>,
    state: State<'_, DesktopState>,
) -> GuiEditUpdate {
    state.edit_sequence_batch(epoch, request, edits)
}

#[tauri::command]
#[specta::specta]
pub(crate) fn authoring_reply(
    id: String,
    result: Option<String>,
    error: Option<String>,
    state: State<'_, crate::authoring::Connection>,
) {
    state.reply(id, result, error);
}
