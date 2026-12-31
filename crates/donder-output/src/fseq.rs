//! FSEQ v2 sequence files, the format Falcon Player (FPP) schedules and plays.
//!
//! Frames are rendered at whole-millisecond steps of show time, each prepared
//! output's bytes at its controller's FSEQ channel and unused channels zero,
//! and either compressed in blocks or streamed uncompressed.

use core::fmt;
use core::num::{NonZeroU8, NonZeroU32};

use donder_language::time::{SampleDuration, SampleTime};
use donder_model::DonderProject;
#[cfg(not(target_arch = "wasm32"))]
use donder_runtime::GpuShowData;
use donder_runtime::{Output, PreparedShow};
#[cfg(not(target_arch = "wasm32"))]
use rayon::iter::{IndexedParallelIterator, IntoParallelIterator, ParallelIterator};

const HEADER_BYTES: usize = 32;
const BLOCK_INDEX_ENTRY_BYTES: usize = 8;
const SPARSE_RANGE_ENTRY_BYTES: usize = 6;
const MAX_SPARSE_RANGES: usize = u8::MAX as usize;
const MAX_SPARSE_VALUE: u32 = (1 << 24) - 1;
const MAJOR_VERSION: u8 = 2;
const MINOR_VERSION: u8 = 0;
#[cfg(not(target_arch = "wasm32"))]
const COMPRESSION_ZSTD: u8 = 1;
/// The block count is one header byte in FSEQ 2.0.
const MAX_BLOCKS: u32 = 255;
/// zstd's default level.
#[cfg(not(target_arch = "wasm32"))]
const ZSTD_LEVEL: i32 = 0;
const MICROS_PER_MILLI: u32 = 1_000;
const MILLIS_PER_SECOND: u32 = 1_000;
const PRODUCER: &str = concat!("Donder ", env!("CARGO_PKG_VERSION"));

/// The time between FSEQ frames, in whole milliseconds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FseqStep(NonZeroU8);

impl FseqStep {
    /// The longest step that plays as smoothly as live output: longer steps
    /// show motion in visible jumps and flicker on dithered routes.
    pub const SMOOTH_MILLIS: u8 = 10;

    pub fn from_millis(millis: u8) -> Option<Self> {
        NonZeroU8::new(millis).map(Self)
    }

    /// The whole-millisecond step closest to an authored frame rate.
    pub fn nearest(frame_rate: u32) -> Self {
        let millis = (MILLIS_PER_SECOND + frame_rate / 2) / frame_rate.max(1);
        let Some(millis) = NonZeroU8::new(millis.clamp(1, u32::from(u8::MAX)) as u8) else {
            unreachable!("the step is clamped to 1..=255 ms")
        };
        Self(millis)
    }

    pub fn millis(self) -> u8 {
        self.0.get()
    }

    pub fn is_smooth(self) -> bool {
        self.millis() <= Self::SMOOTH_MILLIS
    }
}

#[derive(Debug)]
pub enum FseqError {
    /// The output at this index has no FSEQ channel.
    Unplaced(usize),
    /// The outputs at these indices take some of the same channels.
    Overlap(usize, usize),
    TooManyChannels,
    TooManyFrames,
    HeaderTooLong,
    Compression(std::io::Error),
    /// The export's worker threads could not start.
    Workers(rayon::ThreadPoolBuildError),
    /// Frame evaluation on the selected compute backend failed.
    Render(String),
}

impl FseqError {
    /// This error as the user reads it, naming each output by `label` of its
    /// index in the prepared show's outputs.
    pub fn describe<L: fmt::Display>(&self, label: impl Fn(usize) -> L) -> impl fmt::Display {
        fmt::from_fn(move |formatter| match self {
            Self::Unplaced(index) => write!(formatter, "{} has no FSEQ channel.", label(*index)),
            Self::Overlap(first, second) => write!(
                formatter,
                "{} and {} take some of the same FSEQ channels.",
                label(*first),
                label(*second)
            ),
            Self::TooManyChannels => {
                formatter.write_str("The selected outputs have too many channels for FSEQ.")
            }
            Self::TooManyFrames => {
                formatter.write_str("The sequence has too many frames for FSEQ.")
            }
            Self::HeaderTooLong => {
                formatter.write_str("The media file name is too long for an FSEQ header.")
            }
            Self::Workers(error) => {
                write!(
                    formatter,
                    "Could not start the FSEQ render threads: {error}"
                )
            }
            Self::Compression(error) => {
                write!(formatter, "Could not compress FSEQ frames: {error}")
            }
            Self::Render(error) => {
                write!(formatter, "Could not evaluate FSEQ frames: {error}")
            }
        })
    }
}

