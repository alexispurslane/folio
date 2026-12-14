//! CPU execution of Folio's single-source `document.wgsl` shader for `iced_tiny_skia`.
//!
//! `build.rs` compiles `src/document.wgsl` through `naga` into native Rust (`vs_main` and
//! `fs_main`). This module drives those compiled entry points over `GpuQuad` batches into
//! cached horizontal RGBA8 strips covering only the active horizontal content column, while
//! painting the full-pane background once via `fill_quad` from `vs_main` + `fs_main`.

mod wgsl_rt;

use crate::render_list::GpuQuad;
use folio_core::BlockEvalPool;
use folio_typo::GlyphAtlas;
use iced::advanced::renderer::{self, Renderer as CoreRenderer};
use iced::{Background, Color, Rectangle};
use std::collections::HashMap;
use std::sync::Arc;
use wgsl_rt::{AtlasTex, ShaderCtx, Uniforms, Vec2f, Vec4f, VertexIn, fs_main, vs_main};

/// Default physical pixel height of each cached horizontal render strip.
pub const DEFAULT_STRIP_HEIGHT_PX: u32 = 32;

/// Horizontal quantization granularity (physical pixels) for each strip's active content range
/// so typing a few characters on one line rarely reallocates or invalidates cached geometry.
const CONTENT_COL_ALIGN_PX: u32 = 64;

/// Maximum horizontal slack (physical pixels) retained when a strip narrows slightly, avoiding
/// width-flapping re-allocations during edits.
const STICKY_WIDTH_SLACK_PX: u32 = CONTENT_COL_ALIGN_PX * 2;

/// Number of `draw_document_cpu` calls between periodic sweeps that evict closed stale panes.
const STALE_PANE_TICKS: u64 = 64;

/// Maximum document-space strips retained per pane so scrolling back and forth reuses strips
/// without unbounded memory growth.
const MAX_CACHED_STRIPS_PER_PANE: usize = 128;

/// Minimum dirty strips in one frame before fanning out across `BlockEvalPool::global()`.
const PARALLEL_STRIP_THRESHOLD: usize = 8;

/// Minimum dirty strips assigned per worker chunk so pool dispatch never fragments tiny strips.
const MIN_STRIPS_PER_CHUNK: usize = 4;

const _: () = assert!(std::mem::size_of::<GpuQuad>().is_multiple_of(8));

#[derive(Clone)]
struct CachedStrip {
    x0_phys: u32,
    width_phys: u32,
    height_phys: u32,
    fingerprint: u64,
    last_used_tick: u64,
    pixels: Arc<[u32]>,
}

#[derive(Default)]
struct PaneStripCache {
    strips: HashMap<i64, CachedStrip>,
    quad_buckets: Vec<Vec<usize>>,
    last_used_tick: u64,
}

/// Per-pane horizontal strip cache avoiding redundant shading and `iced_tiny_skia` damage blits.
#[derive(Default)]
pub struct CpuDocumentCache {
    panes: HashMap<u64, PaneStripCache>,
    draw_tick: u64,
}

/// Viewport and atlas inputs for drawing one `DocumentWidget` frame through the CPU shader.
pub struct CpuDrawParams<'a> {
    pub pane_id: u64,
    pub bounds: Rectangle,
    pub scale_factor: f32,
    pub scroll_y: f64,
    pub quads: &'a [GpuQuad],
    pub atlas: &'a GlyphAtlas,
}

#[derive(Clone, Copy)]
struct StripSpec {
    doc_strip_idx: i64,
    x0: u32,
    y0: i32,
    width: u32,
    height: u32,
    atlas_epoch: u64,
    scale_bits: u32,
}

struct DirtyStripJob {
    slot: usize,
    spec: StripSpec,
    bucket: Vec<usize>,
}

struct FrameStripSlot {
    spec: StripSpec,
    fingerprint: u64,
    bounds: Rectangle,
    pixels: Option<Arc<[u32]>>,
}

#[derive(Clone, Copy)]
struct BucketGeometry {
    first_quad: usize,
    first_strip: i64,
    strip_count: usize,
    scroll_y_phys: i64,
    phys_h: u32,
    strip_h: u32,
}

struct StripPlanCtx<'a> {
    params: &'a CpuDrawParams<'a>,
    bg_color: Option<Color>,
    geom: BucketGeometry,
    phys_w: u32,
    scale: f32,
    current_tick: u64,
}

struct RasterBatchCtx<'a> {
    shader_ctx: &'a ShaderCtx<'a>,
    uniforms: Uniforms,
    atlas: &'a GlyphAtlas,
    quads: &'a [GpuQuad],
    bg_u32: Option<u32>,
}

enum CpuDrawCmd {
    FillBg(Color),
    DrawStrip {
        pixels: Arc<[u32]>,
        width: u32,
        height: u32,
        bounds: Rectangle,
    },
}

/// Executes `document.wgsl` (`vs_main` + `fs_main`) on CPU and submits cached BGRA8 strips
/// directly to `iced_tiny_skia::Renderer` without intermediate `image::Handle` copies.
pub fn draw_document_cpu(
    renderer: &mut iced_tiny_skia::Renderer,
    cache: &mut CpuDocumentCache,
    params: CpuDrawParams<'_>,
) {
    let pane_bounds = params.bounds;
    submit_document_cpu(cache, params, |cmd| match cmd {
        CpuDrawCmd::FillBg(color) => {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: pane_bounds,
                    ..renderer::Quad::default()
                },
                Background::Color(color),
            );
        }
        CpuDrawCmd::DrawStrip {
            pixels,
            width,
            height,
            bounds,
        } => {
            renderer.draw_opaque_bgra(bounds, pane_bounds, width, height, pixels);
        }
    });
}

