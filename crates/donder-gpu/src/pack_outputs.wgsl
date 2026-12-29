// Pack logical `frame_buffers` pixels directly into controller / FSEQ channel
// bytes (`u32` words = 4 bytes/thread), matching `donder-runtime/src/patch.rs`
// (gamma/brightness lookup tables, 8-frame temporal dithering, RGB/RGBW/palette).

struct OutputSlot {
    pixel: u32,
    slot_info: u32,
}

@group(0) @binding(0) var<storage, read> frame_buffers: array<u32>;
@group(0) @binding(1) var<storage, read> slots: array<OutputSlot>;
@group(0) @binding(2) var<storage, read> lookups: array<u32>;
@group(0) @binding(3) var<storage, read> palettes: array<u32>;
@group(0) @binding(4) var<storage, read> frame_numbers: array<u32>;
@group(0) @binding(5) var<storage, read_write> out_packed: array<u32>;
@group(0) @binding(6) var<uniform> info: vec4<u32>; // x=root_offset_words, y=plan_pixels, z=frame_words, w=frame_count

const DITHER = array<u32, 8>(16u, 144u, 80u, 208u, 48u, 176u, 112u, 240u);
const LOOKUP_NONE: u32 = 4095u;

fn is_nan_f32(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7fffffffu) > 0x7f800000u;
}

fn ord_to_f32(u: u32) -> f32 {
    let b = select(~u, u ^ 0x80000000u, (u & 0x80000000u) != 0u);
    return bitcast<f32>(b);
}

fn lit_channel(x: f32) -> f32 {
    return select(0.0, x, !is_nan_f32(x));
}

fn channel_level(pix: vec3<f32>, tgt: vec3<f32>) -> f32 {
    if (tgt.x == tgt.y && tgt.y == tgt.z) {
        return max(max(pix.x, pix.y), pix.z) * tgt.x;
    }
    var lvl: f32 = 1.0;
    if (tgt.x > 0.0) {
        lvl = min(lvl, pix.x / tgt.x);
    }
    if (tgt.y > 0.0) {
        lvl = min(lvl, pix.y / tgt.y);
    }
    if (tgt.z > 0.0) {
        lvl = min(lvl, pix.z / tgt.z);
    }
    return lvl;
}

fn eval_byte(slot: OutputSlot, frame_base: u32, frame_num: u32) -> u32 {
    if (slot.pixel == 0xffffffffu) {
        return 0u;
    }
    let off = frame_base + slot.pixel * 3u;
    let r = ord_to_f32(frame_buffers[off]);
    let g = ord_to_f32(frame_buffers[off + 1u]);
    let b = ord_to_f32(frame_buffers[off + 2u]);

    let encoding = slot.slot_info & 3u;
    let ch = (slot.slot_info >> 2u) & 3u;
    let dither = (slot.slot_info >> 4u) & 1u;
    let dither_phase = (slot.slot_info >> 5u) & 7u;
    let lookup_idx = (slot.slot_info >> 8u) & 0xfffu;
    let palette_idx = (slot.slot_info >> 20u) & 0xfffu;

    var ch_val: f32 = 0.0;
    if (encoding == 0u) {
        // RGB
        if (ch == 0u) {
            ch_val = r;
        } else if (ch == 1u) {
            ch_val = g;
        } else {
            ch_val = b;
        }
    } else if (encoding == 1u) {
        // RGBW
        let lr = lit_channel(r);
        let lg = lit_channel(g);
        let lb = lit_channel(b);
        let w = min(min(lr, lg), lb);
        if (ch == 0u) {
            ch_val = lr - w;
        } else if (ch == 1u) {
            ch_val = lg - w;
        } else if (ch == 2u) {
            ch_val = lb - w;
        } else {
            ch_val = w;
        }
    } else {
        // Palette channels
        let packed = palettes[palette_idx * 4u + ch];
        let tr = f32((packed >> 16u) & 0xffu) / 255.0;
        let tg = f32((packed >> 8u) & 0xffu) / 255.0;
        let tb = f32(packed & 0xffu) / 255.0;
        ch_val = channel_level(
            vec3<f32>(lit_channel(r), lit_channel(g), lit_channel(b)),
            vec3<f32>(tr, tg, tb),
        );
    }

    let clamped = clamp(lit_channel(ch_val), 0.0, 1.0) * 255.0;
    var level: u32 = 0u;
    if (lookup_idx == LOOKUP_NONE) {
        level = u32(clamped * 256.0);
    } else {
        let idx = min(u32(clamped), 254u);
        let base = lookup_idx * 256u + idx;
        let lo = f32(lookups[base]);
        let hi = f32(lookups[base + 1u]);
        level = u32(lo + (hi - lo) * (clamped - f32(idx)));
    }

    var threshold: u32 = 128u;
    if (dither != 0u) {
        threshold = DITHER[(frame_num + dither_phase) & 7u];
    }
    return min((level + threshold) >> 8u, 255u);
}

@compute @workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let word_idx = gid.x;
    let frame_idx = gid.y;
    if (word_idx >= info.z || frame_idx >= info.w) {
        return;
    }
    let frame_base = info.x + frame_idx * info.y * 3u;
    let frame_num = frame_numbers[frame_idx];
    let sbase = word_idx * 4u;
    let b0 = eval_byte(slots[sbase], frame_base, frame_num);
    let b1 = eval_byte(slots[sbase + 1u], frame_base, frame_num);
    let b2 = eval_byte(slots[sbase + 2u], frame_base, frame_num);
    let b3 = eval_byte(slots[sbase + 3u], frame_base, frame_num);
    out_packed[frame_idx * info.z + word_idx] = b0 | (b1 << 8u) | (b2 << 16u) | (b3 << 24u);
}
