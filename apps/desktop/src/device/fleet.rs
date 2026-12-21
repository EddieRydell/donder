//! Mutated only by the serialized device lane. Prepare independently, then
//! compute one deadline and issue all schedules in parallel.
use super::{
    Connection, Result,
    console::Feed,
    network::{Http, Peer, Remote, Show},
    schedule::{Anchor, now},
};
use crate::{Prepared, state_tasks::Ticket};
use donder_device_protocol::{Image, SCHEDULE_LEAD_MICROS};
use donder_model::Selection;
use donder_project_io::assets::Cache;
use std::{
    collections::BTreeMap,
    net::SocketAddrV4,
    sync::{Arc, Mutex, Weak},
};

#[derive(Clone, Copy)]
pub(super) enum Work {
    Join,
    Refresh,
    Boundary(Anchor),
}

pub(super) struct Destination {
    pub(super) address: SocketAddrV4,
    pub(super) ports: Selection,
    pub(super) joined: bool,
}

pub(super) struct Batch {
    pub(super) project: String,
    pub(super) prepared: Arc<Prepared>,
    pub(super) anchor: Anchor,
    pub(super) work: Work,
    pub(super) destinations: BTreeMap<String, Destination>,
    pub(super) epoch: Option<u32>,
}

#[derive(Default)]
pub(super) struct Update {
    pub(super) states: BTreeMap<String, Connection>,
    pub(super) feeds: BTreeMap<String, Feed>,
    pub(super) scheduled: Option<Anchor>,
}

struct Loaded {
    program: Weak<Prepared>,
    show: Show,
}
impl Loaded {
    fn compile(prepared: &Arc<Prepared>, ports: &Selection, cache: &Mutex<Cache>) -> Result<Self> {
        let p = crate::playback::compile_for(
            prepared.session.clone(),
            prepared.id,
            ports,
            cache,
            donder_compiler::Target::ESP32,
        )?;
        if p.controls != prepared.controls {
            return Err("Console control identities differ between Preview and controller".into());
        }
        let image = donder_machine::Executable::open(&p.image)
            .map_err(|e| format!("Invalid device program: {e:?}"))?;
        image
            .layout()
            .check_classic()
            .map_err(|e| donder_compiler::CompileError::Device(e).to_string())?;
        Ok(Self {
            program: Arc::downgrade(prepared),
            show: Show {
                identity: Image {
                    id: image.identity(),
                    bytes: p.image.len() as u32,
                },
                bytes: p.image,
            },
        })
    }
}

struct Member {
    project: String,
    id: donder_model::data::Id,
    peer: Peer,
    loaded: Option<Loaded>,
    resync: bool,
}

#[derive(Default)]
pub(super) struct Fleet(BTreeMap<String, Member>);

fn current(ticket: &Ticket) -> Result<()> {
    ticket
        .current()
        .then_some(())
        .ok_or_else(|| "Playback request superseded".into())
}

struct Job<'a> {
    id: &'a str,
    destination: &'a Destination,
    member: Option<Member>,
    error: Option<String>,
    rejoin: bool,
    feed: Option<Feed>,
}
impl Job<'_> {
    fn prepare(
        &mut self,
        remote: &impl Remote,
        batch: &Batch,
        cache: &Mutex<Cache>,
        ticket: &Ticket,
    ) -> Result<()> {
        if !ticket.current() {
            return Ok(());
        }
        let address = self.destination.address;
        if self.member.is_none() {
            self.member = Some(Member {
                project: batch.project.clone(),
                id: batch.prepared.id,
                peer: Peer::connect(remote, address)?,
                loaded: None,
                resync: false,
            });
            self.rejoin = true;
        }
        let member = self.member.as_mut().unwrap();
        let replace = member
            .loaded
            .as_ref()
            .is_none_or(|s| !s.program.ptr_eq(&Arc::downgrade(&batch.prepared)));
        if replace {
            let new = Loaded::compile(&batch.prepared, &self.destination.ports, cache)?;
            if !ticket.current() {
                return Ok(());
            }
            member
                .peer
                .upload(remote, member.loaded.as_ref().map(|v| &v.show), &new.show)?;
            member.loaded = Some(new);
            self.rejoin = true;
        } else if self.rejoin || matches!(batch.work, Work::Join) {
            if !ticket.current() {
                return Ok(());
            }
            member
                .peer
                .upload(remote, None, &member.loaded.as_ref().unwrap().show)?;
        }
        Ok(())
    }

    fn refresh(&mut self, remote: &impl Remote) -> Result<()> {
        let member = self.member.as_mut().unwrap();
        match member.peer.refresh(remote) {
            Ok(true) => {
                member
                    .peer
                    .upload(remote, None, &member.loaded.as_ref().unwrap().show)?;
                self.rejoin = true;
            }
            Err(error) => {
                // Loss of clock sync must not stop an already running show.
                member.resync = true;
                self.error = Some(error);
            }
            Ok(false) => {}
        }
        Ok(())
    }

    fn schedule(
        &mut self,
        remote: &impl Remote,
        ticket: &Ticket,
        anchor: Anchor,
        prefix: &impl Fn() -> Result<Vec<donder_runtime::Event>>,
        console: bool,
    ) -> Result<()> {
        if !ticket.current() {
            return Ok(());
        }
        let member = self.member.as_mut().unwrap();
        member.peer.schedule(
            remote,
            anchor,
            member.loaded.as_ref().unwrap().show.identity,
        )?;
        member.resync = false;
        if console && (self.rejoin || !self.destination.joined) {
            current(ticket)?;
            let start = anchor.at + u64::from(member.peer.uncertainty());
            self.feed = Some(Feed::open(self.destination.address, prefix()?, start)?);
        }
        Ok(())
    }
    fn fail(&mut self, remote: &impl Remote, error: String) {
        if let Some(member) = self.member.take() {
            let _ = member.peer.release(remote);
        }
        self.error = Some(error);
    }
}

