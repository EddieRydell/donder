//! Host-only GPU execution bridge over [`GpuShowData`].
//!
//! Exposes a bytecode-free GPU show container (`GpuShowData`), a read-only
//! static upload layout (`GpuStaticData`), and a batched timeline/graph
//! dispatcher (`GpuScheduler`) that turns `F` frames into grouped GPU compute
//! passes with zero CPU bytecode evaluation.
use crate::console::Router;
use crate::dsl::Extent;
use crate::format::{self, NONE};
use crate::resources::LiveView;
use crate::targets::TargetView;
use crate::view::{LoadError, Show};
use crate::workspace::Layout;
use alloc::{boxed::Box, vec, vec::Vec};
use bytemuck::{Pod, Zeroable};
#[cfg(feature = "builder")]
use donder_language::SequenceTiming;
use donder_language::{
    Shared,
    time::{SampleDuration, SampleTime, sample_duration_seconds_f32},
    values::Color,
};

#[cfg(feature = "builder")]
use crate::host::builder::{ShowBuilder, SignalHandle};

/// A bytecode-free show image prepared for direct WGSL GPU evaluation.
///
/// Unlike [`crate::PreparedShow`], a `GpuShowData` carries no CPU VM bytecode
/// and uses [`crate::GPU_FORMAT_VERSION`] in its binary header, so it cannot
/// be passed to CPU playback, clip raster evaluation, or controller firmware.
#[derive(Clone)]
pub struct GpuShowData {
    words: Shared<[u32]>,
    layout: Layout,
}

impl GpuShowData {
    /// Build a bytecode-free GPU show through owner-branded handles.
    #[cfg(feature = "builder")]
    pub fn try_build<E>(
        timing: SequenceTiming,
        build: impl for<'id> FnOnce(&mut ShowBuilder<'id>) -> Result<Option<SignalHandle<'id>>, E>,
    ) -> Result<Self, E> {
        let mut builder = ShowBuilder::new(timing);
        let root = build(&mut builder)?;
        let words: Shared<[u32]> = builder.finish_gpu(root).into();
        let layout = Layout::of(Show::trusted(bytemuck::cast_slice(&words)));
        Ok(Self { words, layout })
    }

    /// Keep a copy of an encoded GPU show of [`crate::GPU_FORMAT_VERSION`].
    pub fn decode(bytes: &[u8]) -> Result<Self, LoadError> {
        let mut words = vec![0u32; bytes.len().div_ceil(4)];
        bytemuck::cast_slice_mut::<u32, u8>(&mut words)[..bytes.len()].copy_from_slice(bytes);
        let layout = Layout::of(Show::open_gpu(
            &bytemuck::cast_slice::<u32, u8>(&words)[..bytes.len()],
        )?);
        Ok(Self {
            words: words.into(),
            layout,
        })
    }

    /// The show's bytes, as [`Self::decode`] accepts them.
    pub fn encode(&self) -> Vec<u8> {
        self.bytes().to_vec()
    }

    fn bytes(&self) -> &[u8] {
        let bytes: &[u8] = bytemuck::cast_slice(&self.words);
        &bytes[..format::show_len(bytes)]
    }

    fn show(&self) -> Show<'_> {
        Show::trusted(bytemuck::cast_slice(&self.words))
    }

    pub fn fixtures(&self) -> &[format::Fixture] {
        self.show().fixtures()
    }

    pub fn outputs(&self) -> &[format::Output] {
        self.show().outputs()
    }

    /// Total packed byte length of all controller outputs for one frame.
    pub fn output_bytes(&self) -> usize {
        self.layout.output_bytes
    }

    /// The discrete frame index for temporal dithering at `time`.
    pub fn frame_number_at(&self, time: SampleTime) -> u32 {
        crate::playback::frame_at(time.as_ticks(), self.show().frame_rate())
    }

    /// Slice packed frame bytes into per-output frames.
    pub fn output_frames<'a>(
        &'a self,
        bytes: &'a [u8],
    ) -> impl ExactSizeIterator<Item = crate::OutputFrame<'a>> + 'a {
        crate::playback::output_frames(self.show(), bytes)
    }

    pub fn frame_rate(&self) -> u32 {
        self.show().frame_rate()
    }

    pub fn frame_count(&self) -> u32 {
        self.show().frame_count()
    }

    pub fn pixel_count(&self) -> usize {
        self.show().pixel_count()
    }

    pub fn duration(&self) -> SampleDuration {
        self.show().duration()
    }
}

/// Uniform buffer layout (`@group(0) @binding(1)`) describing section base offsets
/// (in `u32` words) inside `@binding(0) static_data: array<u32>`.
///
/// Exactly 32 `u32`s (128 bytes, 16-byte aligned for WGSL uniforms).
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
#[repr(C)]
pub struct GpuShowOffsets {
    pub plan_pixels: u32,
    pub batch_frames: u32,
    pub buffer_stride: u32,
    pub fixture_count: u32,
    pub off_positions: u32,
    pub off_target_pixels: u32,
    pub off_colors: u32,
    pub off_values: u32,
    pub off_arrays: u32,
    pub off_curves: u32,
    pub off_curve_points: u32,
    pub off_curve_areas: u32,
    pub off_curve_slopes: u32,
    pub off_crossings: u32,
    pub off_gradients: u32,
    pub off_gradient_stops: u32,
    pub off_marks: u32,
    pub off_mark_ticks: u32,
    pub off_audio_tracks: u32,
    pub off_audio_samples: u32,
    pub off_fonts: u32,
    pub off_glyphs: u32,
    pub off_glyph_coverage: u32,
    pub off_images: u32,
    pub off_image_pixels: u32,
    pub off_program_resources: u32,
    pub off_param_words: u32,
    pub off_param_resources: u32,
    pub off_fixtures: u32,
    pub _pad0: u32,
    pub _pad1: u32,
    pub _pad2: u32,
}

/// Per-instance dispatch record (`@group(0) @binding(2) dispatches: array<DispatchItem>`).
///
/// Exactly 32 `u32`s = 128 bytes (16-byte aligned). Carries all stage 0–2
/// uniform context directly so GPU shaders run full `query` + `target` + `body`
/// without any CPU VM evaluation.
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
#[repr(C)]
pub struct GpuDispatchItem {
    pub frame_idx: u32,
    pub target_start: u32,
    pub pixel_count: u32,
    pub out_buffer: u32,
    /// `0` = overwrite store (operators / clear / copy), `1` = atomicMax (layer clips / mix).
    pub compose_mode: u32,
    pub param_words_base: u32,
    pub param_res_base: u32,
    pub prog_res_base: u32,
    pub scan_base: u32,
    pub group_base: u32,
    pub time_bits: u32,
    pub duration_bits: u32,
    pub origin_bits: u32,
    pub frame_rate_bits: u32,
    pub target_pixel_count: u32,
    pub origin_ticks: u32,
    pub extent_min_x: u32,
    pub extent_min_y: u32,
    pub extent_min_z: u32,
    pub extent_max_x: u32,
    pub extent_max_y: u32,
    pub extent_max_z: u32,
    pub extent_members: u32,
    pub extent_strands: u32,
    pub extent_strand_length: u32,
    pub live_values_base: u32,
    pub live_tracks_base: u32,
    pub live_ticks_base: u32,
    /// Input buffer indices for `Read`/`Scan` (or RGB bits for `Fill`, source buffer for `Copy`/`MixMax`).
    /// When an operator has > 4 inputs, `in_buffers[0]` is a base index into `batch_words`.
    pub in_buffers: [u32; 4],
}

/// Static read-only show buffers uploaded once per show to the GPU.
pub struct GpuStaticData {
    pub offsets: GpuShowOffsets,
    pub words: Vec<u32>,
    pub plan_pixels: u32,
    pub buffer_count: u32,
    pub root_buffer: u32,
    pub max_scans: u32,
    pub fixture_count: u32,
    target_ranges: Vec<(u32, u32)>,
    target_segments: Vec<Vec<TargetSegment>>,
}

