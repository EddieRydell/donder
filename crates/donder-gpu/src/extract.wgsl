// Decode order-preserving `u32` channels in `frame_buffers` back to plain `f32`
// RGB words for CPU readback (or downstream GPU consumers).

@group(0) @binding(0) var<storage, read> frame_buffers: array<u32>;
@group(0) @binding(1) var<storage, read_write> out_rgb: array<f32>;
@group(0) @binding(2) var<uniform> info: vec4<u32>; // x = root_offset_words, y = plan_pixels, z = frame_count

fn ord_to_f32(u: u32) -> f32 {
    let b = select(~u, u ^ 0x80000000u, (u & 0x80000000u) != 0u);
    return bitcast<f32>(b);
}

@compute @workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let pix = gid.x;
    let frame = gid.y;
    if (pix >= info.y || frame >= info.z) {
        return;
    }
    let out_off = (frame * info.y + pix) * 3u;
    let in_off = info.x + out_off;
    out_rgb[out_off] = ord_to_f32(frame_buffers[in_off]);
    out_rgb[out_off + 1u] = ord_to_f32(frame_buffers[in_off + 1u]);
    out_rgb[out_off + 2u] = ord_to_f32(frame_buffers[in_off + 2u]);
}
