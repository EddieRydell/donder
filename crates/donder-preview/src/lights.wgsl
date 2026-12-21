struct Sprite {
    @builtin(position) position: vec4f,
    @location(0) offset: vec2f,
    @location(1) lamp: vec4f,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32, @location(0) geometry: vec4f,
          @location(1) lamp: vec4f) -> Sprite {
    let corners = array<vec2f, 6>(
        vec2f(-1, -1), vec2f(1, -1), vec2f(1, 1),
        vec2f(-1, -1), vec2f(1, 1), vec2f(-1, 1)
    );
    let offset = 3.5 * corners[index];
    return Sprite(vec4f(geometry.xy + geometry.zw * offset, 0, 1), offset, lamp);
}

@fragment
fn light(s: Sprite) -> @location(0) vec4f {
    let radius = length(s.offset);
    let half_pixel = 1.0 / s.lamp.a;
    let disk = 1.0 - smoothstep(1.0 - half_pixel, 1.0 + half_pixel, radius);
    let glow = 0.25 * exp(-0.6 * radius * radius);
    return vec4f(s.lamp.rgb * mix(glow, 1.0, disk), 1.0);
}
