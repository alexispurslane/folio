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

fn collect_cpu_frame(
    cache: &mut CpuDocumentCache,
    params: CpuDrawParams<'_>,
) -> (Option<Color>, Vec<CapturedStrip>) {
    let mut bg = None;
    let mut strips = Vec::new();
    submit_document_cpu(cache, params, |cmd| match cmd {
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
    });
    (bg, strips)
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
        collect_cpu_frame(
            cache,
            CpuDrawParams {
                pane_id: 7,
                bounds,
                scale_factor: 1.0,
                scroll_y: 0.0,
                quads: q,
                atlas: &atlas,
            },
        )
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
    let (hidpi_bg, hidpi_strips) = collect_cpu_frame(
        &mut cache,
        CpuDrawParams {
            pane_id: 8,
            bounds: hidpi_bounds,
            scale_factor: 2.0,
            scroll_y: 0.0,
            quads: &hidpi_quads,
            atlas: &atlas,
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
        collect_cpu_frame(
            cache,
            CpuDrawParams {
                pane_id: 21,
                bounds,
                scale_factor: 1.0,
                scroll_y: 0.0,
                quads: q,
                atlas: &atlas,
            },
        )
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
        let (bg, strips) = collect_cpu_frame(
            cache,
            CpuDrawParams {
                pane_id: 33,
                bounds,
                scale_factor: 1.0,
                scroll_y,
                quads: &q,
                atlas: &atlas,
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
