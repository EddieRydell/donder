use std::time::Instant;

use donder_editor::dto::ComputeBackend;
use donder_gpu::{GpuAdapterInfo, GpuContext, GpuPlayback, GpuPreviewTarget};
use donder_language::ConsoleEvent;
use donder_language::sample_time_from_seconds_f64;
use donder_language::time::PlaybackRate;
use donder_runtime::{LoadError, PreparedShow, ShowPlayback};

use donder_preview::PreviewColor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreviewPlaybackState {
    Unavailable,
    Playing,
    Paused,
    Stopped,
    Ended,
}

/// Audio positions advance once per output buffer and arrive after pipe delay,
/// so smaller differences within one playback run are noise, not drift.
const CLOCK_RESYNC_TOLERANCE_SECONDS: f64 = 0.025;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreviewClockUpdate {
    Absorbed,
    Reanchored,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PreviewClockSnapshot {
    pub(crate) generation: u32,
    pub(crate) state: PreviewPlaybackState,
    pub(crate) position_seconds: f64,
    pub(crate) rate: PlaybackRate,
}

#[derive(Clone, Copy, Debug)]
struct ClockAnchor {
    snapshot: PreviewClockSnapshot,
    received_at: Instant,
}

impl ClockAnchor {
    fn position_at(self, now: Instant) -> f64 {
        if self.snapshot.state == PreviewPlaybackState::Playing {
            let wall = now
                .saturating_duration_since(self.received_at)
                .as_secs_f64();
            self.snapshot.position_seconds
                + self.snapshot.rate.show_elapsed((wall * 1_000_000.0) as u32) as f64 / 1_000_000.0
        } else {
            self.snapshot.position_seconds
        }
    }
}

/// The frame last evaluated: the clock generation, the console commands applied
/// before it and the exact show tick.
type FrameKey = (u32, u64, u32);

enum PlaybackEngine {
    Cpu(Box<ShowPlayback>),
    Gpu {
        playback: Box<GpuPlayback>,
        target: GpuPreviewTarget,
    },
}

pub(crate) enum PreviewFrame<'a> {
    /// CPU-side colors (CPU backend, empty scene, or unavailable clock showing unlit bulbs).
    Cpu {
        colors: &'a [PreviewColor],
        changed: bool,
    },
    /// Zero-copy GPU-resident `Unorm8x4` colors in VRAM, with an optional
    /// compute encoder when the frame changed since the last draw.
    Gpu {
        color_slice: wgpu::BufferSlice<'a>,
        encoder: Option<wgpu::CommandEncoder>,
        changed: bool,
    },
}

pub(crate) struct PreviewPlayback {
    /// A sequence, or a console and the commands it has received.
    content: Option<PlaybackEngine>,
    compute_backend: ComputeBackend,
    gpu: Option<GpuContext>,
    colors: Vec<PreviewColor>,
    unlit: PreviewColor,
    clock: ClockAnchor,
    /// Counts the console command batches applied, so a command changes the frame
    /// without changing the time.
    commands: u64,
    last_frame: Option<FrameKey>,
}

impl PreviewPlayback {
    pub(crate) fn new(unlit: PreviewColor, compute_backend: ComputeBackend) -> Self {
        Self {
            content: None,
            compute_backend,
            gpu: None,
            colors: Vec::new(),
            unlit,
            clock: ClockAnchor {
                snapshot: PreviewClockSnapshot {
                    generation: 0,
                    state: PreviewPlaybackState::Unavailable,
                    position_seconds: 0.0,
                    rate: PlaybackRate::NORMAL,
                },
                received_at: Instant::now(),
            },
            commands: 0,
            last_frame: None,
        }
    }

    /// Share the Preview window's `wgpu::Device` and `wgpu::Queue` so GPU
    /// playback writes directly into a VRAM vertex buffer with zero CPU
    /// readback and no second GPU device.
    pub(crate) fn attach_gpu_device(
        &mut self,
        adapter_info: GpuAdapterInfo,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) {
        self.gpu = Some(GpuContext::from_device(adapter_info, device, queue));
    }

    pub(crate) fn set_compute_backend(
        &mut self,
        compute_backend: ComputeBackend,
    ) -> Result<(), PreviewPlaybackError> {
        if self.compute_backend == compute_backend {
            return Ok(());
        }
        self.compute_backend = compute_backend;
        let prepared = match self.content.take() {
            None => return Ok(()),
            Some(PlaybackEngine::Cpu(pb)) => pb.prepared().clone(),
            Some(PlaybackEngine::Gpu { playback, .. }) => playback.prepared().clone(),
        };
        self.content = Some(self.build_engine(prepared)?);
        self.last_frame = None;
        Ok(())
    }

    fn build_engine(
        &mut self,
        prepared: PreparedShow,
    ) -> Result<PlaybackEngine, PreviewPlaybackError> {
        match self.compute_backend {
            ComputeBackend::Cpu => Ok(PlaybackEngine::Cpu(Box::new(prepared.into_playback()))),
            ComputeBackend::Gpu => {
                let ctx = match &mut self.gpu {
                    Some(ctx) => ctx,
                    slot @ None => slot.insert(
                        GpuContext::new().map_err(|e| PreviewPlaybackError::Gpu(e.to_string()))?,
                    ),
                };
                let pb = GpuPlayback::from_prepared(ctx, prepared, 1)
                    .map_err(|e| PreviewPlaybackError::Gpu(e.to_string()))?;
                let target = pb.create_preview_target(ctx, 1);
                Ok(PlaybackEngine::Gpu {
                    playback: Box::new(pb),
                    target,
                })
            }
        }
    }

