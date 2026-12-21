//! Live performance clock, ordered input prefix and opt-in network output.
//! The host advances this state once per service tick, including when learning
//! with physical output disabled.
use crate::{Prepared, Result};
use donder_editor::setup::GuiInputDriver as Driver;
use donder_model::{
    Output,
    data::{Declaration, Id, Link},
};
use donder_output::{Streams, Test};
use donder_project_io::ProjectSession;
use donder_runtime::{Event, Player};
use donder_values::Tick;
use input::{Message, Performance};
use serde::Serialize;
use sources::Sources;
use specta::Type;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

pub(crate) mod commands;
mod input;
mod sources;
#[cfg(test)]
mod tests;

pub(crate) use input::LearnedInput;

macro_rules! view{
    ($(struct $name:ident{$($f:ident:$t:ty),* $(,)?})*)=>{$(
        #[derive(Clone,Debug,Serialize,Type)]
        #[serde(rename_all="camelCase")]
        pub(crate) struct $name{$($f:$t),*}
    )*}
}
view! {
    struct PerformSnapshot{consoles:Vec<PerformConsole>,session:Option<PerformSession>}
    struct PerformConsole{path:String,name:String,index:usize}
    struct PerformSession{generation:u32,console:PerformConsole,elapsed_seconds:f64,held:Vec<Held>,keys:Vec<String>,midi:Option<MidiStatus>,osc:Option<OscStatus>}
    struct Held{device:String,control:String}
    struct MidiStatus{ports:Vec<String>,error:Option<String>}
    struct OscStatus{ports:Vec<u16>,error:Option<String>}
    struct LiveOutputSnapshot{enabled:bool,state:LiveOutputState,active_controller_count:usize,controllers:Vec<ControllerStatus>,last_error:Option<String>}
    struct ControllerStatus{name:String,last_error:Option<String>}
}
#[derive(Clone, Copy, Debug, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum LiveOutputState {
    Disabled,
    Ready,
    Streaming,
    Testing,
    Error,
}

impl LiveOutputSnapshot {
    pub(crate) fn device(&mut self, name: String, connected: bool, error: Option<String>) {
        if !self.enabled || matches!(self.state, LiveOutputState::Testing) {
            return;
        }
        self.active_controller_count += usize::from(connected);
        if error.is_some() && self.active_controller_count == 0 {
            self.state = LiveOutputState::Error;
        } else if connected && self.last_error.is_none() {
            self.state = LiveOutputState::Streaming;
        }
        self.controllers.push(ControllerStatus {
            name,
            last_error: error,
        });
    }
}

