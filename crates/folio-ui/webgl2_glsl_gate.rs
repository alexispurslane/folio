//! Compile-time WebGL2 / OpenGL ES 3.00 (ARM Mali + Chromium ANGLE) shader gate.
//!
//! Specification reference:
//! - OpenGL ES Shading Language 3.00 (`#version 300 es`), Section 4.5.4 ("Default Precision
//!   Qualifiers"): fragment shaders define no default precision qualifier for `float`.
//! - Chromium's ANGLE WebGL2 translator strips global `precision highp float;` directives from
//!   fragment shaders and qualifies variable declarations individually, leaving Naga's anonymous
//!   float, vector, and matrix array constructor expressions (`vec4[8](...)`, `float[8](...)`)
//!   unqualified. ARM Mali drivers reject such shaders with `S0032: no default precision defined`.
//!
//! This gate compiles every WGSL shader in `crates/folio-ui` and `patches/iced_wgpu` through
//! `naga::back::glsl::Writer` (`Version::Embedded { version: 300, is_webgl: true }`) during
//! `cargo check`, `cargo clippy`, `cargo build`, and `cargo test`, failing compilation if any
//! entry point emits an anonymous float/vector/matrix array constructor or a fragment-stage
//! matrix constructor.

use std::fs;
use std::path::Path;

use naga::ShaderStage;
use naga::back::glsl;
use naga::proc::BoundsCheckPolicies;
use naga::valid::{Capabilities, ValidationFlags, Validator};

const PIPELINES: &[(&str, &[&str])] = &[
    ("iced_wgpu::blit", &["patches/iced_wgpu/src/shader/blit.wgsl"]),
    (
        "iced_wgpu::image",
        &[
            "patches/iced_wgpu/src/shader/vertex.wgsl",
            "patches/iced_wgpu/src/shader/image.wgsl",
        ],
    ),
    (
        "iced_wgpu::quad::solid",
        &[
            "patches/iced_wgpu/src/shader/color.wgsl",
            "patches/iced_wgpu/src/shader/quad.wgsl",
            "patches/iced_wgpu/src/shader/vertex.wgsl",
            "patches/iced_wgpu/src/shader/quad/solid.wgsl",
        ],
    ),
    (
        "iced_wgpu::quad::gradient",
        &[
            "patches/iced_wgpu/src/shader/quad.wgsl",
            "patches/iced_wgpu/src/shader/vertex.wgsl",
            "patches/iced_wgpu/src/shader/quad/gradient.wgsl",
            "patches/iced_wgpu/src/shader/color.wgsl",
            "patches/iced_wgpu/src/shader/color/linear_rgb.wgsl",
        ],
    ),
    (
        "iced_wgpu::triangle::solid",
        &[
            "patches/iced_wgpu/src/shader/triangle.wgsl",
            "patches/iced_wgpu/src/shader/triangle/solid.wgsl",
            "patches/iced_wgpu/src/shader/color.wgsl",
        ],
    ),
    (
        "iced_wgpu::triangle::gradient",
        &[
            "patches/iced_wgpu/src/shader/triangle.wgsl",
            "patches/iced_wgpu/src/shader/triangle/gradient.wgsl",
            "patches/iced_wgpu/src/shader/color.wgsl",
            "patches/iced_wgpu/src/shader/color/linear_rgb.wgsl",
        ],
    ),
    ("folio_ui::document", &["crates/folio-ui/src/document.wgsl"]),
];

const FLOAT_OR_VEC_OR_MAT_TYPES: &[&str] = &[
    "float", "vec2", "vec3", "vec4", "mat2", "mat3", "mat4", "mat2x2", "mat2x3", "mat2x4",
    "mat3x2", "mat3x3", "mat3x4", "mat4x2", "mat4x3", "mat4x4",
];

const MAT_TYPES: &[&str] = &[
    "mat2", "mat3", "mat4", "mat2x2", "mat2x3", "mat2x4", "mat3x2", "mat3x3", "mat3x4", "mat4x2",
    "mat4x3", "mat4x4",
];

