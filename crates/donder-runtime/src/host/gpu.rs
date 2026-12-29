//! Host-only GPU execution bridge over [`PreparedShow`].
//!
//! Exposes a read-only static upload layout (`GpuStaticData`), program
//! descriptors (`GpuProgramDesc`), and a batched CPU stage-0..3 scheduler
//! (`GpuScheduler`) that runs timeline lookup, black-input/port bypasses, and
//! scalar `query`/`target` bytecode across `F` frames at once, producing
//! grouped GPU compute passes with zero duplication of `PreparedShow` semantics.
use crate::arena::{Carve, Size};
use crate::dsl::{Bound, Extent, NoSignals, QueryBypass, RunContext, Strip, StripSlots};
use crate::format::{self, NONE};
use crate::resources::{LiveView, ParamsView};
use crate::show::PreparedShow;
use crate::targets::TargetView;
use alloc::{vec, vec::Vec};
use bytemuck::{Pod, Zeroable};
use donder_language::{
    time::{SampleDuration, SampleTime},
    values::Color,
    vm::{InstructionWord, Scratch, Slot},
};

/// Program bytecode & register layout view used by `donder-compiler`'s WGSL emitter.
#[derive(Clone, Copy, Debug)]
pub struct GpuProgramDesc<'a> {
    pub code: &'a [InstructionWord],
    pub query_end: u32,
    pub target_end: u32,
    pub result: Slot,
    pub scalars: Scratch,
    pub rows: Scratch,
    pub scans: u32,
    pub inputs: u32,
    pub flags: u32,
}

impl GpuProgramDesc<'_> {
    pub fn reads_target(&self) -> bool {
        self.flags & format::PROGRAM_READS_TARGET != 0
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
/// 16 `u32`s = 64 bytes.
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
#[repr(C)]
pub struct GpuDispatchItem {
    pub frame_idx: u32,
    pub target_start: u32,
    pub pixel_count: u32,
    pub out_buffer: u32,
    /// `0` = overwrite store (operators / clear / copy), `1` = atomicMax (layer clips / mix).
    pub compose_mode: u32,
    pub scalar_base: u32,
    pub flag_base: u32,
    pub table_base: u32,
    pub param_words_base: u32,
    pub param_res_base: u32,
    pub prog_res_base: u32,
    pub scan_base: u32,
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
    /// True when every frame's root buffer is provably all-black.
    pub all_black: bool,
}

/// Per-program table rows computed in `query`/`target` via `Tabulate`.
#[derive(Clone, Debug, Default)]
pub struct GpuProgramTables {
    pub word_rows: Vec<u16>,
    pub flag_rows: Vec<u16>,
    pub has_scans: bool,
}

fn push_bytes_as_u32(words: &mut Vec<u32>, bytes: &[u8]) {
    let (chunks, rem) = bytes.as_chunks::<4>();
    for ch in chunks {
        words.push(u32::from_le_bytes(*ch));
    }
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        tail[..rem.len()].copy_from_slice(rem);
        words.push(u32::from_le_bytes(tail));
    }
}

impl PreparedShow {
    /// Number of deduplicated programs in this prepared show.
    pub fn gpu_program_count(&self) -> usize {
        self.show().s.programs.len()
    }

