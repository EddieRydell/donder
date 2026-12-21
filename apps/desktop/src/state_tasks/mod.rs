//! One independently coalesced lane per kind of background work. File
//! writes finish in order, expensive preparation can run alongside them.
//! Ordered authoring edits and playback events never enter this scheduler.
use crate::Result;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Workflow {
    Save,
    Render,
    Analysis,
    Assets,
    Documents,
    OutputTest,
    Devices,
    Preferences,
}

#[derive(Clone)]
pub(crate) struct Ticket(Arc<AtomicBool>);
impl Ticket {
    pub(crate) fn current(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    fn cancel(&self) {
        self.0.store(false, Ordering::Release)
    }
}

type Task = Box<dyn FnOnce(Ticket) + Send>;
struct Lane {
    ticket: Ticket,
    pending: Option<(Instant, Task)>,
}
#[derive(Default)]
struct Shared {
    pending: Mutex<BTreeMap<Workflow, Lane>>,
    wake: Condvar,
}
#[derive(Clone, Default)]
pub(crate) struct Scheduler(Arc<Shared>);

impl Scheduler {
    pub(crate) fn submit(
        &self,
        kind: Workflow,
        run: impl FnOnce(Ticket) + Send + 'static,
    ) -> Result<()> {
        self.submit_after(kind, Duration::ZERO, run)
    }

    pub(crate) fn submit_after(
        &self,
        kind: Workflow,
        delay: Duration,
        run: impl FnOnce(Ticket) + Send + 'static,
    ) -> Result<()> {
        let mut lanes = self.0.pending.lock().expect("background task lock");
        let task = Lane {
            ticket: Ticket(Arc::new(AtomicBool::new(true))),
            pending: Some((Instant::now() + delay, Box::new(run))),
        };
        if let Some(previous) = lanes.insert(kind, task) {
            previous.ticket.cancel();
            self.0.wake.notify_all();
            return Ok(());
        }
        let queue = self.0.clone();
        if let Err(e) = std::thread::Builder::new()
            .name(format!("Donder {kind:?}"))
            .spawn(move || queue.worker(kind))
        {
            lanes.remove(&kind);
            return Err(e.to_string());
        }
        Ok(())
    }

    pub(crate) fn cancel(&self, kind: Workflow) {
        if let Some(lane) = self
            .0
            .pending
            .lock()
            .expect("background task lock")
            .get_mut(&kind)
        {
            lane.ticket.cancel();
            lane.pending = None;
            self.0.wake.notify_all();
        }
    }

    /// Use from a blocking command worker. Superseding a pending request
    /// drops its reply handle, waking the original requester immediately.
    pub(crate) fn request<T: Send + 'static>(
        &self,
        kind: Workflow,
        run: impl FnOnce(Ticket) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.submit(kind, move |ticket| {
            let _ = tx.send(run(ticket));
        })?;
        rx.recv()
            .map_err(|_| format!("{kind:?} request was superseded"))?
    }
}
impl Shared {
    fn worker(&self, kind: Workflow) {
        let mut lanes = self.pending.lock().expect("background task lock");
        loop {
            let lane = lanes.get_mut(&kind).expect("active task");
            let Some((deadline, _)) = &lane.pending else {
                lanes.remove(&kind);
                return;
            };
            let wait = deadline.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                (lanes, _) = self
                    .wake
                    .wait_timeout(lanes, wait)
                    .expect("background task lock");
                continue;
            }
            let (_, job) = lane.pending.take().expect("pending task");
            let token = lane.ticket.clone();
            drop(lanes);
            job(token);
            lanes = self.pending.lock().expect("background task lock");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_latest_runs_after_active_job_and_other_workflows_can_progress() {
        let jobs = Scheduler::default();
        let (entered, started) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let end = tx.clone();
        jobs.submit(Workflow::Save, move |t| {
            entered.send(()).unwrap();
            paused.recv().unwrap();
            end.send(t.current()).unwrap();
        })
        .unwrap();
        started.recv().unwrap();
        jobs.submit(Workflow::Save, |_| panic!("obsolete")).unwrap();
        jobs.submit(Workflow::Save, move |t| tx.send(t.current()).unwrap())
            .unwrap();
        assert_eq!(jobs.request(Workflow::Render, |_| Ok(7)).unwrap(), 7);
        resume.send(()).unwrap();
        assert!(!rx.recv().unwrap());
        assert!(rx.recv().unwrap());
        for kind in [
            Workflow::Analysis,
            Workflow::Preferences,
            Workflow::Assets,
            Workflow::Documents,
            Workflow::OutputTest,
            Workflow::Devices,
        ] {
            let (send, receive) = mpsc::channel();
            jobs.submit_after(kind, Duration::from_secs(60), move |_| {
                send.send(()).unwrap()
            })
            .unwrap();
            jobs.cancel(kind);
            assert!(receive.recv().is_err());
        }
    }
}
