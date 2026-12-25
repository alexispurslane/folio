//! CPU execution of Folio's single-source `document.wgsl` shader for `iced_tiny_skia`.
//!
//! `build.rs` compiles `src/document.wgsl` through `naga` into native Rust (`vs_main` and
//! `fs_main`). This module drives those compiled entry points over `GpuQuad` batches into
//! cached horizontal RGBA8 strips covering only the active horizontal content column, while
//! painting the full-pane background once via `fill_quad` from `vs_main` + `fs_main`.

mod ramp;
mod wgsl_rt;

use crate::render_list::GpuQuad;
use folio_core::BlockEvalPool;
use folio_typo::GlyphAtlas;
use iced::advanced::renderer::{self, Renderer as CoreRenderer};
use iced::{Background, Color, Rectangle};
use ramp::{GlyphRampCache, GlyphRampKey, GlyphUvStep, SharedRampMap, rasterize_glyph_bgra_with_ramp};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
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

/// Minimum dirty strips in one frame before fanning out across the dedicated strip raster pool.
const PARALLEL_STRIP_THRESHOLD: usize = 16;

/// Minimum total dirty strip pixels before fanning out across the dedicated strip raster pool.
/// With Naga-baked glyph ramps, a 900p content column (~650k px) rasterizes serially in ~1 ms;
/// parallel fan-out only pays off on larger 4K/HiDPI viewports without waking workers on small frames.
const PARALLEL_MIN_PIXELS: usize = 1_500_000;

/// Minimum dirty strips assigned per worker chunk so pool dispatch never fragments tiny strips.
const MIN_STRIPS_PER_CHUNK: usize = 6;

/// Maximum worker threads in the dedicated UI-only CPU strip rasterization pool.
#[cfg(not(target_arch = "wasm32"))]
const MAX_STRIP_RASTER_WORKERS: usize = 8;

const _: () = assert!(std::mem::size_of::<GpuQuad>().is_multiple_of(8));

fn strip_raster_pool() -> &'static BlockEvalPool {
    static POOL: OnceLock<BlockEvalPool> = OnceLock::new();
    POOL.get_or_init(|| {
        #[cfg(not(target_arch = "wasm32"))]
        let workers = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .clamp(1, MAX_STRIP_RASTER_WORKERS);
        #[cfg(target_arch = "wasm32")]
        let workers = 1;
        BlockEvalPool::new(workers)
    })
}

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
    ramps: GlyphRampCache,
    draw_tick: u64,
}

impl CpuDocumentCache {
    /// Immediately drops all cached horizontal strips for `pane_id`.
    pub fn evict_pane(&mut self, pane_id: u64) {
        self.panes.remove(&pane_id);
    }

    /// Drops cached strips for any pane not present in `live_panes`.
    pub fn retain_panes(&mut self, mut keep: impl FnMut(u64) -> bool) {
        self.panes.retain(|&id, _| keep(id));
    }

    /// Returns `true` when every cached pane ID satisfies `pred`.
    pub fn all_panes_satisfy(&self, mut pred: impl FnMut(u64) -> bool) -> bool {
        self.panes.keys().all(|&id| pred(id))
    }
}

/// Lock-free O(1) snapshot of [`GlyphAtlas`] pixels, dimensions, and epoch.
#[derive(Clone)]
pub struct AtlasSnapshot {
    pub pixels: Arc<Vec<u8>>,
    pub dimensions: (u32, u32),
    pub epoch: u64,
}

impl AtlasSnapshot {
    pub fn from_atlas(atlas: &GlyphAtlas) -> Self {
        Self {
            pixels: atlas.pixels_arc(),
            dimensions: atlas.dimensions(),
            epoch: atlas.epoch(),
        }
    }
}

/// Viewport and atlas inputs for drawing one `DocumentWidget` frame through the CPU shader.
pub struct CpuDrawParams<'a> {
    pub pane_id: u64,
    pub bounds: Rectangle,
    pub scale_factor: f32,
    pub scroll_y: f64,
    pub quads: &'a [GpuQuad],
    pub atlas: &'a AtlasSnapshot,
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
    pixels: Option<Arc<[u32]>>,
    was_cached: bool,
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
    atlas: &'a AtlasSnapshot,
    quads: &'a [GpuQuad],
    bg_u32: Option<u32>,
    ramps: SharedRampMap,
}

