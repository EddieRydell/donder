//! Sequence video export: the Preview, rendered offscreen frame by frame from
//! prepared playback, encoded as H.264 with the sequence's song as AAC, in an
//! MP4 that phones and players open directly.

use std::io::{Seek, SeekFrom, Write};
use std::num::NonZeroU32;

use camino::Utf8Path;
use donder_editor::dto::{ComputeBackend, ExportProgress, PreviewAppearance, PreviewExport};
use donder_language::time::SampleTime;
use donder_language::values::Color;
use donder_model::SequenceId;
use donder_project_io::ProjectSession;
use fdk_aac::enc::{AudioObjectType, BitRate, ChannelMode, Encoder, EncoderParams, Transport};
use image::ImageEncoder;
use openh264::OpenH264API;
use openh264::encoder::{
    EncoderConfig, FrameRate, FrameType, IntraFramePeriod, MatrixCoefficients, QpRange,
    RateControlMode, VuiConfig,
};
use openh264::formats::{RgbaSliceU8, YUVBuffer};
use shiguredo_mp4::TrackKind;
use shiguredo_mp4::bitstream::aac::{
    Mp4aSampleEntryConfig, build_mp4a_box, parse_audio_specific_config,
};
use shiguredo_mp4::bitstream::h264::{
    H264NalUnitType, H264SampleEntryConfig, LengthSize, build_avc1_box_from_annexb,
    parse_annexb_nal_units,
};
use shiguredo_mp4::boxes::SampleEntry;
use shiguredo_mp4::descriptors::EsDescriptor;
use shiguredo_mp4::mux::{
    Mp4FileMuxer, Mp4FileMuxerOptions, Sample, estimate_maximum_moov_box_size,
};

use super::geometry::PreviewGeometry;
use super::renderer::PreviewFrameRenderer;
use super::scene::{
    PreviewColor, PreviewInstance, PreviewScene, PreviewSize, PreviewStyle, PreviewView,
};

/// Exported videos are 1080p, the size phones and sharing sites expect.
const VIDEO_SIZE: PreviewSize = PreviewSize {
    width: 1920,
    height: 1080,
};
const MAX_FRAMES_PER_SECOND: u32 = 120;
/// H.264 quantizer: low enough that small bright bulbs stay crisp on black.
const VIDEO_QP: u8 = 20;
const KEYFRAME_SECONDS: u32 = 2;
const MICROS_PER_SECOND: u64 = 1_000_000;
const AAC_BITS_PER_SECOND: u32 = 192_000;
/// Samples per channel in one AAC-LC frame.
const AAC_FRAME: usize = 1024;
/// Room for one encoded frame; AAC frames are far smaller.
const AAC_OUTPUT_BYTES: usize = 8192;
const STEREO: usize = 2;
/// Sample fields that `MuxedFile::append` fills in when it writes the data.
const UNPLACED_SAMPLE: Sample = Sample {
    track_kind: TrackKind::Video,
    sample_entry: None,
    keyframe: false,
    timescale: NonZeroU32::MIN,
    duration: 0,
    composition_time_offset: None,
    data_offset: 0,
    data_size: 0,
};

/// Frames evaluated per GPU submission during MP4 video export.
const GPU_EXPORT_BATCH_FRAMES: u32 = 64;

/// Keep the offscreen GPU device and clip programs warm between edits.
/// Every export still gets a fresh playback clock and the latest layout.
#[derive(Default)]
pub struct PreviewExporter {
    renderer: Option<PreviewFrameRenderer>,
    compiler: donder_compiler::Compiler,
    gpu: Option<donder_gpu::GpuContext>,
    revision: u64,
}