/// One output byte slot in a GPU-packed frame (`8` bytes).
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct GpuOutputSlot {
    /// Plan-target pixel index (`0..plan_pixels`), or `u32::MAX` for an unused zero byte.
    pub pixel: u32,
    /// Bit-packed channel metadata:
    /// - bits `0..2`: encoding (`0=RGB`, `1=RGBW`, `2=CHANNELS`)
    /// - bits `2..4`: channel index (`0..=3`)
    /// - bit  `4`: dither flag (`0=nearest`, `1=dithered`)
    /// - bits `5..8`: `(dither_pixel * 5) & 7`
    /// - bits `8..20`: lookup table index (`4095` = none)
    /// - bits `20..32`: palette index
    pub meta: u32,
}

impl GpuOutputSlot {
    pub const EMPTY: Self = Self {
        pixel: u32::MAX,
        meta: 0,
    };
}

/// Flat GPU output-packing tables mapping logical `plan_pixels` into packed
/// controller/FSEQ byte slots (4x smaller than `f32` RGB).
pub struct GpuOutputPlan {
    pub channels: u32,
    pub frame_words: u32,
    pub slots: Vec<GpuOutputSlot>,
    pub lookups: Vec<u32>,
    pub palettes: Vec<u32>,
}

/// Per-program pre-pass requirements for [`GpuScheduler`].
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuProgramInfo {
    pub has_scans: bool,
    pub group_slots: u32,
}

#[derive(Clone, Copy, Debug)]
struct TargetSegment {
    /// Start index in `target_pixels` (global across all targets).
    start: u32,
    len: u32,
    pixel_count: usize,
    extent: Extent,
}

/// One grouped GPU compute pass across all frames in a batch.
#[derive(Clone, Copy, Debug)]
pub enum GpuPass {
    /// Clear `(frame_idx, out_buffer)` to black over `plan_pixels`.
    Clear { start: u32, count: u32 },
    /// Fill target pixels with constant RGB (`in_buffers[0..3]` as f32 bits).
    Fill {
        start: u32,
        count: u32,
        max_pixels: u32,
    },
    /// Copy `in_buffers[0]` -> `out_buffer` over `plan_pixels`.
    Copy { start: u32, count: u32 },
    /// Atomic-max `in_buffers[0]` into `out_buffer` over `plan_pixels`.
    MixMax { start: u32, count: u32 },
    /// Per-dispatch 1-workgroup parallel min/max reduction for `GroupMin`/`GroupMax`.
    GroupReduce {
        program: u32,
        start: u32,
        count: u32,
    },
    /// Fixture-parallel scan pre-pass for `program`.
    Scan {
        program: u32,
        start: u32,
        count: u32,
    },
    /// Main per-pixel compute shader for `program`.
    Program {
        program: u32,
        start: u32,
        count: u32,
        max_pixels: u32,
    },
    /// Storage-buffer memory barrier between dependent passes (starts a new
    /// WebGPU compute pass).
    Barrier,
}

/// Scheduled batch of `frame_count` frames ready for one GPU command submission.
pub struct GpuFrameBatch {
    pub frame_count: u32,
    pub passes: Vec<GpuPass>,
    pub dispatches: Vec<GpuDispatchItem>,
    pub batch_words: Vec<u32>,
    /// Total `u32` words needed in the GPU group-reduction buffer for this batch.
    pub group_words: u32,
    /// Frame buffer holding the final root output for this batch (may alias an
    /// upstream buffer directly when root bypass/in-place mix avoids copying).
    pub root_buffer: u32,
    /// True when every frame's root buffer is provably all-black.
    pub all_black: bool,
}

fn push_bytes_as_u32(words: &mut Vec<u32>, bytes: &[u8]) {
    let (chunks, rem) = bytes.as_chunks::<4>();
    for chunk in chunks {
        words.push(u32::from_le_bytes(*chunk));
    }
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        tail[..rem.len()].copy_from_slice(rem);
        words.push(u32::from_le_bytes(tail));
    }
}