fn submit_document_cpu<F>(
    cache: &mut CpuDocumentCache,
    params: CpuDrawParams<'_>,
    mut emit: F,
) where
    F: FnMut(CpuDrawCmd),
{
    cache.draw_tick = cache.draw_tick.wrapping_add(1);
    let current_tick = cache.draw_tick;
    if cache.panes.len() > 1 && current_tick.is_multiple_of(STALE_PANE_TICKS) {
        cache.panes.retain(|&id, pane| {
            id == params.pane_id
                || current_tick.wrapping_sub(pane.last_used_tick) <= STALE_PANE_TICKS
        });
    }

    if params.quads.is_empty() {
        if let Some(pane) = cache.panes.get_mut(&params.pane_id) {
            pane.strips.clear();
            pane.last_used_tick = current_tick;
        }
        return;
    }

    let scale = params.scale_factor.clamp(0.5, 4.0);
    let phys_w = (params.bounds.width * scale).round().max(1.0) as u32;
    let phys_h = (params.bounds.height * scale).round().max(1.0) as u32;
    let strip_h = DEFAULT_STRIP_HEIGHT_PX.min(phys_h).max(1);
    let scroll_y_phys = (params.scroll_y * f64::from(scale)).round() as i64;
    let first_strip = scroll_y_phys.div_euclid(i64::from(strip_h));
    let last_strip = (scroll_y_phys + i64::from(phys_h) - 1).div_euclid(i64::from(strip_h));
    let strip_count = (last_strip - first_strip + 1).max(1) as usize;

    let atlas_dims = params.atlas.dimensions();
    let uniforms = Uniforms {
        viewport_px: Vec2f::new(phys_w as f32, phys_h as f32),
        target_is_srgb: 0,
        _pad: 0,
    };
    let ctx = ShaderCtx {
        u: uniforms,
        atlas_tex: AtlasTex {
            pixels: params.atlas.pixels(),
            width: atlas_dims.0,
            height: atlas_dims.1,
        },
    };

    let bg_color = try_full_pane_bg(&ctx, phys_w, phys_h, params.quads);
    if let Some(color) = bg_color {
        emit(CpuDrawCmd::FillBg(color));
    }

    let pane_cache = cache.panes.entry(params.pane_id).or_default();
    pane_cache.last_used_tick = current_tick;
    let geom = BucketGeometry {
        first_quad: usize::from(bg_color.is_some()),
        first_strip,
        strip_count,
        scroll_y_phys,
        phys_h,
        strip_h,
    };
    bucket_quads_into_strips(params.quads, geom, &mut pane_cache.quad_buckets);

    let (mut slots, dirty_jobs) = plan_frame_strips(
        pane_cache,
        StripPlanCtx {
            params: &params,
            bg_color,
            geom,
            phys_w,
            scale,
            current_tick,
        },
    );

    let bg_u32 = bg_color.map(color_to_bgra_u32);
    rasterize_dirty_jobs(
        RasterBatchCtx {
            shader_ctx: &ctx,
            uniforms,
            atlas: params.atlas,
            quads: params.quads,
            bg_u32,
        },
        dirty_jobs,
        &mut slots,
    );

    for slot in slots {
        if let Some(px) = slot.pixels {
            pane_cache.strips.insert(
                slot.spec.doc_strip_idx,
                CachedStrip {
                    x0_phys: slot.spec.x0,
                    width_phys: slot.spec.width,
                    height_phys: slot.spec.height,
                    fingerprint: slot.fingerprint,
                    last_used_tick: current_tick,
                    pixels: Arc::clone(&px),
                },
            );
            emit(CpuDrawCmd::DrawStrip {
                pixels: px,
                width: slot.spec.width,
                height: slot.spec.height,
                bounds: slot.bounds,
            });
        }
    }

    evict_stale_strips(pane_cache);
}

fn plan_frame_strips(
    pane_cache: &mut PaneStripCache,
    plan: StripPlanCtx<'_>,
) -> (Vec<FrameStripSlot>, Vec<DirtyStripJob>) {
    let StripPlanCtx {
        params,
        bg_color,
        geom,
        phys_w,
        scale,
        current_tick,
    } = plan;
    let atlas_epoch = params.atlas.epoch();
    let scale_bits = scale.to_bits();
    let mut slots = Vec::with_capacity(geom.strip_count);
    let mut dirty_jobs = Vec::new();

    for i in 0..geom.strip_count {
        let bucket = &pane_cache.quad_buckets[i];
        if bucket.is_empty() {
            continue;
        }
        let doc_strip_idx = geom.first_strip + i as i64;
        let vp_y0 = (doc_strip_idx * i64::from(geom.strip_h) - geom.scroll_y_phys) as i32;
        let h = geom.strip_h;

        let prev_horiz = pane_cache
            .strips
            .get(&doc_strip_idx)
            .filter(|p| p.height_phys == h)
            .map(|p| (p.x0_phys, p.width_phys));
        let (col_x0, col_w) = if bg_color.is_some() {
            compute_strip_column(params.quads, bucket, phys_w, prev_horiz)
        } else {
            (0, phys_w)
        };

        let spec = StripSpec {
            doc_strip_idx,
            x0: col_x0,
            y0: vp_y0,
            width: col_w,
            height: h,
            atlas_epoch,
            scale_bits,
        };
        let fp = strip_fingerprint(spec, bg_color, params.quads, bucket);
        let bounds = Rectangle {
            x: params.bounds.x + (col_x0 as f32) / scale,
            y: params.bounds.y + (vp_y0 as f32) / scale,
            width: (col_w as f32) / scale,
            height: (h as f32) / scale,
        };

        let cached_px = pane_cache.strips.get_mut(&doc_strip_idx).and_then(|prev| {
            if prev.x0_phys == col_x0
                && prev.width_phys == col_w
                && prev.height_phys == h
                && prev.fingerprint == fp
            {
                prev.last_used_tick = current_tick;
                Some(Arc::clone(&prev.pixels))
            } else {
                None
            }
        });

        let slot_idx = slots.len();
        if cached_px.is_none() {
            dirty_jobs.push(DirtyStripJob {
                slot: slot_idx,
                spec,
                bucket: bucket.clone(),
            });
        }
        slots.push(FrameStripSlot {
            spec,
            fingerprint: fp,
            bounds,
            pixels: cached_px,
        });
    }
    (slots, dirty_jobs)
}

fn rasterize_dirty_jobs(
    batch: RasterBatchCtx<'_>,
    dirty_jobs: Vec<DirtyStripJob>,
    slots: &mut [FrameStripSlot],
) {
    if dirty_jobs.is_empty() {
        return;
    }
    let pool = BlockEvalPool::global();
    if dirty_jobs.len() >= PARALLEL_STRIP_THRESHOLD && pool.worker_count() > 1 {
        let atlas_pixels = batch.atlas.pixels_arc();
        let atlas_dims = batch.atlas.dimensions();
        let shared_quads: Arc<[GpuQuad]> = Arc::from(batch.quads);
        let uniforms = batch.uniforms;
        let bg_u32 = batch.bg_u32;
        let chunk_count = pool
            .worker_count()
            .min((dirty_jobs.len() / MIN_STRIPS_PER_CHUNK).max(1));
        let chunk_size = dirty_jobs.len().div_ceil(chunk_count);
        let mut chunks: Vec<Vec<DirtyStripJob>> = Vec::with_capacity(chunk_count);
        let mut iter = dirty_jobs.into_iter();
        loop {
            let chunk: Vec<DirtyStripJob> = iter.by_ref().take(chunk_size).collect();
            if chunk.is_empty() {
                break;
            }
            chunks.push(chunk);
        }
        let outputs: Vec<Vec<(usize, Arc<[u32]>)>> = pool.map_parallel(chunks, move |chunk| {
            let local_ctx = ShaderCtx {
                u: uniforms,
                atlas_tex: AtlasTex {
                    pixels: atlas_pixels.as_slice(),
                    width: atlas_dims.0,
                    height: atlas_dims.1,
                },
            };
            chunk
                .into_iter()
                .map(|job| {
                    let px = rasterize_strip_bgra(
                        &local_ctx,
                        job.spec,
                        bg_u32,
                        &shared_quads,
                        &job.bucket,
                    );
                    (job.slot, px)
                })
                .collect()
        });
        for chunk_out in outputs {
            for (slot_idx, px) in chunk_out {
                slots[slot_idx].pixels = Some(px);
            }
        }
    } else {
        for job in dirty_jobs {
            let px = rasterize_strip_bgra(
                batch.shader_ctx,
                job.spec,
                batch.bg_u32,
                batch.quads,
                &job.bucket,
            );
            slots[job.slot].pixels = Some(px);
        }
    }
}

