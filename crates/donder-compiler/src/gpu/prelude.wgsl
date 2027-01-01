// @SECTION:core
// Shared WGSL runtime prelude for compiled Donder show programs.
// Struct layouts match `donder_runtime::gpu::{GpuShowOffsets, GpuDispatchItem}`.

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
    off_curve_segments: u32,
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
    _pad3: u32,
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

const NAN_BITS: u32 = 0x7fc00000u;

fn nan_f32() -> f32 {
    return bitcast<f32>(NAN_BITS);
}

fn is_nan_f32(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7fffffffu) > 0x7f800000u;
}

fn is_finite_f32(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7f800000u) != 0x7f800000u;
}

fn real_f32(x: f32) -> f32 {
    return select(bitcast<f32>(NAN_BITS), x, is_finite_f32(x));
}

fn f32_to_ord(x: f32) -> u32 {
    let v = select(x, 0.0, x == 0.0);
    let b = bitcast<u32>(v);
    return select(~b, b ^ 0x80000000u, (b & 0x80000000u) == 0u);
}

fn ord_to_f32(u: u32) -> f32 {
    let b = select(~u, u ^ 0x80000000u, (u & 0x80000000u) != 0u);
    return bitcast<f32>(b);
}

fn write_pixel_rgb(buf_idx: u32, frame_idx: u32, plan_pixel: u32, compose_mode: u32, col: vec3<f32>) {
    let base = buf_idx * show.buffer_stride + (frame_idx * show.plan_pixels + plan_pixel) * 3u;
    if (compose_mode == 0u) {
        atomicStore(&frame_buffers[base], f32_to_ord(select(0.0, col.x, !is_nan_f32(col.x))));
        atomicStore(&frame_buffers[base + 1u], f32_to_ord(select(0.0, col.y, !is_nan_f32(col.y))));
        atomicStore(&frame_buffers[base + 2u], f32_to_ord(select(0.0, col.z, !is_nan_f32(col.z))));
    } else {
        if (!is_nan_f32(col.x)) {
            atomicMax(&frame_buffers[base], f32_to_ord(col.x));
        }
        if (!is_nan_f32(col.y)) {
            atomicMax(&frame_buffers[base + 1u], f32_to_ord(col.y));
        }
        if (!is_nan_f32(col.z)) {
            atomicMax(&frame_buffers[base + 2u], f32_to_ord(col.z));
        }
    }
}

fn read_pixel_rgb(buf_idx: u32, frame_idx: u32, plan_pixel: u32) -> vec3<f32> {
    let base = buf_idx * show.buffer_stride + (frame_idx * show.plan_pixels + plan_pixel) * 3u;
    return vec3<f32>(
        ord_to_f32(atomicLoad(&frame_buffers[base])),
        ord_to_f32(atomicLoad(&frame_buffers[base + 1u])),
        ord_to_f32(atomicLoad(&frame_buffers[base + 2u])),
    );
}

// @SECTION:signals
fn dispatch_in_buf(d: DispatchItem, input_idx: u32, num_inputs: u32) -> u32 {
    if (num_inputs <= 4u) {
        switch (input_idx) {
            case 0u: { return d.in_buf0; }
            case 1u: { return d.in_buf1; }
            case 2u: { return d.in_buf2; }
            default: { return d.in_buf3; }
        }
    }
    return batch_words[d.in_buf0 + input_idx];
}

fn mirror_index(idx: i32, len: i32) -> i32 {
    if (len <= 1) {
        return 0;
    }
    let period = 2 * (len - 1);
    var m = idx % period;
    if (m < 0) {
        m = m + period;
    }
    if (m >= len) {
        return period - m;
    }
    return m;
}

fn read_signal_local(buf_idx: u32, frame_idx: u32, fix_off: u32, fix_len: u32, local_idx: i32) -> vec3<f32> {
    if (local_idx < 0 || u32(local_idx) >= fix_len) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }
    return read_pixel_rgb(buf_idx, frame_idx, fix_off + u32(local_idx));
}

fn read_signal_shifted(
    buf_idx: u32,
    frame_idx: u32,
    plan_pixel: u32,
    fix_off: u32,
    fix_len: u32,
    offset: i32,
    edges: u32,
) -> vec3<f32> {
    let cur = i32(plan_pixel - fix_off);
    let tgt = cur + offset;
    if (edges == 0u) {
        // Edges::Skip
        if (tgt < 0 || u32(tgt) >= fix_len) {
            return vec3<f32>(0.0, 0.0, 0.0);
        }
        return read_pixel_rgb(buf_idx, frame_idx, fix_off + u32(tgt));
    } else if (edges == 1u) {
        // Edges::Extend
        let c = clamp(tgt, 0, max(i32(fix_len) - 1, 0));
        return read_pixel_rgb(buf_idx, frame_idx, fix_off + u32(c));
    } else {
        // Edges::Mirror
        let m = mirror_index(tgt, i32(fix_len));
        return read_pixel_rgb(buf_idx, frame_idx, fix_off + u32(m));
    }
}

// @SECTION:bytes
fn read_u8(word_base: u32, byte_idx: u32) -> u32 {
    let w = static_data[word_base + (byte_idx >> 2u)];
    return (w >> ((byte_idx & 3u) * 8u)) & 0xffu;
}