enum CpuDrawCmd {
    FillBg(Color),
    DrawStrip {
        pixels: Arc<[u32]>,
        offset_x_px: i32,
        offset_y_px: i32,
        width: u32,
        height: u32,
        source_scale: f32,
        is_opaque: bool,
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
            offset_x_px,
            offset_y_px,
            width,
            height,
            source_scale,
            is_opaque,
        } => {
            renderer.draw_opaque_bgra(
                iced_tiny_skia::BgraBlitSpec {
                    pane_bounds,
                    clip_bounds: pane_bounds,
                    offset_x_px,
                    offset_y_px,
                    width,
                    height,
                    source_scale,
                    is_opaque,
                },
                pixels,
            );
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

    let atlas_dims = params.atlas.dimensions;
    let uniforms = Uniforms {
        viewport_px: Vec2f::new(phys_w as f32, phys_h as f32),
        target_is_srgb: 0,
        _pad: 0,
    };
    let ctx = ShaderCtx {
        u: uniforms,
        atlas_tex: AtlasTex {
            pixels: params.atlas.pixels.as_slice(),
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
    let ramps = cache.ramps.prepare_for_jobs(uniforms, params.quads, &dirty_jobs);
    rasterize_dirty_jobs(
        RasterBatchCtx {
            shader_ctx: &ctx,
            uniforms,
            atlas: params.atlas,
            quads: params.quads,
            bg_u32,
            ramps,
        },
        dirty_jobs,
        &mut slots,
    );

    let is_opaque = bg_color.is_some();
    for slot in slots {
        if let Some(px) = slot.pixels {
            if !slot.was_cached {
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
            }
            emit(CpuDrawCmd::DrawStrip {
                pixels: px,
                offset_x_px: slot.spec.x0 as i32,
                offset_y_px: slot.spec.y0,
                width: slot.spec.width,
                height: slot.spec.height,
                source_scale: scale,
                is_opaque,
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
    let atlas_epoch = params.atlas.epoch;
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
            let Some(col) = compute_strip_column(params.quads, bucket, phys_w, prev_horiz) else {
                continue;
            };
            col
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

        let was_cached = cached_px.is_some();
        let slot_idx = slots.len();
        if !was_cached {
            dirty_jobs.push(DirtyStripJob {
                slot: slot_idx,
                spec,
                bucket: bucket.clone(),
            });
        }
        slots.push(FrameStripSlot {
            spec,
            fingerprint: fp,
            pixels: cached_px,
            was_cached,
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
    let pool = strip_raster_pool();
    let dirty_pixels: usize = dirty_jobs
        .iter()
        .map(|job| (job.spec.width as usize).saturating_mul(job.spec.height as usize))
        .sum();
    if dirty_jobs.len() >= PARALLEL_STRIP_THRESHOLD
        && dirty_pixels >= PARALLEL_MIN_PIXELS
        && pool.worker_count() > 1
    {
        let atlas_pixels = Arc::clone(&batch.atlas.pixels);
        let atlas_dims = batch.atlas.dimensions;
        let shared_quads: Arc<[GpuQuad]> = Arc::from(batch.quads);
        let uniforms = batch.uniforms;
        let bg_u32 = batch.bg_u32;
        let ramps = Arc::clone(&batch.ramps);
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
            let inputs = StripRasterInputs {
                ctx: &local_ctx,
                bg_u32,
                quads: &shared_quads,
                ramps: &ramps,
            };
            chunk
                .into_iter()
                .map(|job| {
                    let px = rasterize_strip_bgra(inputs, job.spec, &job.bucket);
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
        let inputs = StripRasterInputs {
            ctx: batch.shader_ctx,
            bg_u32: batch.bg_u32,
            quads: batch.quads,
            ramps: &batch.ramps,
        };
        for job in dirty_jobs {
            let px = rasterize_strip_bgra(inputs, job.spec, &job.bucket);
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
    if qx0 > 0.5 || qy0 > 0.5 || qx1 < (phys_w as f32) - 0.55 || qy1 < (phys_h as f32) - 0.55 {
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
) -> Option<(u32, u32)> {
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
        return None;
    }
    let raw_x0 = (min_x.floor().max(0.0) as u32).min(phys_w.saturating_sub(1));
    let raw_x1 = (max_x.ceil().max(1.0) as u32).min(phys_w);
    let aligned_x0 = (raw_x0 / CONTENT_COL_ALIGN_PX) * CONTENT_COL_ALIGN_PX;
    let aligned_x1 = (raw_x1.div_ceil(CONTENT_COL_ALIGN_PX) * CONTENT_COL_ALIGN_PX).min(phys_w);
    let tight_w = aligned_x1.saturating_sub(aligned_x0).max(1);

    if let Some((px0, pw)) = prev_horiz {
        let px1 = px0.saturating_add(pw);
        if px1 <= phys_w
            && px0 <= aligned_x0
            && px1 >= aligned_x1
            && pw <= tight_w + STICKY_WIDTH_SLACK_PX
        {
            return Some((px0, pw));
        }
    }
    Some((aligned_x0, tight_w))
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
    mix(&mut hash, u64::from(bg_color.is_some()));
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
        // Normalize quad Y into strip-local coordinates so scrolling preserves strip fingerprints,
        // while hashing the exact `clip_quad_to_strip` pixel-center boundary buckets alongside
        // quantized sub-pixel Y so positions straddling `0.5` never collide.
        let local_y0 = q.pos_size[1] - strip_y0_f;
        let local_y1 = local_y0 + q.pos_size[3];
        let local_y_q = (local_y0 * 16.0).round() as i32;
        let local_iy0 = (local_y0 - 0.5).ceil() as i32;
        let local_iy1 = (local_y1 - 0.5).ceil() as i32;
        mix(
            &mut hash,
            (u64::from(q.pos_size[0].to_bits()) << 32) | u64::from(local_y_q as u32),
        );
        mix(
            &mut hash,
            (u64::from(local_iy0 as u32) << 32) | u64::from(local_iy1 as u32),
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

#[derive(Clone, Copy)]
struct StripRasterInputs<'a> {
    ctx: &'a ShaderCtx<'a>,
    bg_u32: Option<u32>,
    quads: &'a [GpuQuad],
    ramps: &'a HashMap<GlyphRampKey, ramp::BakedGlyphRamp>,
}

fn rasterize_strip_bgra(
    inputs: StripRasterInputs<'_>,
    spec: StripSpec,
    bucket: &[usize],
) -> Arc<[u32]> {
    let fill = inputs.bg_u32.unwrap_or(0u32);
    let mut bgra = vec![fill; (spec.width as usize) * (spec.height as usize)];
    for &qi in bucket {
        let q = &inputs.quads[qi];
        if (q.kind == 1 || q.kind == 2)
            && let Some(baked) = inputs
                .ramps
                .get(&GlyphRampKey::from_quad(q, inputs.ctx.u.target_is_srgb))
            && rasterize_glyph_quad_fast(inputs.ctx, spec, q, baked, &mut bgra)
        {
            continue;
        }
        let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut bgra);
        rasterize_one_quad::<true>(inputs.ctx, spec, q, bytes);
    }
    Arc::from(bgra)
}

fn clip_quad_to_strip(
    spec: StripSpec,
    qx0: f32,
    qy0: f32,
    qx1: f32,
    qy1: f32,
) -> Option<(i32, i32, StripPixelRect)> {
    let strip_x0 = spec.x0 as i32;
    let strip_y0 = spec.y0;
    let strip_x1 = strip_x0 + spec.width as i32;
    let strip_y1 = strip_y0 + spec.height as i32;

    let ix0 = (qx0 - 0.5).ceil().max(strip_x0 as f32) as i32;
    let ix1 = (qx1 - 0.5).ceil().min(strip_x1 as f32) as i32;
    let iy0 = (qy0 - 0.5).ceil().max(strip_y0 as f32) as i32;
    let iy1 = (qy1 - 0.5).ceil().min(strip_y1 as f32) as i32;
    if ix0 >= ix1 || iy0 >= iy1 {
        return None;
    }
    Some((
        ix0,
        iy0,
        StripPixelRect {
            lx0: (ix0 - strip_x0) as usize,
            lx1: (ix1 - strip_x0) as usize,
            ly0: (iy0 - strip_y0) as usize,
            ly1: (iy1 - strip_y0) as usize,
            strip_w: spec.width as usize,
        },
    ))
}

fn rasterize_glyph_quad_fast(
    ctx: &ShaderCtx<'_>,
    spec: StripSpec,
    q: &GpuQuad,
    ramp: &ramp::BakedGlyphRamp,
    out_u32: &mut [u32],
) -> bool {
    let qx0 = q.pos_size[0];
    let qy0 = q.pos_size[1];
    let qw = q.pos_size[2];
    let qh = q.pos_size[3];
    if qw <= 0.0 || qh <= 0.0 {
        return true;
    }
    let Some((ix0, iy0, rect)) = clip_quad_to_strip(spec, qx0, qy0, qx0 + qw, qy0 + qh) else {
        return true;
    };
    if q.uv_rect[0] == q.uv_rect[2] && q.uv_rect[1] == q.uv_rect[3] {
        return false;
    }
    rasterize_glyph_bgra_with_ramp(
        ctx.atlas_tex,
        ramp,
        rect,
        GlyphUvStep {
            uv0: Vec2f::new(q.uv_rect[0], q.uv_rect[1]),
            uv1: Vec2f::new(q.uv_rect[2], q.uv_rect[3]),
            qx0,
            qy0,
            ix0,
            iy0,
            inv_w: 1.0 / qw.max(1e-6),
            inv_h: 1.0 / qh.max(1e-6),
        },
        out_u32,
    );
    true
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
    let qx0 = q.pos_size[0];
    let qy0 = q.pos_size[1];
    let qw = q.pos_size[2];
    let qh = q.pos_size[3];
    if qw <= 0.0 || qh <= 0.0 {
        return;
    }
    let qx1 = qx0 + qw;
    let qy1 = qy0 + qh;

    let Some((ix0, iy0, rect)) = clip_quad_to_strip(spec, qx0, qy0, qx1, qy1) else {
        return;
    };
    let base_in = quad_vertex_in(q, 0);
    let v0 = vs_main(ctx, base_in);
    let v4 = vs_main(ctx, VertexIn { vid: 4, ..base_in });
    let iy1 = iy0 + (rect.ly1 - rect.ly0) as i32;

    if v0.uv == v4.uv {
        if let Some(src) = fs_main(ctx, v0) {
            fill_solid_rect::<BGRA>(out_bytes, rect, src);
        }
        return;
    }

    let inv_w = 1.0 / qw.max(1e-6);
    let inv_h = 1.0 / qh.max(1e-6);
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

fn srgb_u8_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        std::array::from_fn(|i| srgb_f32_to_linear(i as f32 * (1.0 / 255.0)))
    })
}

#[inline(always)]
fn srgb_f32_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline(always)]
fn linear_to_srgb_f32(l: f32) -> f32 {
    let l = l.clamp(0.0, 1.0);
    if l <= 0.003_130_8 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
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
    let lut = srgb_u8_to_linear_lut();
    let sr_lin = srgb_f32_to_linear(src.x);
    let sg_lin = srgb_f32_to_linear(src.y);
    let sb_lin = srgb_f32_to_linear(src.z);
    if dst[3] == 255 {
        // Opaque strip fast path: blend in linear light to match sRGB GPU swapchains.
        dst[r_i] = to_u8(linear_to_srgb_f32(sr_lin * a + lut[usize::from(dst[r_i])] * inv));
        dst[1] = to_u8(linear_to_srgb_f32(sg_lin * a + lut[usize::from(dst[1])] * inv));
        dst[b_i] = to_u8(linear_to_srgb_f32(sb_lin * a + lut[usize::from(dst[b_i])] * inv));
        dst[3] = 255;
        return;
    }
    let da = f32::from(dst[3]) * (1.0 / 255.0);
    let out_a_f = (a + da * inv).clamp(0.0, 1.0);
    let out_a = (out_a_f * 255.0 + 0.5) as u8;
    if out_a == 0 {
        dst.fill(0);
        return;
    }
    let (dr_lin, dg_lin, db_lin) = if da > 0.0 {
        let inv_da = 1.0 / da;
        (
            srgb_f32_to_linear(f32::from(dst[r_i]) * (1.0 / 255.0) * inv_da),
            srgb_f32_to_linear(f32::from(dst[1]) * (1.0 / 255.0) * inv_da),
            srgb_f32_to_linear(f32::from(dst[b_i]) * (1.0 / 255.0) * inv_da),
        )
    } else {
        (0.0, 0.0, 0.0)
    };
    let inv_out = 1.0 / out_a_f;
    let or_srgb = linear_to_srgb_f32((sr_lin * a + dr_lin * da * inv) * inv_out);
    let og_srgb = linear_to_srgb_f32((sg_lin * a + dg_lin * da * inv) * inv_out);
    let ob_srgb = linear_to_srgb_f32((sb_lin * a + db_lin * da * inv) * inv_out);
    dst[r_i] = ((or_srgb * out_a_f * 255.0 + 0.5) as u8).min(out_a);
    dst[1] = ((og_srgb * out_a_f * 255.0 + 0.5) as u8).min(out_a);
    dst[b_i] = ((ob_srgb * out_a_f * 255.0 + 0.5) as u8).min(out_a);
    dst[3] = out_a;
}


#[cfg(test)]
mod tests;