struct Layout {
    places: Vec<(usize, std::ops::Range<u32>)>,
    /// `(start_channel_0based, count)` sparse FSEQ v2 ranges, or empty for dense `0..channels`.
    sparse_ranges: Vec<(u32, u32)>,
    channels: u32,
    frames: u32,
    step: FseqStep,
}

impl Layout {
    fn from_parts(
        outputs: &[Output],
        duration: SampleDuration,
        fseq_channel: impl Fn(&Output) -> Option<NonZeroU32>,
        step: FseqStep,
    ) -> Result<Self, FseqError> {
        let mut places = Vec::with_capacity(outputs.len());
        for (index, output) in outputs.iter().enumerate() {
            let start = fseq_channel(output)
                .ok_or(FseqError::Unplaced(index))?
                .get()
                - 1;
            let end = start
                .checked_add(output.width)
                .ok_or(FseqError::TooManyChannels)?;
            places.push((index, start..end));
        }
        places.sort_by_key(|(_, range)| range.start);
        for pair in places.windows(2) {
            if pair[1].1.start < pair[0].1.end {
                return Err(FseqError::Overlap(pair[0].0, pair[1].0));
            }
        }
        let dense_channels = places.last().map_or(0, |(_, range)| range.end);
        let mut merged: Vec<std::ops::Range<u32>> = Vec::new();
        for (_, range) in &places {
            if range.start == range.end {
                continue;
            }
            if let Some(last) = merged.last_mut()
                && last.end == range.start
            {
                last.end = range.end;
            } else {
                merged.push(range.clone());
            }
        }
        while merged.len() > MAX_SPARSE_RANGES {
            let Some(best_idx) = merged
                .windows(2)
                .enumerate()
                .min_by_key(|(_, pair)| pair[1].start - pair[0].end)
                .map(|(i, _)| i)
            else {
                break;
            };
            merged[best_idx].end = merged[best_idx + 1].end;
            merged.remove(best_idx + 1);
        }
        let is_sparse = merged.len() > 1 || merged.first().is_some_and(|r| r.start > 0);
        let fits_24bit = merged
            .iter()
            .all(|r| r.start <= MAX_SPARSE_VALUE && (r.end - r.start) <= MAX_SPARSE_VALUE);

        let (sparse_ranges, channel_count) = if is_sparse && fits_24bit {
            let mut sparse_ranges = Vec::with_capacity(merged.len());
            let mut packed_bases = Vec::with_capacity(merged.len());
            let mut packed_total = 0u32;
            for r in &merged {
                let len = r.end - r.start;
                sparse_ranges.push((r.start, len));
                packed_bases.push((r.start, r.end, packed_total));
                packed_total = packed_total
                    .checked_add(len)
                    .ok_or(FseqError::TooManyChannels)?;
            }
            let mut seg_idx = 0usize;
            for (_, range) in &mut places {
                if range.start == range.end {
                    *range = 0..0;
                    continue;
                }
                while seg_idx + 1 < packed_bases.len() && range.start >= packed_bases[seg_idx].1 {
                    seg_idx += 1;
                }
                let (seg_start, _, packed_base) = packed_bases[seg_idx];
                let offset = packed_base + (range.start - seg_start);
                let len = range.end - range.start;
                *range = offset..offset + len;
            }
            (sparse_ranges, packed_total)
        } else {
            (Vec::new(), dense_channels)
        };
        places.sort_by_key(|(index, _)| *index);

        let step_micros = u32::from(step.millis()) * MICROS_PER_MILLI;
        let frame_count = duration.as_ticks().div_ceil(step_micros);

        Ok(Self {
            places,
            sparse_ranges,
            channels: channel_count,
            frames: frame_count,
            step,
        })
    }
    fn block_frames(&self) -> u32 {
        self.frames.div_ceil(MAX_BLOCKS).max(1)
    }
    fn render(
        &self,
        playback: &mut donder_runtime::ShowPlayback,
        raw: &mut Vec<u8>,
        frames: std::ops::Range<u32>,
    ) {
        let step_micros = u32::from(self.step.millis()) * MICROS_PER_MILLI;
        let channels = self.channels as usize;
        for frame in frames {
            // Below the duration: `frame_count` steps cover it.
            let rendered = playback.evaluate(SampleTime::from_ticks(frame * step_micros));
            let offset = raw.len();
            raw.resize(offset + channels, 0);
            for (output, (_, range)) in rendered.outputs().zip(&self.places) {
                raw[offset + range.start as usize..offset + range.end as usize]
                    .copy_from_slice(output.bytes);
            }
        }
    }
    fn header(
        &self,
        media_file: Option<&str>,
        blocks: &[(u32, Vec<u8>)],
        compression: u8,
        created: u64,
    ) -> Result<Vec<u8>, FseqError> {
        let mut variables = Vec::new();
        push_variable(&mut variables, *b"sp", PRODUCER)?;
        if let Some(media) = media_file {
            push_variable(&mut variables, *b"mf", media)?;
        }
        let variables_start = HEADER_BYTES
            + blocks.len() * BLOCK_INDEX_ENTRY_BYTES
            + self.sparse_ranges.len() * SPARSE_RANGE_ENTRY_BYTES;
        let data_start = (variables_start + variables.len()).next_multiple_of(4);

        let mut file = Vec::with_capacity(data_start);
        file.extend_from_slice(b"PSEQ");
        file.extend_from_slice(&header_u16(data_start)?.to_le_bytes());
        file.extend_from_slice(&[MINOR_VERSION, MAJOR_VERSION]);
        file.extend_from_slice(&header_u16(variables_start)?.to_le_bytes());
        file.extend_from_slice(&self.channels.to_le_bytes());
        file.extend_from_slice(&self.frames.to_le_bytes());
        // Step, flags, compression, block count, sparse range count, reserved.
        file.extend_from_slice(&[
            self.step.millis(),
            0,
            compression,
            blocks.len() as u8,
            self.sparse_ranges.len() as u8,
            0,
        ]);
        // FPP treats the unique ID as the file's creation time in microseconds.

        file.extend_from_slice(&created.to_le_bytes());
        for (first, block) in blocks {
            let length = u32::try_from(block.len()).map_err(|_| FseqError::TooManyFrames)?;
            file.extend_from_slice(&first.to_le_bytes());
            file.extend_from_slice(&length.to_le_bytes());
        }
        for &(start, count) in &self.sparse_ranges {
            let s = start.to_le_bytes();
            let c = count.to_le_bytes();
            file.extend_from_slice(&[s[0], s[1], s[2], c[0], c[1], c[2]]);
        }
        file.extend_from_slice(&variables);
        file.resize(data_start, 0);

        Ok(file)
    }
}