// @SECTION:core2
fn value_or_f32(a: f32, b: f32) -> f32 {
    return select(real_f32(b), a, is_finite_f32(a));
}

fn min_f32(a: f32, b: f32) -> f32 {
    if (is_nan_f32(a) || is_nan_f32(b)) {
        return nan_f32();
    }
    return min(a, b);
}

fn max_f32(a: f32, b: f32) -> f32 {
    if (is_nan_f32(a) || is_nan_f32(b)) {
        return nan_f32();
    }
    return max(a, b);
}

fn clamp_f32(v: f32, lo: f32, hi: f32) -> f32 {
    return min_f32(max_f32(v, lo), hi);
}

// @SECTION:math
fn donder_frem(a: f32, b: f32) -> f32 {
    if (!is_finite_f32(a) || !is_finite_f32(b) || b == 0.0) {
        return nan_f32();
    }
    var r = a - trunc(a / b) * b;
    if (r != 0.0 && ((r < 0.0) != (b < 0.0))) {
        r = r + b;
    }
    return real_f32(r);
}

fn donder_pow(base: f32, exponent: f32) -> f32 {
    if (is_nan_f32(base) || is_nan_f32(exponent)) {
        return nan_f32();
    }
    if (exponent == 0.0) {
        return 1.0;
    }
    if (base == 0.0) {
        return select(nan_f32(), 0.0, exponent > 0.0);
    }
    if (base > 0.0) {
        return real_f32(pow(base, exponent));
    }
    if (trunc(exponent) == exponent) {
        let p = real_f32(pow(-base, exponent));
        let odd = (i32(clamp(exponent, -2147483520.0, 2147483520.0)) & 1) != 0;
        return select(p, -p, odd);
    }
    return nan_f32();
}

fn donder_atan2(y: f32, x: f32) -> f32 {
    if ((y == 0.0 && x == 0.0) || is_nan_f32(y) || is_nan_f32(x)) {
        return nan_f32();
    }
    return real_f32(atan2(y, x));
}

fn donder_exp(x: f32) -> f32 {
    if (is_nan_f32(x) || x > 88.72284) {
        return nan_f32();
    }
    if (x <= -104.0) {
        return 0.0;
    }
    return real_f32(exp(x));
}

fn donder_log(x: f32) -> f32 {
    if (is_nan_f32(x) || x <= 0.0) {
        return nan_f32();
    }
    return real_f32(log(x));
}

fn donder_sqrt(x: f32) -> f32 {
    if (is_nan_f32(x) || x < 0.0) {
        return nan_f32();
    }
    return real_f32(sqrt(x));
}

fn donder_round(x: f32) -> f32 {
    if (!is_finite_f32(x)) {
        return nan_f32();
    }
    let w = trunc(x);
    if (abs(x - w) >= 0.5) {
        return w + select(1.0, -1.0, x < 0.0);
    }
    return w;
}

fn donder_smoothstep(x: f32) -> f32 {
    let t = clamp_f32(x, 0.0, 1.0);
    return real_f32(t * t * (3.0 - 2.0 * t));
}

fn donder_rand(seed: f32) -> f32 {
    if (is_nan_f32(seed)) {
        return seed;
    }
    var v = bitcast<u32>(seed);
    v = v ^ (v >> 16u);
    v = v * 0x85ebca6bu;
    v = v ^ (v >> 13u);
    v = v * 0xc2b2ae35u;
    v = v ^ (v >> 16u);
    return f32(v >> 8u) * (1.0 / 16777216.0);
}

fn donder_idiv(a: i32, b: i32) -> i32 {
    if (b == 0) {
        return 0;
    }
    if (a == -2147483648 && b == -1) {
        return -2147483648;
    }
    let q = a / b;
    let r = a % b;
    if (r != 0 && ((a < 0) != (b < 0))) {
        return q - 1;
    }
    return q;
}

fn donder_irem(a: i32, b: i32) -> i32 {
    if (b == 0) {
        return 0;
    }
    if (a == -2147483648 && b == -1) {
        return 0;
    }
    let r = a % b;
    if (r != 0 && ((r < 0) != (b < 0))) {
        return r + b;
    }
    return r;
}

fn donder_ftoi(x: f32) -> i32 {
    if (!is_finite_f32(x)) {
        return 0;
    }
    return i32(clamp(trunc(x), -2147483648.0, 2147483520.0));
}

// @SECTION:color
fn color_intensity(c: vec3<f32>) -> f32 {
    return real_f32(max_f32(max_f32(c.x, c.y), c.z));
}

fn color_hue(c: vec3<f32>) -> f32 {
    let hi = max_f32(max_f32(c.x, c.y), c.z);
    let lo = min_f32(min_f32(c.x, c.y), c.z);
    if (is_nan_f32(hi) || is_nan_f32(lo)) {
        return nan_f32();
    }
    if (hi == lo) {
        return 0.0;
    }
    let chroma = hi - lo;
    var sector: f32;
    if (hi == c.x) {
        sector = (c.y - c.z) / chroma;
    } else if (hi == c.y) {
        sector = (c.z - c.x) / chroma + 2.0;
    } else {
        sector = (c.x - c.y) / chroma + 4.0;
    }
    var h = sector * (1.0 / 6.0);
    if (h < 0.0) {
        h = h + 1.0;
    }
    return real_f32(h);
}