impl GpuShowData {
    /// Pack all static read-only tables of this show into one flat `u32` buffer
    /// for GPU upload.
    pub fn gpu_static_data(&self) -> GpuStaticData {
        let show = self.show();
        let s = &show.s;
        let meta = show.meta();
        let plan_pixels = meta.pixel_count;
        let mut words: Vec<u32> = Vec::with_capacity(4096);

        // 1. Positions: 3 u32 per plan pixel.
        let off_positions = words.len() as u32;
        words.resize(words.len() + plan_pixels as usize * 3, 0);
        for fixture in s.fixtures {
            let pos = fixture.positions.get(s.positions);
            if !pos.is_empty() {
                for (i, p) in pos.iter().enumerate() {
                    let base = off_positions as usize + (fixture.offset as usize + i) * 3;
                    words[base] = p.x.to_bits();
                    words[base + 1] = p.y.to_bits();
                    words[base + 2] = p.z.to_bits();
                }
            }
        }

        // 2. Expanded target pixels: 8 u32 per target pixel:
        //    [plan_pixel, pixel_index, pixel_count, member, strand, along, fixture_offset, fixture_len]
        let off_target_pixels = words.len() as u32;
        let mut target_ranges = Vec::with_capacity(s.targets.len());
        let mut target_segments = Vec::with_capacity(s.targets.len());
        let mut global_tp = 0u32;
        for target_rec in s.targets {
            let tv = TargetView::of(show, target_rec);
            let len = tv.len();
            let t_start = global_tp;
            let has_spatial = !target_rec.spatial.get(s.spatial_runs).is_empty();
            let has_struct = !target_rec.structure.get(s.pixel_structure).is_empty();
            let cursor = tv.cursor();
            let mut segs: Vec<TargetSegment> = Vec::new();

            for i in 0..len {
                let p = cursor.pixel(i);
                let fixture = &s.fixtures[p.fixture_index];
                let plan_pixel = fixture.offset + p.fixture_pixel_index;
                let (member, strand, along) = if has_struct {
                    let st = tv.structure(i);
                    (st.member, st.strand, st.along)
                } else {
                    (0, 0, 0)
                };
                words.push(plan_pixel);
                words.push(p.pixel_index as u32);
                words.push(p.pixel_count as u32);
                words.push(member);
                words.push(strand);
                words.push(along);
                words.push(fixture.offset);
                words.push(fixture.pixel_count);

                let extent = if has_spatial {
                    tv.extent(i).0
                } else {
                    Extent::default()
                };
                let can_extend = segs
                    .last()
                    .is_some_and(|last| last.pixel_count == p.pixel_count && last.extent == extent);
                if can_extend {
                    if let Some(last) = segs.last_mut() {
                        last.len += 1;
                    }
                } else {
                    segs.push(TargetSegment {
                        start: t_start + i as u32,
                        len: 1,
                        pixel_count: p.pixel_count,
                        extent,
                    });
                }
            }
            global_tp += len as u32;
            target_ranges.push((t_start, len as u32));
            target_segments.push(segs);
        }

        // 3. Colors (3 u32 each).
        let off_colors = words.len() as u32;
        for c in s.colors {
            words.push(c.red.to_bits());
            words.push(c.green.to_bits());
            words.push(c.blue.to_bits());
        }

        // 4. Values & arrays.
        let off_values = words.len() as u32;
        words.extend_from_slice(s.values);
        let off_arrays = words.len() as u32;
        for a in s.arrays {
            words.push(a.items.start);
            words.push(a.items.len);
        }

        // 5. Curves.
        let off_curves = words.len() as u32;
        for c in s.curves {
            words.push(c.points.start);
            words.push(c.points.len);
            words.push(c.areas.start);
            words.push(c.slopes.start);
            words.push(c.crossings_kind);
            words.push(c.crossings.start);
            words.push(c.crossings.len);
        }
        let off_curve_points = words.len() as u32;
        for pt in s.curve_points {
            words.push(pt.position.to_bits());
            words.push(pt.value.to_bits());
        }
        let off_curve_areas = words.len() as u32;
        for &a in s.curve_areas {
            words.push(a.to_bits());
        }
        let off_curve_slopes = words.len() as u32;
        for &sl in s.curve_slopes {
            words.push(sl.to_bits());
        }
        let off_crossings = words.len() as u32;
        words.extend_from_slice(bytemuck::cast_slice(s.crossings));

        // 6. Gradients.
        let off_gradients = words.len() as u32;
        for g in s.gradients {
            words.push(g.stops.start);
            words.push(g.stops.len);
            words.push(g.space);
        }
        let off_gradient_stops = words.len() as u32;
        for st in s.gradient_stops {
            words.push(st.position.to_bits());
            words.push(st.color.red.to_bits());
            words.push(st.color.green.to_bits());
            words.push(st.color.blue.to_bits());
            words.push(st.inverse.to_bits());
        }

        // 7. Marks (11 u32 each; word 10 is `live` collection index or NONE).
        let off_marks = words.len() as u32;
        for m in s.marks {
            words.push(m.track.start);
            words.push(m.track.len);
            words.push(m.durations.start);
            words.push(m.durations.len);
            words.push(m.label_codes.start);
            words.push(m.label_spans.start);
            words.push(m.label_spans.len);
            words.push(m.first);
            words.push(m.end);
            words.push(m.origin);
            words.push(m.live);
        }
        let off_mark_ticks = words.len() as u32;
        words.extend_from_slice(s.mark_ticks);

        // 8. Audio tracks & samples.
        let off_audio_tracks = words.len() as u32;
        for tr in s.audio_tracks {
            words.push(tr.samples.start);
            words.push(tr.samples.len);
            words.push(tr.channels);
            words.push(tr.signed);
            words.push((tr.rate as f32).to_bits());
            let origin_secs = sample_duration_seconds_f32(SampleDuration::from_ticks(tr.origin));
            words.push(origin_secs.to_bits());
        }
        let off_audio_samples = words.len() as u32;
        push_bytes_as_u32(&mut words, s.audio_samples);

        // 9. Fonts, glyphs & coverage.
        let off_fonts = words.len() as u32;
        for f in s.fonts {
            words.push(f.height.to_bits());
            words.push(f.glyphs.start);
            words.push(f.glyphs.len);
            words.push(f.coverage.start);
        }
        let off_glyphs = words.len() as u32;
        for g in s.glyphs {
            words.push(g.code);
            words.push(g.advance.to_bits());
            words.push(g.left as u32);
            words.push(g.top as u32);
            words.push(g.width);
            words.push(g.height);
            words.push(g.offset);
        }
        let off_glyph_coverage = words.len() as u32;
        push_bytes_as_u32(&mut words, s.glyph_coverage);

        // 10. Images & pixels.
        let off_images = words.len() as u32;
        for img in s.images {
            words.push(img.width);
            words.push(img.height);
            words.push(img.frames);
            words.push(img.rate.to_bits());
            words.push(img.pixels.start);
        }
        let off_image_pixels = words.len() as u32;
        push_bytes_as_u32(&mut words, s.image_pixels);

        // 11. Program & parameter resource tables.
        let off_program_resources = words.len() as u32;
        words.extend_from_slice(s.program_resources);
        let off_param_words = words.len() as u32;
        words.extend_from_slice(s.words);
        let off_param_resources = words.len() as u32;
        words.extend_from_slice(s.resources);

        // 12. Fixtures (for Scan pre-pass).
        let off_fixtures = words.len() as u32;
        for f in s.fixtures {
            words.push(f.offset);
            words.push(f.pixel_count);
        }

        if words.is_empty() {
            words.push(0);
        }

        let max_scans = s.programs.iter().map(|p| p.scans).max().unwrap_or(0);
        let root_buffer = show.root().map_or(0, |n| n.buffer);
        let buffer_count = meta.buffers.max(1);

        let offsets = GpuShowOffsets {
            plan_pixels,
            batch_frames: 1,
            buffer_stride: plan_pixels * 3,
            fixture_count: s.fixtures.len() as u32,
            off_positions,
            off_target_pixels,
            off_colors,
            off_values,
            off_arrays,
            off_curves,
            off_curve_points,
            off_curve_areas,
            off_curve_slopes,
            off_crossings,
            off_gradients,
            off_gradient_stops,
            off_marks,
            off_mark_ticks,
            off_audio_tracks,
            off_audio_samples,
            off_fonts,
            off_glyphs,
            off_glyph_coverage,
            off_images,
            off_image_pixels,
            off_program_resources,
            off_param_words,
            off_param_resources,
            off_fixtures,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };

        GpuStaticData {
            offsets,
            words,
            plan_pixels,
            buffer_count,
            root_buffer,
            max_scans,
            fixture_count: s.fixtures.len() as u32,
            target_ranges,
            target_segments,
        }
    }

    /// Build a flat GPU output-packing plan using each output's native packed
    /// offset (matching [`Self::output_frames`]).
    pub fn gpu_native_output_plan(&self) -> GpuOutputPlan {
        let offsets: Vec<Option<u32>> = self.outputs().iter().map(|o| Some(o.offset)).collect();
        self.gpu_output_plan(&offsets, self.output_bytes() as u32)
    }

    /// Build a flat GPU output-packing plan placing each prepared output `i`
    /// at byte offset `output_offsets[i]` (skipping `None`) inside a
    /// `channels`-byte frame.
    pub fn gpu_output_plan(&self, output_offsets: &[Option<u32>], channels: u32) -> GpuOutputPlan {
        const LOOKUP_NONE: u32 = 4095;
        let show = self.show();
        let s = &show.s;
        let frame_words = channels.div_ceil(4);
        let mut slots = vec![GpuOutputSlot::EMPTY; (frame_words as usize) * 4];

        for route in s.routes {
            let Some(&Some(base_offset)) = output_offsets.get(route.output as usize) else {
                continue;
            };
            let first = route.first;
            let len = route.end.saturating_sub(first);
            let reverse = (route.flags & format::ROUTE_REVERSE) != 0;
            let dither = u32::from((route.flags & format::ROUTE_DITHER) != 0);
            let lookup_idx = if route.lookup == NONE {
                LOOKUP_NONE
            } else {
                route.lookup & 0xfff
            };
            let palette_idx = if route.encoding == format::ENCODING_CHANNELS {
                route.palette & 0xfff
            } else {
                0
            };
            let chan_count = match route.encoding {
                format::ENCODING_RGBW => 4u32,
                format::ENCODING_CHANNELS => s.palettes[route.palette as usize].count,
                _ => 3u32,
            };
            let route_start = base_offset + route.start_slot;
            for idx in 0..len {
                let pixel = if reverse {
                    route.end - 1 - idx
                } else {
                    first + idx
                };
                // Temporal dither phase matches `patch.rs:44`:
                // `first.wrapping_add(index).wrapping_mul(5) & 7`.
                let dither_phase = (first.wrapping_add(idx).wrapping_mul(5)) & 7;
                for c in 0..chan_count {
                    let ch = match route.encoding {
                        format::ENCODING_RGB | format::ENCODING_RGBW => {
                            u32::from(route.order[c as usize])
                        }
                        _ => c,
                    };
                    let meta = (route.encoding & 3)
                        | ((ch & 3) << 2)
                        | (dither << 4)
                        | (dither_phase << 5)
                        | (lookup_idx << 8)
                        | (palette_idx << 20);
                    let slot_pos = (route_start + idx * chan_count + c) as usize;
                    if slot_pos < slots.len() {
                        slots[slot_pos] = GpuOutputSlot { pixel, meta };
                    }
                }
            }
        }

        let mut lookups = Vec::with_capacity(s.lookups.len() * 256);
        for l in s.lookups {
            for &v in &l.table {
                lookups.push(u32::from(v));
            }
        }
        if lookups.is_empty() {
            lookups.push(0);
        }

        let mut palettes = Vec::with_capacity(s.palettes.len() * 4);
        for p in s.palettes {
            palettes.extend_from_slice(&p.colors);
        }
        if palettes.is_empty() {
            palettes.push(0);
        }

        if slots.is_empty() {
            slots.push(GpuOutputSlot::EMPTY);
        }

        GpuOutputPlan {
            channels,
            frame_words,
            slots,
            lookups,
            palettes,
        }
    }
}

