//! Desktop orchestration. Authoring data is published only by Workspace.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod audio;
mod authoring;
mod bindings;
mod device;
mod exports;
mod language;
mod output;
mod persistence;
mod playback;
mod preview;
mod project;
mod sequence_clip_raster;
mod state_tasks;

use authoring::{DocumentDescriptor, GuiDocumentRequest};
use donder_editor::{Command, Response, Workspace, attach};
use donder_model::data::Id;
use donder_project_io::assets::Cache;
use exports::ExportProgress;
use playback::{Prepared, prepare};
use serde::Serialize;
use specta::Type;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};
use tauri::Manager;
use tauri_specta::Event;

pub(crate) type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Serialize, Type, Event)]
struct AppChanged;
#[derive(Clone, Serialize, Type, Event)]
struct CloseRequested;
#[derive(Clone, Serialize, Type, Event)]
struct PreviewSpacePressed;
#[derive(Clone, Serialize, Type, Event)]
struct TransportChanged {
    serial: u32,
    transport: audio::AudioTransport,
}

#[derive(Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppSnapshot {
    serial: u32,
    #[serde(flatten)]
    project: project::ProjectSnapshot,
    active_document_descriptor: Option<DocumentDescriptor>,
    gui_request: Option<GuiDocumentRequest>,
    selected_clips: Vec<usize>,
    audio_transport: audio::AudioTransport,
    live_output: output::LiveOutputSnapshot,
    devices: Vec<device::DonderDeviceStatus>,
    device_error: Option<String>,
    render_error: Option<String>,
    preview_error: Option<String>,
    preview_open: bool,
    preparing: bool,
    undo_count: usize,
    redo_count: usize,
}

#[derive(Default)]
pub(crate) struct DesktopState {
    project: project::ProjectUi,
    preferences: persistence::Preferences,
    audio: audio::Transport,
    preview: preview::Window,
    output: output::Live,
    devices: device::Discovery,
    render: playback::Render,
    pending: Option<authoring::Pending>,
    serial: AtomicU32,
}

impl DesktopState {
    fn snapshot(&self) -> Result<AppSnapshot> {
        let (undo_count, redo_count) = self
            .project
            .workspace
            .as_ref()
            .map_or((0, 0), Workspace::history);
        let project = self.project.snapshot(&self.preferences)?;
        let (active_document_descriptor, gui_request) = self.descriptor();
        Ok(AppSnapshot {
            serial: self.serial.fetch_add(1, Ordering::Relaxed),
            selected_clips: self.selected_clips(),
            devices: self.devices.snapshot(),
            device_error: self.devices.error(),
            project,
            active_document_descriptor,
            gui_request,
            undo_count,
            redo_count,
            audio_transport: self.audio.snapshot(),
            live_output: self.devices.output_status(self.output.snapshot()),
            preview_open: self.preview.is_open(),
            render_error: self.render.error.clone(),
            preview_error: self.render.preview_error.clone(),
            preparing: self.render.preparing(),
        })
    }
    fn document(&self, r: &GuiDocumentRequest) -> Result<(&Workspace, Id)> {
        let w = self.project.workspace.as_ref().ok_or("Open a project")?;
        w.require(&r.project_revision).map_err(|e| e.to_string())?;
        let id = w
            .session()
            .find_address(&r.path, &r.object_key)
            .ok_or("Unknown declaration")?;
        Ok((w, id))
    }
}