fn color_sat(c: vec3<f32>) -> f32 {
    let hi = max_f32(max_f32(c.x, c.y), c.z);
    let lo = min_f32(min_f32(c.x, c.y), c.z);
    if (is_nan_f32(hi) || is_nan_f32(lo)) {
        return nan_f32();
    }
    if (hi == 0.0) {
        return 0.0;
    }
    return real_f32((hi - lo) / hi);
}

fn hue_color(hue: f32, chroma: f32, base: f32) -> vec3<f32> {
    if (chroma == 0.0) {
        return vec3<f32>(base, base, base);
    }
    if (!is_finite_f32(hue) || !is_finite_f32(chroma) || !is_finite_f32(base)) {
        return vec3<f32>(nan_f32(), nan_f32(), nan_f32());
    }
    let sector = (hue - floor(hue)) * 6.0;
    let whole = i32(sector);
    let rise = sector - f32(whole);
    let up = chroma * rise;
    let down = chroma * (1.0 - rise);
    var rgb: vec3<f32>;
    switch (whole) {
        case 0: { rgb = vec3<f32>(chroma, up, 0.0); }
        case 1: { rgb = vec3<f32>(down, chroma, 0.0); }
        case 2: { rgb = vec3<f32>(0.0, chroma, up); }
        case 3: { rgb = vec3<f32>(0.0, down, chroma); }
        case 4: { rgb = vec3<f32>(up, 0.0, chroma); }
        default: { rgb = vec3<f32>(chroma, 0.0, down); }
    }
    return vec3<f32>(real_f32(rgb.x + base), real_f32(rgb.y + base), real_f32(rgb.z + base));
}

fn donder_hsv(h: f32, s: f32, v: f32) -> vec3<f32> {
    let chroma = v * s;
    return hue_color(h, chroma, v - chroma);
}

fn donder_recolor(c: vec3<f32>, hue: f32, shift: bool) -> vec3<f32> {
    let hi = max_f32(max_f32(c.x, c.y), c.z);
    let lo = min_f32(min_f32(c.x, c.y), c.z);
    if (hi == 0.0) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }
    let h = select(hue, color_hue(c) + hue, shift);
    return hue_color(h, hi - lo, lo);
}

// @SECTION:gradient
fn decode_gradient_color(space: u32, col: vec3<f32>) -> vec3<f32> {
    if (space == 0u) {
        return col;
    } else if (space == 1u) {
        return donder_hsv(col.x, col.y, col.z);
    } else {
        let l = col.x * col.x * col.x;
        let m = col.y * col.y * col.y;
        let s = col.z * col.z * col.z;
        return vec3<f32>(
            4.0767417 * l - 3.3077116 * m + 0.23096993 * s,
            -1.268438 * l + 2.6097574 * m - 0.3413194 * s,
            -0.004196086 * l - 0.7034186 * m + 1.7076147 * s,
        );
    }
}

fn sample_gradient(grad_idx: u32, pos: f32, has_scale: bool, scale: f32) -> vec3<f32> {
    let gb = show.off_gradients + grad_idx * 3u;
    let stops_start = static_data[gb];
    let stops_len = static_data[gb + 1u];
    let space = static_data[gb + 2u];
    if (stops_len == 0u) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }
    if (is_nan_f32(pos)) {
        return vec3<f32>(nan_f32(), nan_f32(), nan_f32());
    }
    if (has_scale && scale <= 0.0 && !is_nan_f32(pos)) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }
    let sb0 = show.off_gradient_stops + stops_start * 5u;
    let first_pos = bitcast<f32>(static_data[sb0]);
    var col: vec3<f32>;
    if (stops_len == 1u || pos < first_pos) {
        col = decode_gradient_color(space, vec3<f32>(
            bitcast<f32>(static_data[sb0 + 1u]),
            bitcast<f32>(static_data[sb0 + 2u]),
            bitcast<f32>(static_data[sb0 + 3u]),
        ));
    } else {
        let sbl = show.off_gradient_stops + (stops_start + stops_len - 1u) * 5u;
        let last_pos = bitcast<f32>(static_data[sbl]);
        if (pos >= last_pos) {
            col = decode_gradient_color(space, vec3<f32>(
                bitcast<f32>(static_data[sbl + 1u]),
                bitcast<f32>(static_data[sbl + 2u]),
                bitcast<f32>(static_data[sbl + 3u]),
            ));
        } else {
            var idx = 1u;
            loop {
                if (idx + 1u >= stops_len) {
                    break;
                }
                let sp = bitcast<f32>(static_data[show.off_gradient_stops + (stops_start + idx) * 5u]);
                if (sp > pos) {
                    break;
                }
                idx = idx + 1u;
            }
            let p_base = show.off_gradient_stops + (stops_start + idx - 1u) * 5u;
            let n_base = show.off_gradient_stops + (stops_start + idx) * 5u;
            let p_pos = bitcast<f32>(static_data[p_base]);
            let inv = bitcast<f32>(static_data[p_base + 4u]);
            let t = (pos - p_pos) * inv;
            let c0 = vec3<f32>(
                bitcast<f32>(static_data[p_base + 1u]),
                bitcast<f32>(static_data[p_base + 2u]),
                bitcast<f32>(static_data[p_base + 3u]),
            );
            let c1 = vec3<f32>(
                bitcast<f32>(static_data[n_base + 1u]),
                bitcast<f32>(static_data[n_base + 2u]),
                bitcast<f32>(static_data[n_base + 3u]),
            );
            col = decode_gradient_color(space, c0 + (c1 - c0) * t);
        }
    }
    if (has_scale) {
        let sc = clamp_f32(scale, 0.0, 1.0);
        return vec3<f32>(real_f32(col.x * sc), real_f32(col.y * sc), real_f32(col.z * sc));
    }
    return vec3<f32>(real_f32(col.x), real_f32(col.y), real_f32(col.z));
}