/// A raw FSEQ v2 download. Pull frames only as fast as the destination accepts them.
pub struct FseqStream {
    layout: Layout,
    player: donder_runtime::ShowPlayback,
    show_id: u32,
    next: u32,
}

impl FseqStream {
    pub fn new(
        sequence: PreparedShow,
        fseq_channel: impl Fn(&Output) -> Option<NonZeroU32>,
        step: FseqStep,
    ) -> Result<Self, FseqError> {
        let layout =
            Layout::from_parts(sequence.outputs(), sequence.duration(), fseq_channel, step)?;
        let show_id = sequence.id();
        Ok(Self {
            layout,
            player: sequence.into_playback(),
            show_id,
            next: 0,
        })
    }
    pub fn header(&self, media_file: Option<&str>) -> Result<Vec<u8>, FseqError> {
        #[cfg(not(target_arch = "wasm32"))]
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or_else(
                |_| u64::from(self.show_id),
                |elapsed| elapsed.as_micros() as u64,
            );
        #[cfg(target_arch = "wasm32")]
        let created = u64::from(self.show_id);
        self.layout.header(media_file, &[], 0, created)
    }
    pub fn frames(&self) -> u32 {
        self.layout.frames
    }
    pub fn channels(&self) -> u32 {
        self.layout.channels
    }
    pub fn next_chunk(&mut self) -> Result<Vec<u8>, FseqError> {
        let channels = self.channels().max(1);
        let count = (2 * 1024 * 1024 / channels)
            .clamp(1, 256)
            .min(self.frames() - self.next);
        let mut raw = Vec::new();
        raw.try_reserve_exact((channels * count) as usize)
            .map_err(|_| FseqError::TooManyChannels)?;
        let end = self.next + count;
        // Keep the same playback restart boundaries as the compressed renderer.
        let block = self.layout.block_frames();
        while self.next < end {
            let offset = self.next % block;
            if offset == 0 {
                self.player.restart();
            }
            let until = end.min(self.next + block - offset);
            self.layout
                .render(&mut self.player, &mut raw, self.next..until);
            self.next = until;
        }
        Ok(raw)
    }
}

