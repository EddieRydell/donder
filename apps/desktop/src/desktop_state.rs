//! Desktop application state aggregate.
//!
//! Workflow implementations live in the sibling modules under
//! `desktop_state/`; this root owns shared state, service construction, and
//! cross-workflow lifecycle coordination.

use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicBool, Ordering},
};

use crate::persistence::PersistenceService;
use crate::state_tasks::{GuiHistory, LatestScheduler, RenderRefreshPayload, WorkingCopyPayload};
use camino::{Utf8Path, Utf8PathBuf};
use donder_editor::dto::{
    AppSettings, AppSnapshot, AudioTransportSnapshot, AudioTransportState, EditHistoryState,
    ProjectHealth, WorkspaceExplorerState, WorkspaceLayoutState,
};
use donder_project_io::ProjectSession;
use workspace_state::WorkspaceState;

#[derive(Clone)]
pub(crate) enum LoadedProject {
    Closed,
    Ready(Arc<ProjectSession>),
    Invalid,
    Checking,
}

#[derive(Clone)]
pub(crate) struct DesktopState(Arc<DesktopServices>);

impl std::ops::Deref for DesktopState {
    type Target = DesktopServices;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Background project checks, working-copy analysis, derivations, and render refresh.
struct CheckServices {
    document_texts: Mutex<donder_project_io::DocumentTextCache>,
    check_cache: Mutex<donder_project_io::ProjectCheckCache>,
    project_check: Mutex<Option<Arc<donder_language_server::ProjectCheck>>>,
    usage_cache: Mutex<donder_project_io::ProjectUsageCache>,
    deferred_usage: Mutex<donder_project_io::DeferredUsageReport>,
    usage_scan: LatestScheduler<repair::UsageScanPayload>,
    working_copy: LatestScheduler<WorkingCopyPayload>,
    external_reconcile: LatestScheduler<(u32, Result<(), String>)>,
    render_refresh: LatestScheduler<RenderRefreshPayload>,
    derivations: LatestScheduler<audio_analysis::DerivationPayload>,
    derived_results: Mutex<audio_analysis::DerivedResults>,
}

/// Cached GPU compute context and compiler reused across Desktop FSEQ exports
/// so Vulkan initialization and WGSL pipeline compilation happen only once.
#[derive(Default)]
struct GpuFseqExporter {
    compiler: donder_compiler::Compiler,
    gpu: Option<donder_gpu::GpuContext>,
}

/// Audio transport, sequence/performance playback, live output, and input learning.
struct PlaybackServices {
    audio: Arc<Mutex<crate::audio::AudioEngine>>,
    /// The open sequence as it plays, once prepared.
    sequence: Mutex<Option<crate::playing::Playing>>,
    preview_exporter: Mutex<Option<Box<donder_preview::PreviewExporter>>>,
    gpu_fseq_exporter: Mutex<Option<Box<GpuFseqExporter>>>,
    /// The generation of the latest show to play, a sequence's or a performance's.
    generation: std::sync::atomic::AtomicU32,
    live_output: Mutex<crate::output::LiveOutputService>,
    /// Whether the user turned live output on, for every sequence and performance.
    live_output_enabled: AtomicBool,
    perform: Mutex<perform::PerformService>,
    learn: Mutex<learn::LearnService>,
    transport_operation: Mutex<()>,
}

/// Donder hardware controller discovery, show upload/playback, and live console feeds.
struct DeviceServices {
    playback: crate::device::playback::DevicePlaybackService,
    /// A performance's inputs to the Donder controllers that play it.
    console_feed: crate::device::console::ConsoleFeed,
    /// Runs while live output drives Donder controllers or a view lists them.
    discovery: Mutex<Option<crate::device::discovery::DeviceDiscovery>>,
    /// Open views that list Donder controllers.
    watchers: Mutex<u32>,
    /// Whether live output drives the project's Donder controllers.
    live: AtomicBool,
    reconcile: LatestScheduler<()>,
    failures: Mutex<crate::device::playback::DeviceFailures>,
    /// When playing reaches the window end the controllers were scheduled to
    /// wrap or stop at; the next reconcile schedules the one after.
    window_end: Mutex<Option<std::time::Instant>>,
}

pub(crate) struct DesktopServices {
    workspace: Mutex<WorkspaceState>,
    authoring: Mutex<()>,
    on_snapshot: Box<dyn Fn(AppSnapshot) + Send + Sync>,
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
    weak: std::sync::Weak<DesktopServices>,
    gui_history: Mutex<GuiHistory>,
    /// The GUI edit that waits for confirmation, until the next edit.
    pending_gui_edit: Mutex<Option<gui_editing::PendingGuiEdit>>,
    checks: CheckServices,
    playback: PlaybackServices,
    devices: DeviceServices,
    sequence_clip_raster: Mutex<crate::sequence_clip_raster::SequenceClipRasterService>,
    audio_visualization: Mutex<audio_visualization::AudioVisualizationCache>,
    filesystem: Arc<Mutex<()>>,
    persistence: PersistenceService,
    preview_wake: crate::preview::PreviewWake,
    autosave_generation: std::sync::atomic::AtomicU32,
    frontend_ready: AtomicBool,
    /// Which polls run, indexed by [`Poll`]; at most one of each.
    polls: [AtomicBool; 3],
}

pub(crate) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl DesktopState {
    pub(crate) fn new(on_snapshot: impl Fn(AppSnapshot) + Send + Sync + 'static) -> Self {
        let audio = Arc::new(Mutex::new(crate::audio::AudioEngine::new()));
        let output = crate::output::LiveOutputService::new(audio.clone());
        let preview_wake = crate::preview::PreviewWake::new();
        Self(Arc::new_cyclic(
            |weak: &std::sync::Weak<DesktopServices>| {
                let analysis_state = weak.clone();
                let render_state = weak.clone();
                let derivation_state = weak.clone();
                let external_state = weak.clone();
                let usage_state = weak.clone();
                DesktopServices {
                    workspace: Mutex::new(WorkspaceState::new(empty_snapshot())),
                    authoring: Mutex::new(()),
                    on_snapshot: Box::new(on_snapshot),
                    watcher: Mutex::new(None),
                    weak: weak.clone(),
                    gui_history: Mutex::new(GuiHistory::new(100)),
                    pending_gui_edit: Mutex::new(None),
                    checks: CheckServices {
                        document_texts: Mutex::new(donder_project_io::DocumentTextCache::default()),
                        check_cache: Mutex::new(donder_project_io::ProjectCheckCache::default()),
                        project_check: Mutex::new(None),
                        usage_cache: Mutex::default(),
                        deferred_usage: Mutex::default(),
                        usage_scan: LatestScheduler::new(
                            move |payload: repair::UsageScanPayload| {
                                if let Some(inner) = usage_state.upgrade() {
                                    let state = DesktopState(inner);
                                    state.run_usage_scan(payload);
                                }
                            },
                        ),
                        working_copy: LatestScheduler::new(move |request| {
                            if let Some(state) = analysis_state.upgrade() {
                                let state = DesktopState(state);
                                let result = crate::state_tasks::analyze_working_copy(
                                    &request,
                                    &mut lock_unpoisoned(&state.checks.check_cache),
                                );
                                state.complete_working_copy(request, result);
                            }
                        }),
                        external_reconcile: LatestScheduler::new(
                            move |(epoch, event): (u32, Result<(), String>)| {
                                if let Some(inner) = external_state.upgrade() {
                                    let state = DesktopState(inner);
                                    let _authoring = lock_unpoisoned(&state.authoring);
                                    if state.snapshot().project_epoch != epoch {
                                        return;
                                    }
                                    if let Err(error) = event.and_then(|()| {
                                        state.reconcile_external_files_locked().map(|_| ())
                                    }) {
                                        state.snapshot_with_error(&error);
                                    }
                                }
                            },
                        ),
                        render_refresh: LatestScheduler::new({
                            // Owned by the refresh worker; it keeps unchanged clips lowered between edits.
                            let mut compiler = donder_compiler::Compiler::default();
                            move |request: RenderRefreshPayload| {
                                let selected = request
                                    .project
                                    .project()
                                    .show(
                                        donder_model::ShowId::Sequence(request.sequence_id),
                                        donder_model::Retain::All,
                                    )
                                    .map_err(|e| e.to_string());
                                let (result, needs_cpu_rasters) = match &selected {
                                    Err(error) => (Err(error.clone()), false),
                                    Ok(selected) => match request.compute_backend {
                                        donder_editor::dto::ComputeBackend::Cpu => (
                                            compiler
                                                .compile(selected.program())
                                                .map(crate::playing::CompiledShow::Cpu)
                                                .map_err(|e| e.to_string()),
                                            false,
                                        ),
                                        donder_editor::dto::ComputeBackend::Gpu => (
                                            compiler
                                                .compile_gpu(selected.program())
                                                .map(|gpu| {
                                                    crate::playing::CompiledShow::Gpu(Box::new(gpu))
                                                })
                                                .map_err(|e| e.to_string()),
                                            true,
                                        ),
                                    },
                                };
                                let Some(state) = render_state.upgrade() else {
                                    return;
                                };
                                let state = DesktopState(state);
                                let succeeded = result.is_ok();
                                state.complete_render_refresh(&request, result);
                                // GPU shows omit VM bytecode; compile the CPU VM image on the same
                                // warm compiler for timeline clip rasters.
                                if needs_cpu_rasters
                                    && succeeded
                                    && let Ok(selected) = selected
                                {
                                    let snapshot = state.snapshot();
                                    if snapshot.project_epoch == request.project_epoch
                                        && snapshot.project_revision == request.project_revision
                                    {
                                        let raster = compiler
                                            .compile(selected.program())
                                            .map_err(|e| e.to_string());
                                        state.complete_raster_prepare(&request, raster);
                                    }
                                }
                            }
                        }),
                        derived_results: Mutex::default(),
                        derivations: LatestScheduler::new({
                            move |request| {
                                if let Some(state) = derivation_state.upgrade() {
                                    let (epoch, derived) =
                                        lock_unpoisoned(&state.checks.derived_results)
                                            .derive(request);
                                    DesktopState(state).complete_derivations(epoch, derived);
                                }
                            }
                        }),
                    },
                    playback: PlaybackServices {
                        audio,
                        sequence: Mutex::new(None),
                        preview_exporter: Mutex::default(),
                        gpu_fseq_exporter: Mutex::default(),
                        generation: std::sync::atomic::AtomicU32::new(0),
                        live_output: Mutex::new(output),
                        live_output_enabled: AtomicBool::new(false),
                        perform: Mutex::new(perform::PerformService::default()),
                        learn: Mutex::new(learn::LearnService::default()),
                        transport_operation: Mutex::new(()),
                    },
                    devices: DeviceServices {
                        playback: crate::device::playback::DevicePlaybackService::new({
                            let weak = weak.clone();
                            move |error| {
                                if let Some(inner) = weak.upgrade() {
                                    DesktopState(inner)
                                        .update_snapshot(|snapshot| snapshot.status = error);
                                }
                            }
                        }),
                        console_feed: crate::device::console::ConsoleFeed::default(),
                        discovery: Mutex::new(None),
                        watchers: Mutex::new(0),
                        live: AtomicBool::new(false),
                        reconcile: LatestScheduler::new({
                            let weak = weak.clone();
                            move |()| {
                                if let Some(inner) = weak.upgrade() {
                                    DesktopState(inner).reconcile_devices();
                                }
                            }
                        }),
                        failures: Mutex::new(std::collections::BTreeMap::new()),
                        window_end: Mutex::new(None),
                    },
                    sequence_clip_raster: Mutex::new(
                        crate::sequence_clip_raster::SequenceClipRasterService::new(),
                    ),
                    audio_visualization: Mutex::default(),
                    filesystem: Arc::new(Mutex::new(())),
                    persistence: PersistenceService::new(),
                    preview_wake,
                    autosave_generation: std::sync::atomic::AtomicU32::new(0),
                    frontend_ready: AtomicBool::new(false),
                    polls: Default::default(),
                }
            },
        ))
    }

    pub(crate) fn persistence(&self) -> &PersistenceService {
        &self.persistence
    }

    pub(crate) fn mark_frontend_ready(&self) {
        self.frontend_ready.store(true, Ordering::Release);
    }

    pub(crate) fn is_frontend_ready(&self) -> bool {
        self.frontend_ready.load(Ordering::Acquire)
    }

    pub(crate) fn preview_wake(&self) -> crate::preview::PreviewWake {
        self.preview_wake.clone()
    }

    pub(crate) fn apply_persisted_settings(&self) -> AppSnapshot {
        let settings = sanitize_app_settings(self.persistence.settings());
        let workspace_layout = sanitize_workspace_layout(self.persistence.workspace_layout());
        self.playback
            .live_output_enabled
            .store(self.persistence.live_output(), Ordering::Release);
        let live_output =
            self.live_output_view(lock_unpoisoned(&self.playback.live_output).snapshot());
        self.update_snapshot(|snapshot| {
            snapshot.settings = settings;
            snapshot.workspace_layout = workspace_layout;
            snapshot.live_output = live_output;
        })
    }

    pub(crate) fn snapshot(&self) -> AppSnapshot {
        lock_unpoisoned(&self.workspace).snapshot()
    }

    pub(crate) fn audio_snapshot(&self) -> AudioTransportSnapshot {
        lock_unpoisoned(&self.playback.audio).snapshot()
    }

    pub(crate) fn live_output_snapshot(&self) -> donder_editor::dto::LiveOutputSnapshot {
        self.resume_live_output_if_ready();
        let output = lock_unpoisoned(&self.playback.live_output).snapshot();
        self.live_output_view(output)
    }

    /// Start `poll` unless it already runs.
    pub(crate) fn claim_poll(&self, poll: Poll) -> bool {
        !self.polls[poll as usize].swap(true, Ordering::AcqRel)
    }

    pub(crate) fn release_poll(&self, poll: Poll) {
        self.polls[poll as usize].store(false, Ordering::Release);
    }

    fn merged_audio_snapshot(&self, previous: &AudioTransportSnapshot) -> AudioTransportSnapshot {
        let mut audio_transport = self.audio_snapshot();
        if matches!(audio_transport.state, AudioTransportState::Unloaded) {
            audio_transport.position_seconds = previous.position_seconds;
            audio_transport.home_seconds = previous.home_seconds;
        }
        audio_transport
    }

    pub(crate) fn update_snapshot(&self, update: impl FnOnce(&mut AppSnapshot)) -> AppSnapshot {
        let snapshot = {
            let mut workspace = lock_unpoisoned(&self.workspace);
            let mut snapshot = workspace.snapshot();
            update(&mut snapshot);
            snapshot.history = lock_unpoisoned(&self.gui_history).state();
            snapshot.state_revision = snapshot.state_revision.saturating_add(1);
            snapshot.audio_transport = self.merged_audio_snapshot(&snapshot.audio_transport);
            if let Err(error) = self.persistence.record_snapshot(&snapshot) {
                snapshot.status = format!("Desktop state was not saved: {error}");
            }
            workspace.apply_view(snapshot.clone());
            workspace.snapshot()
        };
        self.preview_wake.notify();
        (self.on_snapshot)(snapshot.clone());
        snapshot
    }

    pub(crate) fn set_persistence_error(&self, message: String) -> AppSnapshot {
        self.update_snapshot(|snapshot| {
            snapshot.status = message;
        })
    }

    pub(crate) fn update_app_settings(&self, settings: AppSettings) -> AppSnapshot {
        let _authoring = lock_unpoisoned(&self.authoring);
        self.update_app_settings_locked(settings)
    }

    fn update_app_settings_locked(&self, settings: AppSettings) -> AppSnapshot {
        if !settings.spatial_snap.spacing_meters.is_finite()
            || !(0.000001..=2000.0).contains(&settings.spatial_snap.spacing_meters)
        {
            return self.set_persistence_error(
                "Snap distance must be between 0.000001 and 2000 meters.".into(),
            );
        }
        let settings = sanitize_app_settings(settings);
        let prev_settings = self.snapshot().settings;
        let changed_autosave =
            prev_settings.autosave_project_edits != settings.autosave_project_edits;
        let changed_compute = prev_settings.compute_backend != settings.compute_backend;
        if changed_autosave {
            self.autosave_generation.fetch_add(1, Ordering::AcqRel);
        }
        if let Err(error) = self.persistence.record_settings(settings.clone()) {
            return self.set_persistence_error(format!("Settings were not saved: {error}"));
        }
        let enabled = settings.autosave_project_edits;
        let snapshot = self.update_snapshot(|snapshot| snapshot.settings = settings);
        if changed_autosave && enabled {
            self.schedule_working_copy(false);
        }
        if changed_compute && let Some(project) = self.project_session() {
            self.schedule_render_refresh(project.clone());
            self.rearm_performance_for_backend(&project);
        }
        snapshot
    }

    fn save_workspace_layout_state(&self, state: WorkspaceLayoutState) -> AppSnapshot {
        let state = sanitize_workspace_layout(state);
        match self.persistence.record_workspace_layout(state.clone()) {
            Ok(()) => self.update_snapshot(|snapshot| {
                snapshot.workspace_layout = state;
            }),
            Err(error) => {
                self.set_persistence_error(format!("Workspace layout was not saved: {error}"))
            }
        }
    }

    fn set_render_error_if_changed(&self, message: String) {
        let current = lock_unpoisoned(&self.workspace).view.render_error.clone();
        if current.as_deref() != Some(message.as_str()) {
            self.update_snapshot(|snapshot| {
                snapshot.render_error = Some(message);
            });
        }
    }

    fn clear_render_error_if_set(&self) {
        let current = lock_unpoisoned(&self.workspace).view.render_error.is_some();
        if current {
            self.update_snapshot(|snapshot| {
                snapshot.render_error = None;
            });
        }
    }

    pub(crate) fn live_output_enabled(&self) -> bool {
        self.playback.live_output_enabled.load(Ordering::Acquire)
    }

    /// Turn live output on or off for every sequence and performance; the
    /// choice outlasts the project and the app.
    pub(crate) fn set_live_output_active(&self, active: bool) -> AppSnapshot {
        self.playback
            .live_output_enabled
            .store(active, Ordering::Release);
        let error = self
            .persistence
            .record_live_output(active)
            .err()
            .map(|error| format!("Live output was not saved: {error}"));
        let error = if active {
            self.start_live_output().err().or(error)
        } else {
            self.set_devices_live(false);
            lock_unpoisoned(&self.playback.live_output).disable();
            error
        };
        self.publish_live_output(error)
    }

    /// Live output streams frames to the project's E1.31 and Art-Net controllers
    /// and drives its Donder controllers, which play uploaded shows on the
    /// editor's clock. A performance in progress plays in place of the
    /// sequence, and only on streamed controllers. Transports open to the
    /// controllers the frames were prepared on, which the prepared sequence or
    /// performance keeps with its show.
    fn start_live_output(&self) -> Result<(), String> {
        let project = self.project_session().ok_or("No project is loaded.")?;
        let mut streamed = false;
        let mut donder = false;
        for controller in project.project().controllers() {
            match controller.protocol {
                donder_model::ControllerProtocol::Donder(_) => donder = true,
                donder_model::ControllerProtocol::E131(_)
                | donder_model::ControllerProtocol::ArtNet(_) => streamed = true,
            }
        }
        let devices = self.with_playing(|playing| {
            if !streamed && !donder {
                return Err("Live output requires a controller in the project.".to_string());
            }
            // The performance, or else the prepared sequence; output waits
            // for a sequence to prepare or a performance to start.
            let Some(playing) = playing else {
                return Ok(None);
            };
            let mut service = lock_unpoisoned(&self.playback.live_output);
            if service.stopping() {
                service.defer_start();
                return Ok(Some(donder));
            }
            if streamed {
                service.play(playing.clone());
            }
            Ok(Some(donder))
        })?;
        if let Some(devices) = devices {
            self.set_devices_live(devices);
        }
        Ok(())
    }

    /// Publish live output's current state, with `error` as the status.
    fn publish_live_output(&self, error: Option<String>) -> AppSnapshot {
        let output = self.live_output_view(lock_unpoisoned(&self.playback.live_output).snapshot());
        self.update_snapshot(|snapshot| {
            snapshot.live_output = output;
            if let Some(error) = error {
                snapshot.status = error;
            }
        })
    }

    /// The generation of the next show to play.
    pub(super) fn next_playing_generation(&self) -> u32 {
        self.playback
            .generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    /// Live output follows what plays now: the performance, or else the
    /// prepared sequence. It stops while neither is ready and starts again,
    /// when it is on, once one is.
    pub(super) fn restart_live_output(&self) {
        if !self.live_output_enabled() {
            return;
        }
        let error = self
            .start_live_output()
            .err()
            .inspect(|_| self.stop_live_output());
        self.publish_live_output(error);
    }

    /// Stop the streamed output while the sequence it plays is not ready. A
    /// performance owns live output while it runs, so the sequence leaves it
    /// alone. Donder controllers stay live; they reload at the next Play.
    fn stop_live_output(&self) {
        if self.is_performing() {
            return;
        }
        let output = lock_unpoisoned(&self.playback.live_output).disable();
        let output = self.live_output_view(output);
        lock_unpoisoned(&self.workspace).view.live_output = output;
    }

    fn resume_live_output_if_ready(&self) {
        if lock_unpoisoned(&self.playback.live_output).take_pending_start()
            && self.live_output_enabled()
            && let Err(error) = self.start_live_output()
        {
            self.publish_live_output(Some(error));
        }
    }

    pub(crate) fn shutdown_live_output(&self) {
        lock_unpoisoned(&self.playback.live_output).shutdown();
    }
}

mod audio;
mod audio_analysis;
mod audio_visualization;
mod beat_detection;
pub(super) use donder_editor::{descriptor_for_path, generated_source_texts};
mod device_playback;
mod filesystem;
mod gui_editing;
mod learn;
pub(crate) use gui_editing::gui_update;
mod output_test;
mod perform;
mod project_lifecycle;
mod rendering;
mod repair;
mod search;
mod sequence_export;
mod settings;
pub(super) use settings::{sanitize_app_settings, sanitize_workspace_layout};
mod transitions;
mod working_copy;
#[cfg(test)]
pub(crate) use working_copy::whole_text;
mod workspace;
mod workspace_projection;
mod workspace_state;
pub(super) use workspace_projection::{recovery_workspace_entries, workspace_entries};

fn empty_snapshot() -> AppSnapshot {
    AppSnapshot {
        state_revision: 0,
        project_epoch: 0,
        settings: AppSettings::default(),
        workspace_layout: WorkspaceLayoutState::default(),
        workspace_explorer: WorkspaceExplorerState::default(),
        project_root: None,
        project_health: ProjectHealth::Closed,
        project_revision: 0,
        project_entries: Vec::new(),
        tabs: Vec::new(),
        active_file: None,
        active_buffer: None,
        pending_saves: Vec::new(),
        active_document_descriptor: None,
        script_impact: None,
        diagnostics: Vec::new(),
        status: "Ready".to_string(),
        render_error: None,
        preview_error: None,
        preview_open: false,
        audio_transport: crate::audio::AudioEngine::empty_snapshot(),
        live_output: crate::output::disabled_snapshot(0),
        devices: Vec::new(),
        history: EditHistoryState {
            can_undo: false,
            can_redo: false,
        },
    }
}

fn absolute_project_path(
    session: &ProjectSession,
    relative_path: &Utf8Path,
) -> Option<Utf8PathBuf> {
    absolute_root_path(session.source().project_root(), relative_path)
}

fn absolute_root_path(root: &Utf8Path, relative_path: &Utf8Path) -> Option<Utf8PathBuf> {
    if relative_path.as_str().is_empty()
        || relative_path.is_absolute()
        || relative_path.as_str().contains('\\')
        || !relative_path
            .components()
            .all(|component| matches!(component, camino::Utf8Component::Normal(_)))
    {
        return None;
    }
    Some(root.join(relative_path))
}

fn valid_child_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && !name.contains('\\') && name != "." && name != ".."
}

/// A background loop that publishes state while it changes.
#[derive(Clone, Copy)]
pub(crate) enum Poll {
    Audio,
    LiveOutput,
    Perform,
}

/// Open the Problems view in the Text-mode sidebar without forcing GUI users
/// out of GUI mode.
fn show_problems(
    _settings: &mut donder_editor::dto::AppSettings,
    layout: &mut donder_editor::dto::WorkspaceLayoutState,
) {
    layout.active_sidebar_view = donder_editor::dto::SidebarView::Problems;
    layout.sidebar_collapsed = false;
}

/// The part of a workspace path below `parent`, empty for `parent` itself.
fn workspace_suffix<'a>(path: &'a str, parent: &str) -> Option<&'a str> {
    match path.strip_prefix(parent)? {
        "" => Some(""),
        rest => rest.strip_prefix('/'),
    }
}

