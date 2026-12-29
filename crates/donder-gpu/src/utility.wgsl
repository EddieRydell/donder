// Built-in utility compute kernels for `donder-gpu`:
// `clear_black`, `fill_color`, `copy_buf`, and `mix_max`.
// Uses the exact same `@group(0) @binding(0..6)` layout as compiled show programs.

struct ShowOffsets {
    plan_pixels: u32,
    batch_frames: u32,
    buffer_stride: u32,
    fixture_count: u32,
    off_positions: u32,
    off_target_pixels: u32,
    off_colors: u32,
    off_values: u32,
    off_arrays: u32,
    off_curves: u32,
    off_curve_points: u32,
    off_curve_areas: u32,
    off_curve_slopes: u32,
    off_crossings: u32,
    off_gradients: u32,
    off_gradient_stops: u32,
    off_marks: u32,
    off_mark_ticks: u32,
    off_audio_tracks: u32,
    off_audio_samples: u32,
    off_fonts: u32,
    off_glyphs: u32,
    off_glyph_coverage: u32,
    off_images: u32,
    off_image_pixels: u32,
    off_program_resources: u32,
    off_param_words: u32,
    off_param_resources: u32,
    off_fixtures: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

struct DispatchItem {
    frame_idx: u32,
    target_start: u32,
    pixel_count: u32,
    out_buffer: u32,
    compose_mode: u32,
    param_words_base: u32,
    param_res_base: u32,
    prog_res_base: u32,
    scan_base: u32,
    group_base: u32,
    time_bits: u32,
    duration_bits: u32,
    origin_bits: u32,
    frame_rate_bits: u32,
    target_pixel_count: u32,
    origin_ticks: u32,
    extent_min_x: u32,
    extent_min_y: u32,
    extent_min_z: u32,
    extent_max_x: u32,
    extent_max_y: u32,
    extent_max_z: u32,
    extent_members: u32,
    extent_strands: u32,
    extent_strand_length: u32,
    live_values_base: u32,
    live_tracks_base: u32,
    live_ticks_base: u32,
    in_buf0: u32,
    in_buf1: u32,
    in_buf2: u32,
    in_buf3: u32,
}

@group(0) @binding(0) var<storage, read> static_data: array<u32>;
@group(0) @binding(1) var<uniform> show: ShowOffsets;
@group(0) @binding(2) var<storage, read> dispatches: array<DispatchItem>;
@group(0) @binding(3) var<storage, read> batch_words: array<u32>;
@group(0) @binding(4) var<storage, read_write> frame_buffers: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read_write> scan_buffers: array<u32>;
@group(0) @binding(6) var<uniform> pass_info: vec4<u32>;
@group(0) @binding(7) var<storage, read_write> group_buffers: array<u32>;

const ZERO_ORD: u32 = 0x80000000u;

fn is_nan_f32(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7fffffffu) > 0x7f800000u;
}

fn f32_to_ord(x: f32) -> u32 {
    let v = select(x, 0.0, x == 0.0);
    let b = bitcast<u32>(v);
    return select(~b, b ^ 0x80000000u, (b & 0x80000000u) == 0u);
}

@compute @workgroup_size(64, 1, 1)
fn clear_black(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.y >= pass_info.y) { return; }
    let d = dispatches[pass_info.x + gid.y];
    let pix = gid.x;
    if (pix >= d.pixel_count) { return; }
    let base = d.out_buffer * show.buffer_stride + (d.frame_idx * show.plan_pixels + pix) * 3u;
    atomicStore(&frame_buffers[base], ZERO_ORD);
    atomicStore(&frame_buffers[base + 1u], ZERO_ORD);
    atomicStore(&frame_buffers[base + 2u], ZERO_ORD);
}

@compute @workgroup_size(64, 1, 1)
fn fill_color(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.y >= pass_info.y) { return; }
    let d = dispatches[pass_info.x + gid.y];
    let lane = gid.x;
    if (lane >= d.pixel_count) { return; }
    let plan_pixel = static_data[show.off_target_pixels + (d.target_start + lane) * 8u];
    let r = bitcast<f32>(d.in_buf0);
    let g = bitcast<f32>(d.in_buf1);
    let b = bitcast<f32>(d.in_buf2);
    let base = d.out_buffer * show.buffer_stride + (d.frame_idx * show.plan_pixels + plan_pixel) * 3u;
    if (d.compose_mode == 0u) {
        atomicStore(&frame_buffers[base], f32_to_ord(select(0.0, r, !is_nan_f32(r))));
        atomicStore(&frame_buffers[base + 1u], f32_to_ord(select(0.0, g, !is_nan_f32(g))));
        atomicStore(&frame_buffers[base + 2u], f32_to_ord(select(0.0, b, !is_nan_f32(b))));
    } else {
        if (!is_nan_f32(r)) {
            atomicMax(&frame_buffers[base], f32_to_ord(r));
        }
        if (!is_nan_f32(g)) {
            atomicMax(&frame_buffers[base + 1u], f32_to_ord(g));
        }
        if (!is_nan_f32(b)) {
            atomicMax(&frame_buffers[base + 2u], f32_to_ord(b));
        }
    }
}

@compute @workgroup_size(64, 1, 1)
fn copy_buf(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.y >= pass_info.y) { return; }
    let d = dispatches[pass_info.x + gid.y];
    let pix = gid.x;
    if (pix >= d.pixel_count) { return; }
    let frame_off = (d.frame_idx * show.plan_pixels + pix) * 3u;
    let src_base = d.in_buf0 * show.buffer_stride + frame_off;
    let dst_base = d.out_buffer * show.buffer_stride + frame_off;
    let r = atomicLoad(&frame_buffers[src_base]);
    let g = atomicLoad(&frame_buffers[src_base + 1u]);
    let b = atomicLoad(&frame_buffers[src_base + 2u]);
    atomicStore(&frame_buffers[dst_base], r);
    atomicStore(&frame_buffers[dst_base + 1u], g);
    atomicStore(&frame_buffers[dst_base + 2u], b);
}

@compute @workgroup_size(64, 1, 1)
fn mix_max(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.y >= pass_info.y) { return; }
    let d = dispatches[pass_info.x + gid.y];
    let pix = gid.x;
    if (pix >= d.pixel_count) { return; }
    let frame_off = (d.frame_idx * show.plan_pixels + pix) * 3u;
    let src_base = d.in_buf0 * show.buffer_stride + frame_off;
    let dst_base = d.out_buffer * show.buffer_stride + frame_off;
    let r = atomicLoad(&frame_buffers[src_base]);
    let g = atomicLoad(&frame_buffers[src_base + 1u]);
    let b = atomicLoad(&frame_buffers[src_base + 2u]);
    atomicMax(&frame_buffers[dst_base], r);
    atomicMax(&frame_buffers[dst_base + 1u], g);
    atomicMax(&frame_buffers[dst_base + 2u], b);
}
