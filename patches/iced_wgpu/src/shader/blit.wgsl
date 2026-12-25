// OpenGL ES Shading Language 3.00 (`#version 300 es`), Section 4.5.4 ("Default Precision
// Qualifiers") defines no default `float` precision in fragment shaders. Chromium's ANGLE WebGL2
// translator strips global `precision highp float;` directives and qualifies declarations
// individually, leaving Naga's anonymous array constructors (`vec2[6](...)`) without a precision
// qualifier on ARM Mali GPUs (`S0032`). Compute quad UVs directly from `vertex_index` instead.
fn blit_uv(vertex_index: u32) -> vec2<f32> {
    switch vertex_index {
        case 1u: { return vec2<f32>(1.0, 0.0); }
        case 2u, 5u: { return vec2<f32>(1.0, 1.0); }
        case 4u: { return vec2<f32>(0.0, 1.0); }
        default: { return vec2<f32>(0.0, 0.0); }
    }
}

@group(0) @binding(0) var u_sampler: sampler;
@group(0) @binding(1) var<uniform> u_ratio: vec4<f32>;
@group(1) @binding(0) var u_texture: texture_2d<f32>;

struct VertexInput {
    @builtin(vertex_index) vertex_index: u32,
}

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(input: VertexInput) -> VertexOutput {
    let uv = blit_uv(input.vertex_index);

    var out: VertexOutput;
    out.uv = uv * u_ratio.xy;
    out.position = vec4<f32>(uv * vec2(2.0, -2.0) + vec2(-1.0, 1.0), 0.0, 1.0);

    return out;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    return textureSample(u_texture, u_sampler, input.uv);
}
