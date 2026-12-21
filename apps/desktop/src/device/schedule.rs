//! A common host deadline is translated into each controller's clock only
//! when sending. Controllers hold a single pending command, so a wrap is
//! queued after the previous command has taken effect.
use crate::audio::{AudioTransport, AudioTransportState, PlaybackFrameTiming};
use donder_device_protocol::Mode;
use donder_values::Tick;
use std::{sync::OnceLock, time::Instant};

pub(super) fn now() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_micros() as u64
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Timing {
    pub mode: Mode,
    pub speed: u32,
    pub constant: bool,
    pub end: u32,
    pub wrap: Option<u32>,
    home: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Anchor {
    pub at: u64,
    pub position: u32,
    pub timing: Timing,
}

fn micros(t: f64) -> u32 {
    (t * 1e6).round() as u32
}

impl Anchor {
    pub(super) fn console(tick: Tick) -> Self {
        Self {
            at: now(),
            position: tick.0,
            timing: Timing {
                mode: Mode::Playing,
                speed: 1_000_000,
                end: u32::MAX,
                constant: false,
                wrap: None,
                home: 0,
            },
        }
    }
    pub(super) fn sequence(audio: AudioTransport) -> Self {
        let mode = match audio.state {
            AudioTransportState::Playing => Mode::Playing,
            AudioTransportState::Paused => Mode::Paused,
            _ => Mode::Stopped,
        };
        let (start, end) = audio
            .range
            .map_or((0, micros(audio.duration_seconds)), |r| {
                (micros(r.start_seconds), micros(r.end_seconds))
            });
        Self {
            at: now(),
            position: micros(audio.position_seconds),
            timing: Timing {
                mode,
                speed: audio.playback_speed.show_micros_per_second,
                constant: audio.playback_speed.frame_timing == PlaybackFrameTiming::Constant,
                end,
                wrap: (audio.looping && start < end).then_some(start),
                home: micros(audio.home_seconds),
            },
        }
    }
    pub(super) fn unchanged(self, other: Self) -> bool {
        self.timing == other.timing
            && (self.timing.mode == Mode::Playing || self.position == other.position)
    }
    pub(super) fn at(self, at: u64) -> Self {
        let mut next = Self { at, ..self };
        if self.timing.mode == Mode::Playing {
            let advance =
                u128::from(at.saturating_sub(self.at)) * u128::from(self.timing.speed) / 1_000_000;
            let position = u128::from(self.position) + advance;
            next.position = if position < u128::from(self.timing.end) {
                position as u32
            } else if let Some(wrap) = self.timing.wrap {
                wrap + ((position - u128::from(wrap)) % u128::from(self.timing.end - wrap)) as u32
            } else {
                next.timing.mode = Mode::Stopped;
                self.timing.home
            };
        }
        next
    }
    pub(super) fn boundary(self) -> Option<Self> {
        if self.timing.mode != Mode::Playing
            || self.timing.end == u32::MAX
            || self.position >= self.timing.end
        {
            return None;
        }
        let remaining = u64::from(self.timing.end - self.position);
        let at = self.at + (remaining * 1_000_000).div_ceil(u64::from(self.timing.speed));
        let mut next = self.at(at);
        if let Some(start) = self.timing.wrap {
            next.position = start;
        }
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{PlaybackRange, PlaybackSpeed};

    #[test]
    fn deadlines_use_the_shared_transport_rate_range_and_frame_timing() {
        let mut transport = AudioTransport {
            state: AudioTransportState::Playing,
            playback_speed: PlaybackSpeed {
                show_micros_per_second: 500_000,
                frame_timing: PlaybackFrameTiming::Constant,
            },
            home_seconds: 0.25,
            position_seconds: 0.95,
            range: Some(PlaybackRange {
                start_seconds: 0.25,
                end_seconds: 1.,
            }),
            ..Default::default()
        };
        let mut a = Anchor::sequence(transport.clone());
        a.at = 0;
        assert_eq!(a.at(20_000).position, 960_000);
        let stop = a.boundary().unwrap();
        assert_eq!(
            (stop.at, stop.timing.mode, stop.position),
            (100_000, Mode::Stopped, 250_000)
        );
        transport.looping = true;
        let mut looped = Anchor::sequence(transport.clone());
        looped.at = 0;
        let wrap = looped.boundary().unwrap();
        assert_eq!((wrap.at, wrap.position), (100_000, 250_000));
        assert_eq!(wrap.boundary().unwrap().at, 1_600_000);
        assert_eq!(looped.at(1_800_000).position, 350_000);
        assert!(looped.timing.constant);
        transport.state = AudioTransportState::Paused;
        let held = Anchor::sequence(transport);
        assert_eq!(held.at(held.at + 1_000_000).position, 950_000);
        assert!(held.boundary().is_none());
    }
}