// @SECTION:curve
fn curve_seg_sample(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    kind: u32,
    rate: f32,
    scale: f32,
    pos: f32,
) -> f32 {
    switch (kind) {
        case 0u: { return y0 + (pos - x0) * rate; }
        case 1u: { return y1; }
        case 2u: { return y0; }
        case 3u: { return y0 + scale * (exp(rate * (pos - x0)) - 1.0); }
        default: { return y1 + scale * (exp(rate * (pos - x1)) - 1.0); }
    }
}

fn sample_curve(curve_idx: u32, pos: f32) -> f32 {
    let cb = show.off_curves + curve_idx * 7u;
    let pts_start = static_data[cb];
    let pts_len = static_data[cb + 1u];
    let segs_start = static_data[cb + 4u];
    if (pts_len == 0u || is_nan_f32(pos)) {
        return nan_f32();
    }
    let p0 = show.off_curve_points + pts_start * 2u;
    let first_pos = bitcast<f32>(static_data[p0]);
    let first_val = bitcast<f32>(static_data[p0 + 1u]);
    if (pts_len == 1u || pos < first_pos) {
        return first_val;
    }
    let pl = show.off_curve_points + (pts_start + pts_len - 1u) * 2u;
    let last_pos = bitcast<f32>(static_data[pl]);
    let last_val = bitcast<f32>(static_data[pl + 1u]);
    if (pos >= last_pos) {
        return last_val;
    }
    var lo = 1u;
    var hi = pts_len - 1u;
    while (lo < hi) {
        let mid = (lo + hi) >> 1u;
        let mp = bitcast<f32>(static_data[show.off_curve_points + (pts_start + mid) * 2u]);
        if (mp <= pos) {
            lo = mid + 1u;
        } else {
            hi = mid;
        }
    }
    let seg_idx = lo - 1u;
    let prev = show.off_curve_points + (pts_start + seg_idx) * 2u;
    let next = show.off_curve_points + (pts_start + seg_idx + 1u) * 2u;
    let x0 = bitcast<f32>(static_data[prev]);
    let y0 = bitcast<f32>(static_data[prev + 1u]);
    let x1 = bitcast<f32>(static_data[next]);
    let y1 = bitcast<f32>(static_data[next + 1u]);
    let sb = show.off_curve_segments + (segs_start + seg_idx) * 4u;
    let kind = static_data[sb];
    let rate = bitcast<f32>(static_data[sb + 1u]);
    let scale = bitcast<f32>(static_data[sb + 2u]);
    return real_f32(curve_seg_sample(x0, y0, x1, y1, kind, rate, scale, pos));
}

fn curve_area_at(
    pts_start: u32,
    pts_len: u32,
    areas_start: u32,
    segs_start: u32,
    pos: f32,
) -> f32 {
    let p0 = show.off_curve_points + pts_start * 2u;
    let first_pos = bitcast<f32>(static_data[p0]);
    let first_val = bitcast<f32>(static_data[p0 + 1u]);
    if (pts_len == 1u || pos <= first_pos) {
        return (pos - first_pos) * first_val;
    }
    let pl = show.off_curve_points + (pts_start + pts_len - 1u) * 2u;
    let last_pos = bitcast<f32>(static_data[pl]);
    let last_val = bitcast<f32>(static_data[pl + 1u]);
    let last_area = bitcast<f32>(static_data[show.off_curve_areas + areas_start + pts_len - 1u]);
    if (pos >= last_pos) {
        return last_area + (pos - last_pos) * last_val;
    }
    var lo = 1u;
    var hi = pts_len - 1u;
    while (lo < hi) {
        let mid = (lo + hi) >> 1u;
        let mp = bitcast<f32>(static_data[show.off_curve_points + (pts_start + mid) * 2u]);
        if (mp <= pos) {
            lo = mid + 1u;
        } else {
            hi = mid;
        }
    }
    let seg_idx = lo - 1u;
    let prev = show.off_curve_points + (pts_start + seg_idx) * 2u;
    let next = show.off_curve_points + (pts_start + seg_idx + 1u) * 2u;
    let x0 = bitcast<f32>(static_data[prev]);
    let y0 = bitcast<f32>(static_data[prev + 1u]);
    let x1 = bitcast<f32>(static_data[next]);
    let y1 = bitcast<f32>(static_data[next + 1u]);
    let prev_area = bitcast<f32>(static_data[show.off_curve_areas + areas_start + seg_idx]);
    let sb = show.off_curve_segments + (segs_start + seg_idx) * 4u;
    let kind = static_data[sb];
    let rate = bitcast<f32>(static_data[sb + 1u]);
    let scale = bitcast<f32>(static_data[sb + 2u]);
    let inv_rate = bitcast<f32>(static_data[sb + 3u]);
    let dt = pos - x0;
    var delta = 0.0;
    switch (kind) {
        case 0u: {
            let val = y0 + dt * rate;
            delta = dt * (y0 + val) * 0.5;
        }
        case 1u: { delta = dt * y1; }
        case 2u: { delta = dt * y0; }
        case 3u: {
            let val = y0 + scale * (exp(rate * dt) - 1.0);
            delta = (y0 - scale) * dt + (val - y0) * inv_rate;
        }
        default: {
            let val = y1 + scale * (exp(rate * (pos - x1)) - 1.0);
            delta = (y1 - scale) * dt + (val - y0) * inv_rate;
        }
    }
    return prev_area + delta;
}

