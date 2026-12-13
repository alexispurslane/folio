//! Direct `wgpu` `Primitive` and WGSL linear-light / RGB LCD subpixel text pipeline.

use crate::render_list::GpuQuad;
use iced::Rectangle;
use iced::advanced::graphics::Viewport;
use iced::wgpu;
use iced::widget::shader::{Pipeline, Primitive};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Instanced WGSL shader rendering solid UI/document quads, grayscale gamma-correct glyphs,
/// and horizontal RGB LCD subpixel glyphs in one draw call inside Iced's RenderPass.
pub const DOCUMENT_SHADER_WGSL: &str = r#"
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
    @location(1) fg_color: vec4<f32>,
    @location(2) bg_color: vec4<f32>,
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

@vertex
fn vs_main(v: VertexIn) -> VertexOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );
    let corner = corners[v.vid];
    let px = v.pos_size.xy + corner * v.pos_size.zw;
    let ndc_x = (px.x / max(u.viewport_px.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (px.y / max(u.viewport_px.y, 1.0)) * 2.0;

    var out: VertexOut;
    out.clip_pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = mix(v.uv_rect.xy, v.uv_rect.zw, corner);
    out.fg_color = v.fg_color;
    out.bg_color = v.bg_color;
    out.kind = v.kind;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    if (in.kind == 0u) {
        let rgb = select(in.fg_color.rgb, srgb_to_linear(in.fg_color.rgb), u.target_is_srgb != 0u);
        return vec4<f32>(rgb, in.fg_color.a);
    }

    if (in.kind == 3u) {
        // Analytical gradient-corrected anti-aliased wavy spellcheck underline.
        // `in.uv` carries local physical pixel coords `(x, y)` inside `[0..w, 0..h]`;
        // `in.bg_color` packs `(period_px, half_stroke_px, quad_height_px, 0)`.
        let period = max(in.bg_color.x, 4.0);
        let half_stroke = max(in.bg_color.y, 0.55);
        let h = max(in.bg_color.z, 3.0);
        let amp = max((h - half_stroke * 2.0 - 0.8) * 0.5, 0.75);
        let mid_y = h * 0.5;
        let phase = (in.uv.x / period) * 6.2831853;
        let wave_y = mid_y + amp * sin(phase);
        let dy_dx = amp * (6.2831853 / period) * cos(phase);
        let dist = abs(in.uv.y - wave_y) / sqrt(1.0 + dy_dx * dy_dx);
        let alpha = (1.0 - smoothstep(half_stroke - 0.55, half_stroke + 0.55, dist)) * in.fg_color.a;
        if (alpha <= 0.004) {
            discard;
        }
        let rgb = select(in.fg_color.rgb, srgb_to_linear(in.fg_color.rgb), u.target_is_srgb != 0u);
        return vec4<f32>(rgb, alpha);
    }

    if (in.kind == 4u) {
        let tex = textureSample(atlas_tex, atlas_samp, in.uv);
        let alpha = tex.a * in.fg_color.a;
        if (alpha <= 0.004) {
            discard;
        }
        let rgb = select(tex.rgb, srgb_to_linear(tex.rgb), u.target_is_srgb != 0u);
        return vec4<f32>(rgb, alpha);
    }

    let sample_cov = textureSample(atlas_tex, atlas_samp, in.uv);
    let cov = select(vec3<f32>(sample_cov.r), sample_cov.rgb, in.kind == 2u) * in.fg_color.a;
    if (max(cov.x, max(cov.y, cov.z)) <= 0.002) {
        discard;
    }

    // Exact linear-light (gamma-correct) compositing with subtle dark-on-light optical
    // stem compensation (CoreText / FreeType style) so dark ink on paper keeps crisp print weight.
    let fg_lin = srgb_to_linear(in.fg_color.rgb);
    let bg_lin = srgb_to_linear(in.bg_color.rgb);
    let fg_luma = dot(fg_lin, vec3<f32>(0.2126, 0.7152, 0.0722));
    let bg_luma = dot(bg_lin, vec3<f32>(0.2126, 0.7152, 0.0722));
    let dark_on_light = fg_luma < bg_luma;
    let adj_cov = select(cov, pow(clamp(cov, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(0.76)), dark_on_light);
    let blended_lin = mix(bg_lin, fg_lin, adj_cov);
    let out_rgb = select(linear_to_srgb(blended_lin), blended_lin, u.target_is_srgb != 0u);
    return vec4<f32>(out_rgb, 1.0);
}
"#;

/// Shared CPU glyph atlas handle transferred to `DocumentPrimitive::prepare` for incremental GPU uploads.
#[derive(Clone)]
pub struct SharedGlyphAtlas(pub Arc<Mutex<folio_typo::GlyphAtlas>>);

impl std::fmt::Debug for SharedGlyphAtlas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedGlyphAtlas(..)")
    }
}

