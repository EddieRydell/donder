//! Consume one shared decoded recording. The sound callback owns time while
//! playing, including any authored silence after the end of the recording.
use crate::Result;
use donder_project_io::assets::Song;
use kira::{
    AudioManager, DefaultBackend, Frame,
    info::Info,
    sound::{Sound, SoundData},
};
use std::{
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

#[derive(Clone, Copy)]
pub(super) struct Run {
    pub start: f64,
    pub end: f64,
    pub looping: bool,
    pub origin: f64,
    pub rate: f64,
}
impl Run {
    fn at(self, elapsed: f64) -> f64 {
        super::PlaybackRange {
            start_seconds: self.start,
            end_seconds: self.end,
        }
        .bound(self.origin + elapsed * self.rate, self.looping)
    }
}

pub(super) enum Clock {
    Silent(Instant, Run),
    Audio(Arc<Cursor>),
}
impl Clock {
    pub(super) fn play(
        manager: &mut Option<AudioManager<DefaultBackend>>,
        song: Option<&Arc<Song>>,
        run: Run,
    ) -> Result<Self> {
        let Some(song) = song else {
            return Ok(Self::Silent(Instant::now(), run));
        };
        if manager.is_none() {
            *manager = Some(
                AudioManager::<DefaultBackend>::new(Default::default())
                    .map_err(|e| e.to_string())?,
            );
        }
        let cursor = Arc::new(Cursor {
            position: AtomicU64::new(run.origin.to_bits()),
            done: AtomicBool::new(false),
        });
        manager
            .as_mut()
            .unwrap()
            .play(Recording {
                song: song.clone(),
                run,
                elapsed: 0.,
                cursor: cursor.clone(),
            })
            .map_err(|e| e.to_string())?;
        Ok(Self::Audio(cursor))
    }
    pub(super) fn position(&self) -> f64 {
        match self {
            Self::Silent(start, run) => run.at(start.elapsed().as_secs_f64()),
            Self::Audio(cursor) => f64::from_bits(cursor.position.load(Ordering::Acquire)),
        }
    }
}
impl Drop for Clock {
    fn drop(&mut self) {
        if let Self::Audio(cursor) = self {
            cursor.done.store(true, Ordering::Release)
        }
    }
}
pub(super) struct Cursor {
    position: AtomicU64,
    done: AtomicBool,
}

struct Recording {
    song: Arc<Song>,
    run: Run,
    cursor: Arc<Cursor>,
    elapsed: f64,
}
impl SoundData for Recording {
    type Error = Infallible;
    type Handle = ();
    fn into_sound(self) -> std::result::Result<(Box<dyn Sound>, ()), Infallible> {
        Ok((Box::new(self), ()))
    }
}

impl Sound for Recording {
    fn process(&mut self, out: &mut [Frame], dt: f64, _: &Info) {
        let samples = self.song.samples();
        let rate = f64::from(self.song.sample_rate());
        let frame = |i| {
            samples
                .get(i)
                .copied()
                .map(Frame::from_mono)
                .unwrap_or(Frame::ZERO)
        };
        let mut position = self.run.at(self.elapsed);
        for sample in out {
            if self.finished() || position >= self.run.end {
                *sample = Frame::ZERO;
                continue;
            }
            let x = position * rate;
            let i = x as usize;
            *sample = kira::interpolate_frame(
                frame(i.wrapping_sub(1)),
                frame(i),
                frame(i + 1),
                frame(i + 2),
                x.fract() as f32,
            );
            self.elapsed += dt;
            position = self.run.at(self.elapsed);
        }
        self.cursor
            .position
            .store(position.to_bits(), Ordering::Release);
        if position >= self.run.end {
            self.cursor.done.store(true, Ordering::Release);
        }
    }
    fn finished(&self) -> bool {
        self.cursor.done.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kira_output_drives_position_at_the_selected_rate_and_ends_in_silence() {
        // Four mono samples, known exactly at integral source positions.
        let mut wav = b"RIFF".to_vec();
        wav.extend(44_u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(8000_u32.to_le_bytes());
        wav.extend(16000_u32.to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(8_u32.to_le_bytes());
        for sample in [16384_i16, 0, -16384, 0] {
            wav.extend(sample.to_le_bytes());
        }
        let song = Arc::new(Song::decode(wav.into()).unwrap());
        let cursor = Arc::new(Cursor {
            position: AtomicU64::new(0),
            done: AtomicBool::new(false),
        });
        let run = Run {
            start: 0.,
            end: 6. / 8000.,
            origin: 0.,
            rate: 2.,
            looping: false,
        };
        let mut sound = Recording {
            song,
            cursor: cursor.clone(),
            elapsed: 0.,
            run,
        };
        let clock = Clock::Audio(cursor);
        let info = kira::info::MockInfoBuilder::new().build();
        let mut frames = [Frame::ZERO; 2];
        sound.process(&mut frames, 1. / 8000., &info);
        assert_eq!(frames, [Frame::from_mono(0.5), Frame::from_mono(-0.5)]);
        assert_eq!(clock.position(), 4. / 8000.);
        assert!(!sound.finished());
        sound.process(&mut frames, 1. / 8000., &info);
        assert_eq!(frames, [Frame::ZERO; 2]);
        assert!(sound.finished());
        assert_eq!(clock.position(), run.end);
    }
    #[test]
    fn timed_range_preserves_overshoot_across_wraps_and_stops_at_end() {
        let mut run = Run {
            start: 1.,
            end: 2.,
            origin: 1.25,
            rate: 2.,
            looping: true,
        };
        assert_eq!(run.at(0.375), 1.);
        assert_eq!(run.at(2.5), 1.25);
        run.looping = false;
        assert_eq!(run.at(0.5), 2.);
    }
}