    pub(crate) fn set_unlit(&mut self, unlit: PreviewColor) {
        if self.unlit == unlit {
            return;
        }
        self.unlit = unlit;
        if self.content.is_none() {
            self.colors.fill(unlit);
        }
    }

    pub(crate) fn replace_content(
        &mut self,
        show: Option<&[u8]>,
        instance_count: usize,
    ) -> Result<(), PreviewPlaybackError> {
        let content = match show {
            None => None,
            Some(bytes) => {
                let prepared = PreparedShow::decode(bytes).map_err(PreviewPlaybackError::Decode)?;
                if prepared.pixel_count() != instance_count {
                    return Err(PreviewPlaybackError::PixelCount {
                        sequence: prepared.pixel_count(),
                        scene: instance_count,
                    });
                }
                Some(self.build_engine(prepared)?)
            }
        };
        self.content = content;
        self.colors.clear();
        self.colors.resize(instance_count, self.unlit);
        self.last_frame = None;
        Ok(())
    }

    /// Apply a performance's inputs, in order, to the console the Preview
    /// plays; a show that does not read their controls ignores them.
    pub(crate) fn apply_console_events(&mut self, events: &[ConsoleEvent]) {
        match self.content.as_mut() {
            Some(PlaybackEngine::Cpu(playback)) => {
                for event in events {
                    playback.apply(*event);
                }
            }
            Some(PlaybackEngine::Gpu { playback, .. }) => {
                for event in events {
                    playback.apply(*event);
                }
            }
            None => {}
        }
        self.commands = self.commands.wrapping_add(1);
    }

    pub(crate) fn set_clock(
        &mut self,
        snapshot: PreviewClockSnapshot,
        received_at: Instant,
    ) -> PreviewClockUpdate {
        let anchor = ClockAnchor {
            snapshot,
            received_at,
        };
        let current = self.clock.snapshot;
        if snapshot.state == PreviewPlaybackState::Playing
            && snapshot.state == current.state
            && snapshot.generation == current.generation
            && (anchor.position_at(received_at) - self.clock.position_at(received_at)).abs()
                <= CLOCK_RESYNC_TOLERANCE_SECONDS
        {
            return PreviewClockUpdate::Absorbed;
        }
        self.clock = anchor;
        PreviewClockUpdate::Reanchored
    }

    pub(crate) fn evaluate_frame(
        &mut self,
        now: Instant,
    ) -> Result<PreviewFrame<'_>, PreviewPlaybackError> {
        let Some(content) = self.content.as_mut() else {
            let changed = self.last_frame.take().is_some();
            return Ok(PreviewFrame::Cpu {
                colors: &self.colors,
                changed,
            });
        };
        if self.clock.snapshot.state == PreviewPlaybackState::Unavailable {
            let changed = self.last_frame.take().is_some()
                || self.colors.iter().any(|color| *color != self.unlit);
            self.colors.fill(self.unlit);
            return Ok(PreviewFrame::Cpu {
                colors: &self.colors,
                changed,
            });
        }
        let position = self.clock.position_at(now).max(0.0);
        let sample_time = sample_time_from_seconds_f64(position)
            .map_err(|_| PreviewPlaybackError::ClockPosition)?;
        let key = (
            self.clock.snapshot.generation,
            self.commands,
            sample_time.as_ticks(),
        );
        let same_frame = self.last_frame == Some(key);
        match content {
            PlaybackEngine::Cpu(playback) => {
                if !same_frame {
                    let evaluated = playback.evaluate(sample_time);
                    for (target, color) in self.colors.iter_mut().zip(evaluated.colors()) {
                        *target = PreviewColor::opaque(color.to_bytes());
                    }
                    self.last_frame = Some(key);
                }
                Ok(PreviewFrame::Cpu {
                    colors: &self.colors,
                    changed: !same_frame,
                })
            }
            PlaybackEngine::Gpu { playback, target } => {
                let encoder = if !same_frame {
                    let ctx = self.gpu.as_ref().ok_or_else(|| {
                        PreviewPlaybackError::Gpu("GPU context is not initialized".into())
                    })?;
                    let mut enc =
                        ctx.device()
                            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("Donder Preview GPU Live Encoder"),
                            });
                    playback
                        .encode_preview_batch(ctx, target, &[sample_time], &mut enc)
                        .map_err(|e| PreviewPlaybackError::Gpu(e.to_string()))?;
                    self.last_frame = Some(key);
                    Some(enc)
                } else {
                    None
                };
                Ok(PreviewFrame::Gpu {
                    color_slice: target.frame_slice(0),
                    encoder,
                    changed: !same_frame,
                })
            }
        }
    }

    /// Whether the frame changes with time, so the Preview draws every refresh.
    pub(crate) fn is_playing(&self) -> bool {
        self.content.is_some() && self.clock.snapshot.state == PreviewPlaybackState::Playing
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PreviewPlaybackError {
    Decode(LoadError),
    PixelCount { sequence: usize, scene: usize },
    ClockPosition,
    Gpu(String),
}

impl std::fmt::Display for PreviewPlaybackError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decode(error) => write!(formatter, "{error}"),
            Self::PixelCount { sequence, scene } => write!(
                formatter,
                "the sequence drives {sequence} pixels but the Preview shows {scene}"
            ),
            Self::ClockPosition => formatter.write_str("the playback position is out of range"),
            Self::Gpu(message) => write!(formatter, "GPU preview evaluation failed: {message}"),
        }
    }
}