/// Fixed 1-second time-bucket index for a static sequence layer, avoiding
/// linear scans past long background clips in `layer_ends`.
struct LayerTimeIndex {
    /// Start offset into `clips` for each 1-second bucket (length `buckets + 1`).
    offsets: Vec<u32>,
    /// Flat clip IDs active during each 1-second bucket.
    clips: Vec<u32>,
}

const LAYER_BUCKET_TICKS: u32 = 1_000_000;

impl LayerTimeIndex {
    fn build(order: &[u32], clips_sec: &[format::Clip], duration_ticks: u32) -> Self {
        let num_buckets = (duration_ticks / LAYER_BUCKET_TICKS) as usize + 1;
        let mut counts = vec![0u32; num_buckets];
        for &clip_id in order {
            let c = &clips_sec[clip_id as usize];
            if c.duration == 0 || c.start >= duration_ticks {
                continue;
            }
            let end = c.start.saturating_add(c.duration).min(duration_ticks);
            let b0 = (c.start / LAYER_BUCKET_TICKS) as usize;
            let b1 = (end.saturating_sub(1) / LAYER_BUCKET_TICKS) as usize;
            for count in &mut counts[b0..=b1] {
                *count += 1;
            }
        }
        let mut offsets = Vec::with_capacity(num_buckets + 1);
        let mut total = 0u32;
        for &c in &counts {
            offsets.push(total);
            total += c;
        }
        offsets.push(total);
        let mut cursor = offsets[..num_buckets].to_vec();
        let mut clips = vec![0u32; total as usize];
        for &clip_id in order {
            let c = &clips_sec[clip_id as usize];
            if c.duration == 0 || c.start >= duration_ticks {
                continue;
            }
            let end = c.start.saturating_add(c.duration).min(duration_ticks);
            let b0 = (c.start / LAYER_BUCKET_TICKS) as usize;
            let b1 = (end.saturating_sub(1) / LAYER_BUCKET_TICKS) as usize;
            for b in b0..=b1 {
                clips[cursor[b] as usize] = clip_id;
                cursor[b] += 1;
            }
        }
        Self { offsets, clips }
    }

    #[inline]
    fn bucket(&self, ticks: u32) -> &[u32] {
        let b = (ticks / LAYER_BUCKET_TICKS) as usize;
        if b + 1 >= self.offsets.len() {
            return &[];
        }
        let start = self.offsets[b] as usize;
        let end = self.offsets[b + 1] as usize;
        &self.clips[start..end]
    }
}

struct GpuConsole {
    buffer: Box<[u32]>,
    router: Router,
}

impl GpuConsole {
    fn new(data: &GpuShowData) -> Self {
        let mut buffer = vec![0u32; data.layout.words()].into_boxed_slice();
        let show = data.show();
        let mut router = Router::new(show);
        crate::show::restart(show, &data.layout, &mut buffer, &mut router);
        Self { buffer, router }
    }
}

/// CPU timeline/graph dispatcher for batched multi-frame GPU execution.
///
/// Unlike the CPU strip VM, all program `query` + `target` + `body` evaluation
/// executes directly on the GPU in typed WGSL shaders.
pub struct GpuScheduler {
    data: GpuShowData,
    console: Option<GpuConsole>,
    program_info: Vec<GpuProgramInfo>,
    target_ranges: Vec<(u32, u32)>,
    target_segments: Vec<Vec<TargetSegment>>,
    /// Per-layer 1-second clip bucket indices (used for static sequence timelines).
    layer_indices: Vec<LayerTimeIndex>,
    /// Hazard-free topological wavefronts of node indices in `s.nodes`.
    waves: Vec<Vec<usize>>,
    /// Wave index for each node in `s.nodes`.
    wave_of: Vec<usize>,
    /// Number of downstream consumer nodes referencing each node in `s.nodes`.
    reader_count: Vec<usize>,
    /// Whether a node's output buffer must be zeroed on frames where it is black.
    needs_zero_when_black: Vec<bool>,
    /// Highest wave index that writes to each frame buffer slot (or `None`).
    buf_last_write_wave: Vec<Option<usize>>,
}

impl GpuScheduler {
    pub fn new(
        data: GpuShowData,
        static_data: &GpuStaticData,
        program_info: Vec<GpuProgramInfo>,
    ) -> Self {
        let show = data.show();
        let s = &show.s;
        let meta = show.meta();
        let is_console = !s.voices.is_empty() || meta.live_words > 0 || meta.collections > 0;
        let console = is_console.then(|| GpuConsole::new(&data));

        let num_nodes = s.nodes.len();
        let num_buffers = meta.buffers.max(1) as usize;
        let mut waves: Vec<Vec<usize>> = Vec::new();
        let mut wave_of: Vec<usize> = vec![0; num_nodes];
        let mut reader_count: Vec<usize> = vec![0; num_nodes];
        let mut needs_zero_when_black: Vec<bool> = vec![false; num_nodes];
        let mut buf_last_write_wave: Vec<Option<usize>> = vec![None; num_buffers];
        // Earliest wave where each frame buffer slot may be written without
        // causing a WAW or WAR hazard against any earlier node in `s.nodes`.
        let mut buf_next_free_wave: Vec<usize> = vec![0; num_buffers];

        for (i, node) in s.nodes.iter().enumerate() {
            let inputs = show.inputs(node);
            let out_buf = node.buffer as usize;
            let mut w = buf_next_free_wave[out_buf];
            for &inp in inputs {
                let inp_idx = inp as usize;
                reader_count[inp_idx] += 1;
                w = w.max(wave_of[inp_idx] + 1);
            }
            if node.kind == format::NODE_OPERATOR {
                let black_ports = show.black_ports(node);
                for (port, &inp) in inputs.iter().enumerate() {
                    if black_ports
                        .get(port)
                        .copied()
                        .unwrap_or(format::PORT_BLACK_RUN)
                        == format::PORT_BLACK_RUN
                    {
                        needs_zero_when_black[inp as usize] = true;
                    }
                }
            }
            while waves.len() <= w {
                waves.push(Vec::new());
            }
            waves[w].push(i);
            wave_of[i] = w;
            buf_next_free_wave[out_buf] = w + 1;
            for &inp in inputs {
                let ib = s.nodes[inp as usize].buffer as usize;
                buf_next_free_wave[ib] = buf_next_free_wave[ib].max(w + 1);
            }
            let slot = &mut buf_last_write_wave[out_buf];
            *slot = Some(slot.map_or(w, |prev| prev.max(w)));
        }

        let duration_ticks = show.duration().as_ticks();
        let layer_indices: Vec<LayerTimeIndex> = if is_console {
            Vec::new()
        } else {
            s.layers
                .iter()
                .map(|layer| {
                    let order = layer.clips.get(s.layer_order);
                    LayerTimeIndex::build(order, s.clips, duration_ticks)
                })
                .collect()
        };

        Self {
            data,
            console,
            program_info,
            target_ranges: static_data.target_ranges.clone(),
            target_segments: static_data.target_segments.clone(),
            layer_indices,
            waves,
            wave_of,
            reader_count,
            needs_zero_when_black,
            buf_last_write_wave,
        }
    }