fn path_matches_or_is_child(candidate: &str, parent: &str) -> bool {
    workspace_suffix(candidate, parent).is_some()
}

/// `path`, moved with `source` to `destination` when it is at or below it.
pub(crate) fn remap_workspace_path(path: &str, source: &str, destination: &str) -> String {
    match workspace_suffix(path, source) {
        Some("") => destination.to_string(),
        Some(rest) => format!("{destination}/{rest}"),
        None => path.to_string(),
    }
}

#[cfg(test)]
mod authoring_acceptance;
#[cfg(test)]
mod library_array_acceptance;

#[cfg(test)]
mod sequence_rows_acceptance;

/// `absolute`'s path inside the project `root`, however a client spelled it:
/// `\` or `/`, a verbatim prefix, or a lowercase drive letter.
fn project_relative(root: &Utf8Path, absolute: &Utf8Path) -> Option<Utf8PathBuf> {
    fn normalized(path: &Utf8Path) -> String {
        let text = path.as_str().replace('\\', "/");
        let text = text.strip_prefix("//?/").unwrap_or(&text).to_string();
        let mut characters = text.chars();
        match (characters.next(), characters.next()) {
            (Some(drive), Some(':')) => format!("{}{}", drive.to_ascii_lowercase(), &text[1..]),
            _ => text,
        }
    }
    let root = normalized(root);
    let absolute = normalized(absolute);
    let relative = absolute.strip_prefix(&root)?.strip_prefix('/')?;
    Some(Utf8PathBuf::from(relative))
}