fn evict_stale_strips(pane_cache: &mut PaneStripCache) {
    if pane_cache.strips.len() <= MAX_CACHED_STRIPS_PER_PANE {
        return;
    }
    let mut ages: Vec<(i64, u64)> = pane_cache
        .strips
        .iter()
        .map(|(&idx, strip)| (idx, strip.last_used_tick))
        .collect();
    ages.sort_unstable_by_key(|&(_, tick)| tick);
    let drop_count = ages.len().saturating_sub(MAX_CACHED_STRIPS_PER_PANE);
    for (idx, _) in ages.into_iter().take(drop_count) {
        pane_cache.strips.remove(&idx);
    }
}

#[inline(always)]
fn color_to_bgra_u32(c: Color) -> u32 {
    u32::from_le_bytes([to_u8(c.b), to_u8(c.g), to_u8(c.r), 255])
}

/// Evaluates `quads[0]` through `vs_main` + `fs_main` when it is an opaque constant-UV quad
/// covering the full pane, so blank left/right paper margins draw via a single `fill_quad`.
fn try_full_pane_bg(
    ctx: &ShaderCtx<'_>,
    phys_w: u32,
    phys_h: u32,
    quads: &[GpuQuad],
) -> Option<Color> {
    let q = quads.first()?;
    let base_in = quad_vertex_in(q, 0);
    let v0 = vs_main(ctx, base_in);
    let v4 = vs_main(ctx, VertexIn { vid: 4, ..base_in });
    if v0.uv != v4.uv {
        return None;
    }
    let vp_w = ctx.u.viewport_px.x;
    let vp_h = ctx.u.viewport_px.y;
    let qx0 = (v0.clip_pos.x + 1.0) * 0.5 * vp_w;
    let qy0 = (1.0 - v0.clip_pos.y) * 0.5 * vp_h;
    let qx1 = (v4.clip_pos.x + 1.0) * 0.5 * vp_w;
    let qy1 = (1.0 - v4.clip_pos.y) * 0.5 * vp_h;
    if qx0 > 0.5 || qy0 > 0.5 || qx1 < (phys_w as f32) - 0.5 || qy1 < (phys_h as f32) - 0.5 {
        return None;
    }
    let src = fs_main(ctx, v0)?;
    if src.w < 0.998 {
        return None;
    }
    Some(Color::from_rgba(
        src.x.clamp(0.0, 1.0),
        src.y.clamp(0.0, 1.0),
        src.z.clamp(0.0, 1.0),
        1.0,
    ))
}

fn compute_strip_column(
    quads: &[GpuQuad],
    bucket: &[usize],
    phys_w: u32,
    prev_horiz: Option<(u32, u32)>,
) -> (u32, u32) {
    let mut min_x = f32::INFINITY;
    let mut max_x = 0.0_f32;
    let max_x_bound = phys_w as f32;
    for &qi in bucket {
        let q = &quads[qi];
        let x0 = q.pos_size[0];
        let w = q.pos_size[2];
        let h = q.pos_size[3];
        if w <= 0.0 || h <= 0.0 || x0 + w <= 0.0 || x0 >= max_x_bound {
            continue;
        }
        min_x = min_x.min(x0);
        max_x = max_x.max(x0 + w);
    }
    if !min_x.is_finite() || max_x <= min_x {
        return (0, phys_w);
    }
    let raw_x0 = (min_x.floor().max(0.0) as u32).min(phys_w.saturating_sub(1));
    let raw_x1 = (max_x.ceil().max(1.0) as u32).min(phys_w);
    let aligned_x0 = (raw_x0 / CONTENT_COL_ALIGN_PX) * CONTENT_COL_ALIGN_PX;
    let aligned_x1 = (raw_x1.div_ceil(CONTENT_COL_ALIGN_PX) * CONTENT_COL_ALIGN_PX).min(phys_w);
    let tight_w = aligned_x1.saturating_sub(aligned_x0).max(1);

    if let Some((px0, pw)) = prev_horiz {
        let px1 = px0.saturating_add(pw).min(phys_w);
        if px0 <= aligned_x0 && px1 >= aligned_x1 && pw <= tight_w + STICKY_WIDTH_SLACK_PX {
            return (px0, pw);
        }
    }
    (aligned_x0, tight_w)
}

/// Rasterizes `quads` into a flat RGBA8 buffer (`phys_w * phys_h * 4` bytes) by executing
/// the Naga-compiled `document.wgsl` `vs_main` and `fs_main` entry points.
pub fn rasterize_quads_rgba(
    quads: &[GpuQuad],
    atlas: &GlyphAtlas,
    phys_w: u32,
    phys_h: u32,
) -> Vec<u8> {
    let w = phys_w.max(1);
    let h = phys_h.max(1);
    let atlas_dims = atlas.dimensions();
    let ctx = ShaderCtx {
        u: Uniforms {
            viewport_px: Vec2f::new(w as f32, h as f32),
            target_is_srgb: 0,
            _pad: 0,
        },
        atlas_tex: AtlasTex {
            pixels: atlas.pixels(),
            width: atlas_dims.0,
            height: atlas_dims.1,
        },
    };
    let indices: Vec<usize> = (0..quads.len()).collect();
    let spec = StripSpec {
        doc_strip_idx: 0,
        x0: 0,
        y0: 0,
        width: w,
        height: h,
        atlas_epoch: atlas.epoch(),
        scale_bits: 1.0_f32.to_bits(),
    };
    rasterize_strip(&ctx, spec, None, quads, &indices)
}

fn bucket_quads_into_strips(
    quads: &[GpuQuad],
    geom: BucketGeometry,
    buckets: &mut Vec<Vec<usize>>,
) {
    if buckets.len() < geom.strip_count {
        buckets.resize_with(geom.strip_count, Vec::new);
    } else {
        buckets.truncate(geom.strip_count);
    }
    for b in buckets.iter_mut() {
        b.clear();
    }
    let max_y = geom.phys_h as f32;
    let strip_h_i64 = i64::from(geom.strip_h);
    let max_slot = (geom.strip_count - 1) as i64;
    for (qi, q) in quads.iter().enumerate().skip(geom.first_quad) {
        let qy0 = q.pos_size[1];
        let qy1 = qy0 + q.pos_size[3];
        if qy1 <= 0.0 || qy0 >= max_y || q.pos_size[2] <= 0.0 || q.pos_size[3] <= 0.0 {
            continue;
        }
        let doc_y0 = geom.scroll_y_phys + (qy0.max(0.0).floor() as i64);
        let doc_y1 = geom.scroll_y_phys + ((qy1.min(max_y) - 0.001).max(0.0).floor() as i64);
        let s0 = (doc_y0.div_euclid(strip_h_i64) - geom.first_strip).clamp(0, max_slot) as usize;
        let s1 = (doc_y1.div_euclid(strip_h_i64) - geom.first_strip).clamp(0, max_slot) as usize;
        for bucket in &mut buckets[s0..=s1] {
            bucket.push(qi);
        }
    }
}