fn parallel(
    jobs: &mut [Job<'_>],
    remote: &impl Remote,
    run: impl Fn(&mut Job<'_>) -> Result<()> + Sync,
) {
    std::thread::scope(|scope| {
        for job in jobs.iter_mut().filter(|j| j.error.is_none()) {
            let run = &run;
            scope.spawn(move || {
                if let Err(error) = run(job) {
                    job.fail(remote, error)
                }
            });
        }
    });
}

fn deadline(work: Work, anchor: Anchor, host: u64, slowest: u64) -> Anchor {
    let at = host + SCHEDULE_LEAD_MICROS + slowest;
    match work {
        Work::Boundary(next) if next.at >= at => next,
        _ => anchor.at(at),
    }
}

impl Fleet {
    fn release(&mut self, remote: &impl Remote, batch: Option<&Batch>) -> Result<()> {
        let stale = self.0.extract_if(.., |id, member| {
            batch.is_none_or(|b| {
                b.project != member.project
                    || b.prepared.id != member.id
                    || b.destinations
                        .get(id)
                        .is_none_or(|d| d.address != member.peer.address)
            })
        });
        std::thread::scope(|scope| {
            let handles = stale
                .map(|(id, member)| {
                    scope.spawn(move || {
                        member
                            .peer
                            .release(remote)
                            .map_err(|e| format!("{id}: {e}"))
                    })
                })
                .collect::<Vec<_>>();
            for h in handles {
                h.join().expect("controller release")?;
            }
            Ok(())
        })
    }

    pub(super) fn shutdown(&mut self) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        self.release(&Http::new()?, None)
    }

    pub(super) fn run(
        &mut self,
        batch: Option<&Batch>,
        cache: &Mutex<Cache>,
        ticket: &Ticket,
        prefix: impl Fn() -> Result<Vec<donder_runtime::Event>> + Sync,
    ) -> Result<Update> {
        current(ticket)?;
        if self.0.is_empty() && batch.is_none_or(|b| b.destinations.is_empty()) {
            return Ok(Update::default());
        }
        let remote = Http::new()?;
        let release = self.release(&remote, batch);
        let Some(batch) = batch else {
            return release.map(|_| Update::default());
        };
        let mut jobs = batch
            .destinations
            .iter()
            .filter_map(|(id, destination)| {
                let member = self.0.remove(id);
                // Released sequence controllers retry on the next transport
                // change. A console must also rejoin on a dropped input link.
                if member.is_none() && batch.epoch.is_none() && !matches!(batch.work, Work::Join) {
                    return None;
                }
                Some(Job {
                    id,
                    destination,
                    member,
                    error: None,
                    rejoin: false,
                    feed: None,
                })
            })
            .collect::<Vec<_>>();
        parallel(&mut jobs, &remote, |job| {
            job.prepare(&remote, batch, cache, ticket)
        });
        // Wait until every show is prepared. A long compile on one lane
        // can outlive the clock estimates on all of the others.
        if ticket.current()
            && jobs
                .iter()
                .any(|j| j.member.as_ref().is_some_and(|m| m.peer.due()))
        {
            parallel(&mut jobs, &remote, |job| job.refresh(&remote));
        }
        let mut update = Update::default();
        if ticket.current()
            && (!matches!(batch.work, Work::Refresh)
                || jobs.iter().any(|j| {
                    j.rejoin
                        || j.member.as_ref().is_some_and(|m| m.resync)
                        || (!j.destination.joined && batch.epoch.is_some())
                }))
        {
            let slowest = jobs
                .iter()
                .filter(|j| j.error.is_none())
                .filter_map(|j| j.member.as_ref())
                .map(|m| m.peer.lead())
                .max();
            if let Some(lead) = slowest {
                let anchor = deadline(batch.work, batch.anchor, now(), lead);
                parallel(&mut jobs, &remote, |job| {
                    job.schedule(&remote, ticket, anchor, &prefix, batch.epoch.is_some())
                });
                update.scheduled = Some(anchor);
            }
        }
        for job in jobs {
            // A later request owns the next transition. Keep the known
            // upload and session instead of blacking out on cancellation.
            if !ticket.current() {
                if let Some(member) = job.member {
                    self.0.insert(job.id.to_owned(), member);
                }
                continue;
            }
            let state = if let Some(error) = job.error {
                Connection::Failed { error }
            } else {
                Connection::Connected {
                    clock_uncertainty_micros: Some(job.member.as_ref().unwrap().peer.uncertainty()),
                }
            };
            if let Some(member) = job.member {
                self.0.insert(job.id.to_owned(), member);
            }
            if let Some(feed) = job.feed {
                update.feeds.insert(job.id.to_owned(), feed);
            }
            update.states.insert(job.id.to_owned(), state);
        }
        Ok(update)
    }
}

#[cfg(test)]
mod tests;
