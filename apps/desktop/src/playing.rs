//! What plays: the open sequence on the audio transport, or a performance on
//! its session clock. Live output, the Preview and Donder controllers all
//! follow the one show that plays.

use std::time::{Duration, Instant};

use donder_editor::dto::{AudioTransportSnapshot, AudioTransportState};
use donder_gpu::{GpuContext, GpuOutputPacker, GpuPlayback};
use donder_language::sample_time_from_seconds_f64;
use donder_language::time::PlaybackRate;
use donder_language::{
    ConsoleEvent, time::SampleDuration, time::SampleTime, time::SampleTimeError,
    time::sample_time_seconds_f32,
};
use donder_model::{Controller, ControllerId, DonderProject, ShowId};
use donder_output::OutputFrame;
use donder_runtime::{PreparedShow, ShowPlayback};

use crate::audio::{AudioEngine, Timeline};

/// A compiled show targeting either the portable CPU VM or direct WGSL GPU shaders.
#[derive(Clone)]
pub(crate) enum CompiledShow {
    Cpu(PreparedShow),
    Gpu(Box<donder_compiler::PreparedGpuShow>),
}

impl CompiledShow {
    pub(crate) fn fixtures(&self) -> &[donder_runtime::Fixture] {
        match self {
            Self::Cpu(prepared) => prepared.fixtures(),
            Self::Gpu(gpu) => gpu.data.fixtures(),
        }
    }

    pub(crate) fn frame_rate(&self) -> u32 {
        match self {
            Self::Cpu(prepared) => prepared.frame_rate(),
            Self::Gpu(gpu) => gpu.data.frame_rate(),
        }
    }

    #[cfg(test)]
    pub(crate) fn frame_count(&self) -> u32 {
        match self {
            Self::Cpu(prepared) => prepared.frame_count(),
            Self::Gpu(gpu) => gpu.data.frame_count(),
        }
    }

    pub(crate) fn duration(&self) -> SampleDuration {
        match self {
            Self::Cpu(prepared) => prepared.duration(),
            Self::Gpu(gpu) => gpu.data.duration(),
        }
    }

    /// Returns the `PreparedShow` only when it carries CPU VM bytecode
    /// (required for CPU clip raster evaluation; GPU shows omit VM bytecode).
    pub(crate) fn cpu_prepared(&self) -> Option<&PreparedShow> {
        match self {
            Self::Cpu(prepared) => Some(prepared),
            Self::Gpu(_) => None,
        }
    }
}

/// A show that plays, and the clock it plays on.
#[derive(Clone)]
pub(crate) struct Playing {
    pub(crate) id: ShowId,
    pub(crate) show: CompiledShow,
    pub(crate) clock: PlayClock,
    /// A performance's inputs so far, in order; none for a sequence.
    pub(crate) events: Vec<ConsoleEvent>,
    /// The controllers of the project the show was prepared on, in the order
    /// its outputs index them.
    pub(crate) controllers: Vec<(ControllerId, Controller)>,
    /// Numbers what plays, so a follower tells one show from the next.
    pub(crate) generation: u32,
}

/// The clock a show plays on.
#[derive(Clone, Copy, Debug)]
pub(crate) enum PlayClock {
    /// The audio transport's, which the sequence editor drives.
    Audio,
    /// A performance's, from the moment it started.
    Session(SessionClock),
}

/// Wall time since a performance started, as session time. It stops at the
/// end of the session.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SessionClock {
    started: Instant,
    duration: SampleDuration,
}

impl SessionClock {
    pub(crate) fn start(duration: SampleDuration) -> Self {
        Self {
            started: Instant::now(),
            duration,
        }
    }

    pub(crate) fn now(&self) -> SampleTime {
        let elapsed = self
            .started
            .elapsed()
            .as_micros()
            .min(u128::from(self.duration.as_ticks()));
        SampleTime::from_ticks(elapsed as u32)
    }
}

impl PlayClock {
    /// Where the clock is now and how it moves, as Donder controllers take
    /// it up: the transport's timeline, or a session playing at normal speed
    /// with no window end. `None` while the transport has no audio.
    pub(crate) fn anchor(&self, audio: &mut AudioEngine) -> Option<(Timeline, PlaybackRate)> {
        match self {
            Self::Audio => Some((audio.timeline()?, audio.playback_rate())),
            Self::Session(clock) => Some((
                Timeline::Playing {
                    at: Instant::now(),
                    position: f64::from(sample_time_seconds_f32(clock.now())),
                    rate: PlaybackRate::NORMAL,
                    end: None,
                },
                PlaybackRate::NORMAL,
            )),
        }
    }
}