pub(crate) struct Host {
    app: tauri::AppHandle,
    state: Mutex<DesktopState>,
    assets: Arc<Mutex<Cache>>,
    jobs: state_tasks::Scheduler,
    active: Arc<AtomicBool>,
    language: Mutex<language::Analysis>,
}
impl Host {
    fn lock(&self) -> Result<MutexGuard<'_, DesktopState>> {
        self.state.lock().map_err(|e| e.to_string())
    }
    fn edit(&self, operation: impl FnOnce(&mut DesktopState) -> Result<()>) -> Result<AppSnapshot> {
        let mut state = self.lock()?;
        let epoch = state.project.epoch().to_owned();
        let before = state.project.workspace.as_ref().map(Workspace::snapshot);
        operation(&mut state)?;
        let switched = epoch != state.project.epoch();
        if switched {
            state.output.reset();
            state.preview.close();
            state.audio.unload();
            state.render = playback::Render::default();
            state.pending = None;
        }
        // A save can advance the disk baseline while a newer edit is pending.
        // Reconsider autosave on either change, even if playback can reuse its input.
        let edited = !switched
            && state.project.workspace.as_ref().is_some_and(|w| {
                before
                    .as_ref()
                    .is_none_or(|prior| !Arc::ptr_eq(prior, &w.snapshot()))
            });
        if let Err(error) = self.reconcile(&mut state) {
            state.render.error = Some(error);
        }
        let snapshot = state.snapshot()?;
        drop(state);
        if edited {
            project::after_edit(&self.app);
        }
        Ok(snapshot)
    }
    fn attached(&self, command: Command) -> Result<serde_json::Value> {
        let mut state = self.lock()?;
        let audio = state.audio.snapshot();
        let w = state.project.workspace.as_mut();
        if matches!(command, Command::Info) && w.is_none() {
            return Ok(
                serde_json::json!({"pid":std::process::id(),"project":null,"activeFile":null}),
            );
        }
        let w = w.ok_or("No admitted project")?;
        w.observe_timeline(
            audio.position_seconds,
            audio.range.map(|r| [r.start_seconds, r.end_seconds]),
            w.focus().visible,
        );
        let previous = w.revision().to_owned();
        let response = w.command(command).map_err(|e| e.to_string())?;
        let changed = w.revision() != previous;
        if changed {
            state.project.sync_focus();
            self.reconcile(&mut state)?;
        }
        drop(state);
        if changed {
            project::after_edit(&self.app);
            AppChanged.emit(&self.app).map_err(|e| e.to_string())?;
        }
        match response {
            Response::Data(value) => Ok(value),
            Response::Preview {
                session,
                sequence,
                request,
            } => {
                let path = request.output.clone();
                preview::export(session, sequence, request)?;
                Ok(serde_json::json!({"output":path}))
            }
        }
    }
    fn shutdown(&self) {
        self.active.store(false, Ordering::Release);
        if let Ok(mut state) = self.lock() {
            state.audio.unload();
            state.preview.close();
            state.output.reset();
            let devices = std::mem::take(&mut state.devices);
            drop(state);
            self.jobs.cancel(state_tasks::Workflow::Devices);
            devices.shutdown();
        }
    }
}

#[tauri::command]
#[specta::specta]
fn current(host: tauri::State<'_, Host>) -> Result<AppSnapshot> {
    host.lock()?.snapshot()
}

fn launch() -> Result<()> {
    let api = bindings::api();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .invoke_handler(api.invoke_handler())
        .setup(move |app| {
            api.mount_events(app);
            let handle = app.handle().clone();
            let config = app.path().app_config_dir()?;
            #[cfg(debug_assertions)]
            let config = std::env::var_os("DONDER_TEST_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or(config);
            let preferences = persistence::Preferences::open(config)?;
            let supplied = std::env::args_os().nth(1).map(PathBuf::from);
            let input = supplied.clone().or_else(|| {
                preferences
                    .last_project
                    .clone()
                    .filter(|_| preferences.settings.reopen_last_project)
            });
            let project = match input {
                Some(path) => match project::ProjectUi::open(&path, &preferences) {
                    Ok(project) => project,
                    Err(error) if supplied.is_none() => {
                        let mut project = project::ProjectUi::default();
                        project.set_status(format!("Could not reopen {}. {error}", path.display()));
                        project
                    }
                    Err(error) => return Err(error.into()),
                },
                None => project::ProjectUi::default(),
            };
            app.manage(Host {
                app: handle.clone(),
                state: Mutex::new(DesktopState {
                    preferences,
                    project,
                    ..Default::default()
                }),
                assets: Default::default(),
                jobs: Default::default(),
                active: Arc::new(AtomicBool::new(true)),
                language: Default::default(),
            });
            let host = app.state::<Host>();
            host.start_clock()?;
            {
                let mut state = host.lock()?;
                if let Err(error) = host.reconcile(&mut state) {
                    state.render.error = Some(error);
                }
            }
            let registration =
                attach::listen(move |request| handle.state::<Host>().attached(request))?;
            app.manage(Mutex::new(Some(registration)));
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if let Err(e) = CloseRequested.emit(window) {
                    eprintln!("Could not request close: {e}");
                }
            }
        })
        .build(tauri::generate_context!())
        .map_err(|e| e.to_string())?;
    app.run(|app, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            app.state::<Host>().shutdown();
            if let Ok(mut registration) = app.state::<Mutex<Option<attach::Registration>>>().lock()
            {
                registration.take();
            }
        }
    });
    Ok(())
}
/// Launch a preview child or the authoring process before creating a GUI loop.
fn run() -> Result<()> {
    if let Some(child) = preview::child() {
        return child;
    }
    launch()
}

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
