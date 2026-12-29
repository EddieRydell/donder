// Decode order-preserving `u32` RGB channels in `frame_buffers` directly into
// `PreviewColor` (`[u8; 4]` = `Unorm8x4` RGBA with alpha 255) in VRAM so
// `donder-preview` can bind the buffer directly as vertex buffer 1 with zero
// CPU readback.

@group(0) @binding(0) var<storage, read> frame_buffers: array<u32>;
@group(0) @binding(1) var<storage, read_write> out_rgba: array<u32>;
@group(0) @binding(2) var<uniform> info: vec4<u32>; // x = root_offset_words, y = plan_pixels, z = frame_count

fn is_nan_f32(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7fffffffu) > 0x7f800000u;
}

fn ord_to_f32(u: u32) -> f32 {
    let b = select(~u, u ^ 0x80000000u, (u & 0x80000000u) != 0u);
    return bitcast<f32>(b);
}

fn to_byte(x: f32) -> u32 {
    let v = clamp(select(0.0, x, !is_nan_f32(x)), 0.0, 1.0);
    return u32(v * 255.0 + 0.5);
}

@compute @workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let pix = gid.x;
    let frame = gid.y;
    if (pix >= info.y || frame >= info.z) {
        return;
    }
    let idx = frame * info.y + pix;
    let in_off = info.x + idx * 3u;
    let r = to_byte(ord_to_f32(frame_buffers[in_off]));
    let g = to_byte(ord_to_f32(frame_buffers[in_off + 1u]));
    let b = to_byte(ord_to_f32(frame_buffers[in_off + 2u]));
    out_rgba[idx] = r | (g << 8u) | (b << 16u) | 0xff000000u;
}