fn strip_fingerprint(
    spec: StripSpec,
    bg_color: Option<Color>,
    quads: &[GpuQuad],
    bucket: &[usize],
) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |hash: &mut u64, word: u64| {
        *hash ^= word;
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix(&mut hash, spec.atlas_epoch);
    mix(&mut hash, u64::from(spec.scale_bits));
    mix(&mut hash, spec.doc_strip_idx as u64);
    mix(&mut hash, u64::from(spec.x0));
    mix(
        &mut hash,
        (u64::from(spec.width) << 32) | u64::from(spec.height),
    );
    if let Some(bg) = bg_color {
        mix(
            &mut hash,
            (u64::from(bg.r.to_bits()) << 32) | u64::from(bg.g.to_bits()),
        );
        mix(
            &mut hash,
            (u64::from(bg.b.to_bits()) << 32) | u64::from(bg.a.to_bits()),
        );
    }
    mix(&mut hash, bucket.len() as u64);
    let strip_y0_f = spec.y0 as f32;
    for &qi in bucket {
        let q = &quads[qi];
        // Normalize quad Y into strip-local coordinates so scrolling preserves strip fingerprints.
        let local_y_q = ((q.pos_size[1] - strip_y0_f) * 16.0).round() as i32;
        mix(
            &mut hash,
            (u64::from(q.pos_size[0].to_bits()) << 32) | u64::from(local_y_q as u32),
        );
        let bytes: &[u8] = bytemuck::bytes_of(q);
        for chunk in bytes[8..].as_chunks::<8>().0 {
            mix(&mut hash, u64::from_ne_bytes(*chunk));
        }
    }
    hash
}

#[inline(always)]
fn quad_vertex_in(q: &GpuQuad, vid: u32) -> VertexIn {
    VertexIn {
        vid,
        pos_size: Vec4f::from_array(q.pos_size),
        uv_rect: Vec4f::from_array(q.uv_rect),
        fg_color: Vec4f::from_array(q.fg_color),
        bg_color: Vec4f::from_array(q.bg_color),
        kind: q.kind,
    }
}

fn rasterize_strip_bgra(
    ctx: &ShaderCtx<'_>,
    spec: StripSpec,
    bg_u32: Option<u32>,
    quads: &[GpuQuad],
    bucket: &[usize],
) -> Arc<[u32]> {
    let fill = bg_u32.unwrap_or(0u32);
    let mut bgra = vec![fill; (spec.width as usize) * (spec.height as usize)];
    let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut bgra);
    for &qi in bucket {
        rasterize_one_quad::<true>(ctx, spec, &quads[qi], bytes);
    }
    Arc::from(bgra)
}

fn rasterize_strip(
    ctx: &ShaderCtx<'_>,
    spec: StripSpec,
    bg_quad: Option<usize>,
    quads: &[GpuQuad],
    bucket: &[usize],
) -> Vec<u8> {
    let mut rgba = vec![0u8; (spec.width as usize) * (spec.height as usize) * 4];
    if let Some(bg_idx) = bg_quad {
        rasterize_one_quad::<false>(ctx, spec, &quads[bg_idx], &mut rgba);
    }
    for &qi in bucket {
        rasterize_one_quad::<false>(ctx, spec, &quads[qi], &mut rgba);
    }
    rgba
}

fn rasterize_one_quad<const BGRA: bool>(
    ctx: &ShaderCtx<'_>,
    spec: StripSpec,
    q: &GpuQuad,
    out_bytes: &mut [u8],
) {
    let strip_x0 = spec.x0 as i32;
    let strip_y0 = spec.y0;
    let strip_x1 = strip_x0 + spec.width as i32;
    let strip_y1 = strip_y0 + spec.height as i32;
    let vp_w = ctx.u.viewport_px.x;
    let vp_h = ctx.u.viewport_px.y;

    let base_in = quad_vertex_in(q, 0);
    let v0 = vs_main(ctx, base_in);
    let v4 = vs_main(ctx, VertexIn { vid: 4, ..base_in });

    let qx0 = (v0.clip_pos.x + 1.0) * 0.5 * vp_w;
    let qy0 = (1.0 - v0.clip_pos.y) * 0.5 * vp_h;
    let qx1 = (v4.clip_pos.x + 1.0) * 0.5 * vp_w;
    let qy1 = (1.0 - v4.clip_pos.y) * 0.5 * vp_h;

    let ix0 = (qx0 - 0.5).ceil().max(strip_x0 as f32) as i32;
    let ix1 = (qx1 - 0.5).ceil().min(strip_x1 as f32) as i32;
    let iy0 = (qy0 - 0.5).ceil().max(strip_y0 as f32) as i32;
    let iy1 = (qy1 - 0.5).ceil().min(strip_y1 as f32) as i32;
    if ix0 >= ix1 || iy0 >= iy1 {
        return;
    }

    let rect = StripPixelRect {
        lx0: (ix0 - strip_x0) as usize,
        lx1: (ix1 - strip_x0) as usize,
        ly0: (iy0 - strip_y0) as usize,
        ly1: (iy1 - strip_y0) as usize,
        strip_w: spec.width as usize,
    };

    if v0.uv == v4.uv {
        if let Some(src) = fs_main(ctx, v0) {
            fill_solid_rect::<BGRA>(out_bytes, rect, src);
        }
        return;
    }

    let inv_w = 1.0 / (qx1 - qx0).max(1e-6);
    let inv_h = 1.0 / (qy1 - qy0).max(1e-6);
    let du_dx = (v4.uv.x - v0.uv.x) * inv_w;
    let dv_dy = (v4.uv.y - v0.uv.y) * inv_h;
    let uv_x_start = v0.uv.x + ((ix0 as f32 + 0.5) - qx0) * du_dx;
    let opaque_glyph = q.kind == 1 || q.kind == 2;
    let mut frag = v0;

    for (ly, py) in (rect.ly0..rect.ly1).zip(iy0..iy1) {
        frag.uv.y = v0.uv.y + ((py as f32 + 0.5) - qy0) * dv_dy;
        let row_offset = ly * rect.strip_w * 4;
        let mut uv_x = uv_x_start;
        for lx in rect.lx0..rect.lx1 {
            frag.uv.x = uv_x;
            if let Some(src) = fs_main(ctx, frag) {
                let dst = &mut out_bytes[row_offset + lx * 4..row_offset + lx * 4 + 4];
                if opaque_glyph {
                    write_opaque_pixel::<BGRA>(dst, src);
                } else {
                    blend_pixel::<BGRA>(dst, src);
                }
            }
            uv_x += du_dx;
        }
    }
}

#[inline(always)]
fn write_opaque_pixel<const BGRA: bool>(dst: &mut [u8], src: Vec4f) {
    if BGRA {
        dst[0] = to_u8(src.z);
        dst[1] = to_u8(src.y);
        dst[2] = to_u8(src.x);
    } else {
        dst[0] = to_u8(src.x);
        dst[1] = to_u8(src.y);
        dst[2] = to_u8(src.z);
    }
    dst[3] = 255;
}

#[derive(Clone, Copy)]
struct StripPixelRect {
    lx0: usize,
    lx1: usize,
    ly0: usize,
    ly1: usize,
    strip_w: usize,
}

