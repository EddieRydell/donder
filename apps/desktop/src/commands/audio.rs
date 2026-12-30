use super::*;

/// Load the sequence audio into the playback transport without starting playback.
#[tauri::command]
#[specta::specta]
pub(crate) fn load_sequence_audio(
    request: GuiDocumentRequest,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> AppSnapshot {
    publish_audio_snapshot(&app, state.load_sequence_audio(request))
}

/// Release the audio loaded in the playback transport without removing the sequence's audio assignment.
#[tauri::command]
#[specta::specta]
pub(crate) fn unload_audio(app: AppHandle, state: State<'_, DesktopState>) -> AppSnapshot {
    publish_audio_snapshot(&app, state.unload_audio())
}

/// Start or resume sequence playback from the playhead within the selected range.
#[tauri::command]
#[specta::specta]
pub(crate) async fn audio_play(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    let owned = state.inner().clone();
    let snapshot = tauri::async_runtime::spawn_blocking(move || owned.audio_play())
        .await
        .map_err(|error| format!("Audio transport worker failed: {error}"))?;
    let snapshot = publish_audio_snapshot(&app, snapshot);
    if matches!(snapshot.audio_transport.state, AudioTransportState::Playing) {
        start_audio_transport_poll(app.clone());
        if snapshot.settings.sequence_focus_preview && !snapshot.preview_open {
            let preview = app.state::<crate::preview::PreviewWindowService>();
            return Ok(set_preview_window_open(true, app.clone(), preview, state));
        }
    }
    Ok(snapshot)
}

/// Pause playback and keep the current playhead position.
#[tauri::command]
#[specta::specta]
pub(crate) async fn audio_pause(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    let owned = state.inner().clone();
    let snapshot = tauri::async_runtime::spawn_blocking(move || owned.audio_pause())
        .await
        .map_err(|error| format!("Audio transport worker failed: {error}"))?;
    Ok(publish_audio_snapshot(&app, snapshot))
}

/// Stop playback and return the playhead to its home position.
#[tauri::command]
#[specta::specta]
pub(crate) async fn audio_stop(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    let owned = state.inner().clone();
    let snapshot = tauri::async_runtime::spawn_blocking(move || owned.audio_stop())
        .await
        .map_err(|error| format!("Audio transport worker failed: {error}"))?;
    Ok(publish_audio_snapshot(&app, snapshot))
}

/// Reset the playhead and home position to zero and clear the playback range.
#[tauri::command]
#[specta::specta]
pub(crate) async fn audio_rewind_to_zero(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    let owned = state.inner().clone();
    let snapshot = tauri::async_runtime::spawn_blocking(move || owned.audio_rewind_to_zero())
        .await
        .map_err(|error| format!("Audio transport worker failed: {error}"))?;
    Ok(publish_audio_snapshot(&app, snapshot))
}

/// Move the playhead to a time in seconds and set the return position for Stop.
#[tauri::command]
#[specta::specta]
pub(crate) async fn audio_seek(
    position_seconds: f64,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    let owned = state.inner().clone();
    let snapshot = tauri::async_runtime::spawn_blocking(move || owned.audio_seek(position_seconds))
        .await
        .map_err(|error| format!("Audio transport worker failed: {error}"))?;
    Ok(publish_audio_snapshot(&app, snapshot))
}

/// Set the playback speed and frame timing. One million show microseconds per second is normal speed.
#[tauri::command]
#[specta::specta]
pub(crate) async fn audio_set_playback_speed(
    speed: PlaybackSpeed,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    let rate = donder_language::time::PlaybackRate::try_from(speed)?;
    let owned = state.inner().clone();
    let snapshot =
        tauri::async_runtime::spawn_blocking(move || owned.audio_set_playback_rate(rate))
            .await
            .map_err(|error| format!("Audio transport worker failed: {error}"))?;
    Ok(publish_audio_snapshot(&app, snapshot))
}

/// Restrict playback to a time interval in seconds. Pass null to clear the range.
#[tauri::command]
#[specta::specta]
pub(crate) async fn audio_set_range(
    range: Option<PlaybackRange>,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    let owned = state.inner().clone();
    let snapshot = tauri::async_runtime::spawn_blocking(move || owned.audio_set_range(range))
        .await
        .map_err(|error| format!("Audio transport worker failed: {error}"))??;
    Ok(publish_audio_snapshot(&app, snapshot))
}

/// Enable or disable repeated playback of the selected range or the whole sequence.
#[tauri::command]
#[specta::specta]
pub(crate) async fn audio_set_looping(
    looping: bool,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    let owned = state.inner().clone();
    let snapshot = tauri::async_runtime::spawn_blocking(move || owned.audio_set_looping(looping))
        .await
        .map_err(|error| format!("Audio transport worker failed: {error}"))?;
    Ok(publish_audio_snapshot(&app, snapshot))
}

/// Analyze the sequence audio for beat timing without changing the project.
#[tauri::command]
#[specta::specta]
pub(crate) async fn detect_sequence_beats(
    request: GuiDocumentRequest,
    state: State<'_, DesktopState>,
) -> Result<donder_editor::dto::SequenceBeatDetection, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.detect_sequence_beats(&request))
        .await
        .map_err(|error| format!("Beat detection worker failed: {error}"))?
}

/// Compute curve points from the sequence audio using the proposed settings and optional clip ID without applying the edit.
#[tauri::command]
#[specta::specta]
pub(crate) async fn preview_audio_curve(
    request: GuiDocumentRequest,
    settings: donder_editor::dto::AudioCurveSettings,
    clip: Option<u32>,
    state: State<'_, DesktopState>,
) -> Result<Vec<donder_editor::dto::SequenceCurvePoint>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        state.preview_audio_curve(&request, settings, clip)
    })
    .await
    .map_err(|error| format!("Audio preview failed: {error}"))?
}

/// Build or fetch cached waveform and optional spectrogram pyramids for a sequence's audio.
#[tauri::command]
#[specta::specta]
pub(crate) async fn get_sequence_audio_visualization(
    request: GuiDocumentRequest,
    include_spectrogram: bool,
    state: State<'_, DesktopState>,
) -> Result<donder_editor::dto::SequenceAudioVisualization, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        state.sequence_audio_visualization(&request, include_spectrogram)
    })
    .await
    .map_err(|error| format!("Audio visualization failed: {error}"))?
}
