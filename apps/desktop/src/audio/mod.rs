//! The host samples this one transport before driving controllers and Preview.
//! Home survives pauses. Only an explicit stop returns there and goes dark.
pub(crate) mod analysis;
mod clock;
use crate::{AppSnapshot, GuiDocumentRequest, Host, Result, state_tasks::Workflow};
use clock::{Clock, Run};
use donder_model::data::{Declaration, Id, Sequence};
use donder_project_io::{
    ProjectSession,
    assets::{Cache, Song},
};
use donder_values::Tick;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{path::PathBuf, sync::Arc};
use tauri::State;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PlaybackFrameTiming {
    Scaled,
    Constant,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlaybackSpeed {
    pub show_micros_per_second: u32,
    pub frame_timing: PlaybackFrameTiming,
}
impl Default for PlaybackSpeed {
    fn default() -> Self {
        Self {
            show_micros_per_second: 1_000_000,
            frame_timing: PlaybackFrameTiming::Scaled,
        }
    }
}
impl PlaybackSpeed {
    fn ratio(self) -> f64 {
        f64::from(self.show_micros_per_second) / 1e6
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlaybackRange {
    pub start_seconds: f64,
    pub end_seconds: f64,
}

impl PlaybackRange {
    /// Both the audio callback and interprocess anchors can cross the range
    /// boundary between host ticks. Preserve fractional overshoot on loops.
    pub(crate) fn bound(self, at: f64, looping: bool) -> f64 {
        if at < self.end_seconds {
            at
        } else if looping {
            self.start_seconds
                + (at - self.start_seconds).rem_euclid(self.end_seconds - self.start_seconds)
        } else {
            self.end_seconds
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AudioTransportState {
    #[default]
    Unloaded,
    Stopped,
    Paused,
    Playing,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AudioTransport {
    pub state: AudioTransportState,
    pub duration_seconds: f64,
    pub home_seconds: f64,
    pub position_seconds: f64,
    pub range: Option<PlaybackRange>,
    pub playback_speed: PlaybackSpeed,
    pub looping: bool,
    pub last_error: Option<String>,
}

#[derive(Default)]
pub(crate) struct Transport {
    view: AudioTransport,
    frame_rate: f64,
    song: Option<Arc<Song>>,
    clock: Option<Clock>,
    manager: Option<kira::AudioManager<kira::DefaultBackend>>,
}

impl Transport {
    pub(crate) fn snapshot(&self) -> AudioTransport {
        self.view.clone()
    }
    pub(crate) fn position(&self) -> Tick {
        Tick((self.view.position_seconds * 1e6).round() as u32)
    }
    pub(crate) fn fps(&self) -> f64 {
        let speed = self.view.playback_speed;
        self.frame_rate
            * match speed.frame_timing {
                PlaybackFrameTiming::Scaled => speed.ratio(),
                PlaybackFrameTiming::Constant => 1.,
            }
    }
    pub(crate) fn rate(&self) -> f64 {
        if self.clock.is_some() {
            self.view.playback_speed.ratio()
        } else {
            0.
        }
    }
    fn range(&self) -> PlaybackRange {
        self.view.range.unwrap_or(PlaybackRange {
            start_seconds: 0.,
            end_seconds: self.view.duration_seconds,
        })
    }
    pub(crate) fn playing_range(&self) -> Option<(PlaybackRange, bool)> {
        self.clock
            .as_ref()
            .map(|_| (self.range(), self.view.looping))
    }
    pub(crate) fn unload(&mut self) {
        self.clock = None;
        self.song = None;
        self.frame_rate = 0.;
        self.view = AudioTransport {
            playback_speed: self.view.playback_speed,
            looping: self.view.looping,
            ..Default::default()
        };
    }
    pub(crate) fn tick(&mut self) -> Option<Tick> {
        if let Some(clock) = &self.clock {
            self.view.position_seconds = clock.position();
            if self.view.position_seconds >= self.range().end_seconds {
                self.stop();
            }
        }
        matches!(
            self.view.state,
            AudioTransportState::Playing | AudioTransportState::Paused
        )
        .then(|| self.position())
    }
    pub(crate) fn stop(&mut self) {
        self.clock = None;
        if self.view.state != AudioTransportState::Unloaded {
            self.view.state = AudioTransportState::Stopped;
            self.view.position_seconds = self.view.home_seconds;
        }
    }
    fn play(&mut self) -> Result<()> {
        if self.view.duration_seconds <= 0. {
            return Err("Open a sequence to play.".into());
        }
        let PlaybackRange {
            start_seconds: start,
            end_seconds: end,
        } = self.range();
        if !(start..end).contains(&self.view.position_seconds) {
            self.view.position_seconds = start;
        }
        let run = Run {
            start,
            end,
            origin: self.view.position_seconds,
            rate: self.view.playback_speed.ratio(),
            looping: self.view.looping,
        };
        self.clock = None;
        match Clock::play(&mut self.manager, self.song.as_ref(), run) {
            Ok(clock) => {
                self.clock = Some(clock);
                self.view.state = AudioTransportState::Playing;
                Ok(())
            }
            Err(e) => {
                self.view.state = AudioTransportState::Error;
                self.view.last_error = Some(e.clone());
                Err(e)
            }
        }
    }
    fn pause(&mut self) {
        if let Some(clock) = self.clock.take() {
            self.view.position_seconds = clock.position();
            self.view.state = AudioTransportState::Paused;
        }
    }
    fn seek(&mut self, seconds: f64) -> Result<()> {
        if !seconds.is_finite() || self.view.duration_seconds <= 0. {
            return Err("Invalid seek".into());
        }
        self.clock = None;
        self.view.position_seconds = seconds.clamp(0., self.view.duration_seconds);
        self.view.home_seconds = self.view.position_seconds;
        self.view.state = AudioTransportState::Paused;
        Ok(())
    }
    fn set_range(&mut self, range: Option<PlaybackRange>) -> Result<()> {
        let resume = self.clock.is_some();
        if let Some(r) = range {
            if !(0. <= r.start_seconds
                && r.start_seconds < r.end_seconds
                && r.end_seconds <= self.view.duration_seconds)
            {
                return Err("Invalid playback range".into());
            }
            self.seek(r.start_seconds)?;
        } else {
            self.pause();
        }
        self.view.range = range;
        if resume {
            self.play()?
        }
        Ok(())
    }
}

pub(crate) fn sequence(session: &ProjectSession, id: Id) -> Result<&Sequence> {
    let Declaration::Sequence(seq) = session.project.get(id).map_err(|e| e.message)? else {
        return Err("Expected sequence".into());
    };
    Ok(seq)
}
pub(crate) fn song_path(session: &ProjectSession, seq: &Sequence) -> Result<Option<PathBuf>> {
    let Some(audio) = &seq.audio else {
        return Ok(None);
    };
    let path = session.path().join(&audio.0);
    match fs_err::canonicalize(&path) {
        Ok(path) if path.starts_with(session.path()) => Ok(Some(path)),
        Ok(_) => Err("Audio file outside project".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn capture(host: &Host, request: &GuiDocumentRequest) -> Result<(Arc<ProjectSession>, Id)> {
    let state = host.lock()?;
    let (workspace, id) = state.document(request)?;
    Ok((workspace.snapshot(), id))
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn load_sequence_audio(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
) -> Result<AppSnapshot> {
    let (session, id) = capture(&host, &request)?;
    let loading = host.assets.clone();
    // Only one recording can drive the current sequence. Beat detection
    // and curve queries are independent requests and must finish in full.
    let jobs = host.jobs.clone();
    let (ticket, duration, rate, song, warning) = tauri::async_runtime::spawn_blocking(move || {
        jobs.request(Workflow::Analysis, move |ticket| {
            let seq = sequence(&session, id)?;
            let path = song_path(&session, seq)?;
            let warning = seq
                .audio
                .as_ref()
                .filter(|_| path.is_none())
                .map(|a| format!("Missing recording {}", a.0));
            let song = path
                .map(|p| {
                    let mut cache = loading.lock().map_err(|e| e.to_string())?;
                    if !ticket.current() {
                        return Err("Recording changed".into());
                    }
                    cache.song(&p).map_err(|e| e.to_string())
                })
                .transpose();
            Ok((
                ticket,
                seq.duration.0 as f64 / 1e9,
                seq.frame_rate as f64,
                song,
                warning,
            ))
        })
    })
    .await
    .map_err(|e| e.to_string())??;
    host.edit(move |s| {
        // A tab switch need not change the project revision. Return the
        // current snapshot if this decode has become obsolete.
        if !ticket.current()
            || s.project.workspace.as_ref().is_none_or(|workspace| {
                workspace.revision() != request.project_revision
                    || workspace.focus().object != Some(id)
            })
        {
            return Ok(());
        }
        s.audio.unload();
        s.audio.frame_rate = rate;
        s.audio.view.duration_seconds = duration;
        match song {
            Ok(song) => {
                s.audio.song = song;
                s.audio.view.state = AudioTransportState::Stopped;
                s.audio.view.last_error = warning;
            }
            Err(error) => {
                s.audio.view.state = AudioTransportState::Error;
                s.audio.view.last_error = Some(error);
            }
        }
        Ok(())
    })
}

#[tauri::command]
#[specta::specta]
pub(crate) fn unload_audio(host: State<'_, Host>) -> Result<AppSnapshot> {
    host.edit(|s| {
        host.jobs.cancel(Workflow::Analysis);
        s.audio.unload();
        Ok(())
    })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn audio_play(host: State<'_, Host>) -> Result<AppSnapshot> {
    host.edit(|s| {
        if s.output.performing().is_some() {
            s.output.stop();
        }
        s.audio.play()
    })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn audio_pause(host: State<'_, Host>) -> Result<AppSnapshot> {
    host.edit(|s| {
        s.audio.pause();
        Ok(())
    })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn audio_stop(host: State<'_, Host>) -> Result<AppSnapshot> {
    host.edit(|s| {
        s.audio.stop();
        Ok(())
    })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn audio_rewind_to_zero(host: State<'_, Host>) -> Result<AppSnapshot> {
    host.edit(|s| {
        s.audio.view.range = None;
        s.audio.seek(0.)
    })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn audio_seek(host: State<'_, Host>, position_seconds: f64) -> Result<AppSnapshot> {
    host.edit(|s| s.audio.seek(position_seconds))
}
#[tauri::command]
#[specta::specta]
pub(crate) fn audio_set_range(
    host: State<'_, Host>,
    range: Option<PlaybackRange>,
) -> Result<AppSnapshot> {
    host.edit(|s| s.audio.set_range(range))
}
#[tauri::command]
#[specta::specta]
pub(crate) fn audio_set_looping(host: State<'_, Host>, looping: bool) -> Result<AppSnapshot> {
    host.edit(|s| {
        let resume = s.audio.clock.is_some();
        s.audio.pause();
        s.audio.view.looping = looping;
        if resume {
            s.audio.play()?
        }
        Ok(())
    })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn audio_set_playback_speed(
    host: State<'_, Host>,
    speed: PlaybackSpeed,
) -> Result<AppSnapshot> {
    host.edit(|s| {
        if speed.show_micros_per_second == 0 {
            return Err("Speed must be positive".into());
        }
        let resume = s.audio.clock.is_some();
        s.audio.pause();
        s.audio.view.playback_speed = speed;
        if resume {
            s.audio.play()?
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests;
