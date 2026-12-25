struct Uniforms {
    viewport_px: vec2<f32>,
    target_is_srgb: u32,
    _pad: u32,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var atlas_tex: texture_2d<f32>;
@group(0) @binding(2) var atlas_samp: sampler;

struct VertexIn {
    @builtin(vertex_index) vid: u32,
    @location(0) pos_size: vec4<f32>,
    @location(1) uv_rect: vec4<f32>,
    @location(2) fg_color: vec4<f32>,
    @location(3) bg_color: vec4<f32>,
    @location(4) kind: u32,
};

struct VertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) fg_color: vec4<f32>,
    @location(2) @interpolate(flat) bg_color: vec4<f32>,
    @location(3) @interpolate(flat) kind: u32,
};

fn srgb_to_linear_ch(c: f32) -> f32 {
    if (c <= 0.04045) {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn linear_to_srgb_ch(c: f32) -> f32 {
    if (c <= 0.0031308) {
        return c * 12.92;
    }
    return 1.055 * pow(max(c, 0.0), 1.0 / 2.4) - 0.055;
}

fn srgb_to_linear(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(srgb_to_linear_ch(rgb.x), srgb_to_linear_ch(rgb.y), srgb_to_linear_ch(rgb.z));
}

fn linear_to_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(linear_to_srgb_ch(rgb.x), linear_to_srgb_ch(rgb.y), linear_to_srgb_ch(rgb.z));
}

fn shade_color_glyph(rgb: vec3<f32>, fg_alpha: f32, alpha: f32) -> vec4<f32> {
    if (fg_alpha < 0.995) {
        let dim_t = clamp((1.0 - fg_alpha) * 1.15, 0.0, 0.78);
        let tex_lin = srgb_to_linear(rgb);
        let luma = dot(tex_lin, vec3<f32>(0.2126, 0.7152, 0.0722));
        let desat_lin = mix(
            tex_lin,
            vec3<f32>(luma, luma, luma),
            vec3<f32>(dim_t, dim_t, dim_t),
        );
        if (u.target_is_srgb != 0u) {
            return vec4<f32>(desat_lin, alpha);
        }
        return vec4<f32>(linear_to_srgb(desat_lin), alpha);
    }
    if (u.target_is_srgb != 0u) {
        return vec4<f32>(srgb_to_linear(rgb), alpha);
    }
    return vec4<f32>(rgb, alpha);
}

fn shade_rounded_rect(uv: vec2<f32>, fg: vec4<f32>, params: vec4<f32>) -> vec4<f32> {
    let w = max(params.x, 2.0);
    let h = max(params.y, 2.0);
    let half_w = w * 0.5;
    let half_h = h * 0.5;
    let max_r = -max(-half_w, -half_h);
    let radius = clamp(params.z, 0.0, max_r);
    let px = abs(uv.x - half_w) - (half_w - radius);
    let py = abs(uv.y - half_h) - (half_h - radius);
    let ox = max(px, 0.0);
    let oy = max(py, 0.0);
    let inner_d = -max(-max(px, py), 0.0);
    let outer_dist = sqrt(ox * ox + oy * oy) + inner_d - radius;
    let outer_cov = 1.0 - smoothstep(-0.6, 0.6, outer_dist);
    let stroke = params.w;
    let inner_cov = 1.0 - smoothstep(-0.6, 0.6, outer_dist + max(stroke, 0.0));
    let stroke_cov = clamp(outer_cov - inner_cov, 0.0, 1.0);
    let cov = select(outer_cov, stroke_cov, stroke > 0.0);
    return vec4<f32>(fg.rgb, cov * fg.a);
}

@vertex
fn vs_main(v: VertexIn) -> VertexOut {
    // Compute normalized quad corner coordinates directly without a WGSL `array<vec2<f32>, 6>`
    // constructor so Naga never emits GLSL ES 3.00 anonymous array constructors (`vec2[6](...)`),
    // per OpenGL ES Shading Language 3.00 Section 4.5.4.
    let corner = vec2<f32>(
        select(0.0, 1.0, v.vid == 1u || v.vid == 3u || v.vid == 4u),
        select(0.0, 1.0, v.vid == 2u || v.vid == 4u || v.vid == 5u),
    );
    let px = v.pos_size.xy + corner * v.pos_size.zw;
    let ndc_x = (px.x / max(u.viewport_px.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (px.y / max(u.viewport_px.y, 1.0)) * 2.0;

    var out: VertexOut;
    out.clip_pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = mix(v.uv_rect.xy, v.uv_rect.zw, corner);
    out.kind = v.kind;

    if (v.kind == 1u || v.kind == 2u) {
        let fg_lin = srgb_to_linear(v.fg_color.rgb);
        let bg_lin = srgb_to_linear(v.bg_color.rgb);
        let fg_luma = dot(fg_lin, vec3<f32>(0.2126, 0.7152, 0.0722));
        let bg_luma = dot(bg_lin, vec3<f32>(0.2126, 0.7152, 0.0722));
        out.fg_color = vec4<f32>(fg_lin, v.fg_color.a);
        out.bg_color = vec4<f32>(bg_lin, select(0.0, 1.0, fg_luma < bg_luma));
    } else {
        if (u.target_is_srgb != 0u) {
            out.fg_color = vec4<f32>(srgb_to_linear(v.fg_color.rgb), v.fg_color.a);
        } else {
            out.fg_color = v.fg_color;
        }
        out.bg_color = v.bg_color;
    }

    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    if (in.kind == 0u) {
        return in.fg_color;
    }

    if (in.kind == 3u) {
        // Analytical gradient-corrected anti-aliased wavy spellcheck underline.
        // `in.uv` carries local physical pixel coords `(x, y)` inside `[0..w, 0..h]`;
        // `in.bg_color` packs `(period_px, half_stroke_px, quad_height_px, 0)`.
        let period = max(in.bg_color.x, 4.0);
        let half_stroke = max(in.bg_color.y, 0.55);
        let h = max(in.bg_color.z, 3.0);
        let amp = max((h - half_stroke * 2.0 - 1.2) * 0.5, 0.75);
        let mid_y = h * 0.5;
        let phase = (in.uv.x / period) * 6.2831853;
        let wave_y = mid_y + amp * sin(phase);
        let dy_dx = amp * (6.2831853 / period) * cos(phase);
        let dist = abs(in.uv.y - wave_y) / sqrt(1.0 + dy_dx * dy_dx);
        let alpha = (1.0 - smoothstep(half_stroke - 0.55, half_stroke + 0.55, dist)) * in.fg_color.a;
        if (alpha <= 0.004) {
            discard;
        }
        return vec4<f32>(in.fg_color.rgb, alpha);
    }

    if (in.kind == 4u) {
        let tex = textureSample(atlas_tex, atlas_samp, in.uv);
        let alpha = tex.a * in.fg_color.a;
        if (alpha <= 0.004) {
            discard;
        }
        return shade_color_glyph(tex.rgb, in.fg_color.a, alpha);
    }

    if (in.kind == 5u) {
        let out_col = shade_rounded_rect(in.uv, in.fg_color, in.bg_color);
        if (out_col.a <= 0.004) {
            discard;
        }
        return out_col;
    }

    let sample_cov = textureSample(atlas_tex, atlas_samp, in.uv);
    let cov = select(vec3<f32>(sample_cov.r), sample_cov.rgb, in.kind == 2u) * in.fg_color.a;
    if (max(cov.x, max(cov.y, cov.z)) <= 0.002) {
        discard;
    }

    // Exact linear-light (gamma-correct) compositing with subtle dark-on-light optical
    // stem compensation (CoreText / FreeType style) so dark ink on paper keeps crisp print weight.
    // Clamp the lower bound above zero so WebGL2 / GLSL ES 3.00 never emits NaN from pow(0.0, y).
    var adj_cov = cov;
    if (in.bg_color.a > 0.5) {
        adj_cov = pow(clamp(cov, vec3<f32>(0.000001), vec3<f32>(1.0)), vec3<f32>(0.76));
    }
    let blended_lin = mix(in.bg_color.rgb, in.fg_color.rgb, adj_cov);
    if (u.target_is_srgb != 0u) {
        return vec4<f32>(blended_lin, 1.0);
    }
    return vec4<f32>(linear_to_srgb(blended_lin), 1.0);
}
