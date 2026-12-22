use super::*;

/// Send a test pattern to the selected physical outputs. Stop it with setLiveOutputActive(false).
#[tauri::command]
#[specta::specta]
pub(crate) fn start_output_test(
    request: GuiDocumentRequest,
    target: donder_editor::dto::OutputTestTarget,
    pattern: donder_editor::dto::OutputTestPattern,
    reversed: bool,
    state: State<'_, DesktopState>,
) -> Result<AppSnapshot, String> {
    state.start_output_test(&request, target, pattern, reversed)
}

/// Start or stop sending live lighting data to configured physical controllers.
#[tauri::command]
#[specta::specta]
pub(crate) fn set_live_output_active(active: bool, state: State<'_, DesktopState>) -> AppSnapshot {
    state.set_live_output_active(active)
}

/// Publishes live output while it runs. Every snapshot that shows it running
/// starts it, so output started in the background reports too.
pub(crate) fn start_live_output_poll(app: AppHandle) {
    fn running(state: donder_editor::dto::LiveOutputState) -> bool {
        !matches!(
            state,
            donder_editor::dto::LiveOutputState::Disabled
                | donder_editor::dto::LiveOutputState::Error
        )
    }
    super::start_poll(
        app,
        crate::desktop_state::Poll::LiveOutput,
        Duration::from_millis(50),
        |app, state| {
            let snapshot = state.live_output_snapshot();
            let running = running(snapshot.state.clone());
            crate::events::send(app, crate::events::LiveOutputChanged { output: snapshot });
            running
        },
        |state| running(state.live_output_snapshot().state),
    );
}
