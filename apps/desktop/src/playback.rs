//! Coordinate hosting of one compiled show. The player and its projection
//! live downstream of the same compilation for every desktop consumer.
use crate::{AppChanged, DesktopState, Host, Result, state_tasks::Workflow};
use donder_compiler::{Compiler, Target};
use donder_model::{
    Output, Selection,
    data::{Declaration, Id, Link},
};
use donder_project_io::{ProjectSession, assets::Cache};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::Manager;
use tauri_specta::Event;

/// A completed save updates the disk baseline, leaving the accepted
/// document revisions intact. Reuse prepared work in that case even when
/// the save had to copy a shared session. Include deferred admission state.
pub(crate) fn same_input(a: &ProjectSession, b: &ProjectSession) -> bool {
    let revision = |(id, doc): (_, &donder_project_io::Document)| (id, doc.revision(), doc.state);
    std::ptr::eq(a, b)
        || (a.path() == b.path() && a.documents().map(revision).eq(b.documents().map(revision)))
}

pub(crate) struct Prepared {
    pub(crate) session: Arc<ProjectSession>,
    pub(crate) id: Id,
    pub(crate) image: Arc<[u8]>,
    pub(crate) controls: BTreeMap<Link, u32>,
    pub(crate) outputs: Vec<Output>,
}

pub(crate) fn prepare(session: Arc<ProjectSession>, id: Id) -> Result<Prepared> {
    compile(session, id, &Selection::All, &Mutex::default())
}

pub(crate) fn compile(
    session: Arc<ProjectSession>,
    id: Id,
    selection: &Selection,
    cache: &Mutex<Cache>,
) -> Result<Prepared> {
    compile_for(session, id, selection, cache, Target::DESKTOP)
}

pub(crate) fn compile_for(
    session: Arc<ProjectSession>,
    id: Id,
    selection: &Selection,
    cache: &Mutex<Cache>,
    target: Target,
) -> Result<Prepared> {
    let built = if id == session.project.root {
        session.project.test_program().map_err(|e| e.message)?
    } else {
        let mut input = (*session).clone();
        let mut assets = cache.lock().map_err(|error| error.to_string())?;
        input
            .program(id, selection, &mut assets)
            .map_err(|issues| {
                issues
                    .into_iter()
                    .map(|i| format!("{}: {}", i.path, i.message))
                    .collect::<Vec<_>>()
                    .join("\n")
            })?
    };
    let executable = Compiler::default()
        .compile(&built.program, &target)
        .map_err(|e| format!("Could not prepare this show: {e}"))?;
    Ok(Prepared {
        session,
        id,
        image: executable.bytes().into(),
        outputs: built.outputs,
        controls: built.controls.into_iter().map(|(k, c)| (k, c.0)).collect(),
    })
}

#[derive(Default)]
pub(crate) struct Render {
    wanted: Option<(Arc<ProjectSession>, Id)>,
    pub(crate) ready: Option<Arc<Prepared>>,
    pub(crate) error: Option<String>,
    pub(crate) preview_error: Option<String>,
    installed: (bool, bool),
}

impl Render {
    pub(crate) fn preparing(&self) -> bool {
        self.wanted.is_some() && self.ready.is_none() && self.error.is_none()
    }
}
impl DesktopState {
    fn show(&self) -> Option<(Arc<ProjectSession>, Id)> {
        let workspace = self.project.workspace.as_ref()?;
        let id = self.output.performing().or(workspace.focus().object)?;
        matches!(
            workspace.session().project.get(id),
            Ok(Declaration::Sequence(_) | Declaration::Console(_))
        )
        .then(|| (workspace.snapshot(), id))
    }
    fn clear_preview(&mut self) {
        if let Err(error) = self.preview.clear() {
            self.preview.close();
            self.render.preview_error = Some(error);
        }
        self.render.installed.0 = false;
    }
    fn install(&mut self) -> Result<()> {
        let Some(content) = self.render.ready.as_deref() else {
            return Ok(());
        };
        let requested = (
            self.preview.is_open(),
            self.output.active() || self.output.performing().is_some(),
        );
        if requested.0 && !self.render.installed.0 {
            self.preview.install(content)?;
        }
        if requested.1 && (!self.render.installed.1 || !self.output.ready()) {
            self.output.sync(content)?;
        }
        self.render.installed = requested;
        Ok(())
    }
    fn update_clock(&mut self) -> bool {
        let sequence = self.audio.tick();
        self.output.set_rate(self.audio.fps());
        let mut changed = false;
        if let Err(message) = self.output.tick(sequence)
            && self.render.error.as_deref() != Some(&message)
        {
            self.render.error = Some(message);
            changed = true;
        }
        changed |= self.output.take_changed();
        if self.preview.is_open() {
            if let Err(error) = self.preview.sync(
                &self.audio,
                &mut self.output,
                self.preferences.settings.sequence_focus_preview,
            ) {
                self.preview.close();
                self.render.preview_error = Some(error);
                changed = true;
            }
            if !self.preview.is_open() {
                self.render.installed.0 = false;
                changed = true;
            }
        }
        changed
    }
}

