struct Uniforms {
    view_projection: mat4x4<f32>,
    // Width and height in pixels, pixels per meter at clip w 1, the smallest radius in pixels.
    screen_scale_min_radius: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> uniforms: Uniforms;

struct VertexInput {
    @builtin(vertex_index) vertex_index: u32,
    @location(0) position_radius: vec4<f32>,
    @location(1) color: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(input: VertexInput) -> VertexOutput {
    let corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    let local = corners[input.vertex_index];
    let screen = uniforms.screen_scale_min_radius.xy;
    let scale = uniforms.screen_scale_min_radius.z;
    let min_radius = uniforms.screen_scale_min_radius.w;
    let clip = uniforms.view_projection * vec4<f32>(input.position_radius.xyz, 1.0);

    var output: VertexOutput;
    output.local = local;
    output.color = input.color;
    // Behind the camera: off every edge.
    if (clip.w <= 0.0) {
        output.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return output;
    }
    // A light is a disc facing the camera, as wide as it is at its distance.
    let radius = max(input.position_radius.w * scale / clip.w, min_radius);
    let center = clip.xyz / clip.w;
    // Nearer lights cover the ones behind them, but one that is off covers none.
    let off = all(input.color.rgb <= vec3<f32>(0.0));
    let depth = select(center.z, 1.0, off);
    output.position = vec4<f32>(center.xy + local * radius * 2.0 / screen, depth, 1.0);
    return output;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    if (dot(input.local, input.local) > 1.0) {
        discard;
    }
    return input.color;
}