fn sample_curve_integral(curve_idx: u32, pos: f32) -> f32 {
    let cb = show.off_curves + curve_idx * 7u;
    let pts_start = static_data[cb];
    let pts_len = static_data[cb + 1u];
    let areas_start = static_data[cb + 2u];
    let segs_start = static_data[cb + 4u];
    if (pts_len == 0u || !is_finite_f32(pos)) {
        return nan_f32();
    }
    return real_f32(
        curve_area_at(pts_start, pts_len, areas_start, segs_start, pos)
            - curve_area_at(pts_start, pts_len, areas_start, segs_start, 0.0)
    );
}

fn curve_seg_invert(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    kind: u32,
    scale: f32,
    inv_rate: f32,
    target_val: f32,
) -> f32 {
    if (target_val == y0) {
        return x0;
    }
    if (target_val == y1) {
        return x1;
    }
    switch (kind) {
        case 0u: { return x0 + (target_val - y0) * scale; }
        case 3u: {
            let arg = max(1.0 + (target_val - y0) / scale, 1.1754944e-38);
            return clamp(x0 + inv_rate * log(arg), x0, x1);
        }
        default: {
            let arg = max(1.0 + (target_val - y1) / scale, 1.1754944e-38);
            return clamp(x1 + inv_rate * log(arg), x0, x1);
        }
    }
}

fn sample_curve_crossing(curve_idx: u32, target_val: f32, bound: f32, is_last: bool) -> f32 {
    let cb = show.off_curves + curve_idx * 7u;
    let pts_start = static_data[cb];
    let pts_len = static_data[cb + 1u];
    let segs_start = static_data[cb + 4u];
    if (pts_len == 0u || is_nan_f32(target_val) || is_nan_f32(bound)) {
        return nan_f32();
    }
    if (pts_len == 1u) {
        let p0 = show.off_curve_points + pts_start * 2u;
        let x0 = bitcast<f32>(static_data[p0]);
        let y0 = bitcast<f32>(static_data[p0 + 1u]);
        if (target_val != y0) {
            return nan_f32();
        }
        if (!is_last) {
            return real_f32(max(x0, bound));
        }
        return select(nan_f32(), real_f32(x0), x0 <= bound);
    }
    if (!is_last) {
        for (var i = 0u; i + 1u < pts_len; i = i + 1u) {
            let p0 = show.off_curve_points + (pts_start + i) * 2u;
            let p1 = show.off_curve_points + (pts_start + i + 1u) * 2u;
            let x0 = bitcast<f32>(static_data[p0]);
            let y0 = bitcast<f32>(static_data[p0 + 1u]);
            let x1 = bitcast<f32>(static_data[p1]);
            let y1 = bitcast<f32>(static_data[p1 + 1u]);
            if (x1 < bound) {
                continue;
            }
            let lo = min(y0, y1);
            let hi = max(y0, y1);
            if (!(target_val >= lo && target_val <= hi)) {
                continue;
            }
            let sb = show.off_curve_segments + (segs_start + i) * 4u;
            let kind = static_data[sb];
            let scale = bitcast<f32>(static_data[sb + 2u]);
            let inv_rate = bitcast<f32>(static_data[sb + 3u]);
            if (kind == 0u && y0 == y1) {
                return real_f32(max(x0, bound));
            } else if (kind == 1u) {
                if (x0 >= bound) {
                    return real_f32(x0);
                } else if (target_val == y1) {
                    return real_f32(bound);
                }
            } else if (kind == 2u) {
                if (target_val == y0) {
                    return real_f32(max(x0, bound));
                }
                return real_f32(x1);
            } else {
                let x = curve_seg_invert(x0, y0, x1, y1, kind, scale, inv_rate, target_val);
                if (x >= bound) {
                    return real_f32(x);
                }
            }
        }
        return nan_f32();
    } else {
        var i = pts_len - 1u;
        loop {
            if (i == 0u) {
                break;
            }
            i = i - 1u;
            let p0 = show.off_curve_points + (pts_start + i) * 2u;
            let p1 = show.off_curve_points + (pts_start + i + 1u) * 2u;
            let x0 = bitcast<f32>(static_data[p0]);
            let y0 = bitcast<f32>(static_data[p0 + 1u]);
            let x1 = bitcast<f32>(static_data[p1]);
            let y1 = bitcast<f32>(static_data[p1 + 1u]);
            if (x0 > bound || target_val == y0) {
                continue;
            }
            let lo = min(y0, y1);
            let hi = max(y0, y1);
            if (!(target_val >= lo && target_val <= hi)) {
                continue;
            }
            let sb = show.off_curve_segments + (segs_start + i) * 4u;
            let kind = static_data[sb];
            let scale = bitcast<f32>(static_data[sb + 2u]);
            let inv_rate = bitcast<f32>(static_data[sb + 3u]);
            if (kind == 1u) {
                if (target_val == y1 && x0 <= bound) {
                    return real_f32(x0);
                }
            } else if (kind == 2u) {
                if (target_val == y1 && x1 <= bound) {
                    return real_f32(x1);
                }
            } else {
                let x = curve_seg_invert(x0, y0, x1, y1, kind, scale, inv_rate, target_val);
                if (x <= bound) {
                    return real_f32(x);
                }
            }
        }
        let p0 = show.off_curve_points + pts_start * 2u;
        let x0 = bitcast<f32>(static_data[p0]);
        let y0 = bitcast<f32>(static_data[p0 + 1u]);
        if (target_val == y0 && x0 <= bound) {
            return real_f32(x0);
        }
        return nan_f32();
    }
}