#[inline(always)]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn fill_solid_rect<const BGRA: bool>(out_bytes: &mut [u8], rect: StripPixelRect, src: Vec4f) {
    if src.w >= 0.998 {
        let (r, g, b) = (to_u8(src.x), to_u8(src.y), to_u8(src.z));
        let px = if BGRA {
            [b, g, r, 255u8]
        } else {
            [r, g, b, 255u8]
        };
        for ly in rect.ly0..rect.ly1 {
            let row = ly * rect.strip_w * 4;
            let slice = &mut out_bytes[row + rect.lx0 * 4..row + rect.lx1 * 4];
            for dst in slice.as_chunks_mut::<4>().0 {
                *dst = px;
            }
        }
        return;
    }
    if src.w <= 0.001 {
        return;
    }
    for ly in rect.ly0..rect.ly1 {
        let row = ly * rect.strip_w * 4;
        let slice = &mut out_bytes[row + rect.lx0 * 4..row + rect.lx1 * 4];
        for dst in slice.as_chunks_mut::<4>().0 {
            blend_pixel::<BGRA>(dst, src);
        }
    }
}

#[inline(always)]
fn blend_pixel<const BGRA: bool>(dst: &mut [u8], src: Vec4f) {
    let a = src.w.clamp(0.0, 1.0);
    let (r_i, b_i) = if BGRA { (2usize, 0usize) } else { (0usize, 2usize) };
    if a >= 0.998 {
        dst[r_i] = to_u8(src.x);
        dst[1] = to_u8(src.y);
        dst[b_i] = to_u8(src.z);
        dst[3] = 255;
        return;
    }
    if a <= 0.001 {
        return;
    }
    let inv = 1.0 - a;
    let sr = src.x.clamp(0.0, 1.0) * 255.0;
    let sg = src.y.clamp(0.0, 1.0) * 255.0;
    let sb = src.z.clamp(0.0, 1.0) * 255.0;
    dst[r_i] = (sr * a + f32::from(dst[r_i]) * inv + 0.5) as u8;
    dst[1] = (sg * a + f32::from(dst[1]) * inv + 0.5) as u8;
    dst[b_i] = (sb * a + f32::from(dst[b_i]) * inv + 0.5) as u8;
    let da = f32::from(dst[3]) * (1.0 / 255.0);
    dst[3] = ((a + da * inv).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::Point;
    use iced::Size;

    fn solid_quad(x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) -> GpuQuad {
        GpuQuad {
            pos_size: [x, y, w, h],
            uv_rect: [0.0; 4],
            fg_color: color,
            bg_color: [0.0; 4],
            kind: 0,
            _pad: [0; 3],
        }
    }

    fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let off = ((y * width + x) * 4) as usize;
        [rgba[off], rgba[off + 1], rgba[off + 2], rgba[off + 3]]
    }

    #[test]
    fn shader_executes_all_five_quad_kinds_on_cpu() {
        let mut atlas_pixels = vec![0u8; 4 * 4 * 4];
        // Texel (0, 0): grayscale 50% coverage (kind 1)
        atlas_pixels[0..4].copy_from_slice(&[128, 128, 128, 255]);
        // Texel (1, 0): asymmetric RGB LCD subpixel coverage (kind 2)
        atlas_pixels[4..8].copy_from_slice(&[255, 128, 0, 255]);
        // Texel (2, 0): colored RGBA sprite (kind 4)
        atlas_pixels[8..12].copy_from_slice(&[30, 140, 220, 200]);

        let w = 48u32;
        let h = 24u32;
        let ctx = ShaderCtx {
            u: Uniforms {
                viewport_px: Vec2f::new(w as f32, h as f32),
                target_is_srgb: 0,
                _pad: 0,
            },
            atlas_tex: AtlasTex {
                pixels: &atlas_pixels,
                width: 4,
                height: 4,
            },
        };
        let paper = [0.98, 0.98, 0.96, 1.0];
        let ink = [0.1, 0.1, 0.12, 1.0];
        let quads = vec![
            // kind 0: opaque paper background
            solid_quad(0.0, 0.0, w as f32, h as f32, paper),
            // kind 0: translucent blue highlight
            solid_quad(2.0, 2.0, 6.0, 6.0, [0.2, 0.4, 0.9, 0.5]),
            // kind 1: grayscale glyph over paper (dark-on-light stem compensation)
            GpuQuad {
                pos_size: [10.0, 2.0, 6.0, 6.0],
                uv_rect: [0.0, 0.0, 0.25, 0.25],
                fg_color: ink,
                bg_color: paper,
                kind: 1,
                _pad: [0; 3],
            },
            // kind 2: RGB LCD subpixel glyph (R=1.0, G=0.5, B=0.0)
            GpuQuad {
                pos_size: [18.0, 2.0, 6.0, 6.0],
                uv_rect: [0.25, 0.0, 0.5, 0.25],
                fg_color: ink,
                bg_color: paper,
                kind: 2,
                _pad: [0; 3],
            },
            // kind 3: analytical wavy underline
            GpuQuad {
                pos_size: [2.0, 12.0, 24.0, 8.0],
                uv_rect: [0.0, 0.0, 24.0, 8.0],
                fg_color: [0.85, 0.15, 0.15, 1.0],
                bg_color: [8.0, 0.65, 8.0, 0.0],
                kind: 3,
                _pad: [0; 3],
            },
            // kind 4: color glyph / emoji
            GpuQuad {
                pos_size: [30.0, 2.0, 6.0, 6.0],
                uv_rect: [0.5, 0.0, 0.75, 0.25],
                fg_color: [1.0, 1.0, 1.0, 1.0],
                bg_color: [0.0; 4],
                kind: 4,
                _pad: [0; 3],
            },
        ];

        let indices: Vec<usize> = (0..quads.len()).collect();
        let spec = StripSpec {
            doc_strip_idx: 0,
            x0: 0,
            y0: 0,
            width: w,
            height: h,
            atlas_epoch: 1,
            scale_bits: 1.0_f32.to_bits(),
        };
        let rgba = rasterize_strip(&ctx, spec, None, &quads, &indices);

        // Background untouched pixel
        let bg_px = pixel_at(&rgba, w, 44, 20);
        assert_eq!(bg_px, [250, 250, 245, 255]);

        // Translucent solid quad blended over paper
        let sel_px = pixel_at(&rgba, w, 4, 4);
        assert!(
            sel_px[2] > sel_px[0].saturating_add(50),
            "expected blue tint: {sel_px:?}"
        );

        // Grayscale glyph with dark-on-light optical stem compensation darkens past 50% linear mid
        let gray_px = pixel_at(&rgba, w, 12, 4);
        assert!(gray_px[0] < 180 && gray_px[0] > 40, "expected darkened ink: {gray_px:?}");

        // RGB LCD subpixel glyph produces distinct channel coverage (R darkest, B near paper)
        let lcd_px = pixel_at(&rgba, w, 20, 4);
        assert!(
            lcd_px[0] < lcd_px[1] && lcd_px[1] < lcd_px[2],
            "expected R < G < B LCD channels: {lcd_px:?}"
        );

        // Analytical wavy underline draws red wave pixels without filling its whole bounding box
        let mut red_wave_pixels = 0usize;
        let mut untouched_pixels = 0usize;
        for y in 12..20 {
            for x in 2..26 {
                let px = pixel_at(&rgba, w, x, y);
                if px[0] > px[1].saturating_add(80) && px[0] > px[2].saturating_add(80) {
                    red_wave_pixels += 1;
                } else if px == bg_px {
                    untouched_pixels += 1;
                }
            }
        }
        assert!(
            red_wave_pixels > 20 && untouched_pixels > 20,
            "expected anti-aliased wavy stroke over paper, got {red_wave_pixels} red and {untouched_pixels} untouched"
        );

        // Color glyph blends atlas RGB over paper
        let emoji_px = pixel_at(&rgba, w, 32, 4);
        assert!(
            emoji_px[2] > emoji_px[0].saturating_add(100),
            "expected blue emoji pixel: {emoji_px:?}"
        );
    }

    struct CapturedStrip {
        pixels: Arc<[u32]>,
        width: u32,
        height: u32,
        bounds: Rectangle,
    }

    fn compose_bgra_strips_to_rgba(
        bg: Color,
        strips: &[CapturedStrip],
        full_w: u32,
        full_h: u32,
    ) -> Vec<u8> {
        let bg_px = [to_u8(bg.r), to_u8(bg.g), to_u8(bg.b), 255u8];
        let mut composed = vec![0u8; (full_w * full_h * 4) as usize];
        for px in composed.as_chunks_mut::<4>().0 {
            *px = bg_px;
        }
        let max_w = full_w as i32;
        let max_h = full_h as i32;
        for s in strips {
            let ox = s.bounds.x.round() as i32;
            let oy = s.bounds.y.round() as i32;
            let y0 = (-oy).max(0).min(s.height as i32);
            let y1 = (max_h - oy).max(0).min(s.height as i32);
            let x0 = (-ox).max(0).min(s.width as i32);
            let x1 = (max_w - ox).max(0).min(s.width as i32);
            for sy in y0..y1 {
                let dy = (oy + sy) as u32;
                for sx in x0..x1 {
                    let dx = (ox + sx) as u32;
                    let bgra = s.pixels[(sy as u32 * s.width + sx as u32) as usize].to_le_bytes();
                    let dst_off = ((dy * full_w + dx) * 4) as usize;
                    composed[dst_off] = bgra[2];
                    composed[dst_off + 1] = bgra[1];
                    composed[dst_off + 2] = bgra[0];
                    composed[dst_off + 3] = bgra[3];
                }
            }
        }
        composed
    }

    #[test]
    fn strip_cache_reuses_unchanged_strips_and_matches_uncached_rasterization() {
        let atlas = GlyphAtlas::new(64, 64);
        let mut cache = CpuDocumentCache::default();
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(320.0, 192.0));
        let paper = [0.97, 0.96, 0.94, 1.0];

        let mut quads = vec![
            solid_quad(0.0, 0.0, 320.0, 192.0, paper),
            solid_quad(70.0, 10.0, 90.0, 20.0, [0.15, 0.25, 0.55, 1.0]),
            solid_quad(80.0, 140.0, 60.0, 24.0, [0.75, 0.2, 0.2, 0.6]),
        ];

        let render_and_collect = |cache: &mut CpuDocumentCache, q: &[GpuQuad]| {
            let mut bg = None;
            let mut strips: Vec<CapturedStrip> = Vec::new();
            submit_document_cpu(
                cache,
                CpuDrawParams {
                    pane_id: 7,
                    bounds,
                    scale_factor: 1.0,
                    scroll_y: 0.0,
                    quads: q,
                    atlas: &atlas,
                },
                |cmd| match cmd {
                    CpuDrawCmd::FillBg(c) => bg = Some(c),
                    CpuDrawCmd::DrawStrip {
                        pixels,
                        width,
                        height,
                        bounds,
                    } => strips.push(CapturedStrip {
                        pixels,
                        width,
                        height,
                        bounds,
                    }),
                },
            );
            (bg, strips)
        };

        let (bg1, strips1) = render_and_collect(&mut cache, &quads);
        assert!(bg1.is_some(), "full-pane opaque background must be detected");
        // Quad 1 sits in strip 0 (y=0..32) and quad 2 straddles strips 4..=5 (y=128..192).
        assert_eq!(strips1.len(), 3);
        assert_eq!(strips1[0].bounds.x, 64.0);
        assert_eq!(strips1[0].bounds.width, 128.0);

        // Differential oracle: compositing bg + cached BGRA strips must be pixel-identical to uncached RGBA.
        let reference = rasterize_quads_rgba(&quads, &atlas, 320, 192);
        let composed = compose_bgra_strips_to_rgba(bg1.unwrap(), &strips1, 320, 192);
        assert_eq!(composed, reference, "cached strip output drifted from uncached rasterize_quads_rgba");

        // Mutate only quad 2 -> strip 0 must reuse the exact same Arc<[u32]> pointer while strips 4 and 5 update.
        quads[2].fg_color = [0.1, 0.65, 0.3, 0.8];
        let (_, strips2) = render_and_collect(&mut cache, &quads);
        assert_eq!(strips2.len(), 3);
        assert!(Arc::ptr_eq(&strips1[0].pixels, &strips2[0].pixels), "unchanged strip 0 should reuse Arc buffer");
        assert!(!Arc::ptr_eq(&strips1[1].pixels, &strips2[1].pixels), "mutated strip 4 must re-rasterize");
        assert!(!Arc::ptr_eq(&strips1[2].pixels, &strips2[2].pixels), "mutated strip 5 must re-rasterize");

        // HiDPI (scale = 2.0) and non-multiple-of-32 height verify physical vs logical strip geometry.
        let hidpi_bounds = Rectangle::new(Point::new(10.0, 20.0), Size::new(160.0, 75.0));
        let hidpi_quads = vec![
            solid_quad(0.0, 0.0, 320.0, 150.0, paper),
            solid_quad(70.0, 10.0, 80.0, 20.0, [0.1, 0.2, 0.5, 1.0]),
            solid_quad(70.0, 132.0, 80.0, 14.0, [0.5, 0.2, 0.1, 1.0]),
        ];
        let mut hidpi_bg = None;
        let mut hidpi_strips = Vec::new();
        submit_document_cpu(
            &mut cache,
            CpuDrawParams {
                pane_id: 8,
                bounds: hidpi_bounds,
                scale_factor: 2.0,
                scroll_y: 0.0,
                quads: &hidpi_quads,
                atlas: &atlas,
            },
            |cmd| match cmd {
                CpuDrawCmd::FillBg(c) => hidpi_bg = Some(c),
                CpuDrawCmd::DrawStrip {
                    pixels,
                    width,
                    height,
                    bounds,
                } => hidpi_strips.push(CapturedStrip {
                    pixels,
                    width,
                    height,
                    bounds,
                }),
            },
        );
        assert!(hidpi_bg.is_some());
        assert_eq!(hidpi_strips.len(), 2);
        // Strip 0: x0=64 phys -> +32 logical, width=128 phys -> 64 logical, height=32 phys -> 16 logical
        assert_eq!(hidpi_strips[0].bounds, Rectangle::new(Point::new(42.0, 20.0), Size::new(64.0, 16.0)));
        // Strip 4: y0=128 phys -> +64 logical, full 32 phys (16 logical) doc strip clipped by pane_bounds
        assert_eq!(hidpi_strips[1].bounds, Rectangle::new(Point::new(42.0, 84.0), Size::new(64.0, 16.0)));
        // Verify HiDPI strip 0 actually painted the blue quad at local phys (10, 16) in BGRA format.
        let bgra = hidpi_strips[0].pixels[(16 * hidpi_strips[0].width + 10) as usize].to_le_bytes();
        assert!(bgra[0] > bgra[2].saturating_add(60), "expected HiDPI blue BGRA pixel: {bgra:?}");
    }

    #[test]
    fn try_full_pane_bg_rejects_partial_translucent_and_varying_uv_quads() {
        let atlas_px = vec![255u8; 4 * 4 * 4];
        let ctx = ShaderCtx {
            u: Uniforms {
                viewport_px: Vec2f::new(200.0, 100.0),
                target_is_srgb: 0,
                _pad: 0,
            },
            atlas_tex: AtlasTex {
                pixels: &atlas_px,
                width: 4,
                height: 4,
            },
        };
        let opaque = [0.95, 0.94, 0.92, 1.0];
        assert!(try_full_pane_bg(&ctx, 200, 100, &[solid_quad(0.0, 0.0, 200.0, 100.0, opaque)]).is_some());
        assert!(try_full_pane_bg(&ctx, 200, 100, &[solid_quad(2.0, 0.0, 198.0, 100.0, opaque)]).is_none());
        assert!(try_full_pane_bg(&ctx, 200, 100, &[solid_quad(0.0, 2.0, 200.0, 98.0, opaque)]).is_none());
        assert!(try_full_pane_bg(&ctx, 200, 100, &[solid_quad(0.0, 0.0, 198.0, 100.0, opaque)]).is_none());
        assert!(try_full_pane_bg(&ctx, 200, 100, &[solid_quad(0.0, 0.0, 200.0, 98.0, opaque)]).is_none());
        assert!(
            try_full_pane_bg(&ctx, 200, 100, &[solid_quad(0.0, 0.0, 200.0, 100.0, [0.9, 0.9, 0.9, 0.5])])
                .is_none()
        );
        let mut varying_uv = solid_quad(0.0, 0.0, 200.0, 100.0, opaque);
        varying_uv.uv_rect = [0.0, 0.0, 1.0, 1.0];
        assert!(try_full_pane_bg(&ctx, 200, 100, &[varying_uv]).is_none());
    }

    #[test]
    fn strip_fingerprint_depends_on_geometry_and_background_channels() {
        let q = [solid_quad(10.0, 10.0, 20.0, 20.0, [0.2, 0.3, 0.4, 1.0])];
        let base_spec = StripSpec {
            doc_strip_idx: 4,
            x0: 64,
            y0: 128,
            width: 256,
            height: 64,
            atlas_epoch: 3,
            scale_bits: 1.0_f32.to_bits(),
        };
        let bg = Some(Color::from_rgba(0.95, 0.94, 0.92, 1.0));
        let base_fp = strip_fingerprint(base_spec, bg, &q, &[0]);

        assert_ne!(base_fp, strip_fingerprint(StripSpec { doc_strip_idx: 2, ..base_spec }, bg, &q, &[0]));
        assert_ne!(base_fp, strip_fingerprint(StripSpec { x0: 0, ..base_spec }, bg, &q, &[0]));
        assert_ne!(base_fp, strip_fingerprint(StripSpec { y0: 64, ..base_spec }, bg, &q, &[0]));
        assert_ne!(base_fp, strip_fingerprint(StripSpec { width: 128, ..base_spec }, bg, &q, &[0]));
        assert_ne!(base_fp, strip_fingerprint(StripSpec { height: 32, ..base_spec }, bg, &q, &[0]));
        assert_ne!(base_fp, strip_fingerprint(base_spec, Some(Color::from_rgba(0.5, 0.94, 0.92, 1.0)), &q, &[0]));
        assert_ne!(base_fp, strip_fingerprint(base_spec, Some(Color::from_rgba(0.95, 0.5, 0.92, 1.0)), &q, &[0]));
        assert_ne!(base_fp, strip_fingerprint(base_spec, Some(Color::from_rgba(0.95, 0.94, 0.5, 1.0)), &q, &[0]));
        assert_ne!(base_fp, strip_fingerprint(base_spec, Some(Color::from_rgba(0.95, 0.94, 0.92, 0.5)), &q, &[0]));
        // Distinct non-zero words must not collapse via bitwise OR instead of XOR.
        let alt_q = [solid_quad(10.0, 10.0, 20.0, 20.0, [0.2, 0.3, 0.4, 0.99])];
        assert_ne!(base_fp, strip_fingerprint(base_spec, bg, &alt_q, &[0]));
    }

    #[test]
    fn content_column_ignores_offscreen_quads_and_evicts_stale_panes() {
        let offscreen = vec![
            solid_quad(-40.0, 10.0, 20.0, 10.0, [0.0; 4]),
            solid_quad(900.0, 10.0, 20.0, 10.0, [0.0; 4]),
            solid_quad(10.0, 10.0, 0.0, 10.0, [0.0; 4]),
            solid_quad(10.0, 10.0, 10.0, 0.0, [0.0; 4]),
            solid_quad(130.0, 20.0, 50.0, 10.0, [0.0; 4]),
        ];
        let all_idx: Vec<usize> = (0..offscreen.len()).collect();
        assert_eq!(compute_strip_column(&offscreen, &all_idx, 640, None), (128, 64));

        // All offscreen/empty -> safe fallback to full width.
        let bad_idx: Vec<usize> = (0..4).collect();
        assert_eq!(compute_strip_column(&offscreen, &bad_idx, 640, None), (0, 640));

        // Quads straddling the left viewport edge remain visible and contribute to column bounds.
        let straddling = vec![
            solid_quad(-10.0, 20.0, 25.0, 20.0, [0.0; 4]),
            solid_quad(130.0, 10.0, 50.0, 25.0, [0.0; 4]),
        ];
        assert_eq!(compute_strip_column(&straddling, &[0, 1], 640, None), (0, 192));

        // Sticky hysteresis preserves previous horizontal bounds within slack and shrinks beyond slack.
        assert_eq!(compute_strip_column(&offscreen, &[4], 640, Some((128, 192))), (128, 192));
        assert_eq!(compute_strip_column(&offscreen, &[4], 640, Some((128, 256))), (128, 64));

        // Stale closed panes are evicted after periodic STALE_PANE_TICKS sweeps, while active
        // sibling panes touched within the last STALE_PANE_TICKS stay cached.
        let atlas = GlyphAtlas::new(32, 32);
        let mut cache = CpuDocumentCache::default();
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(64.0, 64.0));
        let quads = vec![solid_quad(0.0, 0.0, 64.0, 64.0, [1.0, 1.0, 1.0, 1.0])];
        for pane_id in 0..4u64 {
            submit_document_cpu(
                &mut cache,
                CpuDrawParams {
                    pane_id,
                    bounds,
                    scale_factor: 1.0,
                    scroll_y: 0.0,
                    quads: &quads,
                    atlas: &atlas,
                },
                |_| {},
            );
        }
        assert_eq!(cache.panes.len(), 4);
        for step in 0..(STALE_PANE_TICKS * 2) {
            let pane_id = if step % 32 == 0 { 100 } else { 99 };
            submit_document_cpu(
                &mut cache,
                CpuDrawParams {
                    pane_id,
                    bounds,
                    scale_factor: 1.0,
                    scroll_y: 0.0,
                    quads: &quads,
                    atlas: &atlas,
                },
                |_| {},
            );
        }
        assert_eq!(cache.panes.len(), 2);
        assert!(cache.panes.contains_key(&99));
        assert!(cache.panes.contains_key(&100));
    }

    #[test]
    fn per_strip_horizontal_bounds_isolate_widening_and_use_32px_strips() {
        assert_eq!(DEFAULT_STRIP_HEIGHT_PX, 32);

        let atlas = GlyphAtlas::new(64, 64);
        let mut cache = CpuDocumentCache::default();
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(640.0, 192.0));
        let paper = [0.97, 0.96, 0.94, 1.0];

        let mut quads = vec![
            solid_quad(0.0, 0.0, 640.0, 192.0, paper),
            // Strip 0 (y=0..32): narrow heading
            solid_quad(70.0, 6.0, 90.0, 18.0, [0.15, 0.25, 0.55, 1.0]),
            // Strip 4 (y=128..160): wide paragraph
            solid_quad(70.0, 132.0, 340.0, 20.0, [0.25, 0.35, 0.45, 1.0]),
        ];

        let run_frame = |cache: &mut CpuDocumentCache, q: &[GpuQuad]| {
            let mut bg = None;
            let mut strips = Vec::new();
            submit_document_cpu(
                cache,
                CpuDrawParams {
                    pane_id: 21,
                    bounds,
                    scale_factor: 1.0,
                    scroll_y: 0.0,
                    quads: q,
                    atlas: &atlas,
                },
                |cmd| match cmd {
                    CpuDrawCmd::FillBg(c) => bg = Some(c),
                    CpuDrawCmd::DrawStrip {
                        pixels,
                        width,
                        height,
                        bounds,
                    } => strips.push(CapturedStrip {
                        pixels,
                        width,
                        height,
                        bounds,
                    }),
                },
            );
            (bg, strips)
        };

        let (bg1, s1) = run_frame(&mut cache, &quads);
        assert!(bg1.is_some());
        assert_eq!(s1.len(), 2);
        // Narrow strip 0 gets width 128 (x=64..192), independent of wide strip 4 (x=64..448, w=384).
        assert_eq!(s1[0].bounds, Rectangle::new(Point::new(64.0, 0.0), Size::new(128.0, 32.0)));
        assert_eq!(s1[1].bounds, Rectangle::new(Point::new(64.0, 128.0), Size::new(384.0, 32.0)));

        // Widening strip 4 across a 64px boundary must NOT invalidate strip 0.
        quads[2].pos_size[2] = 460.0; // x1 = 530 -> aligned x1 = 576, width = 512
        let (bg2, s2) = run_frame(&mut cache, &quads);
        assert_eq!(s2.len(), 2);
        assert!(Arc::ptr_eq(&s2[0].pixels, &s1[0].pixels), "widening strip 4 must keep strip 0 cached");
        assert_eq!(s2[1].bounds, Rectangle::new(Point::new(64.0, 128.0), Size::new(512.0, 32.0)));

        // Slightly shrinking strip 4 stays sticky within 128px hysteresis so bounds do not flap.
        quads[2].pos_size[2] = 430.0; // x1 = 500 -> aligned x1 = 512, within 64px of sticky 576
        let (_, s3) = run_frame(&mut cache, &quads);
        assert!(Arc::ptr_eq(&s3[0].pixels, &s1[0].pixels));
        assert_eq!(s3[1].bounds.width, 512.0, "small shrink must keep sticky strip width");

        // Differential oracle: composited bg + BGRA strips equals uncached rasterize_quads_rgba bit-for-bit.
        let reference = rasterize_quads_rgba(&quads, &atlas, 640, 192);
        let composed = compose_bgra_strips_to_rgba(bg2.unwrap(), &s3, 640, 192);
        assert_eq!(composed, reference);
    }

    #[test]
    fn doc_space_strips_reuse_buffers_across_scroll_and_match_uncached_parity() {
        let atlas = GlyphAtlas::new(64, 64);
        let mut cache = CpuDocumentCache::default();
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(320.0, 160.0));
        let paper = [0.97, 0.96, 0.94, 1.0];

        // Six lines spaced 32 px apart in document space (so each falls in its own 32 px doc strip).
        let doc_quads_at = |scroll_y: f64| -> Vec<GpuQuad> {
            let mut out = vec![solid_quad(0.0, 0.0, 320.0, 160.0, paper)];
            for line in 0..8usize {
                let y = (line as f32) * 32.0 + 6.0 - scroll_y as f32;
                let color = [0.1 + 0.08 * line as f32, 0.25, 0.55 - 0.04 * line as f32, 1.0];
                out.push(solid_quad(70.0, y, 120.0 + (line as f32) * 8.0, 18.0, color));
            }
            out
        };

        let run_at = |cache: &mut CpuDocumentCache, scroll_y: f64| {
            let q = doc_quads_at(scroll_y);
            let mut bg = None;
            let mut strips = Vec::new();
            submit_document_cpu(
                cache,
                CpuDrawParams {
                    pane_id: 33,
                    bounds,
                    scale_factor: 1.0,
                    scroll_y,
                    quads: &q,
                    atlas: &atlas,
                },
                |cmd| match cmd {
                    CpuDrawCmd::FillBg(c) => bg = Some(c),
                    CpuDrawCmd::DrawStrip {
                        pixels,
                        width,
                        height,
                        bounds,
                    } => strips.push(CapturedStrip {
                        pixels,
                        width,
                        height,
                        bounds,
                    }),
                },
            );
            (bg.unwrap(), strips, q)
        };

        let (bg0, s0, q0) = run_at(&mut cache, 0.0);
        assert_eq!(compose_bgra_strips_to_rgba(bg0, &s0, 320, 160), rasterize_quads_rgba(&q0, &atlas, 320, 160));
        // Doc strips 0..5 are visible at scroll_y = 0.
        assert_eq!(s0.len(), 5);

        // Scroll down by 40 px (non-multiple of 32!):
        // Doc strips 1, 2, 3, 4 were ALREADY rasterized in frame 0 and MUST reuse their Arc<[u32]> buffers!
        let (bg1, s1, q1) = run_at(&mut cache, 40.0);
        assert!(
            s1.iter().any(|st| Arc::ptr_eq(&st.pixels, &s0[2].pixels)),
            "doc-space strip 2 must reuse cached Arc<[u32]> across a 40 px scroll"
        );
        assert!(
            s1.iter().any(|st| Arc::ptr_eq(&st.pixels, &s0[3].pixels)),
            "doc-space strip 3 must reuse cached Arc<[u32]> across a 40 px scroll"
        );

        // Clipped composition of scrolled doc-space strips (including negative top Y and overflow bottom Y)
        // must match uncached rasterize_quads_rgba bit-for-bit.
        let composed = compose_bgra_strips_to_rgba(bg1, &s1, 320, 160);
        assert_eq!(composed, rasterize_quads_rgba(&q1, &atlas, 320, 160));
    }
}