/// One frame's custom GPU draw primitive emitted by `DocumentWidget`.
#[derive(Debug, Clone)]
pub struct DocumentPrimitive {
    pub pane_id: u64,
    pub scale_factor: f32,
    pub observed_scale: Arc<AtomicU32>,
    pub quads: Arc<[GpuQuad]>,
    pub atlas: SharedGlyphAtlas,
    pub atlas_generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    viewport_px: [f32; 2],
    target_is_srgb: u32,
    _pad: u32,
}

struct PaneGpuSlot {
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    quad_count: u32,
}

/// Persistent GPU resources shared across all `DocumentPrimitive` panes inside Iced's renderer.
pub struct DocumentPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    atlas_texture: wgpu::Texture,
    atlas_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    atlas_width: u32,
    atlas_height: u32,
    target_is_srgb: bool,
    uploaded_full_once: bool,
    panes: HashMap<u64, PaneGpuSlot>,
}

impl DocumentPipeline {
    fn create_atlas_resources(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView, wgpu::Sampler) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("folio-glyph-atlas"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let zeros = vec![0u8; (width * height * 4) as usize];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &zeros,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("folio-atlas-sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        (texture, view, sampler)
    }

    fn create_render_pipeline(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> (wgpu::BindGroupLayout, wgpu::RenderPipeline) {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("folio-document-shader"),
            source: wgpu::ShaderSource::Wgsl(DOCUMENT_SHADER_WGSL.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("folio-doc-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("folio-doc-pipeline-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("folio-doc-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GpuQuad>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &[
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x4,
                            offset: 0,
                            shader_location: 0,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x4,
                            offset: 16,
                            shader_location: 1,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x4,
                            offset: 32,
                            shader_location: 2,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x4,
                            offset: 48,
                            shader_location: 3,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Uint32,
                            offset: 64,
                            shader_location: 4,
                        },
                    ],
                }],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        (bind_group_layout, pipeline)
    }

    fn upload_dirty_atlas(&mut self, shared_atlas: &SharedGlyphAtlas, queue: &wgpu::Queue) {
        let Ok(mut atlas) = shared_atlas.0.lock() else {
            return;
        };
        let (aw, ah) = atlas.dimensions();
        if aw != self.atlas_width || ah != self.atlas_height {
            return;
        }
        if !self.uploaded_full_once {
            let _ = atlas.take_dirty_regions();
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                atlas.pixels(),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aw * 4),
                    rows_per_image: Some(ah),
                },
                wgpu::Extent3d {
                    width: aw,
                    height: ah,
                    depth_or_array_layers: 1,
                },
            );
            self.uploaded_full_once = true;
            return;
        }
        let dirty = atlas.take_dirty_regions();
        let pixels = atlas.pixels();
        for rect in dirty {
            upload_dirty_rect(queue, &self.atlas_texture, pixels, aw, rect);
        }
    }

    fn ensure_pane_slot(&mut self, device: &wgpu::Device, pane_id: u64) -> &mut PaneGpuSlot {
        self.panes.entry(pane_id).or_insert_with(|| {
            let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("folio-doc-uniforms"),
                size: std::mem::size_of::<Uniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("folio-doc-bg"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&self.atlas_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            let instance_capacity = 16_384usize;
            let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("folio-doc-instances"),
                size: (instance_capacity * std::mem::size_of::<GpuQuad>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            PaneGpuSlot {
                uniform_buffer,
                bind_group,
                instance_buffer,
                instance_capacity,
                quad_count: 0,
            }
        })
    }
}

impl Pipeline for DocumentPipeline {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let atlas_width = 2048u32;
        let atlas_height = 2048u32;
        let target_is_srgb = format.is_srgb();
        let (atlas_texture, atlas_view, sampler) =
            Self::create_atlas_resources(device, queue, atlas_width, atlas_height);
        let (bind_group_layout, pipeline) = Self::create_render_pipeline(device, format);

        Self {
            pipeline,
            bind_group_layout,
            atlas_texture,
            atlas_view,
            sampler,
            atlas_width,
            atlas_height,
            target_is_srgb,
            uploaded_full_once: false,
            panes: HashMap::new(),
        }
    }
}