impl Playing {
    /// The Preview's clock: the transport's, or the session's playing from
    /// its start.
    pub(crate) fn preview_clock(
        &self,
        audio: AudioTransportSnapshot,
    ) -> crate::preview::PreviewClock {
        match self.clock {
            PlayClock::Audio => audio.into(),
            PlayClock::Session(clock) => crate::preview::PreviewClock {
                generation: self.generation,
                state: AudioTransportState::Playing,
                position_seconds: f64::from(sample_time_seconds_f32(clock.now())),
                playback_speed: PlaybackRate::NORMAL.into(),
            },
        }
    }

    pub(crate) fn frame_rate(&self) -> u32 {
        self.show.frame_rate()
    }

    #[cfg(test)]
    pub(crate) fn frame_count(&self) -> u32 {
        self.show.frame_count()
    }

    /// Each fixture's id and pixel count, in prepared order.
    pub(crate) fn fixtures(&self) -> Vec<(u32, usize)> {
        self.show
            .fixtures()
            .iter()
            .map(|fixture| (fixture.id, fixture.pixel_count as usize))
            .collect()
    }
}

struct GpuOutputEngine {
    ctx: GpuContext,
    playback: GpuPlayback,
    packer: GpuOutputPacker,
    out_buf: Vec<u8>,
}

enum OutputEngine {
    Cpu(Box<ShowPlayback>),
    Gpu(Box<GpuOutputEngine>),
}

/// A show played to controllers: its playback, the inputs applied so far and
/// the frame last rendered.
pub(crate) struct PlayingOutput {
    playing: Playing,
    engine: OutputEngine,
    /// How many of the inputs the playback applied.
    applied: usize,
    rendered: Option<RenderedFrame>,
}

/// A frame, by the clock generation, inputs applied and exact show tick it
/// renders.
struct RenderedFrame {
    key: (u32, usize, u32),
    controller_frames: Vec<OutputFrame>,
}

/// A frame to send, and when the next one is due.
pub(crate) struct OutputTick<'a> {
    pub(crate) frames: &'a [OutputFrame],
    pub(crate) interval: Duration,
    /// Whether the clock moves; a paused or stopped transport holds.
    pub(crate) moving: bool,
}

impl PlayingOutput {
    pub(crate) fn new(playing: Playing) -> Result<Self, String> {
        let engine = match &playing.show {
            CompiledShow::Cpu(prepared) => {
                OutputEngine::Cpu(Box::new(prepared.clone().into_playback()))
            }
            CompiledShow::Gpu(gpu_show) => {
                let mut ctx = GpuContext::new().map_err(|e| e.to_string())?;
                let output_bytes = gpu_show.data.output_bytes();
                let plan = gpu_show.data.gpu_native_output_plan();
                let playback =
                    GpuPlayback::new(&mut ctx, gpu_show, 1).map_err(|e| e.to_string())?;
                let packer = playback.create_output_packer(&ctx, &plan);
                OutputEngine::Gpu(Box::new(GpuOutputEngine {
                    ctx,
                    playback,
                    packer,
                    out_buf: Vec::with_capacity(output_bytes),
                }))
            }
        };
        let mut output = Self {
            engine,
            playing,
            applied: 0,
            rendered: None,
        };
        output.apply(&[]);
        Ok(output)
    }

    /// Whether the show plays on a performance's session clock, whose inputs
    /// follow it.
    pub(crate) fn is_session(&self) -> bool {
        matches!(self.playing.clock, PlayClock::Session(_))
    }

    /// A performance's new inputs, after the ones it started with.
    pub(crate) fn apply(&mut self, events: &[ConsoleEvent]) {
        self.playing.events.extend_from_slice(events);
        for event in &self.playing.events[self.applied..] {
            match &mut self.engine {
                OutputEngine::Cpu(playback) => playback.apply(*event),
                OutputEngine::Gpu(gpu) => gpu.playback.apply(*event),
            }
        }
        self.applied = self.playing.events.len();
    }

