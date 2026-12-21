//! Device deadlines use the monotonic clock on the network and output cores.
//! Each accepted command replaces just the next pending transition.
use crate::Rejection;
use donder_device_protocol::{
    Control, Image, Mode, SCHEDULE_LEAD_MICROS, Schedule, Transport, clock,
};

#[derive(Default)]
pub(super) struct Timeline {
    master: Option<(u32, u64)>,
    serial: Option<u32>,
    pub(super) generation: u32,
    active: Option<Schedule>,
    pending: Option<Schedule>,
}

impl Timeline {
    pub(super) fn stop(&mut self) {
        self.invalidate();
        self.pending = None;
        self.active = None;
    }
    pub(super) fn accept(
        &mut self,
        boot: u32,
        show: Option<Image>,
        request: Control,
        now: u64,
    ) -> Result<(), Rejection> {
        match request {
            Control::SyncClock(sync) => {
                if sync.boot != boot {
                    return Err(Rejection::Clock);
                }
                if self.master.map(|(m, _)| m) != Some(sync.master) {
                    self.serial = None;
                    self.pending = None;
                }
                self.master = Some((sync.master, now));
            }
            Control::Schedule(next) => {
                if Some(next.show) != show {
                    return Err(Rejection::Conflict);
                }
                let (master, refreshed) = self.master.ok_or(Rejection::Clock)?;
                if next.boot != boot
                    || master != next.master
                    || now.saturating_sub(refreshed) > clock::EXPIRY
                    || next.at.saturating_sub(now) < SCHEDULE_LEAD_MICROS
                    || self
                        .serial
                        .is_some_and(|s| (next.serial.wrapping_sub(s) as i32) <= 0)
                {
                    return Err(Rejection::Clock);
                }
                if next.position > next.end
                    || (next.mode == Mode::Playing
                        && (next.speed == 0 || next.position == next.end))
                {
                    return Err(Rejection::Range);
                }
                self.advance(now);
                self.serial = Some(next.serial);
                self.pending = Some(next);
            }
        }
        Ok(())
    }
    fn advance(&mut self, now: u64) {
        if self.pending.is_some_and(|p| now >= p.at) {
            self.active = self.pending.take();
            self.invalidate();
        }
    }
    pub(super) fn status(&mut self, show: Option<Image>, now: u64) -> Transport {
        self.advance(now);
        let Some(active) = self.active else {
            return Transport {
                show,
                mode: Mode::Stopped,
                position: 0,
            };
        };
        let mut mode = active.mode;
        let mut position = active.position;
        if mode == Mode::Playing {
            let elapsed = now
                .saturating_sub(active.at)
                .saturating_mul(u64::from(active.speed))
                / 1_000_000;
            if elapsed >= u64::from(active.end - position) {
                mode = Mode::Stopped;
                position = active.end;
                self.active = Some(Schedule {
                    mode,
                    position,
                    ..active
                });
                self.invalidate();
            } else {
                position += elapsed as u32;
            }
        }
        Transport {
            show,
            mode,
            position,
        }
    }
    pub(super) fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }
    pub(super) fn deadline(&self) -> Option<u64> {
        let pending = self.pending.map(|s| s.at);
        if let Some(s) = self.active
            && s.mode == Mode::Playing
        {
            let remaining = u64::from(s.end - s.position) * 1_000_000;
            let end = s.at.saturating_add(remaining.div_ceil(u64::from(s.speed)));
            return Some(pending.map_or(end, |t| t.min(end)));
        }
        pending
    }
    pub(super) fn cadence(&self, rate: u32, minimum: u32) -> (u64, u64) {
        let Some(s) = self.active.filter(|s| s.mode == Mode::Playing) else {
            return (1_000_000, 30);
        };
        let scale = if s.constant { 1_000_000 } else { s.speed };
        let hz = u64::from(rate) * u64::from(scale);
        if 1_000_000_000_000 / hz < u64::from(minimum) {
            (u64::from(minimum), 1)
        } else {
            (1_000_000_000_000, hz)
        }
    }
}