    /// Read-only bytecode & register layout descriptor for program `index`.
    pub fn gpu_program(&self, index: usize) -> GpuProgramDesc<'_> {
        let show = self.show();
        let pv = show.program(index as u32);
        let r = pv.record;
        GpuProgramDesc {
            code: pv.code,
            query_end: r.query_end,
            target_end: r.target_end,
            result: Slot::from_bits(r.result as u16),
            scalars: r.scalars,
            rows: r.rows,
            scans: r.scans,
            inputs: r.inputs,
            flags: r.flags,
        }
    }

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

        // 7. Marks.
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
            let origin_secs = donder_language::time::sample_duration_seconds_f32(
                SampleDuration::from_ticks(tr.origin),
            );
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
    /// offset (matching [`PreparedShow::pack_outputs`] / [`PreparedShow::output_frames`]).
    pub fn gpu_native_output_plan(&self) -> GpuOutputPlan {
        let offsets: Vec<Option<u32>> = self.outputs().iter().map(|o| Some(o.offset)).collect();
        self.gpu_output_plan(&offsets, self.output_bytes() as u32)
    }

    /// Build a flat GPU output-packing plan placing each prepared output `i`
    /// at byte offset `output_offsets[i]` (skipping `None`) inside a
    /// `channels`-byte frame.
    pub fn gpu_output_plan(&self, output_offsets: &[Option<u32>], channels: u32) -> GpuOutputPlan {
        const LOOKUP_NONE: u32 = 0xfff;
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

/// CPU stage-0..3 scheduler for batched multi-frame GPU execution.
pub struct GpuScheduler {
    prepared: PreparedShow,
    console: Option<crate::ShowPlayback>,
    program_tables: Vec<GpuProgramTables>,
    target_ranges: Vec<(u32, u32)>,
    target_segments: Vec<Vec<TargetSegment>>,
    strip_slots: StripSlots,
    scratch_buf: Vec<u32>,
}

impl GpuScheduler {
    pub fn new(
        prepared: PreparedShow,
        static_data: &GpuStaticData,
        program_tables: Vec<GpuProgramTables>,
    ) -> Self {
        let show = prepared.show();
        let meta = show.meta();
        let is_console = !show.s.voices.is_empty() || meta.live_words > 0 || meta.collections > 0;
        let mut strip_slots = StripSlots::default();
        for p in show.s.programs {
            strip_slots.include_record(p);
        }
        let mut size = Size::default();
        strip_slots.size(&mut size);
        let scratch_buf = vec![0u32; size.bytes.div_ceil(4).max(1)];
        let console = is_console.then(|| prepared.clone().into_playback());
        Self {
            prepared,
            console,
            program_tables,
            target_ranges: static_data.target_ranges.clone(),
            target_segments: static_data.target_segments.clone(),
            strip_slots,
            scratch_buf,
        }
    }

    pub fn prepared(&self) -> &PreparedShow {
        &self.prepared
    }

    /// Reset any live console session state to time zero.
    pub fn restart(&mut self) {
        if let Some(console) = self.console.as_mut() {
            console.restart();
        }
    }

    /// Route a live console event (MIDI/OSC/keyboard trigger) into the scheduler.
    pub fn apply(&mut self, event: donder_language::ConsoleEvent) {
        if let Some(console) = self.console.as_mut() {
            console.apply(event);
        }
    }

    /// Schedule `times.len()` frames into a compact sequence of grouped GPU passes.
    pub fn prepare_batch(&mut self, times: &[SampleTime]) -> GpuFrameBatch {
        let frame_count = times.len();
        let show = self.prepared.show();
        let s = &show.s;
        let meta = show.meta();
        let plan_pixels = meta.pixel_count;
        let num_buffers = meta.buffers.max(1) as usize;
        let duration_ticks = show.duration().as_ticks();
        let root_buf = show.root().map_or(0, |n| n.buffer);

        let mut passes: Vec<GpuPass> = Vec::new();
        let mut dispatches: Vec<GpuDispatchItem> = Vec::new();
        let mut batch_words: Vec<u32> = Vec::new();

        if frame_count == 0 || plan_pixels == 0 {
            return GpuFrameBatch {
                frame_count: frame_count as u32,
                passes,
                dispatches,
                batch_words,
                all_black: true,
            };
        }

        // Track which (frame, buffer) pairs are known to be all-black so downstream
        // operators & mixes short-circuit identically to `donder-runtime`.
        let mut is_black = vec![true; frame_count * num_buffers];

        if show.root().is_none() {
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
                all_black: true,
            };
        }

        let mut carve = Carve::new(bytemuck::cast_slice_mut(&mut self.scratch_buf));
        let mut strip_ws = self.strip_slots.carve(&mut carve);
        let plan_target = meta.plan_target as usize;
        let console_ws = self.console.as_mut().map(|console| {
            let last_time = times.last().copied().unwrap_or(SampleTime::from_ticks(0));
            console.advance_for_gpu(last_time)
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

        // Reusable grouping buckets per node across all frames in the batch.
        let mut clear_items: Vec<GpuDispatchItem> = Vec::new();
        let mut fill_items: Vec<GpuDispatchItem> = Vec::new();
        let mut copy_items: Vec<GpuDispatchItem> = Vec::new();
        let mut mix_items: Vec<GpuDispatchItem> = Vec::new();
        let mut prog_buckets: Vec<(u32, Vec<GpuDispatchItem>)> = Vec::new();

        for node in s.nodes {
            let out_buf = node.buffer as usize;
            let inputs = show.inputs(node);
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
                        // Always clear the layer buffer first for this frame.
                        clear_items.push(GpuDispatchItem {
                            frame_idx: fi as u32,
                            pixel_count: plan_pixels,
                            out_buffer: out_buf as u32,
                            ..GpuDispatchItem::default()
                        });
                        if layer.enabled == 0 || time.as_ticks() >= duration_ticks {
                            is_black[fi * num_buffers + out_buf] = true;
                            continue;
                        }
                        let ticks = time.as_ticks();
                        let first = ends.partition_point(|&end| end <= ticks);
                        let last = first
                            + order[first..].partition_point(|&clip| clip_timing(clip).0 <= ticks);
                        let mut any_nonblack = false;
                        for &clip_id in &order[first..last] {
                            let clip = &s.clips[clip_id as usize];
                            let (clip_start, clip_duration) = clip_timing(clip_id);
                            if ticks < clip_start || ticks - clip_start >= clip_duration {
                                continue;
                            }
                            let prog_idx = clip.program as usize;
                            let program = show.program(clip.program);
                            let params = ParamsView::show(show, clip.params, live_view);
                            let context = RunContext {
                                time: SampleDuration::from_ticks(ticks - clip_start),
                                duration: SampleDuration::from_ticks(clip_duration),
                                frame_rate: show.frame_rate() as f32,
                                pixel_count: 0,
                                origin: SampleTime::from_ticks(clip_start),
                            };
                            let bound = Bound {
                                show,
                                program,
                                params,
                            };
                            let mut strip = Strip::new(bound, &context, &mut strip_ws);
                            let mut no_sig = NoSignals;
                            match strip.probe_query(&mut no_sig) {
                                QueryBypass::Uniform(col) => {
                                    if col != Color::BLACK {
                                        let (t_start, t_len) =
                                            self.target_ranges[clip.target as usize];
                                        if t_len > 0 {
                                            fill_items.push(GpuDispatchItem {
                                                frame_idx: fi as u32,
                                                target_start: t_start,
                                                pixel_count: t_len,
                                                out_buffer: out_buf as u32,
                                                compose_mode: 1,
                                                in_buffers: [
                                                    col.red.to_bits(),
                                                    col.green.to_bits(),
                                                    col.blue.to_bits(),
                                                    0,
                                                ],
                                                ..GpuDispatchItem::default()
                                            });
                                            any_nonblack = true;
                                        }
                                    }
                                    continue;
                                }
                                QueryBypass::PassThrough(_) => continue,
                                QueryBypass::Run => {}
                            }

                            let tables = &self.program_tables[prog_idx];
                            let reads_target = program.flag(format::PROGRAM_READS_TARGET);
                            let param_set = &s.param_sets[clip.params as usize];
                            let prog_rec = program.record;
                            let sw = u32::from(prog_rec.scalars.words);
                            let sf = u32::from(prog_rec.scalars.flags);

                            if reads_target {
                                for seg in &self.target_segments[clip.target as usize] {
                                    if seg.len == 0 {
                                        continue;
                                    }
                                    let scalar_base = batch_words.len() as u32;
                                    if let Some(col) = strip.run_query_target_for_gpu(
                                        seg.pixel_count,
                                        seg.extent,
                                        &tables.word_rows,
                                        &tables.flag_rows,
                                        &mut batch_words,
                                    ) {
                                        if col != Color::BLACK {
                                            fill_items.push(GpuDispatchItem {
                                                frame_idx: fi as u32,
                                                target_start: seg.start,
                                                pixel_count: seg.len,
                                                out_buffer: out_buf as u32,
                                                compose_mode: 1,
                                                in_buffers: [
                                                    col.red.to_bits(),
                                                    col.green.to_bits(),
                                                    col.blue.to_bits(),
                                                    0,
                                                ],
                                                ..GpuDispatchItem::default()
                                            });
                                            any_nonblack = true;
                                        }
                                    } else {
                                        push_prog(
                                            &mut prog_buckets,
                                            clip.program,
                                            GpuDispatchItem {
                                                frame_idx: fi as u32,
                                                target_start: seg.start,
                                                pixel_count: seg.len,
                                                out_buffer: out_buf as u32,
                                                compose_mode: 1,
                                                scalar_base,
                                                flag_base: scalar_base + sw,
                                                table_base: scalar_base + sw + sf,
                                                param_words_base: param_set.words.start,
                                                param_res_base: param_set.resources.start,
                                                prog_res_base: prog_rec.resources.start,
                                                scan_base: 0,
                                                in_buffers: [0; 4],
                                            },
                                        );
                                        any_nonblack = true;
                                    }
                                }
                            } else {
                                let (t_start, t_len) = self.target_ranges[clip.target as usize];
                                if t_len == 0 {
                                    continue;
                                }
                                let seg0 = self.target_segments[clip.target as usize][0];
                                let scalar_base = batch_words.len() as u32;
                                if let Some(col) = strip.run_query_target_for_gpu(
                                    seg0.pixel_count,
                                    seg0.extent,
                                    &tables.word_rows,
                                    &tables.flag_rows,
                                    &mut batch_words,
                                ) {
                                    if col != Color::BLACK {
                                        fill_items.push(GpuDispatchItem {
                                            frame_idx: fi as u32,
                                            target_start: t_start,
                                            pixel_count: t_len,
                                            out_buffer: out_buf as u32,
                                            compose_mode: 1,
                                            in_buffers: [
                                                col.red.to_bits(),
                                                col.green.to_bits(),
                                                col.blue.to_bits(),
                                                0,
                                            ],
                                            ..GpuDispatchItem::default()
                                        });
                                        any_nonblack = true;
                                    }
                                } else {
                                    push_prog(
                                        &mut prog_buckets,
                                        clip.program,
                                        GpuDispatchItem {
                                            frame_idx: fi as u32,
                                            target_start: t_start,
                                            pixel_count: t_len,
                                            out_buffer: out_buf as u32,
                                            compose_mode: 1,
                                            scalar_base,
                                            flag_base: scalar_base + sw,
                                            table_base: scalar_base + sw + sf,
                                            param_words_base: param_set.words.start,
                                            param_res_base: param_set.resources.start,
                                            prog_res_base: prog_rec.resources.start,
                                            scan_base: 0,
                                            in_buffers: [0; 4],
                                        },
                                    );
                                    any_nonblack = true;
                                }
                            }
                        }
                        is_black[fi * num_buffers + out_buf] = !any_nonblack;
                    }
                }
                format::NODE_OPERATOR => {
                    let black_ports = show.black_ports(node);
                    let prog_idx = node.program as usize;
                    let program = show.program(node.program);
                    let tables = &self.program_tables[prog_idx];
                    let reads_target = program.flag(format::PROGRAM_READS_TARGET);
                    let param_set = &s.param_sets[node.params as usize];
                    let prog_rec = program.record;
                    let sw = u32::from(prog_rec.scalars.words);
                    let sf = u32::from(prog_rec.scalars.flags);
                    let (plan_start, plan_len) = self.target_ranges[plan_target];

                    for (fi, &time) in times.iter().enumerate() {
                        if time.as_ticks() >= duration_ticks {
                            clear_items.push(GpuDispatchItem {
                                frame_idx: fi as u32,
                                pixel_count: plan_pixels,
                                out_buffer: out_buf as u32,
                                ..GpuDispatchItem::default()
                            });
                            is_black[fi * num_buffers + out_buf] = true;
                            continue;
                        }
                        let inputs_black = inputs.iter().all(|&inp| {
                            is_black[fi * num_buffers + s.nodes[inp as usize].buffer as usize]
                        });
                        if inputs_black && node.black_inputs != NONE {
                            let col = s.colors[node.black_inputs as usize];
                            if col == Color::BLACK {
                                clear_items.push(GpuDispatchItem {
                                    frame_idx: fi as u32,
                                    pixel_count: plan_pixels,
                                    out_buffer: out_buf as u32,
                                    ..GpuDispatchItem::default()
                                });
                                is_black[fi * num_buffers + out_buf] = true;
                            } else {
                                fill_items.push(GpuDispatchItem {
                                    frame_idx: fi as u32,
                                    target_start: plan_start,
                                    pixel_count: plan_len,
                                    out_buffer: out_buf as u32,
                                    compose_mode: 0,
                                    in_buffers: [
                                        col.red.to_bits(),
                                        col.green.to_bits(),
                                        col.blue.to_bits(),
                                        0,
                                    ],
                                    ..GpuDispatchItem::default()
                                });
                                is_black[fi * num_buffers + out_buf] = false;
                            }
                            continue;
                        }
                        let mut bypassed = None;
                        for (port, &action) in black_ports.iter().enumerate() {
                            if action != format::PORT_BLACK_RUN
                                && is_black[fi * num_buffers
                                    + s.nodes[inputs[port] as usize].buffer as usize]
                            {
                                bypassed = Some(action);
                                break;
                            }
                        }
                        if let Some(action) = bypassed {
                            if action == format::PORT_BLACK_ZERO {
                                clear_items.push(GpuDispatchItem {
                                    frame_idx: fi as u32,
                                    pixel_count: plan_pixels,
                                    out_buffer: out_buf as u32,
                                    ..GpuDispatchItem::default()
                                });
                                is_black[fi * num_buffers + out_buf] = true;
                            } else {
                                let src_buf = s.nodes[inputs[action as usize] as usize].buffer;
                                copy_items.push(GpuDispatchItem {
                                    frame_idx: fi as u32,
                                    pixel_count: plan_pixels,
                                    out_buffer: out_buf as u32,
                                    in_buffers: [src_buf, 0, 0, 0],
                                    ..GpuDispatchItem::default()
                                });
                                is_black[fi * num_buffers + out_buf] =
                                    is_black[fi * num_buffers + src_buf as usize];
                            }
                            continue;
                        }

                        let params = ParamsView::show(show, node.params, live_view);
                        let context = RunContext {
                            time: SampleDuration::from_ticks(time.as_ticks()),
                            duration: show.duration(),
                            frame_rate: show.frame_rate() as f32,
                            pixel_count: 0,
                            origin: SampleTime::from_ticks(0),
                        };
                        let bound = Bound {
                            show,
                            program,
                            params,
                        };
                        let mut strip = Strip::new(bound, &context, &mut strip_ws);
                        let mut no_sig = NoSignals;
                        match strip.probe_query(&mut no_sig) {
                            QueryBypass::Uniform(col) => {
                                if col == Color::BLACK {
                                    clear_items.push(GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        pixel_count: plan_pixels,
                                        out_buffer: out_buf as u32,
                                        ..GpuDispatchItem::default()
                                    });
                                    is_black[fi * num_buffers + out_buf] = true;
                                } else {
                                    fill_items.push(GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        target_start: plan_start,
                                        pixel_count: plan_len,
                                        out_buffer: out_buf as u32,
                                        compose_mode: 0,
                                        in_buffers: [
                                            col.red.to_bits(),
                                            col.green.to_bits(),
                                            col.blue.to_bits(),
                                            0,
                                        ],
                                        ..GpuDispatchItem::default()
                                    });
                                    is_black[fi * num_buffers + out_buf] = false;
                                }
                                continue;
                            }
                            QueryBypass::PassThrough(port) => {
                                let src_buf = s.nodes[inputs[port] as usize].buffer;
                                copy_items.push(GpuDispatchItem {
                                    frame_idx: fi as u32,
                                    pixel_count: plan_pixels,
                                    out_buffer: out_buf as u32,
                                    in_buffers: [src_buf, 0, 0, 0],
                                    ..GpuDispatchItem::default()
                                });
                                is_black[fi * num_buffers + out_buf] =
                                    is_black[fi * num_buffers + src_buf as usize];
                                continue;
                            }
                            QueryBypass::Run => {}
                        }

                        let mut in_buffers = [0u32; 4];
                        if inputs.len() <= 4 {
                            for (i, &inp) in inputs.iter().enumerate() {
                                in_buffers[i] = s.nodes[inp as usize].buffer;
                            }
                        } else {
                            in_buffers[0] = batch_words.len() as u32;
                            for &inp in inputs {
                                batch_words.push(s.nodes[inp as usize].buffer);
                            }
                        }

                        let scan_base = (fi as u32) * plan_pixels * 3;
                        if reads_target {
                            let mut any_nonblack = false;
                            for seg in &self.target_segments[plan_target] {
                                if seg.len == 0 {
                                    continue;
                                }
                                let scalar_base = batch_words.len() as u32;
                                if let Some(col) = strip.run_query_target_for_gpu(
                                    seg.pixel_count,
                                    seg.extent,
                                    &tables.word_rows,
                                    &tables.flag_rows,
                                    &mut batch_words,
                                ) {
                                    fill_items.push(GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        target_start: seg.start,
                                        pixel_count: seg.len,
                                        out_buffer: out_buf as u32,
                                        compose_mode: 0,
                                        in_buffers: [
                                            col.red.to_bits(),
                                            col.green.to_bits(),
                                            col.blue.to_bits(),
                                            0,
                                        ],
                                        ..GpuDispatchItem::default()
                                    });
                                    any_nonblack |= col != Color::BLACK;
                                } else {
                                    push_prog(
                                        &mut prog_buckets,
                                        node.program,
                                        GpuDispatchItem {
                                            frame_idx: fi as u32,
                                            target_start: seg.start,
                                            pixel_count: seg.len,
                                            out_buffer: out_buf as u32,
                                            compose_mode: 0,
                                            scalar_base,
                                            flag_base: scalar_base + sw,
                                            table_base: scalar_base + sw + sf,
                                            param_words_base: param_set.words.start,
                                            param_res_base: param_set.resources.start,
                                            prog_res_base: prog_rec.resources.start,
                                            scan_base,
                                            in_buffers,
                                        },
                                    );
                                    any_nonblack = true;
                                }
                            }
                            is_black[fi * num_buffers + out_buf] = !any_nonblack;
                        } else {
                            let seg0 = self.target_segments[plan_target][0];
                            let scalar_base = batch_words.len() as u32;
                            if let Some(col) = strip.run_query_target_for_gpu(
                                seg0.pixel_count,
                                seg0.extent,
                                &tables.word_rows,
                                &tables.flag_rows,
                                &mut batch_words,
                            ) {
                                if col == Color::BLACK {
                                    clear_items.push(GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        pixel_count: plan_pixels,
                                        out_buffer: out_buf as u32,
                                        ..GpuDispatchItem::default()
                                    });
                                    is_black[fi * num_buffers + out_buf] = true;
                                } else {
                                    fill_items.push(GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        target_start: plan_start,
                                        pixel_count: plan_len,
                                        out_buffer: out_buf as u32,
                                        compose_mode: 0,
                                        in_buffers: [
                                            col.red.to_bits(),
                                            col.green.to_bits(),
                                            col.blue.to_bits(),
                                            0,
                                        ],
                                        ..GpuDispatchItem::default()
                                    });
                                    is_black[fi * num_buffers + out_buf] = false;
                                }
                            } else {
                                push_prog(
                                    &mut prog_buckets,
                                    node.program,
                                    GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        target_start: plan_start,
                                        pixel_count: plan_len,
                                        out_buffer: out_buf as u32,
                                        compose_mode: 0,
                                        scalar_base,
                                        flag_base: scalar_base + sw,
                                        table_base: scalar_base + sw + sf,
                                        param_words_base: param_set.words.start,
                                        param_res_base: param_set.resources.start,
                                        prog_res_base: prog_rec.resources.start,
                                        scan_base,
                                        in_buffers,
                                    },
                                );
                                is_black[fi * num_buffers + out_buf] = false;
                            }
                        }
                    }
                }
                _ => {
                    // NODE_MIX: channel-wise max of all non-black inputs.
                    for (fi, &time) in times.iter().enumerate() {
                        if time.as_ticks() >= duration_ticks {
                            clear_items.push(GpuDispatchItem {
                                frame_idx: fi as u32,
                                pixel_count: plan_pixels,
                                out_buffer: out_buf as u32,
                                ..GpuDispatchItem::default()
                            });
                            is_black[fi * num_buffers + out_buf] = true;
                            continue;
                        }
                        let mut live_bufs: Vec<u32> = Vec::with_capacity(inputs.len());
                        for &inp in inputs {
                            let b = s.nodes[inp as usize].buffer;
                            if !is_black[fi * num_buffers + b as usize] {
                                live_bufs.push(b);
                            }
                        }
                        match live_bufs.as_slice() {
                            [] => {
                                clear_items.push(GpuDispatchItem {
                                    frame_idx: fi as u32,
                                    pixel_count: plan_pixels,
                                    out_buffer: out_buf as u32,
                                    ..GpuDispatchItem::default()
                                });
                                is_black[fi * num_buffers + out_buf] = true;
                            }
                            &[only] => {
                                copy_items.push(GpuDispatchItem {
                                    frame_idx: fi as u32,
                                    pixel_count: plan_pixels,
                                    out_buffer: out_buf as u32,
                                    in_buffers: [only, 0, 0, 0],
                                    ..GpuDispatchItem::default()
                                });
                                is_black[fi * num_buffers + out_buf] = false;
                            }
                            [first, rest @ ..] => {
                                copy_items.push(GpuDispatchItem {
                                    frame_idx: fi as u32,
                                    pixel_count: plan_pixels,
                                    out_buffer: out_buf as u32,
                                    in_buffers: [*first, 0, 0, 0],
                                    ..GpuDispatchItem::default()
                                });
                                for &src in rest {
                                    mix_items.push(GpuDispatchItem {
                                        frame_idx: fi as u32,
                                        pixel_count: plan_pixels,
                                        out_buffer: out_buf as u32,
                                        compose_mode: 1,
                                        in_buffers: [src, 0, 0, 0],
                                        ..GpuDispatchItem::default()
                                    });
                                }
                                is_black[fi * num_buffers + out_buf] = false;
                            }
                        }
                    }
                }
            }

            // Emit passes for this node in dependency order with explicit
            // barriers only between dependent phases, and size-bucketed
            // `Program` / `Fill` dispatches so small props never launch
            // full-house workgroup widths.
            if !passes.is_empty() {
                passes.push(GpuPass::Barrier);
            }
            let has_clear = !clear_items.is_empty();
            if has_clear {
                let start = dispatches.len() as u32;
                let count = clear_items.len() as u32;
                dispatches.append(&mut clear_items);
                passes.push(GpuPass::Clear { start, count });
            }
            let has_copy = !copy_items.is_empty();
            if has_copy {
                let start = dispatches.len() as u32;
                let count = copy_items.len() as u32;
                dispatches.append(&mut copy_items);
                passes.push(GpuPass::Copy { start, count });
            }
            let has_work = !prog_buckets.is_empty() || !fill_items.is_empty();
            if has_clear && has_work {
                passes.push(GpuPass::Barrier);
            }
            type SizeBucket = (u32, u32, u32);
            let mut any_scans = false;
            let mut sorted_progs: Vec<(u32, Vec<SizeBucket>)> =
                Vec::with_capacity(prog_buckets.len());
            for (prog, mut items) in prog_buckets.drain(..) {
                items.sort_unstable_by_key(|d| d.pixel_count);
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
                if self.program_tables[prog as usize].has_scans {
                    passes.push(GpuPass::Scan {
                        program: prog,
                        start: all_start,
                        count: all_count,
                    });
                    any_scans = true;
                }
                sorted_progs.push((prog, sub_buckets));
            }
            if any_scans {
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
            if !mix_items.is_empty() {
                if has_copy || has_clear {
                    passes.push(GpuPass::Barrier);
                }
                let start = dispatches.len() as u32;
                let count = mix_items.len() as u32;
                dispatches.append(&mut mix_items);
                passes.push(GpuPass::MixMax { start, count });
            }
        }

        if batch_words.is_empty() {
            batch_words.push(0);
        }

        let root_idx = root_buf as usize;
        let all_black = (0..frame_count).all(|fi| is_black[fi * num_buffers + root_idx]);

        GpuFrameBatch {
            frame_count: frame_count as u32,
            passes,
            dispatches,
            batch_words,
            all_black,
        }
    }
}
