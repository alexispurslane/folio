struct GradientVertexInput {
    @builtin(vertex_index) vertex_index: u32,
    @location(0) @interpolate(flat) colors_1: vec4<u32>,
    @location(1) @interpolate(flat) colors_2: vec4<u32>,
    @location(2) @interpolate(flat) colors_3: vec4<u32>,
    @location(3) @interpolate(flat) colors_4: vec4<u32>,
    @location(4) @interpolate(flat) offsets: vec4<u32>,
    @location(5) direction: vec4<f32>,
    @location(6) position_and_scale: vec4<f32>,
    @location(7) border_color: vec4<f32>,
    @location(8) border_radius: vec4<f32>,
    @location(9) border_width: f32,
    @location(10) snap: u32,
}

struct GradientVertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(1) @interpolate(flat) colors_1: vec4<u32>,
    @location(2) @interpolate(flat) colors_2: vec4<u32>,
    @location(3) @interpolate(flat) colors_3: vec4<u32>,
    @location(4) @interpolate(flat) colors_4: vec4<u32>,
    @location(5) @interpolate(flat) offsets: vec4<u32>,
    @location(6) direction: vec4<f32>,
    @location(7) position_and_scale: vec4<f32>,
    @location(8) border_color: vec4<f32>,
    @location(9) border_radius: vec4<f32>,
    @location(10) border_width: f32,
}

@vertex
fn gradient_vs_main(input: GradientVertexInput) -> GradientVertexOutput {
    var out: GradientVertexOutput;

    var pos: vec2<f32> = input.position_and_scale.xy * globals.scale;
    var scale: vec2<f32> = input.position_and_scale.zw * globals.scale;

    var pos_snap = vec2<f32>(0.0, 0.0);
    var scale_snap = vec2<f32>(0.0, 0.0);

    if bool(input.snap) {
        pos_snap = round(pos + vec2(0.001, 0.001)) - pos;
        scale_snap = round(pos + scale + vec2(0.001, 0.001)) - pos - pos_snap - scale;
    }

    var min_border_radius = min(input.position_and_scale.z, input.position_and_scale.w) * 0.5;
    var border_radius: vec4<f32> = vec4<f32>(
        min(input.border_radius.x, min_border_radius),
        min(input.border_radius.y, min_border_radius),
        min(input.border_radius.z, min_border_radius),
        min(input.border_radius.w, min_border_radius)
    );

    var transform: mat4x4<f32> = mat4x4<f32>(
        vec4<f32>(scale.x + scale_snap.x + 1.0, 0.0, 0.0, 0.0),
        vec4<f32>(0.0, scale.y + scale_snap.y + 1.0, 0.0, 0.0),
        vec4<f32>(0.0, 0.0, 1.0, 0.0),
        vec4<f32>(pos + pos_snap - vec2<f32>(0.5, 0.5), 0.0, 1.0)
    );

    out.position = globals.transform * transform * vec4<f32>(vertex_position(input.vertex_index), 0.0, 1.0);
    out.colors_1 = input.colors_1;
    out.colors_2 = input.colors_2;
    out.colors_3 = input.colors_3;
    out.colors_4 = input.colors_4;
    out.offsets = input.offsets;
    out.direction = input.direction * globals.scale;
    out.position_and_scale = vec4<f32>(pos + pos_snap, scale + scale_snap);
    out.border_color = premultiply(input.border_color);
    out.border_radius = border_radius * globals.scale;
    out.border_width = input.border_width * globals.scale;

    return out;
}

fn random(coords: vec2<f32>) -> f32 {
    return fract(sin(dot(coords, vec2(12.9898, 78.233))) * 43758.5453);
}

// OpenGL ES Shading Language 3.00 (`#version 300 es`), Section 4.5.4 ("Default Precision
// Qualifiers") defines no default `float` precision in fragment shaders. Chromium's ANGLE WebGL2
// translator strips global `precision highp float;` directives and qualifies variable declarations
// individually, leaving Naga's anonymous array constructors (`vec4[8](...)`, `float[8](...)`)
// without a precision qualifier on ARM Mali GPUs (`S0032: no default precision defined`).
// Select stops directly from the packed `vec4` values so zero GLSL array constructors are emitted.
fn gradient_offset_at(idx: i32, offsets_1: vec4<f32>, offsets_2: vec4<f32>) -> f32 {
    switch idx {
        case 0: { return offsets_1.x; }
        case 1: { return offsets_1.y; }
        case 2: { return offsets_1.z; }
        case 3: { return offsets_1.w; }
        case 4: { return offsets_2.x; }
        case 5: { return offsets_2.y; }
        case 6: { return offsets_2.z; }
        default: { return offsets_2.w; }
    }
}

