#![cfg_attr(not(windows), deny(unsafe_code))]
#![cfg_attr(
    not(test),
    deny(
        clippy::expect_used,
        clippy::panic,
        clippy::todo,
        clippy::unimplemented,
        clippy::unwrap_used
    )
)]

use tauri::Manager;

mod audio;
mod authoring;
mod bindings;
mod commands;
mod desktop_foundation_tests;
mod desktop_state;
mod device;
mod events;
mod language_server;
mod memory;
mod midi;
mod osc;
mod output;
mod persistence;
mod playing;
mod preview;
mod project;
mod sequence_clip_raster;
mod state_tasks;

/// Register the process-wide allocator reclaim hook used after large memory
/// bursts (called by `main.rs` alongside the `mimalloc` global allocator).
pub fn set_allocator_reclaim(hook: fn()) {
    memory::set_reclaim_hook(hook);
}

pub fn run() -> Result<(), String> {
    if let Some(startup) = preview::startup_from_arguments()? {
        return preview::run_host(startup);
    }
    run_desktop().map_err(|error| error.to_string())
}

fn run_desktop() -> Result<(), tauri::Error> {
    let bindings = bindings::builder();
    let invoke_handler = bindings.invoke_handler();

    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .register_uri_scheme_protocol("donder-raster", |context, request| {
            raster_protocol_response(
                context.app_handle().state::<desktop_state::DesktopState>().inner(),
                request,
            )
        })
        .setup(move |app| {
            bindings.mount_events(app);
            let handle = app.handle().clone();
            let analysis_app = handle.clone();
            let state = desktop_state::DesktopState::new(move |snapshot| {
                if !matches!(
                    snapshot.live_output.state,
                    donder_editor::dto::LiveOutputState::Disabled
                        | donder_editor::dto::LiveOutputState::Error
                ) {
                    commands::start_live_output_poll(analysis_app.clone());
                }
                events::send(&analysis_app, events::AppSnapshotChanged { snapshot });
            });
            let preview = preview::PreviewWindowService::new(state.preview_wake());
            app.manage(state);
            app.manage(preview);
            app.manage(authoring::Connection::default());
            if let Err(error) = authoring::listen(&handle) {
                eprintln!("Could not start local CLI attachment: {error}");
            }
            let working = app.state::<desktop_state::DesktopState>().inner().clone();
            app.manage(language_server::LanguageServerHost::start(
                handle.clone(),
                working,
            )?);
            let state = app.state::<desktop_state::DesktopState>();
            if let Some(window) = app.get_window("main") {
                let close_app = handle.clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event
                        && close_app
                            .state::<desktop_state::DesktopState>()
                            .is_frontend_ready()
                    {
                        api.prevent_close();
                        events::send(&close_app, events::CloseRequested);
                    }
                });
            }
            match state.persistence().load(&handle) {
                Ok(last_project) => {
                    let settings_snapshot = state.apply_persisted_settings();
                    if let Some(window_state) = state.persistence().main_window()
                        && let Some(window) = app.get_window("main")
                    {
                        persistence::apply_window_state(&window, &window_state);
                    }
                    if settings_snapshot.settings.reopen_last_project
                        && let Some(project) = last_project
                    {
                        state.open_project_path(&project);
                    }
                }
                Err(error) => {
                    state.set_persistence_error(format!(
                        "Desktop state could not be initialized: {error}. Saving will be retried on changes."
                    ));
                }
            }
            Ok(())
        })
        .invoke_handler(invoke_handler)
        .build(tauri::generate_context!())?
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit)
                && let Ok(dir) = donder_editor::dto::DesktopEndpoint::directory() {
                let _ = fs_err::remove_file(dir.join(std::process::id().to_string()));
            }
            // Quitting from the macOS app menu or Dock requests an exit without a code; route it
            // through the same unsaved-changes flow as closing the window. `complete_close`
            // exits with an explicit code once that flow finishes.
            if let tauri::RunEvent::ExitRequested {
                code: None, api, ..
            } = event
                && app
                    .state::<desktop_state::DesktopState>()
                    .is_frontend_ready()
            {
                api.prevent_exit();
                events::send(app, events::CloseRequested);
            }
        });
    Ok(())
}

fn allowed_webview_origin(request: &tauri::http::Request<Vec<u8>>) -> Option<&str> {
    let origin = request
        .headers()
        .get(tauri::http::header::ORIGIN)?
        .to_str()
        .ok()?;
    match origin {
        "tauri://localhost"
        | "http://tauri.localhost"
        | "https://tauri.localhost"
        | "http://localhost:1420"
        | "http://127.0.0.1:1420" => Some(origin),
        _ => None,
    }
}

fn raster_protocol_response(
    state: &desktop_state::DesktopState,
    request: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    let origin = allowed_webview_origin(&request).map(str::to_owned);
    let token = request.uri().path().trim_start_matches('/');
    if token.is_empty() {
        return response_with_status(
            tauri::http::StatusCode::NOT_FOUND,
            Vec::new(),
            origin.as_deref(),
        );
    }
    match state
        .sequence_clip_raster_pixels(token)
        .or_else(|| state.audio_visualization_bytes(token))
    {
        Some(bytes) => response_with_status(tauri::http::StatusCode::OK, bytes, origin.as_deref()),
        None => response_with_status(
            tauri::http::StatusCode::NOT_FOUND,
            Vec::new(),
            origin.as_deref(),
        ),
    }
}

fn response_with_status(
    status: tauri::http::StatusCode,
    body: Vec<u8>,
    origin: Option<&str>,
) -> tauri::http::Response<Vec<u8>> {
    let mut builder = tauri::http::Response::builder().status(status).header(
        tauri::http::header::CONTENT_TYPE,
        "application/octet-stream",
    );
    if let Some(origin) = origin {
        builder = builder.header(tauri::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    }
    builder
        .body(body)
        .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
}