pub fn verify_webgl2_mali_glsl_es_safety(manifest_dir: &Path) {
    let Some(workspace_root) = manifest_dir.parent().and_then(Path::parent) else {
        return;
    };

    let options = glsl::Options {
        version: glsl::Version::Embedded {
            version: 300,
            is_webgl: true,
        },
        writer_flags: glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
        binding_map: glsl::BindingMap::default(),
        zero_initialize_workgroup_memory: true,
    };

    let mut errors = Vec::new();

    for (pipeline_name, rel_files) in PIPELINES {
        let mut combined = String::new();
        for rel in *rel_files {
            let path = workspace_root.join(rel);
            println!("cargo:rerun-if-changed={}", path.display());
            let src = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("failed reading {}: {e}", path.display()));
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&src);
        }

        let module = match naga::front::wgsl::parse_str(&combined) {
            Ok(m) => m,
            Err(e) => {
                errors.push(format!(
                    "{pipeline_name}: WGSL parse error:\n{}",
                    e.emit_to_string(&combined)
                ));
                continue;
            }
        };
        let info = match Validator::new(
            ValidationFlags::all(),
            Capabilities::SHADER_FLOAT16_IN_FLOAT32,
        )
        .validate(&module)
        {
            Ok(info) => info,
            Err(e) => {
                errors.push(format!("{pipeline_name}: WGSL validation error: {e:?}"));
                continue;
            }
        };

        for ep in &module.entry_points {
            let pipeline_options = glsl::PipelineOptions {
                shader_stage: ep.stage,
                entry_point: ep.name.clone(),
                multiview: None,
            };
            let mut glsl_out = String::new();
            let mut writer = match glsl::Writer::new(
                &mut glsl_out,
                &module,
                &info,
                &options,
                &pipeline_options,
                BoundsCheckPolicies::default(),
            ) {
                Ok(w) => w,
                Err(e) => {
                    errors.push(format!("{pipeline_name}::{}: GLSL init error: {e}", ep.name));
                    continue;
                }
            };
            if let Err(e) = writer.write() {
                errors.push(format!("{pipeline_name}::{}: GLSL write error: {e}", ep.name));
                continue;
            }

            scan_glsl_for_mali_hazards(pipeline_name, &ep.name, ep.stage, &glsl_out, &mut errors);
        }
    }

    if !errors.is_empty() {
        for err in &errors {
            eprintln!("error: {err}");
        }
        panic!(
            "WebGL2 / ARM Mali GLSL ES 3.00 shader safety gate failed ({} violation(s))",
            errors.len()
        );
    }
}

fn scan_glsl_for_mali_hazards(
    pipeline_name: &str,
    ep_name: &str,
    stage: ShaderStage,
    glsl_out: &str,
    errors: &mut Vec<String>,
) {
    for (line_idx, line) in glsl_out.lines().enumerate() {
        let trimmed = line.trim_start();
        let is_decl = trimmed.starts_with("uniform ")
            || trimmed.starts_with("in ")
            || trimmed.starts_with("out ");
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if is_ident_start(bytes[i]) {
                let start = i;
                i += 1;
                while i < bytes.len() && is_ident_continue(bytes[i]) {
                    i += 1;
                }
                let ident = &line[start..i];
                let after_ws = skip_ws(bytes, i);
                if FLOAT_OR_VEC_OR_MAT_TYPES.contains(&ident)
                    && let Some(after_arr) = match_array_ctor_suffix(bytes, after_ws)
                {
                    errors.push(format!(
                        "{pipeline_name}::{ep_name} ({stage:?}) line {}: forbidden GLSL ES 3.00 array constructor `{}` in `{}`",
                        line_idx + 1,
                        &line[start..after_arr],
                        line.trim()
                    ));
                } else if stage == ShaderStage::Fragment
                    && !is_decl
                    && MAT_TYPES.contains(&ident)
                    && after_ws < bytes.len()
                    && bytes[after_ws] == b'('
                {
                    errors.push(format!(
                        "{pipeline_name}::{ep_name} (Fragment) line {}: forbidden fragment matrix constructor `{}(` in `{}`",
                        line_idx + 1,
                        ident,
                        line.trim()
                    ));
                }
            } else {
                i += 1;
            }
        }
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn match_array_ctor_suffix(bytes: &[u8], i: usize) -> Option<usize> {
    if i >= bytes.len() || bytes[i] != b'[' {
        return None;
    }
    let mut cur = skip_ws(bytes, i + 1);
    let digit_start = cur;
    while cur < bytes.len() && bytes[cur].is_ascii_digit() {
        cur += 1;
    }
    if cur == digit_start {
        return None;
    }
    cur = skip_ws(bytes, cur);
    if cur >= bytes.len() || bytes[cur] != b']' {
        return None;
    }
    cur = skip_ws(bytes, cur + 1);
    if cur < bytes.len() && bytes[cur] == b'(' {
        Some(cur + 1)
    } else {
        None
    }
}