    pub fn data(&self) -> &GpuShowData {
        &self.data
    }

    /// Reset any live console session state to time zero.
    pub fn restart(&mut self) {
        if let Some(console) = self.console.as_mut() {
            let show = self.data.show();
            crate::show::restart(
                show,
                &self.data.layout,
                &mut console.buffer,
                &mut console.router,
            );
        }
    }

    /// Route a live console event (MIDI/OSC/keyboard trigger) into the scheduler.
    pub fn apply(&mut self, event: donder_language::ConsoleEvent) {
        if let Some(console) = self.console.as_mut() {
            let show = self.data.show();
            crate::show::route(
                show,
                &self.data.layout,
                &mut console.buffer,
                &mut console.router,
                event,
            );
        }
    }

    /// Schedule `times.len()` frames into a compact sequence of grouped GPU passes.
    pub fn prepare_batch(&mut self, times: &[SampleTime]) -> GpuFrameBatch {
        let frame_count = times.len();
        let show = self.data.show();
        let s = &show.s;
        let meta = show.meta();
        let plan_pixels = meta.pixel_count;
        let num_nodes = s.nodes.len();
        let duration_ticks = show.duration().as_ticks();
        let frame_rate_bits = (show.frame_rate() as f32).to_bits();
        let show_duration_bits = sample_duration_seconds_f32(show.duration()).to_bits();
        let root_node_idx = meta.root;
        let root_buf = show.root().map_or(0, |n| n.buffer);

        let mut passes: Vec<GpuPass> = Vec::new();
        let mut dispatches: Vec<GpuDispatchItem> = Vec::new();
        let mut batch_words: Vec<u32> = Vec::new();
        let mut group_words = 0u32;

        if frame_count == 0 || plan_pixels == 0 {
            return GpuFrameBatch {
                frame_count: frame_count as u32,
                passes,
                dispatches,
                batch_words,
                group_words: 0,
                root_buffer: root_buf,
                all_black: true,
            };
        }

        if root_node_idx == NONE || show.root().is_none() {
            let start = dispatches.len() as u32;
            for fi in 0..frame_count {
                dispatches.push(GpuDispatchItem {
                    frame_idx: fi as u32,
                    pixel_count: plan_pixels,
                    out_buffer: root_buf,
                    ..GpuDispatchItem::default()
                });
            }
            passes.push(GpuPass::Clear {
                start,
                count: frame_count as u32,
            });
            return GpuFrameBatch {
                frame_count: frame_count as u32,
                passes,
                dispatches,
                batch_words,
                group_words: 0,
                root_buffer: root_buf,
                all_black: true,
            };
        }

        let mut node_is_black = vec![true; frame_count * num_nodes];
        let mut effective_buf = vec![0u32; frame_count * num_nodes];

        let plan_target = meta.plan_target as usize;
        let console_ws = self.console.as_mut().map(|console| {
            let last_time = times.last().copied().unwrap_or(SampleTime::from_ticks(0));
            crate::show::advance(
                show,
                &self.data.layout,
                &mut console.buffer,
                &mut console.router,
                last_time,
            )
            .into_workspace()
        });
        let (live_view, dyn_timing, dyn_order, dyn_ends) = match console_ws.as_ref() {
            Some(ws) => (
                LiveView {
                    tracks: ws.console.live_tracks,
                    ticks: ws.console.live_ticks,
                    values: ws.console.live,
                },
                ws.console.timing as &[crate::workspace::Timing],
                ws.console.layer_order as &[u32],
                ws.console.layer_ends as &[u32],
            ),
            None => (LiveView::default(), &[][..], s.layer_order, s.layer_ends),
        };
        let use_dyn_timing = !dyn_timing.is_empty();

        let live_values_base = batch_words.len() as u32;
        for &v in live_view.values {
            batch_words.push(v.to_bits());
        }
        let live_tracks_base = batch_words.len() as u32;
        for tr in live_view.tracks {
            batch_words.push(tr.start);
            batch_words.push(tr.len);
        }
        let live_ticks_base = batch_words.len() as u32;
        batch_words.extend_from_slice(live_view.ticks);

        let mut clear_items: Vec<GpuDispatchItem> = Vec::new();
        let mut fill_items: Vec<GpuDispatchItem> = Vec::new();
        let mut copy_items: Vec<GpuDispatchItem> = Vec::new();
        let mut mix_items: Vec<GpuDispatchItem> = Vec::new();
        let mut prog_buckets: Vec<(u32, Vec<GpuDispatchItem>)> = Vec::new();

        let wave_of = &self.wave_of;
        let reader_count = &self.reader_count;
        let buf_last_write_wave = &self.buf_last_write_wave;
        let can_alias_buf = |src_buf: u32, node_idx: usize| -> bool {
            let w = wave_of[node_idx];
            match buf_last_write_wave.get(src_buf as usize).copied().flatten() {
                Some(last_w) => last_w < w,
                None => true,
            }
        };
        let can_inplace_mix = |src_node: usize, src_buf: u32, mix_idx: usize| -> bool {
            reader_count[src_node] == 1 && can_alias_buf(src_buf, mix_idx)
        };

        for wave in &self.waves {
            clear_items.clear();
            fill_items.clear();
            copy_items.clear();
            mix_items.clear();
            prog_buckets.clear();

            let push_prog = |buckets: &mut Vec<(u32, Vec<GpuDispatchItem>)>,
                             prog: u32,
                             item: GpuDispatchItem| {
                if let Some((_, list)) = buckets.iter_mut().find(|(p, _)| *p == prog) {
                    list.push(item);
                } else {
                    buckets.push((prog, vec![item]));
                }
            };

            for &node_idx in wave {
                let node = &s.nodes[node_idx];
                let out_buf = node.buffer;
                let inputs = show.inputs(node);
                let need_zero = self.needs_zero_when_black[node_idx];

                match node.kind {
                    format::NODE_LAYER => {
                        let layer = &s.layers[node.layer as usize];
                        let order = layer.clips.get(if use_dyn_timing {
                            dyn_order
                        } else {
                            s.layer_order
                        });
                        let ends = layer.clips.get(if use_dyn_timing {
                            dyn_ends
                        } else {
                            s.layer_ends
                        });
                        let clip_timing = |clip_id: u32| -> (u32, u32) {
                            if use_dyn_timing {
                                let t = dyn_timing[clip_id as usize];
                                (t.start, t.duration)
                            } else {
                                let c = &s.clips[clip_id as usize];
                                (c.start, c.duration)
                            }
                        };
                        for (fi, &time) in times.iter().enumerate() {
                            let slot = fi * num_nodes + node_idx;
                            effective_buf[slot] = out_buf;
                            if layer.enabled == 0 || time.as_ticks() >= duration_ticks {
                                node_is_black[slot] = true;
                                if need_zero {
                                    clear_items.push(GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        pixel_count: plan_pixels,
                                        out_buffer: out_buf,
                                        ..GpuDispatchItem::default()
                                    });
                                }
                                continue;
                            }
                            let ticks = time.as_ticks();
                            let candidates: &[u32] = if use_dyn_timing {
                                let first = ends.partition_point(|&end| end <= ticks);
                                let last = first
                                    + order[first..]
                                        .partition_point(|&clip| clip_timing(clip).0 <= ticks);
                                &order[first..last]
                            } else {
                                self.layer_indices[node.layer as usize].bucket(ticks)
                            };
                            let mut any_nonblack = false;
                            for &clip_id in candidates {
                                let clip = &s.clips[clip_id as usize];
                                let (clip_start, clip_duration) = clip_timing(clip_id);
                                if ticks < clip_start || ticks - clip_start >= clip_duration {
                                    continue;
                                }
                                let prog_idx = clip.program as usize;
                                let program = show.program(clip.program);
                                let info = self.program_info[prog_idx];
                                let reads_target = program.flag(format::PROGRAM_READS_TARGET)
                                    || info.group_slots > 0;
                                let param_set = &s.param_sets[clip.params as usize];
                                let prog_rec = program.record;
                                let time_bits = sample_duration_seconds_f32(
                                    SampleDuration::from_ticks(ticks - clip_start),
                                )
                                .to_bits();
                                let duration_bits = sample_duration_seconds_f32(
                                    SampleDuration::from_ticks(clip_duration),
                                )
                                .to_bits();
                                let origin_bits = sample_duration_seconds_f32(
                                    SampleDuration::from_ticks(clip_start),
                                )
                                .to_bits();

                                if reads_target {
                                    for seg in &self.target_segments[clip.target as usize] {
                                        if seg.len == 0 {
                                            continue;
                                        }
                                        push_prog(
                                            &mut prog_buckets,
                                            clip.program,
                                            GpuDispatchItem {
                                                frame_idx: fi as u32,
                                                target_start: seg.start,
                                                pixel_count: seg.len,
                                                out_buffer: out_buf,
                                                compose_mode: 1,
                                                param_words_base: param_set.words.start,
                                                param_res_base: param_set.resources.start,
                                                prog_res_base: prog_rec.resources.start,
                                                scan_base: 0,
                                                group_base: 0,
                                                time_bits,
                                                duration_bits,
                                                origin_bits,
                                                frame_rate_bits,
                                                target_pixel_count: seg.pixel_count as u32,
                                                origin_ticks: clip_start,
                                                extent_min_x: seg.extent.min[0].to_bits(),
                                                extent_min_y: seg.extent.min[1].to_bits(),
                                                extent_min_z: seg.extent.min[2].to_bits(),
                                                extent_max_x: seg.extent.max[0].to_bits(),
                                                extent_max_y: seg.extent.max[1].to_bits(),
                                                extent_max_z: seg.extent.max[2].to_bits(),
                                                extent_members: seg.extent.members as u32,
                                                extent_strands: seg.extent.strands as u32,
                                                extent_strand_length: seg.extent.strand_length
                                                    as u32,
                                                live_values_base,
                                                live_tracks_base,
                                                live_ticks_base,
                                                in_buffers: [0; 4],
                                            },
                                        );
                                        any_nonblack = true;
                                    }
                                } else {
                                    let (t_start, t_len) = self.target_ranges[clip.target as usize];
                                    if t_len == 0 {
                                        continue;
                                    }
                                    let seg0 = self.target_segments[clip.target as usize]
                                        .first()
                                        .copied()
                                        .unwrap_or(TargetSegment {
                                            start: t_start,
                                            len: t_len,
                                            pixel_count: t_len as usize,
                                            extent: Extent::default(),
                                        });
                                    push_prog(
                                        &mut prog_buckets,
                                        clip.program,
                                        GpuDispatchItem {
                                            frame_idx: fi as u32,
                                            target_start: t_start,
                                            pixel_count: t_len,
                                            out_buffer: out_buf,
                                            compose_mode: 1,
                                            param_words_base: param_set.words.start,
                                            param_res_base: param_set.resources.start,
                                            prog_res_base: prog_rec.resources.start,
                                            scan_base: 0,
                                            group_base: 0,
                                            time_bits,
                                            duration_bits,
                                            origin_bits,
                                            frame_rate_bits,
                                            target_pixel_count: seg0.pixel_count as u32,
                                            origin_ticks: clip_start,
                                            extent_min_x: seg0.extent.min[0].to_bits(),
                                            extent_min_y: seg0.extent.min[1].to_bits(),
                                            extent_min_z: seg0.extent.min[2].to_bits(),
                                            extent_max_x: seg0.extent.max[0].to_bits(),
                                            extent_max_y: seg0.extent.max[1].to_bits(),
                                            extent_max_z: seg0.extent.max[2].to_bits(),
                                            extent_members: seg0.extent.members as u32,
                                            extent_strands: seg0.extent.strands as u32,
                                            extent_strand_length: seg0.extent.strand_length as u32,
                                            live_values_base,
                                            live_tracks_base,
                                            live_ticks_base,
                                            in_buffers: [0; 4],
                                        },
                                    );
                                    any_nonblack = true;
                                }
                            }
                            if any_nonblack || need_zero {
                                clear_items.push(GpuDispatchItem {
                                    frame_idx: fi as u32,
                                    pixel_count: plan_pixels,
                                    out_buffer: out_buf,
                                    ..GpuDispatchItem::default()
                                });
                            }
                            node_is_black[slot] = !any_nonblack;
                        }
                    }
                    format::NODE_OPERATOR => {
                        let black_ports = show.black_ports(node);
                        let prog_idx = node.program as usize;
                        let program = show.program(node.program);
                        let info = self.program_info[prog_idx];
                        let reads_target =
                            program.flag(format::PROGRAM_READS_TARGET) || info.group_slots > 0;
                        let param_set = &s.param_sets[node.params as usize];
                        let prog_rec = program.record;
                        let (plan_start, plan_len) = self.target_ranges[plan_target];

                        for (fi, &time) in times.iter().enumerate() {
                            let slot = fi * num_nodes + node_idx;
                            if time.as_ticks() >= duration_ticks {
                                effective_buf[slot] = out_buf;
                                node_is_black[slot] = true;
                                if need_zero {
                                    clear_items.push(GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        pixel_count: plan_pixels,
                                        out_buffer: out_buf,
                                        ..GpuDispatchItem::default()
                                    });
                                }
                                continue;
                            }
                            let inputs_black = inputs
                                .iter()
                                .all(|&inp| node_is_black[fi * num_nodes + inp as usize]);
                            if inputs_black && node.black_inputs != NONE {
                                let col = s.colors[node.black_inputs as usize];
                                effective_buf[slot] = out_buf;
                                if col == Color::BLACK {
                                    node_is_black[slot] = true;
                                    if need_zero {
                                        clear_items.push(GpuDispatchItem {
                                            frame_idx: fi as u32,
                                            pixel_count: plan_pixels,
                                            out_buffer: out_buf,
                                            ..GpuDispatchItem::default()
                                        });
                                    }
                                } else {
                                    fill_items.push(GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        target_start: plan_start,
                                        pixel_count: plan_len,
                                        out_buffer: out_buf,
                                        compose_mode: 0,
                                        in_buffers: [
                                            col.red.to_bits(),
                                            col.green.to_bits(),
                                            col.blue.to_bits(),
                                            0,
                                        ],
                                        ..GpuDispatchItem::default()
                                    });
                                    node_is_black[slot] = false;
                                }
                                continue;
                            }
                            let mut bypassed = None;
                            for (port, &action) in black_ports.iter().enumerate() {
                                if action != format::PORT_BLACK_RUN
                                    && node_is_black[fi * num_nodes + inputs[port] as usize]
                                {
                                    bypassed = Some(action);
                                    break;
                                }
                            }
                            if let Some(action) = bypassed {
                                if action == format::PORT_BLACK_ZERO {
                                    effective_buf[slot] = out_buf;
                                    node_is_black[slot] = true;
                                    if need_zero {
                                        clear_items.push(GpuDispatchItem {
                                            frame_idx: fi as u32,
                                            pixel_count: plan_pixels,
                                            out_buffer: out_buf,
                                            ..GpuDispatchItem::default()
                                        });
                                    }
                                } else {
                                    let src_node = inputs[action as usize] as usize;
                                    let src_slot = fi * num_nodes + src_node;
                                    let src_buf = effective_buf[src_slot];
                                    let src_black = node_is_black[src_slot];
                                    node_is_black[slot] = src_black;
                                    if src_black {
                                        effective_buf[slot] = out_buf;
                                        if need_zero {
                                            clear_items.push(GpuDispatchItem {
                                                frame_idx: fi as u32,
                                                pixel_count: plan_pixels,
                                                out_buffer: out_buf,
                                                ..GpuDispatchItem::default()
                                            });
                                        }
                                    } else if can_alias_buf(src_buf, node_idx) {
                                        effective_buf[slot] = src_buf;
                                    } else {
                                        effective_buf[slot] = out_buf;
                                        copy_items.push(GpuDispatchItem {
                                            frame_idx: fi as u32,
                                            pixel_count: plan_pixels,
                                            out_buffer: out_buf,
                                            in_buffers: [src_buf, 0, 0, 0],
                                            ..GpuDispatchItem::default()
                                        });
                                    }
                                }
                                continue;
                            }

                            effective_buf[slot] = out_buf;
                            node_is_black[slot] = false;
                            let mut in_buffers = [0u32; 4];
                            if inputs.len() <= 4 {
                                for (i, &inp) in inputs.iter().enumerate() {
                                    in_buffers[i] = effective_buf[fi * num_nodes + inp as usize];
                                }
                            } else {
                                in_buffers[0] = batch_words.len() as u32;
                                for &inp in inputs {
                                    batch_words.push(effective_buf[fi * num_nodes + inp as usize]);
                                }
                            }

                            let time_bits = sample_duration_seconds_f32(
                                SampleDuration::from_ticks(time.as_ticks()),
                            )
                            .to_bits();
                            let scan_base = (fi as u32) * plan_pixels * 3;

                            if reads_target {
                                for seg in &self.target_segments[plan_target] {
                                    if seg.len == 0 {
                                        continue;
                                    }
                                    push_prog(
                                        &mut prog_buckets,
                                        node.program,
                                        GpuDispatchItem {
                                            frame_idx: fi as u32,
                                            target_start: seg.start,
                                            pixel_count: seg.len,
                                            out_buffer: out_buf,
                                            compose_mode: 0,
                                            param_words_base: param_set.words.start,
                                            param_res_base: param_set.resources.start,
                                            prog_res_base: prog_rec.resources.start,
                                            scan_base,
                                            group_base: 0,
                                            time_bits,
                                            duration_bits: show_duration_bits,
                                            origin_bits: 0.0f32.to_bits(),
                                            frame_rate_bits,
                                            target_pixel_count: seg.pixel_count as u32,
                                            origin_ticks: 0,
                                            extent_min_x: seg.extent.min[0].to_bits(),
                                            extent_min_y: seg.extent.min[1].to_bits(),
                                            extent_min_z: seg.extent.min[2].to_bits(),
                                            extent_max_x: seg.extent.max[0].to_bits(),
                                            extent_max_y: seg.extent.max[1].to_bits(),
                                            extent_max_z: seg.extent.max[2].to_bits(),
                                            extent_members: seg.extent.members as u32,
                                            extent_strands: seg.extent.strands as u32,
                                            extent_strand_length: seg.extent.strand_length as u32,
                                            live_values_base,
                                            live_tracks_base,
                                            live_ticks_base,
                                            in_buffers,
                                        },
                                    );
                                }
                            } else {
                                let seg0 = self.target_segments[plan_target]
                                    .first()
                                    .copied()
                                    .unwrap_or(TargetSegment {
                                        start: plan_start,
                                        len: plan_len,
                                        pixel_count: plan_len as usize,
                                        extent: Extent::default(),
                                    });
                                push_prog(
                                    &mut prog_buckets,
                                    node.program,
                                    GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        target_start: plan_start,
                                        pixel_count: plan_len,
                                        out_buffer: out_buf,
                                        compose_mode: 0,
                                        param_words_base: param_set.words.start,
                                        param_res_base: param_set.resources.start,
                                        prog_res_base: prog_rec.resources.start,
                                        scan_base,
                                        group_base: 0,
                                        time_bits,
                                        duration_bits: show_duration_bits,
                                        origin_bits: 0.0f32.to_bits(),
                                        frame_rate_bits,
                                        target_pixel_count: seg0.pixel_count as u32,
                                        origin_ticks: 0,
                                        extent_min_x: seg0.extent.min[0].to_bits(),
                                        extent_min_y: seg0.extent.min[1].to_bits(),
                                        extent_min_z: seg0.extent.min[2].to_bits(),
                                        extent_max_x: seg0.extent.max[0].to_bits(),
                                        extent_max_y: seg0.extent.max[1].to_bits(),
                                        extent_max_z: seg0.extent.max[2].to_bits(),
                                        extent_members: seg0.extent.members as u32,
                                        extent_strands: seg0.extent.strands as u32,
                                        extent_strand_length: seg0.extent.strand_length as u32,
                                        live_values_base,
                                        live_tracks_base,
                                        live_ticks_base,
                                        in_buffers,
                                    },
                                );
                            }
                        }
                    }
                    _ => {
                        let mut live_srcs: Vec<(usize, u32)> = Vec::with_capacity(inputs.len());
                        for (fi, &time) in times.iter().enumerate() {
                            let slot = fi * num_nodes + node_idx;
                            if time.as_ticks() >= duration_ticks {
                                effective_buf[slot] = out_buf;
                                node_is_black[slot] = true;
                                if need_zero {
                                    clear_items.push(GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        pixel_count: plan_pixels,
                                        out_buffer: out_buf,
                                        ..GpuDispatchItem::default()
                                    });
                                }
                                continue;
                            }
                            live_srcs.clear();
                            for &inp in inputs {
                                let inp_idx = inp as usize;
                                let inp_slot = fi * num_nodes + inp_idx;
                                if !node_is_black[inp_slot] {
                                    let b = effective_buf[inp_slot];
                                    if !live_srcs.iter().any(|&(_, eb)| eb == b) {
                                        live_srcs.push((inp_idx, b));
                                    }
                                }
                            }
                            match live_srcs.as_slice() {
                                [] => {
                                    effective_buf[slot] = out_buf;
                                    node_is_black[slot] = true;
                                    if need_zero {
                                        clear_items.push(GpuDispatchItem {
                                            frame_idx: fi as u32,
                                            pixel_count: plan_pixels,
                                            out_buffer: out_buf,
                                            ..GpuDispatchItem::default()
                                        });
                                    }
                                }
                                &[(_, only)] => {
                                    node_is_black[slot] = false;
                                    if can_alias_buf(only, node_idx) {
                                        effective_buf[slot] = only;
                                    } else {
                                        effective_buf[slot] = out_buf;
                                        copy_items.push(GpuDispatchItem {
                                            frame_idx: fi as u32,
                                            pixel_count: plan_pixels,
                                            out_buffer: out_buf,
                                            in_buffers: [only, 0, 0, 0],
                                            ..GpuDispatchItem::default()
                                        });
                                    }
                                }
                                many => {
                                    node_is_black[slot] = false;
                                    // Prefer in-place `MixMax` into a single-consumer input buffer
                                    // to avoid a full-frame `Copy` pass and barrier.
                                    let inplace = many.iter().find_map(|&(src_node, buf)| {
                                        (buf == s.nodes[src_node].buffer
                                            && can_inplace_mix(src_node, buf, node_idx))
                                        .then_some(buf)
                                    });
                                    if let Some(dst_buf) = inplace {
                                        effective_buf[slot] = dst_buf;
                                        for &(_, src) in many {
                                            if src != dst_buf {
                                                mix_items.push(GpuDispatchItem {
                                                    frame_idx: fi as u32,
                                                    pixel_count: plan_pixels,
                                                    out_buffer: dst_buf,
                                                    compose_mode: 1,
                                                    in_buffers: [src, 0, 0, 0],
                                                    ..GpuDispatchItem::default()
                                                });
                                            }
                                        }
                                    } else {
                                        effective_buf[slot] = out_buf;
                                        let first = many[0].1;
                                        copy_items.push(GpuDispatchItem {
                                            frame_idx: fi as u32,
                                            pixel_count: plan_pixels,
                                            out_buffer: out_buf,
                                            in_buffers: [first, 0, 0, 0],
                                            ..GpuDispatchItem::default()
                                        });
                                        for &(_, src) in &many[1..] {
                                            mix_items.push(GpuDispatchItem {
                                                frame_idx: fi as u32,
                                                pixel_count: plan_pixels,
                                                out_buffer: out_buf,
                                                compose_mode: 1,
                                                in_buffers: [src, 0, 0, 0],
                                                ..GpuDispatchItem::default()
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let has_clear = !clear_items.is_empty();
            let has_copy = !copy_items.is_empty();
            let has_work = !prog_buckets.is_empty() || !fill_items.is_empty();
            let has_mix = !mix_items.is_empty();
            if !(has_clear || has_copy || has_work || has_mix) {
                continue;
            }

            if !passes.is_empty() {
                passes.push(GpuPass::Barrier);
            }
            if has_clear {
                let start = dispatches.len() as u32;
                let count = clear_items.len() as u32;
                dispatches.append(&mut clear_items);
                passes.push(GpuPass::Clear { start, count });
            }
            if has_copy {
                let start = dispatches.len() as u32;
                let count = copy_items.len() as u32;
                dispatches.append(&mut copy_items);
                passes.push(GpuPass::Copy { start, count });
            }
            if (has_clear || has_copy) && (has_work || has_mix) {
                passes.push(GpuPass::Barrier);
            }

            type SizeBucket = (u32, u32, u32);
            let mut group_passes: Vec<(u32, u32, u32)> = Vec::new();
            let mut scan_passes: Vec<(u32, u32, u32)> = Vec::new();
            let mut sorted_progs: Vec<(u32, Vec<SizeBucket>)> =
                Vec::with_capacity(prog_buckets.len());

            for (prog, mut items) in prog_buckets.drain(..) {
                let info = self.program_info[prog as usize];
                items.sort_unstable_by_key(|d| d.pixel_count);
                if info.group_slots > 0 {
                    for item in &mut items {
                        item.group_base = group_words;
                        group_words += info.group_slots;
                    }
                }
                let all_start = dispatches.len() as u32;
                let all_count = items.len() as u32;
                let mut sub_buckets = Vec::new();
                let mut i = 0;
                while i < items.len() {
                    let base_wg = items[i].pixel_count.div_ceil(64).max(1);
                    let limit_wg = base_wg.saturating_mul(2);
                    let mut j = i + 1;
                    while j < items.len() && items[j].pixel_count.div_ceil(64).max(1) <= limit_wg {
                        j += 1;
                    }
                    let start = dispatches.len() as u32;
                    let count = (j - i) as u32;
                    let max_pixels = items[j - 1].pixel_count;
                    dispatches.extend_from_slice(&items[i..j]);
                    sub_buckets.push((start, count, max_pixels));
                    i = j;
                }
                if info.group_slots > 0 {
                    group_passes.push((prog, all_start, all_count));
                }
                if info.has_scans {
                    scan_passes.push((prog, all_start, all_count));
                }
                sorted_progs.push((prog, sub_buckets));
            }
            if !group_passes.is_empty() {
                for (program, start, count) in group_passes {
                    passes.push(GpuPass::GroupReduce {
                        program,
                        start,
                        count,
                    });
                }
                passes.push(GpuPass::Barrier);
            }
            if !scan_passes.is_empty() {
                for (program, start, count) in scan_passes {
                    passes.push(GpuPass::Scan {
                        program,
                        start,
                        count,
                    });
                }
                passes.push(GpuPass::Barrier);
            }
            for (prog, sub_buckets) in sorted_progs {
                for (start, count, max_pixels) in sub_buckets {
                    passes.push(GpuPass::Program {
                        program: prog,
                        start,
                        count,
                        max_pixels,
                    });
                }
            }
            if !fill_items.is_empty() {
                fill_items.sort_unstable_by_key(|d| d.pixel_count);
                let mut i = 0;
                while i < fill_items.len() {
                    let base_wg = fill_items[i].pixel_count.div_ceil(64).max(1);
                    let limit_wg = base_wg.saturating_mul(2);
                    let mut j = i + 1;
                    while j < fill_items.len()
                        && fill_items[j].pixel_count.div_ceil(64).max(1) <= limit_wg
                    {
                        j += 1;
                    }
                    let start = dispatches.len() as u32;
                    let count = (j - i) as u32;
                    let max_pixels = fill_items[j - 1].pixel_count;
                    dispatches.extend_from_slice(&fill_items[i..j]);
                    passes.push(GpuPass::Fill {
                        start,
                        count,
                        max_pixels,
                    });
                    i = j;
                }
                fill_items.clear();
            }
            if has_mix {
                let start = dispatches.len() as u32;
                let count = mix_items.len() as u32;
                dispatches.append(&mut mix_items);
                passes.push(GpuPass::MixMax { start, count });
            }
        }

        // Resolve the batch's final root buffer: if every non-black frame landed
        // in the same aliased buffer `B`, read `B` directly with zero copies.
        let root_idx = root_node_idx as usize;
        let all_black = (0..frame_count).all(|fi| node_is_black[fi * num_nodes + root_idx]);
        let mut common_buf: Option<u32> = None;
        let mut uniform_root = true;
        for fi in 0..frame_count {
            let slot = fi * num_nodes + root_idx;
            if !node_is_black[slot] {
                let b = effective_buf[slot];
                match common_buf {
                    None => common_buf = Some(b),
                    Some(prev) if prev == b => {}
                    Some(_) => {
                        uniform_root = false;
                        break;
                    }
                }
            }
        }
        let batch_root_buffer = if uniform_root {
            common_buf.unwrap_or(root_buf)
        } else {
            root_buf
        };

        clear_items.clear();
        copy_items.clear();
        for fi in 0..frame_count {
            let slot = fi * num_nodes + root_idx;
            if node_is_black[slot] {
                clear_items.push(GpuDispatchItem {
                    frame_idx: fi as u32,
                    pixel_count: plan_pixels,
                    out_buffer: batch_root_buffer,
                    ..GpuDispatchItem::default()
                });
            } else {
                let b = effective_buf[slot];
                if b != batch_root_buffer {
                    copy_items.push(GpuDispatchItem {
                        frame_idx: fi as u32,
                        pixel_count: plan_pixels,
                        out_buffer: batch_root_buffer,
                        in_buffers: [b, 0, 0, 0],
                        ..GpuDispatchItem::default()
                    });
                }
            }
        }
        if !clear_items.is_empty() || !copy_items.is_empty() {
            if !passes.is_empty() {
                passes.push(GpuPass::Barrier);
            }
            if !clear_items.is_empty() {
                let start = dispatches.len() as u32;
                let count = clear_items.len() as u32;
                dispatches.append(&mut clear_items);
                passes.push(GpuPass::Clear { start, count });
            }
            if !copy_items.is_empty() {
                let start = dispatches.len() as u32;
                let count = copy_items.len() as u32;
                dispatches.append(&mut copy_items);
                passes.push(GpuPass::Copy { start, count });
            }
        }

        if batch_words.is_empty() {
            batch_words.push(0);
        }

        GpuFrameBatch {
            frame_count: frame_count as u32,
            passes,
            dispatches,
            batch_words,
            group_words,
            root_buffer: batch_root_buffer,
            all_black,
        }
    }
}