struct Engine {
    id: Id,
    session: Arc<ProjectSession>,
    player: Player<Arc<[u8]>, Vec<u32>>,
    outputs: Vec<Output>,
    applied: usize,
    rate: f64,
}
impl Engine {
    fn new(p: &Prepared) -> Result<Self> {
        let image = donder_machine::Executable::shared(p.image.clone())
            .map_err(|e| format!("Invalid live program: {e:?}"))?;
        let player =
            Player::new(image).map_err(|e| format!("Could not allocate live workspace: {e:?}"))?;
        let rate = match p.session.project.get(p.id).map_err(|e| e.message)? {
            Declaration::Sequence(s) => s.frame_rate as f64,
            Declaration::Console(s) => s.frame_rate as f64,
            Declaration::Project(_) => 40.,
            _ => return Err("Expected a sequence, console or test program".into()),
        };
        Ok(Self {
            id: p.id,
            session: p.session.clone(),
            player,
            outputs: p.outputs.clone(),
            applied: 0,
            rate,
        })
    }
    fn replay(&mut self, events: &[Event]) -> Result<()> {
        for &event in &events[self.applied..] {
            self.player
                .apply(event)
                .map_err(|e| format!("Invalid performance event: {e:?}"))?;
            self.applied += 1;
        }
        Ok(())
    }
}
#[derive(Default)]
pub(crate) struct Live {
    enabled: bool,
    changed: bool,
    performance: Option<Performance>,
    sources: Sources,
    epoch: u32,
    // Rearming a live edit resets the preview prefix but leaves the same
    // keyboard session active. Starting a new performance invalidates old IPC.
    generation: u32,
    test_request: u64,
    engine: Option<Engine>,
    test: Option<(Test, Instant)>,
    test_engine: Option<Engine>,
    streams: Option<Streams>,
    status: BTreeMap<Output, ControllerStatus>,
    error: Option<String>,
    last_frame: Option<Instant>,
    rate: f64,
}
impl Live {
    /// A clock reading from the next sequence must never render the old
    /// sequence, even for one frame while its replacement is compiling.
    pub(crate) fn switch_to(&mut self, id: Id) {
        if self.engine.as_ref().is_some_and(|e| e.id != id) {
            if self.test.is_none() {
                self.blackout();
            }
            self.engine = None;
        }
    }
    pub(crate) fn ready(&self) -> bool {
        self.engine.is_some()
    }
    pub(crate) fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
    pub(crate) fn check_revision(&mut self, session: &ProjectSession) {
        if self
            .test_engine
            .as_ref()
            .is_some_and(|e| !crate::playback::same_input(session, &e.session))
        {
            self.enable(false);
        }
    }
    pub(crate) fn active(&self) -> bool {
        self.enabled
    }
    /// Channel tests use only E1.31 or Art-Net. They do not need discovery.
    pub(crate) fn live(&self) -> bool {
        self.enabled && self.test.is_none()
    }
    pub(crate) fn performing(&self) -> Option<Id> {
        self.performance.as_ref().map(|p| p.id)
    }
    pub(crate) fn epoch(&self) -> u32 {
        self.epoch
    }
    pub(crate) fn events(&self) -> &[Event] {
        self.performance.as_ref().map_or(&[], Performance::events)
    }
    pub(crate) fn elapsed(&self) -> Option<Tick> {
        self.performance.as_ref()?.elapsed(Instant::now())
    }
    pub(crate) fn set_rate(&mut self, fps: f64) {
        self.rate = fps
    }
    pub(crate) fn snapshot(&self) -> LiveOutputSnapshot {
        let active = self.streams.as_ref().map_or(0, |s| s.outputs().count());
        let state = if !self.enabled {
            LiveOutputState::Disabled
        } else if self.test.is_some() {
            LiveOutputState::Testing
        } else if self.error.is_some()
            || (active == 0 && self.status.values().any(|s| s.last_error.is_some()))
        {
            LiveOutputState::Error
        } else if self.streams.is_some() {
            LiveOutputState::Streaming
        } else {
            LiveOutputState::Ready
        };
        LiveOutputSnapshot {
            enabled: self.enabled,
            state,
            active_controller_count: active,
            controllers: self.status.values().cloned().collect(),
            last_error: self.error.clone(),
        }
    }
    pub(crate) fn key(&mut self, code: &str, down: bool) {
        self.sources.poll(&mut self.performance);
        if let Some(p) = &mut self.performance {
            p.input(Instant::now(), &Message::Key(code, down))
        }
    }
    pub(crate) fn release(&mut self) {
        self.sources.poll(&mut self.performance);
        if let Some(p) = &mut self.performance {
            p.release(Instant::now())
        }
    }
    pub(crate) fn reset(&mut self) {
        let epoch = self.epoch.wrapping_add(1);
        let generation = self.generation.wrapping_add(1);
        let test_request = self.test_request.wrapping_add(1);
        self.blackout();
        *self = Self {
            epoch,
            generation,
            test_request,
            ..Self::default()
        };
    }
    fn blackout(&mut self) {
        self.last_frame = None;
        if let Some(mut streams) = self.streams.take() {
            self.changed = true;
            let errors = streams.stop();
            self.record(errors);
        }
    }
    fn enable(&mut self, enabled: bool) {
        self.test_request = self.test_request.wrapping_add(1);
        self.error = None;
        self.status.clear();
        self.blackout();
        self.test = None;
        self.test_engine = None;
        self.enabled = enabled;
    }
    pub(crate) fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.blackout();
        self.performance = None;
        self.engine = None;
        self.sources.changed();
        self.sources.poll(&mut self.performance);
        self.epoch = self.epoch.wrapping_add(1);
    }
    fn start(&mut self, id: Id) {
        self.sources.end_learning();
        self.stop();
        self.enable(self.enabled && self.test.is_none());
        self.performance = Some(Performance::new(id));
    }
    pub(crate) fn sync(&mut self, p: &Prepared) -> Result<()> {
        if self.performing().is_some_and(|id| id != p.id) {
            return Err("Performance changed during preparation".into());
        }
        self.check_revision(&p.session);
        if !self.enabled && self.performance.is_none() {
            self.engine = None;
            return Ok(());
        }
        let mut engine = Engine::new(p)?;
        if let Some(performance) = &mut self.performance {
            performance.arm(p)?;
            engine.replay(performance.events())?;
            self.sources.changed();
            self.epoch = self.epoch.wrapping_add(1);
        }
        if self.test.is_none() {
            self.blackout();
        }
        self.engine = Some(engine);
        Ok(())
    }
    fn record(&mut self, errors: Vec<donder_output::Failure>) {
        let session = if self.test.is_some() {
            self.test_engine.as_ref()
        } else {
            self.engine.as_ref()
        };
        for f in errors {
            let name = session
                .and_then(|e| e.session.project.names.get(&f.output.controller))
                .cloned()
                .unwrap_or_else(|| format!("Controller {}", f.output.controller.0));
            let message = format!("{name}: {}", f.error);
            self.changed |= self
                .status
                .get(&f.output)
                .and_then(|s| s.last_error.as_ref())
                != Some(&message);
            self.status.insert(
                f.output,
                ControllerStatus {
                    last_error: Some(message),
                    name,
                },
            );
        }
    }
    fn connect(&mut self) -> Result<()> {
        let (engine, streams) = if let (Some((test, _)), Some(e)) = (&self.test, &self.test_engine)
        {
            (e, test.start(&e.session.project, &e.outputs))
        } else if let Some(e) = &self.engine {
            (e, Streams::open(&e.session.project, &e.outputs))
        } else {
            return Ok(());
        };
        let mut streams = streams.map_err(|e| e.to_string())?;
        self.status.clear();
        for out in streams.outputs() {
            self.status.insert(
                out,
                ControllerStatus {
                    name: engine.session.project.names[&out.controller].clone(),
                    last_error: None,
                },
            );
        }
        self.record(streams.failures());
        self.changed = true;
        self.error = None;
        self.streams = Some(streams);
        Ok(())
    }
    pub(crate) fn tick(&mut self, sequence: Option<Tick>) -> Result<()> {
        self.sources.poll(&mut self.performance);
        let now = Instant::now();
        let live = self.elapsed();
        if live == Some(Tick(u32::MAX)) {
            self.stop();
            return Err("Performance reached the playback clock limit".into());
        }
        if let (Some(p), Some(engine)) = (&self.performance, &mut self.engine) {
            engine.replay(p.events())?
        }
        if !self.enabled {
            return Ok(());
        }
        let (tick, rate) = if let Some((_, start)) = &self.test {
            (
                Tick(now.saturating_duration_since(*start).as_micros() as u32),
                40.,
            )
        } else {
            let Some(e) = self.engine.as_ref() else {
                return Ok(());
            };
            if self.performing() == Some(e.id) {
                let Some(t) = live else { return Ok(()) };
                (t, e.rate)
            } else if let Some(t) = sequence {
                (t, if self.rate > 0. { self.rate } else { e.rate })
            } else {
                self.blackout();
                return Ok(());
            }
        };
        if self
            .last_frame
            .is_some_and(|at| now.duration_since(at).as_secs_f64() * rate < 1.)
        {
            return Ok(());
        }
        if self.streams.is_none() {
            self.connect()
                .inspect_err(|e| self.error = Some(e.clone()))?;
        }
        let Some(streams) = &mut self.streams else {
            return Ok(());
        };
        let failures = if let (Some((test, _)), Some(e)) = (&self.test, &mut self.test_engine) {
            test.send(streams, &mut e.player, tick)
        } else if let Some(e) = self.engine.as_mut() {
            streams.send(&e.player.render(tick))
        } else {
            return Ok(());
        };
        for out in streams.outputs() {
            if let Some(status) = self.status.get_mut(&out)
                && status.last_error.is_some()
                && !failures.iter().any(|f| f.output == out)
            {
                status.last_error = None;
                self.changed = true;
            }
        }
        self.record(failures);
        self.last_frame = Some(now);
        Ok(())
    }
}