impl PreviewExporter {
    /// Render a PNG or H.264/AAC MP4. Both use the Preview clock, including
    /// between authored frame boundaries. Only the container starts at zero.
    #[allow(clippy::too_many_arguments)]
    pub fn export(
        &mut self,
        session: &ProjectSession,
        sequence: SequenceId,
        (appearance, view): (PreviewAppearance, PreviewView),
        export: PreviewExport,
        compute: ComputeBackend,
        output: &mut (impl Write + Seek),
        mut progress: impl FnMut(ExportProgress),
    ) -> Result<(), String> {
        progress(ExportProgress::Preparing);
        let project = session.project();
        let style = PreviewStyle::from_appearance(appearance)?;
        let show = project
            .get::<donder_model::Sequence>(sequence)
            .ok_or("Missing sequence.")?;
        for asset in project.sequence_derivations(show) {
            match project.derived(&asset) {
                None => return Err("Sequence assets are still loading.".into()),
                Some(donder_model::Derived::Failed(message)) => return Err(message.to_string()),
                Some(_) => {}
            }
        }
        let selected = project
            .show(
                donder_model::ShowId::Sequence(sequence),
                donder_model::Retain::All,
            )
            .map_err(|e| e.to_string())?;
        let batch_cap = match export {
            PreviewExport::Frame { .. } => 1,
            PreviewExport::Video { .. } => GPU_EXPORT_BATCH_FRAMES,
        };
        let mut compiled_gpu = None;
        let mut cpu_playback = None;
        let duration = match compute {
            ComputeBackend::Cpu => {
                let prepared = self
                    .compiler
                    .compile(selected.program())
                    .map_err(|e| e.to_string())?;
                let d = u64::from(prepared.duration().as_ticks());
                cpu_playback = Some(prepared.into_playback());
                d
            }
            ComputeBackend::Gpu => {
                let gpu_show = self
                    .compiler
                    .compile_gpu(selected.program())
                    .map_err(|e| e.to_string())?;
                let d = u64::from(gpu_show.data.duration().as_ticks());
                compiled_gpu = Some(gpu_show);
                d
            }
        };
        let tick = |time| {
            donder_language::sample_time_from_seconds_f64(time)
                .map(|time| u64::from(time.as_ticks()))
                .map_err(|_| "Invalid preview time.")
        };
        let (start, end, frames_per_second) = match export {
            PreviewExport::Frame { at_seconds } => (tick(at_seconds)?, duration, None),
            PreviewExport::Video {
                frames_per_second,
                range,
            } => {
                let (start, end) = match range {
                    Some(range) => (tick(range.start_seconds)?, tick(range.end_seconds)?),
                    None => (0, duration),
                };
                (start, end, Some(frames_per_second))
            }
        };
        if start >= end || end > duration {
            return Err(format!(
                "Choose a frame or increasing range within the {:.6} s sequence.",
                duration as f64 / MICROS_PER_SECOND as f64
            ));
        }
        let geometry = PreviewGeometry::from_project(project);
        self.revision = self.revision.wrapping_add(1);
        let scene = PreviewScene::new(
            self.revision,
            geometry
                .instances
                .into_iter()
                .map(|position_radius| PreviewInstance { position_radius })
                .collect(),
        );
        let renderer = match &mut self.renderer {
            Some(renderer) => renderer,
            slot @ None => slot
                .insert(PreviewFrameRenderer::new(VIDEO_SIZE).map_err(|error| error.to_string())?),
        };
        let mut gpu_direct = if let Some(gpu_show) = compiled_gpu {
            let ctx = match &mut self.gpu {
                Some(ctx) => ctx,
                slot @ None => {
                    let raw = renderer.adapter_info();
                    let adapter_info = donder_gpu::GpuAdapterInfo {
                        name: raw.name.clone(),
                        backend: format!("{:?}", raw.backend),
                        device_type: format!("{:?}", raw.device_type),
                    };
                    slot.insert(donder_gpu::GpuContext::from_device(
                        adapter_info,
                        renderer.device().clone(),
                        renderer.queue().clone(),
                    ))
                }
            };
            let pb = donder_gpu::GpuPlayback::new(ctx, &gpu_show, batch_cap)
                .map_err(|e| e.to_string())?;
            if pb.plan_pixels() as usize != scene.instances.len() {
                return Err(format!(
                    "Preview show has {} pixels but scene has {} instances.",
                    pb.plan_pixels(),
                    scene.instances.len()
                ));
            }
            let target = pb.create_preview_target(ctx, batch_cap);
            Some((pb, target))
        } else {
            None
        };
        let gpu_ctx = self.gpu.as_ref();
        let mut colors = if cpu_playback.is_some() {
            vec![style.unlit_color(); scene.instances.len()]
        } else {
            Vec::new()
        };
        let (width, height) = (VIDEO_SIZE.width as usize, VIDEO_SIZE.height as usize);
        let mut rgba = vec![0u8; width * height * 4];
        let mut draw_colors =
            |renderer: &mut PreviewFrameRenderer, frame_colors: &[Color], pixels: &mut [u8]| {
                for (target, color) in colors.iter_mut().zip(frame_colors) {
                    *target = PreviewColor::opaque(color.to_bytes());
                }
                renderer
                    .render(&scene, &colors, style, view, pixels)
                    .map_err(|error| error.to_string())
            };
        let Some(frames_per_second) = frames_per_second else {
            let at = SampleTime::from_ticks(start as u32);
            match (&mut cpu_playback, &mut gpu_direct, gpu_ctx) {
                (Some(pb), _, _) => draw_colors(renderer, pb.evaluate(at).colors(), &mut rgba)?,
                (_, Some((pb, target)), Some(ctx)) => {
                    let mut encoder =
                        ctx.device()
                            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                label: Some("Donder Preview GPU Frame Encoder"),
                            });
                    pb.encode_preview_batch(ctx, target, &[at], &mut encoder)
                        .map_err(|e| e.to_string())?;
                    renderer
                        .render_with_color_slice(
                            &scene,
                            target.frame_slice(0),
                            style,
                            view,
                            Some(encoder),
                            &mut rgba,
                        )
                        .map_err(|error| error.to_string())?;
                }
                _ => return Err("Preview evaluator was not initialized.".into()),
            }
            progress(ExportProgress::Saving);
            return image::codecs::png::PngEncoder::new(output)
                .write_image(
                    &rgba,
                    VIDEO_SIZE.width,
                    VIDEO_SIZE.height,
                    image::ExtendedColorType::Rgba8,
                )
                .map_err(|error| error.to_string());
        };
        let fps = NonZeroU32::new(frames_per_second)
            .filter(|fps| fps.get() <= MAX_FRAMES_PER_SECOND)
            .ok_or_else(|| {
                format!("Video frame rate must be between 1 and {MAX_FRAMES_PER_SECOND}.")
            })?
            .get();
        let duration_micros = end - start;
        let video_timescale =
            NonZeroU32::new(MICROS_PER_SECOND as u32).ok_or("Invalid video timescale.")?;
        let offset = |index| u64::from(index) * MICROS_PER_SECOND / u64::from(fps);
        // Enough video frames to cover the whole sequence.
        let Ok(total) =
            u32::try_from((duration_micros * u64::from(fps)).div_ceil(MICROS_PER_SECOND))
        else {
            unreachable!("a sequence's microseconds fit 32 bits, so its frames at 120 fps do")
        };
        let song = session
            .audio_asset(&show.audio)
            .and_then(|asset| asset.available_path())
            .map(|path| {
                progress(ExportProgress::PreparingAudio);
                encode_song(path, start, end)
            })
            .transpose()?;

        let audio_frames = song.as_ref().map_or(0, |song| song.frames.len());
        let mut muxer = Mp4FileMuxer::with_options(Mp4FileMuxerOptions {
            // Room for the index at the front, so players can start before the file loads.
            reserved_moov_box_size: estimate_maximum_moov_box_size(&[total as usize, audio_frames]),
            ..Mp4FileMuxerOptions::default()
        })
        .map_err(mux_error)?;
        let mut file = MuxedFile::new(output, muxer.initial_boxes_bytes())?;
        // Fixed quality, no rate control: every frame of the show is kept.
        let config = EncoderConfig::new()
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .rate_control_mode(RateControlMode::Off)
            .qp(QpRange::new(VIDEO_QP, VIDEO_QP))
            .intra_frame_period(IntraFramePeriod::from_num_frames(fps * KEYFRAME_SECONDS))
            .skip_frames(false)
            // `read_rgba8` converts with the limited-range BT.601 matrix; HD players
            // assume BT.709 unless the stream says otherwise.
            .vui(VuiConfig::bt709().matrix_coefficients(MatrixCoefficients::Smpte170M));
        let mut encoder =
            openh264::encoder::Encoder::with_api_config(OpenH264API::from_source(), config)
                .map_err(|error| format!("Could not start the video encoder: {error}"))?;
        let mut yuv = YUVBuffer::new(width, height);
        let mut audio_entry = song.as_ref().map(|song| song.entry.clone());
        let mut next_audio = 0usize;
        let mut gpu_batch_start = 0u32;
        let mut gpu_batch_len = 0u32;
        let mut gpu_batch_times: Vec<SampleTime> =
            Vec::with_capacity(GPU_EXPORT_BATCH_FRAMES as usize);
        for index in 0..total {
            if index % fps == 0 {
                progress(ExportProgress::Rendering {
                    completed: index,
                    total,
                });
            }
            let tick_at = (start + offset(index)) as u32;
            match (&mut cpu_playback, &mut gpu_direct, gpu_ctx) {
                (Some(pb), _, _) => {
                    draw_colors(
                        renderer,
                        pb.evaluate(SampleTime::from_ticks(tick_at)).colors(),
                        &mut rgba,
                    )?;
                }
                (_, Some((pb, target)), Some(ctx)) => {
                    let batch_encoder = if index >= gpu_batch_start + gpu_batch_len
                        || gpu_batch_len == 0
                    {
                        let count = GPU_EXPORT_BATCH_FRAMES.min(total - index);
                        gpu_batch_times.clear();
                        for i in 0..count {
                            gpu_batch_times
                                .push(SampleTime::from_ticks((start + offset(index + i)) as u32));
                        }
                        let mut enc =
                            ctx.device()
                                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                                    label: Some("Donder Preview GPU Batch Encoder"),
                                });
                        pb.encode_preview_batch(ctx, target, &gpu_batch_times, &mut enc)
                            .map_err(|e| e.to_string())?;
                        gpu_batch_start = index;
                        gpu_batch_len = count;
                        Some(enc)
                    } else {
                        None
                    };
                    let slot = index - gpu_batch_start;
                    renderer
                        .render_with_color_slice(
                            &scene,
                            target.frame_slice(slot),
                            style,
                            view,
                            batch_encoder,
                            &mut rgba,
                        )
                        .map_err(|error| error.to_string())?;
                }
                _ => return Err("Preview evaluator was not initialized.".into()),
            }
            yuv.read_rgba8(RgbaSliceU8::new(&rgba, (width, height)));
            let bitstream = encoder
                .encode(&yuv)
                .map_err(|error| format!("Could not encode the video: {error}"))?;
            // Only IDR frames are safe random-access points for players.
            let keyframe = bitstream.frame_type() == FrameType::IDR;
            let annexb = bitstream.to_vec();
            if annexb.is_empty() {
                return Err("The video encoder skipped a frame.".into());
            }
            // The first frame carries the parameter sets that describe the stream.
            let sample_entry = (index == 0)
                .then(|| {
                    build_avc1_box_from_annexb(
                        &annexb,
                        &H264SampleEntryConfig {
                            length_size: LengthSize::FourBytes,
                        },
                    )
                    .map(SampleEntry::Avc1)
                    .map_err(|error| format!("Could not describe the video stream: {error}"))
                })
                .transpose()?;
            file.append(
                &mut muxer,
                &video_sample(&annexb)?,
                Sample {
                    track_kind: TrackKind::Video,
                    sample_entry,
                    keyframe,
                    timescale: video_timescale,
                    duration: (offset(index + 1).min(duration_micros) - offset(index)) as u32,
                    ..UNPLACED_SAMPLE
                },
            )?;
            // Interleave each second of the song after its second of video.
            if let Some(song) = song
                .as_ref()
                .filter(|_| (index + 1) % fps == 0 || index + 1 == total)
            {
                let end = u64::from(index + 1) * u64::from(song.sample_rate);
                while let Some(data) = song.frames.get(next_audio)
                    && (next_audio * AAC_FRAME) as u64 * u64::from(fps) < end
                {
                    file.append(
                        &mut muxer,
                        data,
                        Sample {
                            track_kind: TrackKind::Audio,
                            sample_entry: audio_entry.take(),
                            keyframe: true,
                            timescale: song.timescale,
                            duration: (song.samples - next_audio * AAC_FRAME).min(AAC_FRAME) as u32,
                            ..UNPLACED_SAMPLE
                        },
                    )?;
                    next_audio += 1;
                }
            }
        }
        progress(ExportProgress::Saving);
        let finalized = muxer.finalize().map_err(mux_error)?;
        for (offset, bytes) in finalized.offset_and_bytes_pairs() {
            file.write_at(offset, bytes)?;
        }
        Ok(())
    }
}