impl Host {
    /// A revision that changes only selection can reuse the immutable input.
    /// A new show or project replaces pending work, never ordered input.
    pub(crate) fn reconcile(&self, state: &mut DesktopState) -> Result<()> {
        if let Some(workspace) = &state.project.workspace {
            state.output.check_revision(workspace.session());
        }
        let Some((snapshot, id)) = state.show() else {
            if state.render.wanted.is_some() {
                self.jobs.cancel(Workflow::Render);
                state.render = Render::default();
                state.audio.unload();
                state.preview.close();
                state.output.stop();
            }
            return Ok(());
        };
        if state
            .render
            .wanted
            .as_ref()
            .is_some_and(|(s, k)| same_input(s, &snapshot) && *k == id)
        {
            return state.install();
        }
        let previous = state.render.wanted.as_ref().map(|(_, previous)| *previous);
        state.render = Render {
            wanted: Some((snapshot.clone(), id)),
            ..Default::default()
        };
        if previous != Some(id) {
            if previous.is_some() {
                state.audio.unload();
            }
            state.output.switch_to(id);
            state.clear_preview();
        }
        let app = self.app.clone();
        let assets = self.assets.clone();
        self.jobs
            .submit_after(Workflow::Render, Duration::from_millis(40), move |ticket| {
                if !ticket.current() {
                    return;
                }
                let compiled = compile(snapshot.clone(), id, &Selection::All, &assets);
                let host = app.state::<Host>();
                let Ok(mut state) = host.lock() else { return };
                if !ticket.current()
                    || !state
                        .show()
                        .is_some_and(|(s, k)| same_input(&s, &snapshot) && k == id)
                {
                    return;
                }
                match compiled {
                    Ok(p) => {
                        state.render.ready = Some(Arc::new(p));
                        if let Err(e) = state.install() {
                            state.render.error = Some(e);
                        }
                    }
                    Err(e) => {
                        state.render.error = Some(e);
                        state.output.stop();
                        state.clear_preview();
                    }
                }
                drop(state);
                let _ = AppChanged.emit(&app);
            })
    }

    pub(crate) fn start_clock(&self) -> Result<()> {
        let app = self.app.clone();
        let active = self.active.clone();
        std::thread::Builder::new()
            .name("Donder playback".into())
            .spawn(move || {
                let mut last = Instant::now();
                let mut running = false;
                while active.load(std::sync::atomic::Ordering::Acquire) {
                    let host = app.state::<Host>();
                    let Ok(mut state) = host.lock() else { break };
                    let changed = state.update_clock() | host.coordinate_devices(&mut state);
                    let advancing = state.audio.rate() > 0. || state.output.performing().is_some();
                    let busy = advancing || state.output.active() || state.preview.is_open();
                    if changed || running != advancing {
                        let _ = AppChanged.emit(&app);
                    }
                    if (advancing || running != advancing)
                        && (last.elapsed() >= Duration::from_millis(30) || !advancing)
                    {
                        let _ = crate::TransportChanged {
                            serial: state
                                .serial
                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                            transport: state.audio.snapshot(),
                        }
                        .emit(&app);
                        last = Instant::now();
                    }
                    running = advancing;
                    let space = state.preview.take_space();
                    let focus_editor = state.preview.take_editor_focus();
                    drop(state);
                    if focus_editor && let Some(editor) = app.get_webview_window("main") {
                        let _ = editor.set_focus();
                    }
                    if space {
                        let _ = crate::PreviewSpacePressed.emit(&app);
                    }
                    std::thread::sleep(Duration::from_millis(if busy { 1 } else { 15 }));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}