fn upload_dirty_rect(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    pixels: &[u8],
    atlas_width: u32,
    r: folio_typo::AtlasDirtyRegion,
) {
    if r.width == 0 || r.height == 0 {
        return;
    }
    let row_bytes = (r.width * 4) as usize;
    let mut staging = Vec::with_capacity(row_bytes * r.height as usize);
    for row in 0..r.height {
        let src_start = (((r.y + row) * atlas_width + r.x) * 4) as usize;
        staging.extend_from_slice(&pixels[src_start..src_start + row_bytes]);
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: r.x,
                y: r.y,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        &staging,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(r.width * 4),
            rows_per_image: Some(r.height),
        },
        wgpu::Extent3d {
            width: r.width,
            height: r.height,
            depth_or_array_layers: 1,
        },
    );
}

impl Primitive for DocumentPrimitive {
    type Pipeline = DocumentPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        // Record the true display scale factor (e.g., 1.15 on OmniBook, 2.0 on HiDPI) so the
        // next draw call rasterizes glyphs at exact native pixel density.
        let actual_scale = viewport.scale_factor().max(0.5);
        self.observed_scale
            .store(actual_scale.to_bits(), Ordering::Relaxed);

        // Divide by the exact coordinate space that `self.quads` were built in (`bounds * self.scale_factor`)
        // so even the very first frame before `observed_scale` converges fills 100% of the pane cleanly.
        let quad_scale = self.scale_factor.max(0.5);
        let uniforms = Uniforms {
            viewport_px: [
                (bounds.width * quad_scale).max(1.0),
                (bounds.height * quad_scale).max(1.0),
            ],
            target_is_srgb: u32::from(pipeline.target_is_srgb),
            _pad: 0,
        };

        // Upload dirty regions from the CPU glyph atlas into the GPU texture.
        pipeline.upload_dirty_atlas(&self.atlas, queue);

        // Write this pane's uniforms and instance buffer into its own GPU slot so multiple
        // split panes never overwrite each other inside a single frame.
        let slot = pipeline.ensure_pane_slot(device, self.pane_id);
        queue.write_buffer(&slot.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        if self.quads.len() > slot.instance_capacity {
            let new_cap = self.quads.len().next_power_of_two();
            slot.instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("folio-doc-instances"),
                size: (new_cap * std::mem::size_of::<GpuQuad>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            slot.instance_capacity = new_cap;
        }

        if !self.quads.is_empty() {
            queue.write_buffer(&slot.instance_buffer, 0, bytemuck::cast_slice(&self.quads));
        }
        slot.quad_count = self.quads.len() as u32;
    }

    fn draw(&self, pipeline: &Self::Pipeline, render_pass: &mut wgpu::RenderPass<'_>) -> bool {
        let Some(slot) = pipeline.panes.get(&self.pane_id) else {
            return true;
        };
        if slot.quad_count == 0 {
            return true;
        }
        render_pass.set_pipeline(&pipeline.pipeline);
        render_pass.set_bind_group(0, &slot.bind_group, &[]);
        render_pass.set_vertex_buffer(0, slot.instance_buffer.slice(..));
        render_pass.draw(0..6, 0..slot.quad_count);
        true
    }
}
