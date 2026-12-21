//! Discovery and playback share a single opt-in lease. The clock thread
//! samples intent and queues work. It never waits on a controller or compiler.
use super::{
    Connection, Discovery, Host, Result,
    console::Feed,
    fleet::{Batch, Destination, Fleet, Update, Work},
    schedule::{Anchor, now},
};
use crate::{
    DesktopState, Prepared, audio::AudioTransportState, output::LiveOutputSnapshot,
    state_tasks::Workflow,
};
use donder_model::{
    Selection,
    data::{Declaration, Protocol},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tauri::Manager;

struct Intent {
    prepared: Arc<Prepared>,
    epoch: Option<u32>,
    anchor: Anchor,
}
impl Intent {
    fn read(state: &DesktopState) -> Option<Self> {
        if !state.output.live() {
            return None;
        }
        let prepared = state.render.ready.as_ref()?;
        if let Some(id) = state.output.performing() {
            if prepared.id != id {
                return None;
            }
            return Some(Self {
                prepared: prepared.clone(),
                epoch: Some(state.output.epoch()),
                anchor: Anchor::console(state.output.elapsed()?),
            });
        }
        if !matches!(
            prepared.session.project.get(prepared.id),
            Ok(Declaration::Sequence(_))
        ) {
            return None;
        }
        let audio = state.audio.snapshot();
        if matches!(
            audio.state,
            AudioTransportState::Error | AudioTransportState::Unloaded
        ) {
            return None;
        }
        Some(Self {
            prepared: prepared.clone(),
            epoch: None,
            anchor: Anchor::sequence(audio),
        })
    }
    fn same_show(&self, other: &Self) -> bool {
        self.epoch == other.epoch && Arc::ptr_eq(&self.prepared, &other.prepared)
    }
}

struct Status {
    name: String,
    connection: Connection,
}

#[derive(Default)]
pub(super) struct Coordinator {
    fleet: Arc<Mutex<Fleet>>,
    wanted: Option<Intent>,
    running: bool,
    refresh: u64,
    retry: Option<u64>,
    next: Option<(u64, Anchor)>,
    states: BTreeMap<String, Status>,
    feeds: BTreeMap<String, Feed>,
    changed: bool,
    pub(super) rescan: bool,
}

impl Coordinator {
    fn pump(&mut self, events: &[donder_runtime::Event]) {
        self.feeds.retain(|id, feed| {
            if let Err(error) = feed.pump(events) {
                if let Some(status) = self.states.get_mut(id) {
                    status.connection = Connection::Failed { error }
                }
                self.retry.get_or_insert(now() + 1_000_000);
                self.changed = true;
                false
            } else {
                true
            }
        });
    }
    fn due(&self, time: u64) -> Option<Work> {
        if self.running || self.wanted.is_none() || self.states.is_empty() {
            return None;
        }
        if let Some((after, next)) = self.next
            && time >= after
        {
            Some(Work::Boundary(next))
        } else if time >= self.refresh || self.retry.is_some_and(|t| time >= t) {
            Some(Work::Refresh)
        } else {
            None
        }
    }
    fn finish(&mut self, result: Result<Update>) {
        self.running = false;
        if self.refresh == 0 {
            self.refresh = now() + donder_device_protocol::clock::REFRESH;
        }
        let update = match result {
            Ok(update) => update,
            Err(error) => {
                for status in self.states.values_mut() {
                    status.connection = Connection::Failed {
                        error: error.clone(),
                    }
                }
                self.feeds.clear();
                self.changed = true;
                self.retry = Some(now() + 1_000_000);
                self.next = None;
                return;
            }
        };
        if let Some(anchor) = update.scheduled {
            // Each controller has only one pending slot. Account for its
            // clock uncertainty before replacing a transition at a wrap.
            let uncertainty = update
                .states
                .values()
                .filter_map(|s| match s {
                    Connection::Connected {
                        clock_uncertainty_micros,
                    } => *clock_uncertainty_micros,
                    _ => None,
                })
                .max()
                .unwrap_or_default();
            self.next = anchor
                .boundary()
                .map(|edge| (anchor.at + u64::from(uncertainty) + 1, edge));
        }
        self.feeds.extend(update.feeds);
        for (id, connection) in update.states {
            let Some(status) = self.states.get_mut(&id) else {
                continue;
            };
            if self.wanted.as_ref().is_some_and(|w| w.epoch.is_some())
                && !self.feeds.contains_key(&id)
            {
                self.retry.get_or_insert(now() + 1_000_000);
            }
            self.changed |= status.connection != connection;
            status.connection = connection;
        }
    }
}

impl Discovery {
    fn publish(&mut self) {
        for (id, d) in &mut self.devices {
            d.status.connection = self
                .coordination
                .states
                .get(id)
                .map_or(Connection::Disconnected, |s| s.connection.clone());
        }
    }

    pub(crate) fn output_status(&self, mut live: LiveOutputSnapshot) -> LiveOutputSnapshot {
        for s in self.coordination.states.values() {
            let error = match &s.connection {
                Connection::Failed { error } => Some(format!("{}: {error}", s.name)),
                _ => None,
            };
            live.device(
                s.name.clone(),
                matches!(s.connection, Connection::Connected { .. }),
                error,
            );
        }
        live
    }

    pub(crate) fn shutdown(mut self) {
        self.coordination.feeds.clear();
        if let Ok(mut fleet) = self.coordination.fleet.lock()
            && let Err(error) = fleet.shutdown()
        {
            eprintln!("Could not release controllers: {error}");
        }
    }

    fn batch(&mut self, work: Work, project_epoch: &str) -> Option<Batch> {
        let c = &mut self.coordination;
        let mut previous = std::mem::take(&mut c.states);
        let wanted = c.wanted.as_ref()?;
        let project = &wanted.prepared.session.project;
        let mut destinations = BTreeMap::new();
        for (&id, decl) in &project.objects {
            let Declaration::Controller(controller) = decl.as_ref() else {
                continue;
            };
            let Protocol::Donder {
                device,
                ports: outputs,
            } = &controller.protocol
            else {
                continue;
            };
            let name = project.names[&id].clone();
            if let Some(other) = c.states.get_mut(device) {
                other.name = format!("{}, {name}", other.name);
                other.connection = Connection::Failed {
                    error: "One device is assigned to multiple controllers".into(),
                };
                destinations.remove(device);
                continue;
            }
            let mut connection = previous
                .remove(device)
                .map_or(Connection::Disconnected, |s| s.connection);
            let destination = Selection::physical(id, outputs)
                .map_err(|e| e.message)
                .and_then(|ports| {
                    let d = self.devices.get(device).ok_or("Controller is offline")?;
                    if !d.status.firmware_current {
                        return Err("Update the controller firmware".into());
                    }
                    Ok(Destination {
                        address: d.endpoint,
                        ports,
                        joined: c.feeds.contains_key(device),
                    })
                });
            match destination {
                Ok(d) => {
                    if !matches!(connection, Connection::Connected { .. })
                        && matches!(work, Work::Join)
                    {
                        connection = Connection::Connecting;
                    }
                    destinations.insert(device.clone(), d);
                }
                Err(error) => connection = Connection::Failed { error },
            }
            c.states.insert(device.clone(), Status { name, connection });
        }
        c.feeds.retain(|id, _| destinations.contains_key(id));
        Some(Batch {
            project: project_epoch.to_owned(),
            prepared: wanted.prepared.clone(),
            anchor: wanted.anchor,
            work,
            destinations,
            epoch: wanted.epoch,
        })
    }
}

impl Host {
    pub(crate) fn coordinate_devices(&self, state: &mut DesktopState) -> bool {
        let live = state.output.live();
        let discovery = state.devices.tick(live);
        let intent = Intent::read(state);
        let c = &mut state.devices.coordination;
        let mut changed = discovery | std::mem::take(&mut c.changed);
        // Preserve the admitted base image while compiling an edit to this
        // show. A different selection or explicit stop releases immediately.
        if live
            && state.render.preparing()
            && c.wanted.as_ref().is_some_and(|w| {
                w.epoch == state.output.performing().map(|_| state.output.epoch())
                    && state
                        .output
                        .performing()
                        .or_else(|| state.project.workspace.as_ref()?.focus().object)
                        == Some(w.prepared.id)
            })
        {
            if c.running {
                self.jobs.cancel(Workflow::Devices);
                c.running = false;
            }
            c.rescan = true;
            c.pump(state.output.events());
            return changed;
        }
        let join = match (&c.wanted, &intent) {
            (Some(a), Some(b)) => {
                !a.same_show(b) || !a.anchor.unchanged(b.anchor) || discovery || c.rescan
            }
            (None, None) => return changed,
            _ => true,
        };
        if !c
            .wanted
            .as_ref()
            .zip(intent.as_ref())
            .is_some_and(|(a, b)| a.same_show(b))
        {
            c.feeds.clear();
        }
        c.wanted = intent;
        c.rescan = false;
        c.pump(state.output.events());
        changed |= std::mem::take(&mut c.changed);
        let work = if join {
            c.next = None;
            Work::Join
        } else if let Some(w) = c.due(now()) {
            w
        } else {
            if changed {
                state.devices.publish()
            }
            return changed;
        };
        if matches!(work, Work::Boundary(_)) {
            c.next = None
        }
        if now() >= c.refresh {
            c.refresh = 0;
        }
        if matches!(work, Work::Join | Work::Refresh) {
            c.retry = None;
        }
        let fleet = c.fleet.clone();
        c.running = true;
        let batch = state.devices.batch(work, state.project.epoch());
        let assets = self.assets.clone();
        let app = self.app.clone();
        if let Err(error) = self.jobs.submit(Workflow::Devices, move |ticket| {
            let host = app.state::<Host>();
            let result = fleet
                .lock()
                .map_err(|e| e.to_string())
                .and_then(|mut fleet| {
                    fleet.run(batch.as_ref(), &assets, &ticket, || {
                        // Take a fresh prefix after the potentially long compile
                        // and upload, without holding the UI lock across I/O.
                        let state = host.lock()?;
                        if !ticket.current()
                            || batch.as_ref().and_then(|b| b.epoch) != Some(state.output.epoch())
                        {
                            return Err("Performance changed".into());
                        }
                        Ok(state.output.events().to_vec())
                    })
                });
            if let Ok(mut state) = host.lock()
                && ticket.current()
            {
                state.devices.coordination.finish(result);
                state.devices.publish();
            }
        }) {
            state.devices.coordination.finish(Err(error));
        }
        state.devices.publish();
        changed || join
    }
}