/// Per-worker reusable `zstd` compressor and worst-case output scratch buffer
/// so workers avoid allocating a fresh `ZSTD_CCtx` and ~13 MB bound buffer on
/// every block.
#[cfg(not(target_arch = "wasm32"))]
struct BlockCompressor {
    compressor: zstd::bulk::Compressor<'static>,
    scratch: Vec<u8>,
}

#[cfg(not(target_arch = "wasm32"))]
impl BlockCompressor {
    fn new(max_raw_bytes: usize) -> Result<Self, FseqError> {
        let compressor = zstd::bulk::Compressor::new(ZSTD_LEVEL).map_err(FseqError::Compression)?;
        let bound = zstd::zstd_safe::compress_bound(max_raw_bytes);
        Ok(Self {
            compressor,
            scratch: Vec::with_capacity(bound),
        })
    }

    fn compress(&mut self, raw: &[u8]) -> Result<Vec<u8>, FseqError> {
        let bound = zstd::zstd_safe::compress_bound(raw.len());
        self.scratch.clear();
        if self.scratch.capacity() < bound {
            self.scratch.reserve(bound - self.scratch.capacity());
        }
        self.compressor
            .compress_to_buffer(raw, &mut self.scratch)
            .map_err(FseqError::Compression)?;
        Ok(self.scratch.clone())
    }
}

/// Render every frame of `sequence` into an FSEQ v2 file, each output at its
/// FSEQ channel from 1. `media_file` names the audio FPP plays with the
/// sequence. `progress` hears the frames rendered and the total, before the
/// first and after each block.
#[cfg(not(target_arch = "wasm32"))]
pub fn encode_fseq(
    sequence: PreparedShow,
    fseq_channel: impl Fn(&Output) -> Option<NonZeroU32>,
    step: FseqStep,
    media_file: Option<&str>,
    progress: impl FnMut(u32, u32),
) -> Result<Vec<u8>, FseqError> {
    encode_fseq_blocks(sequence, fseq_channel, step, media_file, progress)
        .map(EncodedFseq::into_bytes)
}

