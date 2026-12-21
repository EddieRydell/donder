use super::*;
use crate::state_tasks::Workflow;
use crate::{AppSnapshot, GuiDocumentRequest, Host};
use donder_model::data::{LayoutItem, Target};
use donder_output::{Pattern, TestTarget};
use serde::Deserialize;
use tauri::State;

fn consoles(s: &ProjectSession) -> impl Iterator<Item = (Id, PerformConsole)> + '_ {
    s.documents()
        .flat_map(|(_, d)| d.declarations.iter().map(move |&id| (id, &d.path)))
        .filter(|(id, _)| s.project.target(*id) == Some(Target::Console))
        .enumerate()
        .map(|(index, (id, path))| {
            (
                id,
                PerformConsole {
                    index,
                    path: path.clone(),
                    name: s.project.names[&id].clone(),
                },
            )
        })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn perform_snapshot(host: State<'_, Host>) -> Result<PerformSnapshot> {
    let state = host.lock()?;
    let mut session = None;
    let mut list = vec![];
    if let Some(w) = &state.project.workspace {
        for (id, console) in consoles(w.session()) {
            if let Some(p) = state.output.performance.as_ref().filter(|p| p.id == id) {
                session = Some(PerformSession {
                    generation: state.output.generation,
                    console: console.clone(),
                    elapsed_seconds: state.output.elapsed().map_or(0., |t| f64::from(t.0) * 1e-6),
                    keys: p.keys(),
                    held: p.held(),
                    midi: state.output.sources.midi_status.clone(),
                    osc: state.output.sources.osc_status.clone(),
                });
            }
            list.push(console)
        }
    }
    Ok(PerformSnapshot {
        consoles: list,
        session,
    })
}

#[tauri::command]
#[specta::specta]
pub(crate) fn start_performing(host: State<'_, Host>, index: usize) -> Result<AppSnapshot> {
    host.edit(|s| {
        let w = s.project.workspace.as_ref().ok_or("Open a project first")?;
        let (id, _) = consoles(w.session()).nth(index).ok_or("Unknown console")?;
        if s.output.performing().is_some() {
            return Err("Stop the current performance first".into());
        }
        s.audio.stop();
        host.jobs.cancel(Workflow::OutputTest);
        s.output.start(id);
        Ok(())
    })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn stop_performing(host: State<'_, Host>) -> Result<AppSnapshot> {
    host.edit(|s| {
        if s.output.performing().is_some() {
            s.output.stop();
        }
        Ok(())
    })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn perform_key(
    host: State<'_, Host>,
    generation: u32,
    code: String,
    down: bool,
) -> Result<()> {
    let mut state = host.lock()?;
    if state.output.generation == generation {
        state.output.key(&code, down);
    }
    Ok(())
}
#[tauri::command]
#[specta::specta]
pub(crate) fn release_perform_keys(host: State<'_, Host>, generation: u32) -> Result<()> {
    let mut state = host.lock()?;
    if state.output.generation == generation {
        state.output.release();
    }
    Ok(())
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn learn_input(
    host: State<'_, Host>,
    token: u32,
    driver: Driver,
) -> Result<Option<LearnedInput>> {
    if matches!(driver, Driver::Keyboard) {
        return Err("Keys are learned by the focused window".into());
    }
    let result = host.lock()?.output.sources.learn(token, driver);
    tauri::async_runtime::spawn_blocking(move || result.recv().ok().transpose())
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
#[specta::specta]
pub(crate) fn cancel_input_learn(host: State<'_, Host>, token: u32) -> Result<()> {
    host.lock()?.output.sources.cancel(token);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub(crate) fn set_live_output_active(host: State<'_, Host>, active: bool) -> Result<AppSnapshot> {
    host.edit(|state| {
        if active && state.project.workspace.is_none() {
            return Err("Open a project first".into());
        }
        host.jobs.cancel(Workflow::OutputTest);
        state.output.enable(active);
        Ok(())
    })
}

#[derive(Clone, Debug, Deserialize, Type)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum OutputTestTarget {
    Channels {
        start_channel: usize,
        channel_count: usize,
    },
    Route {
        route: usize,
    },
    LayoutItem {
        item: usize,
    },
}
impl OutputTestTarget {
    pub(super) fn resolve(&self, s: &ProjectSession, id: Id) -> Result<TestTarget> {
        let object = s.project.get(id).map_err(|e| e.message)?;
        match (object, self) {
            (
                Declaration::Controller(_),
                Self::Channels {
                    start_channel,
                    channel_count,
                },
            ) => {
                let end = start_channel
                    .checked_add(*channel_count)
                    .ok_or("Invalid test channel count")?;
                Ok(TestTarget::ControllerChannels(id, *start_channel..end))
            }
            (Declaration::Project(_), Self::Route { route }) => Ok(TestTarget::Route(
                route.checked_sub(1).ok_or("Unknown route")?,
            )),
            (Declaration::Layout(l), Self::LayoutItem { item }) => {
                let row = l
                    .items
                    .get(item.wrapping_sub(1))
                    .ok_or("Unknown layout item")?;
                let (LayoutItem::Fixture { name, .. } | LayoutItem::Group { name, .. }) = row;
                Ok(TestTarget::LayoutItem(name.0.clone()))
            }
            _ => Err("Test target does not belong to the active document".into()),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Type)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum OutputTestPattern {
    Count,
    Order,
    Chase,
    Rise,
    Solid { red: u8, green: u8, blue: u8 },
}
impl From<OutputTestPattern> for Pattern {
    fn from(value: OutputTestPattern) -> Self {
        use OutputTestPattern::*;
        match value {
            Count => Pattern::Count,
            Order => Pattern::Order,
            Chase => Pattern::Chase,
            Rise => Pattern::Rise,
            Solid { red, green, blue } => Pattern::Solid([red, green, blue]),
        }
    }
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn start_output_test(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    target: OutputTestTarget,
    pattern: OutputTestPattern,
    reversed: bool,
) -> Result<AppSnapshot> {
    let (reply, prepared) = std::sync::mpsc::sync_channel(1);
    let generation = {
        let mut state = host.lock()?;
        let (workspace, id) = state.document(&request)?;
        let session = workspace.snapshot();
        state.output.test_request = state.output.test_request.wrapping_add(1);
        // Submit in the same order as changes to the requested output. The
        // worker owns an immutable revision and never opens a socket.
        host.jobs.submit(Workflow::OutputTest, move |ticket| {
            let prepare = || -> Result<_> {
                let target = target.resolve(&session, id)?;
                let test = Test::new(&session.project, pattern.into(), &[(target, reversed)])
                    .map_err(|e| e.to_string())?;
                if !ticket.current() {
                    return Err("Output test canceled".into());
                }
                let root = session.project.root;
                let compiled = crate::prepare(session, root)?;
                Ok((Engine::new(&compiled)?, test))
            };
            let _ = reply.send(prepare());
        })?;
        state.output.test_request
    };
    let result = tauri::async_runtime::spawn_blocking(move || prepared.recv())
        .await
        .map_err(|e| e.to_string())?;
    host.edit(move |s| {
        if generation != s.output.test_request {
            return Ok(());
        }
        s.document(&request)?;
        let (engine, test) = result.map_err(|_| "Output test canceled")??;
        s.output.enable(true);
        s.output.test = Some((test, Instant::now()));
        s.output.test_engine = Some(engine);
        s.output.tick(None)
    })
}