    /// The controller frames at the clock's current place: the transport's
    /// `audio`, or the session's.
    pub(crate) fn render(
        &mut self,
        audio: &AudioTransportSnapshot,
    ) -> Result<OutputTick<'_>, PlayingRenderError> {
        let frame_rate = self.playing.frame_rate();
        let (generation, time, interval, moving) = match self.playing.clock {
            PlayClock::Audio => {
                if matches!(
                    audio.state,
                    AudioTransportState::Unloaded | AudioTransportState::Error
                ) {
                    return Err(PlayingRenderError::ClockUnavailable {
                        state: audio.state.clone(),
                    });
                }
                let rate = PlaybackRate::try_from(audio.playback_speed)
                    .map_err(PlayingRenderError::InvalidPlaybackSpeed)?;
                let time = sample_time_from_seconds_f64(audio.position_seconds)
                    .map_err(PlayingRenderError::InvalidClock)?;
                let interval = Duration::from_micros(u64::from(
                    rate.wall_elapsed(rate.frame_start(1, frame_rate)),
                ));
                (
                    audio.generation,
                    time,
                    interval,
                    matches!(audio.state, AudioTransportState::Playing),
                )
            }
            PlayClock::Session(clock) => {
                let time = clock.now();
                (
                    self.playing.generation,
                    time,
                    Duration::from_secs(1) / frame_rate,
                    true,
                )
            }
        };
        let key = (generation, self.applied, time.as_ticks());
        let rendered = match self.rendered.take() {
            Some(rendered) if rendered.key == key => rendered,
            _ => {
                let frames = match &mut self.engine {
                    OutputEngine::Cpu(playback) => {
                        controller_frames(&playback.evaluate(time), &self.playing.controllers)
                    }
                    OutputEngine::Gpu(gpu) => {
                        gpu.out_buf.clear();
                        gpu.playback
                            .evaluate_batch_packed(
                                &gpu.ctx,
                                &mut gpu.packer,
                                &[time],
                                &mut gpu.out_buf,
                            )
                            .map_err(|e| PlayingRenderError::Gpu(e.to_string()))?;
                        let data = gpu.playback.data();
                        controller_frames_iter(
                            data.output_frames(&gpu.out_buf),
                            &self.playing.controllers,
                        )
                    }
                };
                RenderedFrame {
                    key,
                    controller_frames: frames,
                }
            }
        };
        Ok(OutputTick {
            frames: &self.rendered.insert(rendered).controller_frames,
            interval,
            moving,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PlayingRenderError {
    ClockUnavailable { state: AudioTransportState },
    InvalidClock(SampleTimeError),
    InvalidPlaybackSpeed(String),
    Gpu(String),
}

impl std::fmt::Display for PlayingRenderError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ClockUnavailable {
                state: AudioTransportState::Unloaded,
            } => formatter.write_str("the sequence audio is not loaded"),
            Self::ClockUnavailable { .. } => formatter.write_str("the sequence audio failed"),
            Self::InvalidClock(error) => {
                write!(formatter, "the playback position is invalid: {error}")
            }
            Self::InvalidPlaybackSpeed(message) => formatter.write_str(message),
            Self::Gpu(message) => write!(formatter, "GPU output evaluation failed: {message}"),
        }
    }
}

/// A frame's controller output: each output's controller index names a
/// controller of the project it was prepared on, in the project's order. Only
/// E1.31 and Art-Net controllers stream, each as one output of all its
/// universes; Donder controllers' outputs have no transport and are dropped
/// there.
fn controller_frames(
    frame: &donder_runtime::SequenceFrame<'_>,
    controllers: &[(ControllerId, Controller)],
) -> Vec<OutputFrame> {
    controller_frames_iter(frame.outputs(), controllers)
}

fn controller_frames_iter<'a>(
    outputs: impl ExactSizeIterator<Item = donder_runtime::OutputFrame<'a>>,
    controllers: &[(ControllerId, Controller)],
) -> Vec<OutputFrame> {
    outputs
        .map(|output| OutputFrame {
            controller: controllers[output.output.controller_index as usize].0,
            slots: output.bytes.to_vec(),
        })
        .collect()
}

/// The project's controllers, in the order prepared output indexes them.
pub(crate) fn project_controllers(project: &DonderProject) -> Vec<(ControllerId, Controller)> {
    project
        .objects::<Controller>()
        .map(|(id, controller)| (id, controller.clone()))
        .collect()
}