/// Like [`encode_fseq`], returning [`EncodedFseq`] so callers can stream the
/// header and compressed blocks straight to disk without concatenating into a
/// second full-file `Vec<u8>`.
#[cfg(not(target_arch = "wasm32"))]
pub fn encode_fseq_blocks(
    sequence: PreparedShow,
    fseq_channel: impl Fn(&Output) -> Option<NonZeroU32>,
    step: FseqStep,
    media_file: Option<&str>,
    mut progress: impl FnMut(u32, u32),
) -> Result<EncodedFseq, FseqError> {
    // Without it, Windows runs a render that has no foreground window as
    // background work on efficiency cores, about four times as slowly.
    let _full_speed = power_guard::PowerGuard::no_throttling();

    let layout = Layout::from_parts(sequence.outputs(), sequence.duration(), fseq_channel, step)?;
    let channels = layout.channels as usize;
    let frame_count = layout.frames;
    let frames_per_block = layout.block_frames();
    // Frames depend only on their time, so each worker plays its own copy of
    // the show, restarted at each block so the result does not depend on which
    // blocks a worker rendered before, and renders and compresses whole
    // blocks; the indexed collect keeps them in order and stops at the first
    // failure. The export has its own pool, so admissions on rayon's global
    // pool, such as the desktop's edits, do not wait behind its blocks.
    let block_count = frame_count.div_ceil(frames_per_block);
    let max_raw_bytes = frames_per_block as usize * channels;

    let render_block = |playback: &mut donder_runtime::ShowPlayback,
                        raw: &mut Vec<u8>,
                        compressor: &mut Option<BlockCompressor>,
                        first: u32| {
        let comp = match compressor {
            Some(c) => c,
            slot @ None => slot.insert(BlockCompressor::new(max_raw_bytes)?),
        };
        playback.restart();
        raw.clear();
        layout.render(
            playback,
            raw,
            first..frame_count.min(first + frames_per_block),
        );
        comp.compress(raw)
    };
    // A short export has fewer blocks than the machine has cores.
    let workers = std::thread::available_parallelism()
        .map_or(1, core::num::NonZero::get)
        .min(block_count.max(1) as usize);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .thread_name(|index| format!("fseq render {index}"))
        .build()
        .map_err(FseqError::Workers)?;
    // Each job sets up its own playback, so a job takes a few blocks.
    let blocks_per_job = (block_count / (pool.current_num_threads() as u32 * 4)).max(1);
    progress(0, frame_count);
    let (finished, frames_finished) = std::sync::mpsc::channel::<u32>();
    let blocks = std::thread::scope(|scope| {
        let rendering = scope.spawn(move || {
            pool.install(|| {
                (0..block_count)
                    .into_par_iter()
                    .with_min_len(blocks_per_job as usize)
                    .map_init(
                        || {
                            let playback = sequence.clone().into_playback();
                            (playback, Vec::with_capacity(max_raw_bytes), None)
                        },
                        |(playback, raw, compressor), block| {
                            let first = block * frames_per_block;
                            let compressed =
                                render_block(playback, raw, compressor, first).map_err(Some)?;
                            // A closed channel means the caller unwound out of its
                            // progress loop: stop rendering.
                            finished
                                .send(frame_count.min(first + frames_per_block) - first)
                                .map_err(|_| None)?;
                            Ok((first, compressed))
                        },
                    )
                    .collect::<Result<Vec<_>, Option<FseqError>>>()
            })
        });
        // The caller hears progress on its own thread as blocks finish; the
        // channel closes when the rendering thread drops its sender.
        let mut rendered = 0;
        for frames in frames_finished {
            rendered += frames;
            progress(rendered, frame_count);
        }
        rendering
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
    .map_err(|error| {
        error.unwrap_or_else(|| unreachable!("the caller is still receiving progress"))
    })?;

    let created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_micros() as u64);

    let header = layout.header(media_file, &blocks, COMPRESSION_ZSTD, created)?;
    let blocks = blocks.into_iter().map(|(_, block)| block).collect();
    Ok(EncodedFseq { header, blocks })
}

/// A finished FSEQ v2 file kept as header + compressed blocks so callers can
/// stream directly to disk without a second full-file allocation/copy, or
/// flatten into a single `Vec<u8>`.
#[cfg(not(target_arch = "wasm32"))]
pub struct EncodedFseq {
    header: Vec<u8>,
    blocks: Vec<Vec<u8>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl EncodedFseq {
    pub fn into_bytes(self) -> Vec<u8> {
        let mut file = self.header;
        file.reserve(self.blocks.iter().map(Vec::len).sum());
        for block in self.blocks {
            file.extend(block);
        }
        file
    }

    pub fn write_to(&self, writer: &mut impl std::io::Write) -> std::io::Result<()> {
        writer.write_all(&self.header)?;
        for block in &self.blocks {
            writer.write_all(block)?;
        }
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct CompressedBlock {
    index: usize,
    first: u32,
    count: u32,
    bytes: Vec<u8>,
}

/// In-flight background `zstd` compression tail for a GPU-rendered FSEQ export.
/// Call [`Self::finish`] (optionally on a background thread while the GPU moves
/// on to the next sequence) to join workers and assemble the final [`EncodedFseq`].
#[cfg(not(target_arch = "wasm32"))]
pub struct FseqPackedTail {
    layout: Layout,
    media_file: Option<String>,
    blocks: Vec<(u32, Vec<u8>)>,
    done_rx: std::sync::mpsc::Receiver<Result<CompressedBlock, FseqError>>,
    workers: Vec<std::thread::JoinHandle<()>>,
    compress_err: Option<FseqError>,
    rendered: u32,
}

#[cfg(not(target_arch = "wasm32"))]
impl FseqPackedTail {
    pub fn finish(mut self, mut progress: impl FnMut(u32, u32)) -> Result<EncodedFseq, FseqError> {
        let _full_speed = power_guard::PowerGuard::no_throttling();
        let frame_count = self.layout.frames;
        for res in self.done_rx {
            match res {
                Ok(block) => {
                    self.blocks[block.index] = (block.first, block.bytes);
                    self.rendered += block.count;
                    progress(self.rendered, frame_count);
                }
                Err(err) => {
                    self.compress_err.get_or_insert(err);
                }
            }
        }
        for worker in self.workers {
            let _ = worker.join();
        }
        if let Some(err) = self.compress_err {
            return Err(err);
        }
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_micros() as u64);
        let header = self.layout.header(
            self.media_file.as_deref(),
            &self.blocks,
            COMPRESSION_ZSTD,
            created,
        )?;
        let blocks = self.blocks.into_iter().map(|(_, block)| block).collect();
        Ok(EncodedFseq { header, blocks })
    }
}

/// Render every frame of `sequence` into an FSEQ v2 file using an external
/// double-buffered batched GPU output packer, overlapping CPU batch scheduling,
/// GPU frame evaluation/packing, readback, and multi-core `zstd` compression.
///
/// `init_packer` receives `(output_offsets, channels)` so the caller can bind
/// a GPU packer directly to the exact FSEQ channel layout. `submit_batch`
/// queues `times` to readback `slot` (`0` or `1`) without blocking, and
/// `collect_batch` waits for a previously submitted batch and appends
/// `times.len() * channels` packed FSEQ bytes directly into the destination
/// block buffer.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
pub fn encode_fseq_packed<P, T>(
    sequence: GpuShowData,
    fseq_channel: impl Fn(&Output) -> Option<NonZeroU32>,
    step: FseqStep,
    media_file: Option<&str>,
    batch_frames: u32,
    init_packer: impl FnOnce(&[Option<u32>], u32) -> Result<P, String>,
    submit_batch: impl FnMut(&mut P, usize, &[SampleTime]) -> Result<T, String>,
    collect_batch: impl FnMut(&P, T, &mut Vec<u8>) -> Result<(), String>,
    mut progress: impl FnMut(u32, u32),
) -> Result<Vec<u8>, FseqError> {
    let tail = encode_fseq_packed_detached(
        sequence,
        fseq_channel,
        step,
        media_file,
        batch_frames,
        init_packer,
        submit_batch,
        collect_batch,
        &mut progress,
    )?;
    tail.finish(progress).map(EncodedFseq::into_bytes)
}

/// Run the GPU rendering loop for an FSEQ export using block-aligned batches
/// and recycled block buffers (single copy from readback, zero per-block
/// allocation churn), then immediately return [`FseqPackedTail`] as soon as
/// the last GPU batch is queued to the `zstd` workers so multi-sequence batch
/// exports can start the next sequence on the GPU without waiting for the
/// previous sequence's `zstd` tail or disk write.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
pub fn encode_fseq_packed_detached<P, T>(
    sequence: GpuShowData,
    fseq_channel: impl Fn(&Output) -> Option<NonZeroU32>,
    step: FseqStep,
    media_file: Option<&str>,
    batch_frames: u32,
    init_packer: impl FnOnce(&[Option<u32>], u32) -> Result<P, String>,
    mut submit_batch: impl FnMut(&mut P, usize, &[SampleTime]) -> Result<T, String>,
    mut collect_batch: impl FnMut(&P, T, &mut Vec<u8>) -> Result<(), String>,
    mut progress: impl FnMut(u32, u32),
) -> Result<FseqPackedTail, FseqError> {
    let _full_speed = power_guard::PowerGuard::no_throttling();

    let layout = Layout::from_parts(sequence.outputs(), sequence.duration(), fseq_channel, step)?;
    let channels = layout.channels as usize;
    let frame_count = layout.frames;
    let frames_per_block = layout.block_frames();
    let block_count = frame_count.div_ceil(frames_per_block);
    let step_micros = u32::from(step.millis()) * MICROS_PER_MILLI;
    let batch_len = batch_frames.max(1);

    let mut output_offsets = vec![None; sequence.outputs().len()];
    for &(index, ref range) in &layout.places {
        output_offsets[index] = Some(range.start);
    }
    let mut packer = init_packer(&output_offsets, layout.channels).map_err(FseqError::Render)?;

    progress(0, frame_count);

    let worker_count = std::thread::available_parallelism()
        .map_or(1, core::num::NonZero::get)
        .min(block_count.max(1) as usize);
    let queue_depth = 4usize;
    let (work_tx, work_rx) =
        std::sync::mpsc::sync_channel::<(usize, u32, u32, Vec<u8>)>(queue_depth);
    let work_rx = std::sync::Arc::new(std::sync::Mutex::new(work_rx));
    let (free_tx, free_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<Result<CompressedBlock, FseqError>>();

    let block_cap = frames_per_block as usize * channels;
    let mut workers = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        let rx = std::sync::Arc::clone(&work_rx);
        let tx = done_tx.clone();
        let recycle = free_tx.clone();
        workers.push(std::thread::spawn(move || {
            let mut compressor: Option<BlockCompressor> = None;
            loop {
                let next = {
                    let Ok(guard) = rx.lock() else {
                        break;
                    };
                    guard.recv()
                };
                let Ok((index, first, count, mut raw)) = next else {
                    break;
                };
                let compressed = (|| {
                    let comp = match &mut compressor {
                        Some(c) => c,
                        slot @ None => slot.insert(BlockCompressor::new(block_cap)?),
                    };
                    comp.compress(&raw)
                })()
                .map(|bytes| CompressedBlock {
                    index,
                    first,
                    count,
                    bytes,
                });
                raw.clear();
                let _ = recycle.send(raw);
                if tx.send(compressed).is_err() {
                    break;
                }
            }
        }));
    }
    drop(done_tx);
    drop(free_tx);

    let mut blocks: Vec<(u32, Vec<u8>)> = vec![(0, Vec::new()); block_count as usize];
    let mut render_err: Option<FseqError> = None;
    let mut compress_err: Option<FseqError> = None;
    let mut rendered = 0u32;

    let mut times = Vec::with_capacity(batch_len as usize);
    let mut block_idx = 0usize;
    let mut block_first = 0u32;
    let mut block_target = frame_count.min(frames_per_block);
    let mut block_have = 0u32;
    let mut raw_block = Vec::with_capacity(block_target as usize * channels);

    let next_chunk_len = |frame: u32| -> u32 {
        let block_rem = frames_per_block - (frame % frames_per_block);
        let total_rem = frame_count - frame;
        batch_len.min(block_rem).min(total_rem)
    };

    let mut pending: Option<(T, u32)> = None;
    let mut slot = 0usize;
    let mut cur_frame = 0u32;

    if cur_frame < frame_count {
        let count = next_chunk_len(cur_frame);
        let chunk_end = cur_frame + count;
        times.clear();
        for frame in cur_frame..chunk_end {
            times.push(SampleTime::from_ticks(frame * step_micros));
        }
        match submit_batch(&mut packer, slot, &times) {
            Ok(token) => {
                pending = Some((token, count));
                slot ^= 1;
                cur_frame = chunk_end;
            }
            Err(err) => {
                render_err = Some(FseqError::Render(err));
            }
        }
    }

    while let Some((in_flight, batch_count)) = pending.take() {
        // Submit the next block-aligned batch to the alternate readback slot
        // before waiting on `in_flight` so CPU scheduling, GPU compute/packing,
        // PCIe readback, and multi-core zstd compression overlap.
        if cur_frame < frame_count {
            let count = next_chunk_len(cur_frame);
            let chunk_end = cur_frame + count;
            times.clear();
            for frame in cur_frame..chunk_end {
                times.push(SampleTime::from_ticks(frame * step_micros));
            }
            match submit_batch(&mut packer, slot, &times) {
                Ok(next_token) => {
                    pending = Some((next_token, count));
                    slot ^= 1;
                    cur_frame = chunk_end;
                }
                Err(err) => {
                    render_err = Some(FseqError::Render(err));
                    break;
                }
            }
        }

        // Because every batch fits within the current FSEQ block, collect
        // writes straight into `raw_block` with a single copy (no `batch_buf`).
        if let Err(err) = collect_batch(&packer, in_flight, &mut raw_block) {
            render_err = Some(FseqError::Render(err));
            break;
        }
        block_have += batch_count;

        if block_have == block_target {
            let next_buf = if block_idx + 1 < block_count as usize {
                free_rx
                    .try_recv()
                    .unwrap_or_else(|_| Vec::with_capacity(block_cap))
            } else {
                Vec::new()
            };
            let completed_raw = std::mem::replace(&mut raw_block, next_buf);
            if work_tx
                .send((block_idx, block_first, block_target, completed_raw))
                .is_err()
            {
                break;
            }
            block_idx += 1;
            block_first += block_target;
            block_target = frame_count
                .saturating_sub(block_first)
                .min(frames_per_block);
            block_have = 0;
        }

        // Drain completed zstd blocks to keep progress smooth and surface errors early.
        while let Ok(res) = done_rx.try_recv() {
            match res {
                Ok(block) => {
                    blocks[block.index] = (block.first, block.bytes);
                    rendered += block.count;
                    progress(rendered, frame_count);
                }
                Err(err) => {
                    compress_err.get_or_insert(err);
                }
            }
        }
        if compress_err.is_some() {
            break;
        }
    }
    drop(work_tx);
    drop(free_rx);

    if let Some(err) = render_err.or(compress_err) {
        drop(done_rx);
        for worker in workers {
            let _ = worker.join();
        }
        return Err(err);
    }

    Ok(FseqPackedTail {
        layout,
        media_file: media_file.map(str::to_owned),
        blocks,
        done_rx,
        workers,
        compress_err: None,
        rendered,
    })
}

/// Each output's FSEQ channel from 1, of a show prepared on `project`'s
/// project: its controller's, for an E1.31 or Art-Net controller's
/// universes.
pub fn setup_fseq_channel(project: &DonderProject) -> impl Fn(&Output) -> Option<NonZeroU32> + '_ {
    let controllers = project.controllers().collect::<Vec<_>>();
    move |output| controllers[output.controller_index as usize].fseq_channel()
}

/// A variable header: its length including this prefix, a two-letter code and
/// a NUL-terminated value.
fn push_variable(out: &mut Vec<u8>, code: [u8; 2], value: &str) -> Result<(), FseqError> {
    let length = header_u16(4 + value.len() + 1)?;
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&code);
    out.extend_from_slice(value.as_bytes());
    out.push(0);
    Ok(())
}

fn header_u16(value: usize) -> Result<u16, FseqError> {
    u16::try_from(value).map_err(|_| FseqError::HeaderTooLong)
}