// @SECTION:marks
fn live_mark_first(tr_start: u32, tr_len: u32, origin: u32, live_ticks_base: u32) -> u32 {
    var lo = 0u;
    var hi = tr_len;
    while (lo < hi) {
        let mid = (lo + hi) >> 1u;
        if (batch_words[live_ticks_base + tr_start + mid] < origin) {
            lo = mid + 1u;
        } else {
            hi = mid;
        }
    }
    return lo;
}

fn sample_mark_at(d: DispatchItem, mark_idx: u32, idx: i32) -> f32 {
    let mb = show.off_marks + mark_idx * 11u;
    let live = static_data[mb + 10u];
    if (live != 0xffffffffu) {
        let tr_start = batch_words[d.live_tracks_base + live * 2u];
        let tr_len = batch_words[d.live_tracks_base + live * 2u + 1u];
        let first = live_mark_first(tr_start, tr_len, d.origin_ticks, d.live_ticks_base);
        let len = tr_len - first;
        if (idx < 0 || u32(idx) >= len) {
            return nan_f32();
        }
        let tick = batch_words[d.live_ticks_base + tr_start + first + u32(idx)];
        return f32(tick - d.origin_ticks) * 1e-6;
    }
    let track_start = static_data[mb];
    let first = static_data[mb + 7u];
    let end = static_data[mb + 8u];
    let origin = static_data[mb + 9u];
    let len = end - first;
    if (idx < 0 || u32(idx) >= len) {
        return nan_f32();
    }
    let tick = static_data[show.off_mark_ticks + track_start + first + u32(idx)];
    return f32(tick - origin) * 1e-6;
}

fn sample_mark_duration(d: DispatchItem, mark_idx: u32, idx: i32) -> f32 {
    let mb = show.off_marks + mark_idx * 11u;
    let live = static_data[mb + 10u];
    if (live != 0xffffffffu) {
        let tr_start = batch_words[d.live_tracks_base + live * 2u];
        let tr_len = batch_words[d.live_tracks_base + live * 2u + 1u];
        let first = live_mark_first(tr_start, tr_len, d.origin_ticks, d.live_ticks_base);
        let len = tr_len - first;
        if (idx < 0 || u32(idx) >= len) {
            return nan_f32();
        }
        return 0.0;
    }
    let dur_start = static_data[mb + 2u];
    let dur_len = static_data[mb + 3u];
    let first = static_data[mb + 7u];
    let end = static_data[mb + 8u];
    let len = end - first;
    if (idx < 0 || u32(idx) >= len) {
        return nan_f32();
    }
    if (dur_len == 0u) {
        return 0.0;
    }
    let dur = static_data[show.off_mark_ticks + dur_start + first + u32(idx)];
    return f32(dur) * 1e-6;
}