fn gradient_color_at(
    idx: i32,
    colors_1: vec4<u32>,
    colors_2: vec4<u32>,
    colors_3: vec4<u32>,
    colors_4: vec4<u32>,
) -> vec4<f32> {
    switch idx {
        case 0: { return unpack_color(colors_1.xy); }
        case 1: { return unpack_color(colors_1.zw); }
        case 2: { return unpack_color(colors_2.xy); }
        case 3: { return unpack_color(colors_2.zw); }
        case 4: { return unpack_color(colors_3.xy); }
        case 5: { return unpack_color(colors_3.zw); }
        case 6: { return unpack_color(colors_4.xy); }
        default: { return unpack_color(colors_4.zw); }
    }
}

/// Returns the current interpolated color with a max 8-stop gradient.
fn gradient(
    raw_position: vec2<f32>,
    direction: vec4<f32>,
    colors_1: vec4<u32>,
    colors_2: vec4<u32>,
    colors_3: vec4<u32>,
    colors_4: vec4<u32>,
    offsets_1: vec4<f32>,
    offsets_2: vec4<f32>,
    last_index: i32,
) -> vec4<f32> {
    let start = direction.xy;
    let end = direction.zw;

    let v1 = end - start;
    let v2 = raw_position - start;
    let unit = normalize(v1);
    let coord_offset = dot(unit, v2) / length(v1);

    var color = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    let noise_granularity: f32 = 0.3 / 255.0;

    for (var i: i32 = 0; i < last_index; i++) {
        let curr_offset = gradient_offset_at(i, offsets_1, offsets_2);
        let next_offset = gradient_offset_at(i + 1, offsets_1, offsets_2);

        if (coord_offset <= offsets_1.x) {
            color = gradient_color_at(0, colors_1, colors_2, colors_3, colors_4);
        }

        if (curr_offset <= coord_offset && coord_offset <= next_offset) {
            let from_ = gradient_color_at(i, colors_1, colors_2, colors_3, colors_4);
            let to_ = gradient_color_at(i + 1, colors_1, colors_2, colors_3, colors_4);
            let factor = smoothstep(curr_offset, next_offset, coord_offset);

            color = interpolate_color(from_, to_, factor);
        }

        if (coord_offset >= gradient_offset_at(last_index, offsets_1, offsets_2)) {
            color = gradient_color_at(last_index, colors_1, colors_2, colors_3, colors_4);
        }
    }

    return color + mix(-noise_granularity, noise_granularity, random(raw_position));
}

@fragment
fn gradient_fs_main(input: GradientVertexOutput) -> @location(0) vec4<f32> {
    let offsets_1: vec4<f32> = unpack_u32(input.offsets.xy);
    let offsets_2: vec4<f32> = unpack_u32(input.offsets.zw);

    var last_index = 7;
    for (var i: i32 = 0; i <= 7; i++) {
        if (gradient_offset_at(i, offsets_1, offsets_2) > 1.0) {
            last_index = i - 1;
            break;
        }
    }

    var mixed_color: vec4<f32> = gradient(
        input.position.xy,
        input.direction,
        input.colors_1,
        input.colors_2,
        input.colors_3,
        input.colors_4,
        offsets_1,
        offsets_2,
        last_index,
    );

    let pos = input.position_and_scale.xy;
    let scale = input.position_and_scale.zw;

    var dist: f32 = rounded_box_sdf(
        -(input.position.xy - pos - scale / 2.0) * 2.0,
        scale,
        input.border_radius * 2.0
    ) / 2.0;

    if (input.border_width > 0.0) {
        mixed_color = mix(
            mixed_color,
            input.border_color,
            clamp(0.5 + dist + input.border_width, 0.0, 1.0)
        );
    }

    return mixed_color * clamp(0.5 - dist, 0.0, 1.0);
}