/// The muxer's output file, tracking where the next sample's data starts.
struct MuxedFile<'a, W: Write + Seek> {
    output: &'a mut W,
    position: u64,
}

impl<'a, W: Write + Seek> MuxedFile<'a, W> {
    fn new(output: &'a mut W, initial: &[u8]) -> Result<Self, String> {
        output.write_all(initial).map_err(write_error)?;
        Ok(Self {
            output,
            position: initial.len() as u64,
        })
    }

    /// Write `data` and record it as `sample`, placed where it was written.
    fn append(
        &mut self,
        muxer: &mut Mp4FileMuxer,
        data: &[u8],
        sample: Sample,
    ) -> Result<(), String> {
        self.output.write_all(data).map_err(write_error)?;
        muxer
            .append_sample(&Sample {
                data_offset: self.position,
                data_size: data.len(),
                ..sample
            })
            .map_err(mux_error)?;
        self.position += data.len() as u64;
        Ok(())
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<(), String> {
        self.output
            .seek(SeekFrom::Start(offset))
            .map_err(write_error)?;
        self.output.write_all(bytes).map_err(write_error)
    }
}

/// One encoded picture as an MP4 sample: its NAL units, each prefixed with its
/// length. Parameter sets live in the sample entry, not in samples.
fn video_sample(annexb: &[u8]) -> Result<Vec<u8>, String> {
    let units = parse_annexb_nal_units(annexb)
        .map_err(|error| format!("Could not read the encoded video: {error}"))?;
    let mut sample = Vec::with_capacity(annexb.len());
    for unit in units.iter().filter(|unit| {
        !matches!(
            unit.nal_unit_type,
            H264NalUnitType::Sps | H264NalUnitType::Pps
        )
    }) {
        let length = u32::try_from(unit.data.len())
            .map_err(|_| "An encoded video frame is too large.".to_string())?;
        sample.extend_from_slice(&length.to_be_bytes());
        sample.extend_from_slice(unit.data);
    }
    Ok(sample)
}

/// The song as raw AAC-LC frames of `AAC_FRAME` samples each, from its first sample.
struct EncodedSong {
    sample_rate: u32,
    timescale: NonZeroU32,
    entry: SampleEntry,
    frames: Vec<Vec<u8>>,
    samples: usize,
}

/// Decode the song to stereo and encode it as AAC-LC.
fn encode_song(path: &Utf8Path, start: u64, end: u64) -> Result<EncodedSong, String> {
    const AAC_SAMPLE_RATES: &[u32] = &[
        8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 64_000, 88_200,
        96_000,
    ];
    let audio_error =
        |message: String| format!("Could not read the sequence audio {path}: {message}");
    let mut audio = donder_audio_analysis::decode_audio(path.as_std_path())
        .map_err(|error| audio_error(error.to_string()))?;
    if !AAC_SAMPLE_RATES.contains(&audio.sample_rate) {
        let target_rate = 48_000;
        audio.samples = donder_audio_analysis::resample_interleaved(
            &audio.samples,
            audio.channels,
            audio.sample_rate,
            target_rate,
        )
        .map_err(|error| audio_error(error.to_string()))?;
        audio.sample_rate = target_rate;
    }
    let encoder = Encoder::new(EncoderParams {
        bit_rate: BitRate::Cbr(AAC_BITS_PER_SECOND),
        sample_rate: audio.sample_rate,
        transport: Transport::Raw,
        channels: ChannelMode::Stereo,
        audio_object_type: AudioObjectType::Mpeg4LowComplexity,
    })
    .map_err(|error| audio_error(error.to_string()))?;
    let info = encoder
        .info()
        .map_err(|error| audio_error(error.to_string()))?;
    let config = info
        .confBuf
        .get(..info.confSize as usize)
        .ok_or_else(|| audio_error("the AAC encoder gave no stream description".into()))?;
    let config =
        parse_audio_specific_config(config).map_err(|error| audio_error(error.to_string()))?;
    // Mono is duplicated to both channels; channels past the second are dropped.
    let sample =
        |ticks: u64| (ticks * u64::from(audio.sample_rate)).div_ceil(MICROS_PER_SECOND) as usize;
    let first = sample(start);
    let count = sample(end) - first;
    let mut samples = Vec::new();
    for frame in audio
        .samples
        .chunks_exact(audio.channels)
        .skip(first)
        .take(count)
    {
        let left = frame[0];
        let right = frame.get(1).copied().unwrap_or(left);
        samples.extend([to_i16(left), to_i16(right)]);
    }
    // fdk-aac delays its output by `nDelay` samples. Leading silence rounds the
    // delay up to whole frames, which are dropped, so the first kept frame starts
    // at the song's first sample. Trailing silence flushes the encoder's tail.
    let delay = info.nDelay as usize;
    let lead = (AAC_FRAME - delay % AAC_FRAME) % AAC_FRAME;
    let skipped = (delay + lead) / AAC_FRAME;
    let mut padded = vec![0i16; lead * STEREO];
    padded.extend_from_slice(&samples);
    padded.resize(padded.len() + (delay + AAC_FRAME) * STEREO, 0);
    let mut produced = 0usize;
    let mut frames = Vec::new();
    let mut output = vec![0u8; AAC_OUTPUT_BYTES];
    let mut input = padded.as_slice();
    while !input.is_empty() {
        let chunk = &input[..input.len().min(AAC_FRAME * STEREO)];
        let encoded = encoder
            .encode(chunk, &mut output)
            .map_err(|error| audio_error(error.to_string()))?;
        if encoded.input_consumed == 0 && encoded.output_size == 0 {
            return Err(audio_error(
                "the AAC encoder stopped accepting samples".into(),
            ));
        }
        input = &input[encoded.input_consumed..];
        if encoded.output_size > 0 {
            if produced >= skipped {
                frames.push(output[..encoded.output_size].to_vec());
            }
            produced += 1;
        }
    }
    let samples = samples.len() / STEREO;
    frames.truncate(samples.div_ceil(AAC_FRAME));
    let largest = frames.iter().map(Vec::len).max().unwrap_or(0);
    let mp4a = build_mp4a_box(
        &config,
        &Mp4aSampleEntryConfig {
            es_id: EsDescriptor::MIN_ES_ID,
            buffer_size_db: largest as u32,
            max_bitrate: AAC_BITS_PER_SECOND,
            avg_bitrate: AAC_BITS_PER_SECOND,
        },
    )
    .map_err(|error| audio_error(error.to_string()))?;
    Ok(EncodedSong {
        sample_rate: audio.sample_rate,
        timescale: NonZeroU32::new(audio.sample_rate)
            .ok_or_else(|| audio_error("the audio has no sample rate".into()))?,
        entry: SampleEntry::Mp4a(mp4a),
        frames,
        samples,
    })
}

fn to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
}

fn mux_error(error: shiguredo_mp4::mux::MuxError) -> String {
    format!("Could not write the MP4: {error}")
}

fn write_error(error: std::io::Error) -> String {
    format!("Could not save the video: {error}")
}