fn sample_mark_last_index(d: DispatchItem, mark_idx: u32, seconds: f32) -> i32 {
    if (seconds < 0.0 || is_nan_f32(seconds)) {
        return -1;
    }
    let mb = show.off_marks + mark_idx * 11u;
    let live = static_data[mb + 10u];
    let ticks_off = u32(clamp(seconds * 1000000.0, 0.0, 4294967040.0));
    if (live != 0xffffffffu) {
        let tr_start = batch_words[d.live_tracks_base + live * 2u];
        let tr_len = batch_words[d.live_tracks_base + live * 2u + 1u];
        let first = live_mark_first(tr_start, tr_len, d.origin_ticks, d.live_ticks_base);
        let len = tr_len - first;
        if (len == 0u) {
            return -1;
        }
        let at = d.origin_ticks + ticks_off;
        var lo = 0u;
        var hi = len;
        while (lo < hi) {
            let mid = (lo + hi) >> 1u;
            let t = batch_words[d.live_ticks_base + tr_start + first + mid];
            if (t <= at) {
                lo = mid + 1u;
            } else {
                hi = mid;
            }
        }
        if (lo == 0u) {
            return -1;
        }
        return i32(lo - 1u);
    }
    let track_start = static_data[mb];
    let first = static_data[mb + 7u];
    let end = static_data[mb + 8u];
    let origin = static_data[mb + 9u];
    let len = end - first;
    if (len == 0u) {
        return -1;
    }
    let at = origin + ticks_off;
    var lo = 0u;
    var hi = len;
    while (lo < hi) {
        let mid = (lo + hi) >> 1u;
        let t = static_data[show.off_mark_ticks + track_start + first + mid];
        if (t <= at) {
            lo = mid + 1u;
        } else {
            hi = mid;
        }
    }
    if (lo == 0u) {
        return -1;
    }
    return i32(lo - 1u);
}

fn sample_mark_text(d: DispatchItem, mark_idx: u32, idx: i32, ch: i32) -> i32 {
    if (idx < 0 || ch < 0) {
        return 0;
    }
    let mb = show.off_marks + mark_idx * 11u;
    if (static_data[mb + 10u] != 0xffffffffu) {
        return 0;
    }
    let codes_start = static_data[mb + 4u];
    let spans_start = static_data[mb + 5u];
    let spans_len = static_data[mb + 6u];
    let first = static_data[mb + 7u];
    let end = static_data[mb + 8u];
    if (spans_len == 0u || u32(idx) >= (end - first)) {
        return 0;
    }
    let sp = show.off_mark_ticks + spans_start + 2u * (first + u32(idx));
    let s0 = static_data[sp];
    let slen = static_data[sp + 1u];
    if (u32(ch) >= slen) {
        return 0;
    }
    return i32(static_data[show.off_mark_ticks + codes_start + s0 + u32(ch)]);
}

// @SECTION:track
fn sample_track(track_idx: u32, channel: i32, seconds: f32) -> f32 {
    let tb = show.off_audio_tracks + track_idx * 6u;
    let samples_start = static_data[tb];
    let samples_len = static_data[tb + 1u];
    let channels = static_data[tb + 2u];
    let signed_flag = static_data[tb + 3u];
    let rate = bitcast<f32>(static_data[tb + 4u]);
    let origin = bitcast<f32>(static_data[tb + 5u]);
    if (channels == 0u || channel < 0 || u32(channel) >= channels) {
        return 0.0;
    }
    let count = samples_len / channels;
    let position = (origin + seconds) * rate;
    if (is_nan_f32(position)) {
        return nan_f32();
    }
    if (count == 0u || position < 0.0 || position > f32(count - 1u)) {
        return 0.0;
    }
    let idx = u32(position);
    let frac = position - f32(idx);
    let idx1 = min(idx + 1u, count - 1u);
    let b0 = f32(read_u8(show.off_audio_samples, samples_start + idx * channels + u32(channel)));
    let b1 = f32(read_u8(show.off_audio_samples, samples_start + idx1 * channels + u32(channel)));
    let a = select(b0 / 255.0, b0 / 127.5 - 1.0, signed_flag != 0u);
    let b = select(b1 / 255.0, b1 / 127.5 - 1.0, signed_flag != 0u);
    return real_f32(a + (b - a) * frac);
}

// @SECTION:glyph
fn find_glyph(font_idx: u32, code: i32) -> i32 {
    if (code < 0) {
        return -1;
    }
    let fb = show.off_fonts + font_idx * 4u;
    let g_start = static_data[fb + 1u];
    let g_len = static_data[fb + 2u];
    let tgt_code = u32(code);
    var lo = 0u;
    var hi = g_len;
    while (lo < hi) {
        let mid = (lo + hi) >> 1u;
        let c = static_data[show.off_glyphs + (g_start + mid) * 7u];
        if (c < tgt_code) {
            lo = mid + 1u;
        } else {
            hi = mid;
        }
    }
    if (lo < g_len && static_data[show.off_glyphs + (g_start + lo) * 7u] == tgt_code) {
        return i32(g_start + lo);
    }
    return -1;
}

fn sample_glyph_height(font_idx: u32) -> f32 {
    return bitcast<f32>(static_data[show.off_fonts + font_idx * 4u]);
}

fn sample_glyph_advance(font_idx: u32, code: i32) -> f32 {
    let g = find_glyph(font_idx, code);
    if (g < 0) {
        return 0.0;
    }
    return bitcast<f32>(static_data[show.off_glyphs + u32(g) * 7u + 1u]);
}

fn sample_glyph_cov_at(cov_base: u32, g_off: u32, w: u32, h: u32, c: f32, r: f32) -> f32 {
    if (c < 0.0 || r < 0.0 || c >= f32(w) || r >= f32(h)) {
        return 0.0;
    }
    let idx = cov_base + g_off + u32(r) * w + u32(c);
    return f32(read_u8(show.off_glyph_coverage, idx)) / 255.0;
}

fn sample_glyph_coverage(font_idx: u32, code: i32, x: f32, y: f32) -> f32 {
    let g = find_glyph(font_idx, code);
    if (g < 0 || !is_finite_f32(x) || !is_finite_f32(y)) {
        return 0.0;
    }
    let fb = show.off_fonts + font_idx * 4u;
    let height = bitcast<f32>(static_data[fb]);
    let cov_base = static_data[fb + 3u];
    let gb = show.off_glyphs + u32(g) * 7u;
    let g_left = bitcast<i32>(static_data[gb + 2u]);
    let g_top = bitcast<i32>(static_data[gb + 3u]);
    let w = static_data[gb + 4u];
    let h = static_data[gb + 5u];
    let g_off = static_data[gb + 6u];
    let col = x - f32(g_left) - 0.5;
    let row = (height - y) - f32(g_top) - 0.5;
    if (!(col > -1.0 && row > -1.0)) {
        return 0.0;
    }
    let left = floor(col);
    let top = floor(row);
    let across = col - left;
    let down = row - top;
    let t0 = sample_glyph_cov_at(cov_base, g_off, w, h, left, top);
    let t1 = sample_glyph_cov_at(cov_base, g_off, w, h, left + 1.0, top);
    let b0 = sample_glyph_cov_at(cov_base, g_off, w, h, left, top + 1.0);
    let b1 = sample_glyph_cov_at(cov_base, g_off, w, h, left + 1.0, top + 1.0);
    let top_row = t0 + (t1 - t0) * across;
    let bot_row = b0 + (b1 - b0) * across;
    return top_row + (bot_row - top_row) * down;
}

// @SECTION:image
fn sample_image_at(pix_base: u32, frame_base: u32, w: u32, h: u32, c: f32, r: f32) -> vec3<f32> {
    if (c < 0.0 || r < 0.0 || c >= f32(w) || r >= f32(h)) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }
    let idx = pix_base + frame_base + (u32(r) * w + u32(c)) * 3u;
    return vec3<f32>(
        f32(read_u8(show.off_image_pixels, idx)) / 255.0,
        f32(read_u8(show.off_image_pixels, idx + 1u)) / 255.0,
        f32(read_u8(show.off_image_pixels, idx + 2u)) / 255.0,
    );
}

fn sample_image_color(img_idx: u32, frame: i32, x: f32, y: f32) -> vec3<f32> {
    let ib = show.off_images + img_idx * 5u;
    let w = static_data[ib];
    let h = static_data[ib + 1u];
    let frames = static_data[ib + 2u];
    let pix_base = static_data[ib + 4u];
    if (frames == 0u || !is_finite_f32(x) || !is_finite_f32(y)) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }
    let f_idx = u32(donder_irem(frame, i32(frames)));
    let col = x - 0.5;
    let row = f32(h) - y - 0.5;
    if (!(col > -1.0 && row > -1.0)) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }
    let left = floor(col);
    let top = floor(row);
    let across = col - left;
    let down = row - top;
    let frame_base = f_idx * w * h * 3u;
    let t0 = sample_image_at(pix_base, frame_base, w, h, left, top);
    let t1 = sample_image_at(pix_base, frame_base, w, h, left + 1.0, top);
    let b0 = sample_image_at(pix_base, frame_base, w, h, left, top + 1.0);
    let b1 = sample_image_at(pix_base, frame_base, w, h, left + 1.0, top + 1.0);
    let top_row = t0 + (t1 - t0) * across;
    let bot_row = b0 + (b1 - b0) * across;
    return top_row + (bot_row - top_row) * down;
}

// @SECTION:tail
fn mark_length(d: DispatchItem, res_idx: u32) -> i32 {
    let mb = show.off_marks + res_idx * 11u;
    let live = static_data[mb + 10u];
    if (live != 0xffffffffu) {
        let tr_start = batch_words[d.live_tracks_base + live * 2u];
        let tr_len = batch_words[d.live_tracks_base + live * 2u + 1u];
        var lo = 0u;
        var hi = tr_len;
        while (lo < hi) {
            let mid = (lo + hi) >> 1u;
            if (batch_words[d.live_ticks_base + tr_start + mid] < d.origin_ticks) {
                lo = mid + 1u;
            } else {
                hi = mid;
            }
        }
        return i32(tr_len - lo);
    }
    return i32(static_data[mb + 8u] - static_data[mb + 7u]);
}

fn array_length(res_idx: u32) -> i32 {
    return i32(static_data[show.off_arrays + res_idx * 2u + 1u]);
}

fn read_color_table(color_idx: u32) -> vec3<f32> {
    let cb = show.off_colors + color_idx * 3u;
    return vec3<f32>(
        bitcast<f32>(static_data[cb]),
        bitcast<f32>(static_data[cb + 1u]),
        bitcast<f32>(static_data[cb + 2u]),
    );
}

fn read_live_value(d: DispatchItem, idx: i32) -> f32 {
    return bitcast<f32>(batch_words[d.live_values_base + u32(idx)]);
}
