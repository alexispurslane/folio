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

    // Translucent solid quad blended over paper in linear light (~[187, 195, 237, 255])
    let sel_px = pixel_at(&rgba, w, 4, 4);
    assert!(
        sel_px[2] >= sel_px[0].saturating_add(45),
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

    // Color glyph blends atlas RGB over paper in linear light (~[128, 172, 226, 255])
    let emoji_px = pixel_at(&rgba, w, 32, 4);
    assert!(
        emoji_px[2] >= emoji_px[0].saturating_add(90),
        "expected blue emoji pixel: {emoji_px:?}"
    );
}

struct CapturedStrip {
    pixels: Arc<[u32]>,
    offset_x_px: i32,
    offset_y_px: i32,
    width: u32,
    height: u32,
    source_scale: f32,
    is_opaque: bool,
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
            offset_x_px,
            offset_y_px,
            width,
            height,
            source_scale,
            is_opaque,
        } => strips.push(CapturedStrip {
            pixels,
            offset_x_px,
            offset_y_px,
            width,
            height,
            source_scale,
            is_opaque,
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
        let ox = s.offset_x_px;
        let oy = s.offset_y_px;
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
    let atlas_snap = AtlasSnapshot::from_atlas(&atlas);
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
                atlas: &atlas_snap,
            },
        )
    };

    let (bg1, strips1) = render_and_collect(&mut cache, &quads);
    assert!(bg1.is_some(), "full-pane opaque background must be detected");
    // Quad 1 sits in strip 0 (y=0..32) and quad 2 straddles strips 4..=5 (y=128..192).
    assert_eq!(strips1.len(), 3);
    assert_eq!(strips1[0].offset_x_px, 64);
    assert_eq!(strips1[0].width, 128);
    assert!(strips1[0].is_opaque);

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

    // HiDPI (scale = 2.0) and non-multiple-of-32 height verify physical strip geometry.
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
            atlas: &atlas_snap,
        },
    );
    assert!(hidpi_bg.is_some());
    assert_eq!(hidpi_strips.len(), 2);
    assert_eq!((hidpi_strips[0].offset_x_px, hidpi_strips[0].offset_y_px, hidpi_strips[0].width, hidpi_strips[0].height), (64, 0, 128, 32));
    assert_eq!(hidpi_strips[0].source_scale, 2.0);
    assert_eq!((hidpi_strips[1].offset_x_px, hidpi_strips[1].offset_y_px, hidpi_strips[1].width, hidpi_strips[1].height), (64, 128, 128, 32));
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

    // Half-integer physical pane dimensions (e.g. 1000.4 * 1.25 = 1250.5 -> phys_w = 1251,
    // and 320.5 * 1.0 -> phys_w = 321) must pass even with 1 ULP float round-trip drift.
    let half_ctx = ShaderCtx {
        u: Uniforms {
            viewport_px: Vec2f::new(1251.0, 321.0),
            target_is_srgb: 0,
            _pad: 0,
        },
        atlas_tex: AtlasTex {
            pixels: &atlas_px,
            width: 4,
            height: 4,
        },
    };
    assert!(try_full_pane_bg(
        &half_ctx,
        1251,
        321,
        &[solid_quad(0.0, 0.0, 1250.5, 320.5, opaque)],
    )
    .is_some());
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
    // Presence vs absence of bg_color must produce distinct fingerprints.
    assert_ne!(
        strip_fingerprint(base_spec, None, &q, &[0]),
        strip_fingerprint(base_spec, Some(Color::from_rgba(0.0, 0.0, 0.0, 0.0)), &q, &[0]),
    );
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
    assert_eq!(compute_strip_column(&offscreen, &all_idx, 640, None), Some((128, 64)));

    // All offscreen/empty -> None so blank strip is skipped instead of rasterizing full width.
    let bad_idx: Vec<usize> = (0..4).collect();
    assert_eq!(compute_strip_column(&offscreen, &bad_idx, 640, None), None);

    // Quads straddling the left viewport edge remain visible and contribute to column bounds.
    let straddling = vec![
        solid_quad(-10.0, 20.0, 25.0, 20.0, [0.0; 4]),
        solid_quad(130.0, 10.0, 50.0, 25.0, [0.0; 4]),
    ];
    assert_eq!(compute_strip_column(&straddling, &[0, 1], 640, None), Some((0, 192)));

    // Sticky hysteresis preserves previous horizontal bounds within slack and shrinks beyond slack.
    assert_eq!(compute_strip_column(&offscreen, &[4], 640, Some((128, 192))), Some((128, 192)));
    assert_eq!(compute_strip_column(&offscreen, &[4], 640, Some((128, 256))), Some((128, 64)));

    // Stale closed panes are evicted after periodic STALE_PANE_TICKS sweeps, while active
    // sibling panes touched within the last STALE_PANE_TICKS stay cached.
    let atlas = GlyphAtlas::new(32, 32);
    let atlas_snap = AtlasSnapshot::from_atlas(&atlas);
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
                atlas: &atlas_snap,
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
                atlas: &atlas_snap,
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
    let atlas_snap = AtlasSnapshot::from_atlas(&atlas);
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
                atlas: &atlas_snap,
            },
        )
    };

    let (bg1, s1) = run_frame(&mut cache, &quads);
    assert!(bg1.is_some());
    assert_eq!(s1.len(), 2);
    // Narrow strip 0 gets width 128 (x=64..192), independent of wide strip 4 (x=64..448, w=384).
    assert_eq!((s1[0].offset_x_px, s1[0].offset_y_px, s1[0].width, s1[0].height), (64, 0, 128, 32));
    assert_eq!((s1[1].offset_x_px, s1[1].offset_y_px, s1[1].width, s1[1].height), (64, 128, 384, 32));

    // Widening strip 4 across a 64px boundary must NOT invalidate strip 0.
    quads[2].pos_size[2] = 460.0; // x1 = 530 -> aligned x1 = 576, width = 512
    let (bg2, s2) = run_frame(&mut cache, &quads);
    assert_eq!(s2.len(), 2);
    assert!(Arc::ptr_eq(&s2[0].pixels, &s1[0].pixels), "widening strip 4 must keep strip 0 cached");
    assert_eq!((s2[1].offset_x_px, s2[1].offset_y_px, s2[1].width, s2[1].height), (64, 128, 512, 32));

    // Slightly shrinking strip 4 stays sticky within 128px hysteresis so bounds do not flap.
    quads[2].pos_size[2] = 430.0; // x1 = 500 -> aligned x1 = 512, within 64px of sticky 576
    let (_, s3) = run_frame(&mut cache, &quads);
    assert!(Arc::ptr_eq(&s3[0].pixels, &s1[0].pixels));
    assert_eq!(s3[1].width, 512, "small shrink must keep sticky strip width");

    // Differential oracle: composited bg + BGRA strips equals uncached rasterize_quads_rgba bit-for-bit.
    let reference = rasterize_quads_rgba(&quads, &atlas, 640, 192);
    let composed = compose_bgra_strips_to_rgba(bg2.unwrap(), &s3, 640, 192);
    assert_eq!(composed, reference);
}

#[test]
fn doc_space_strips_reuse_buffers_across_scroll_and_match_uncached_parity() {
    let atlas = GlyphAtlas::new(64, 64);
    let atlas_snap = AtlasSnapshot::from_atlas(&atlas);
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
                atlas: &atlas_snap,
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

#[test]
fn fractional_dpi_strips_tile_without_gaps_or_overlaps() {
    use iced_tiny_skia::core::Renderer as _;

    let atlas = GlyphAtlas::new(32, 32);
    let atlas_snap = AtlasSnapshot::from_atlas(&atlas);
    let mut cache = CpuDocumentCache::default();
    let paper = [0.97, 0.96, 0.94, 1.0];

    for (pane_id, scale, bounds) in [
        (101u64, 1.15f32, Rectangle::new(Point::new(0.0, 67.0), Size::new(200.0, 220.0))),
        (102u64, 1.25f32, Rectangle::new(Point::new(0.0, 67.0), Size::new(1000.4, 220.0))),
        (103u64, 1.5f32, Rectangle::new(Point::new(0.0, 67.0), Size::new(200.0, 220.0))),
        (104u64, 1.75f32, Rectangle::new(Point::new(0.0, 67.0), Size::new(200.0, 220.0))),
        (105u64, 1.0f32, Rectangle::new(Point::new(0.0, 67.0), Size::new(320.5, 160.0))),
    ] {
        let phys_h = (bounds.height * scale).round() as u32;
        // Paint a unique 1-px colored row for every physical y so ANY 1-px gap, overlap,
        // or strip misalignment at fractional DPI immediately fails pixel equality.
        let mut quads = vec![solid_quad(
            0.0,
            0.0,
            bounds.width * scale,
            bounds.height * scale,
            paper,
        )];
        for local_y in 0..phys_h {
            let r = ((local_y * 7) % 251) as f32 / 255.0;
            let g = ((local_y * 13 + 40) % 251) as f32 / 255.0;
            let b = ((local_y * 29 + 90) % 251) as f32 / 255.0;
            quads.push(solid_quad(20.0, local_y as f32, 60.0, 1.0, [r, g, b, 1.0]));
        }

        let win_w = ((bounds.x + bounds.width + 16.0) * scale).ceil() as u32;
        let win_h = ((bounds.y + bounds.height + 16.0) * scale).ceil() as u32;
        let mut renderer = iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(16.0));
        renderer.reset(Rectangle::with_size(Size::new(
            win_w as f32 / scale,
            win_h as f32 / scale,
        )));
        draw_document_cpu(
            &mut renderer,
            &mut cache,
            CpuDrawParams {
                pane_id,
                bounds,
                scale_factor: scale,
                scroll_y: 0.0,
                quads: &quads,
                atlas: &atlas_snap,
            },
        );

        let viewport = iced_tiny_skia::graphics::Viewport::with_physical_size(
            Size::new(win_w, win_h),
            scale,
        );
        let rgba = iced_tiny_skia::window::compositor::screenshot(
            &mut renderer,
            &viewport,
            Color::from_rgb8(0xFF, 0x00, 0xFF),
        );
        let pane_oy = (bounds.y * scale).round() as u32;
        let pane_ox = (bounds.x * scale).round() as u32;
        let check_h = phys_h.saturating_sub(2);
        for local_y in 1..check_h {
            let r = ((local_y * 7) % 251) as f32 / 255.0;
            let g = ((local_y * 13 + 40) % 251) as f32 / 255.0;
            let b = ((local_y * 29 + 90) % 251) as f32 / 255.0;
            let expected = [to_u8(r), to_u8(g), to_u8(b), 255u8];
            let py = pane_oy + local_y;
            let px = pane_ox + 40;
            let actual = pixel_at(&rgba, win_w, px, py);
            assert_eq!(
                actual, expected,
                "gap/overlap/shift at scale={scale}, local_y={local_y} (screen y={py}): got {actual:?}"
            );
        }
        // Untouched paper margin must also have zero transparent/magenta seams.
        let expected_paper = [to_u8(paper[0]), to_u8(paper[1]), to_u8(paper[2]), 255u8];
        for local_y in 1..check_h {
            assert_eq!(
                pixel_at(&rgba, win_w, pane_ox + 150, pane_oy + local_y),
                expected_paper,
                "paper margin seam at scale={scale}, local_y={local_y}"
            );
        }
    }
}

#[test]
fn translucent_strip_without_bg_preserves_underlying_canvas() {
    use iced_tiny_skia::core::Renderer as _;

    let atlas = GlyphAtlas::new(32, 32);
    let atlas_snap = AtlasSnapshot::from_atlas(&atlas);
    let mut cache = CpuDocumentCache::default();
    let bounds = Rectangle::new(Point::ORIGIN, Size::new(128.0, 64.0));
    let green_bg = Color::from_rgb8(0x20, 0xC0, 0x40);
    // No full-pane background quad -> bg_color is None.
    let quads = vec![
        solid_quad(10.0, 10.0, 20.0, 12.0, [0.9, 0.1, 0.1, 1.0]),
        solid_quad(40.0, 10.0, 16.0, 12.0, [0.1, 0.2, 0.9, 0.5]),
    ];

    let mut renderer = iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(16.0));
    renderer.reset(bounds);
    draw_document_cpu(
        &mut renderer,
        &mut cache,
        CpuDrawParams {
            pane_id: 201,
            bounds,
            scale_factor: 1.0,
            scroll_y: 0.0,
            quads: &quads,
            atlas: &atlas_snap,
        },
    );
    let viewport = iced_tiny_skia::graphics::Viewport::with_physical_size(Size::new(128, 64), 1.0);
    let rgba = iced_tiny_skia::window::compositor::screenshot(&mut renderer, &viewport, green_bg);

    // Inside the opaque red quad: red.
    assert_eq!(pixel_at(&rgba, 128, 15, 15), [to_u8(0.9), to_u8(0.1), to_u8(0.1), 255]);
    // Inside the 50% translucent blue quad: blended cleanly over green canvas.
    let blend_px = pixel_at(&rgba, 128, 45, 15);
    assert!(blend_px[2] > 110 && blend_px[1] > 100 && blend_px[3] == 255, "expected blue-over-green blend, got {blend_px:?}");
    // Outside both quads (inside strip 0): underlying green canvas must show through cleanly!
    assert_eq!(
        pixel_at(&rgba, 128, 90, 15),
        [0x20, 0xC0, 0x40, 0xFF],
        "missing bg_color must alpha-blend strips instead of overwriting with transparent black"
    );
}

#[test]
fn narrowing_pane_never_exceeds_phys_w_and_half_pixel_y_never_collides() {
    // I4: narrowing phys_w from 640 to 256 must not return sticky (128, 192) since 128 + 192 > 256.
    let quads = vec![solid_quad(130.0, 10.0, 50.0, 10.0, [0.0; 4])];
    let (x0, w) = compute_strip_column(&quads, &[0], 256, Some((128, 192)))
        .expect("visible quad must produce column");
    assert!(
        x0 + w <= 256,
        "narrowed strip column ({x0} + {w}) must not exceed phys_w=256"
    );

    // M2: strip_fingerprint must distinguish Y values straddling the 0.5 pixel-center seam.
    let spec = StripSpec {
        doc_strip_idx: 0,
        x0: 0,
        y0: 0,
        width: 128,
        height: 32,
        atlas_epoch: 1,
        scale_bits: 1.0_f32.to_bits(),
    };
    let bg = Some(Color::WHITE);
    let q_below = [solid_quad(10.0, 10.49, 20.0, 10.0, [0.2, 0.3, 0.4, 1.0])];
    let q_above = [solid_quad(10.0, 10.51, 20.0, 10.0, [0.2, 0.3, 0.4, 1.0])];
    assert_ne!(
        strip_fingerprint(spec, bg, &q_below, &[0]),
        strip_fingerprint(spec, bg, &q_above, &[0]),
        "strip_fingerprint must not collide across the 0.5 pixel-center clipping boundary"
    );
}

#[test]
fn submit_document_cpu_matches_uncached_for_all_quad_kinds_straddling_strip_seams() {
    // Build a 64x64 synthetic atlas with 16x16 tiles for grayscale (kind 1),
    // asymmetric RGB LCD subpixel (kind 2), and translucent color emoji (kind 4).
    let atlas_w = 64u32;
    let atlas_h = 64u32;
    let mut atlas_pixels = vec![0u8; (atlas_w * atlas_h * 4) as usize];
    for ty in 0..16u32 {
        for tx in 0..16u32 {
            let i = (ty * 16 + tx) as usize;
            // Tile (0..16, 0..16): grayscale coverage (kind 1)
            let v = ((i * 11) % 256) as u8;
            let o1 = ((ty * atlas_w + tx) * 4) as usize;
            atlas_pixels[o1..o1 + 4].copy_from_slice(&[v, v, v, 255]);
            // Tile (16..32, 0..16): RGB LCD subpixel coverage (kind 2)
            let o2 = ((ty * atlas_w + (16 + tx)) * 4) as usize;
            atlas_pixels[o2..o2 + 4].copy_from_slice(&[
                ((i * 17) % 256) as u8,
                ((i * 7) % 256) as u8,
                ((i * 23) % 256) as u8,
                255,
            ]);
            // Tile (32..48, 0..16): color RGBA sprite / emoji (kind 4)
            let o4 = ((ty * atlas_w + (32 + tx)) * 4) as usize;
            atlas_pixels[o4..o4 + 4].copy_from_slice(&[
                ((i * 9) % 256) as u8,
                140,
                220,
                ((i * 13) % 256) as u8,
            ]);
        }
    }
    let atlas_snap = AtlasSnapshot {
        pixels: Arc::new(atlas_pixels),
        dimensions: (atlas_w, atlas_h),
        epoch: 7,
    };

    let paper = [0.98, 0.97, 0.95, 1.0];
    let ink = [0.12, 0.12, 0.15, 1.0];
    let w = 256u32;
    let h = 96u32;
    // Place all 4 non-solid quad kinds directly straddling the 32 px strip seam (y = 24..40).
    let quads = vec![
        solid_quad(0.0, 0.0, w as f32, h as f32, paper),
        GpuQuad {
            pos_size: [20.0, 24.0, 16.0, 16.0],
            uv_rect: [0.0, 0.0, 0.25, 0.25],
            fg_color: ink,
            bg_color: paper,
            kind: 1,
            _pad: [0; 3],
        },
        GpuQuad {
            pos_size: [50.0, 24.0, 16.0, 16.0],
            uv_rect: [0.25, 0.0, 0.5, 0.25],
            fg_color: ink,
            bg_color: paper,
            kind: 2,
            _pad: [0; 3],
        },
        GpuQuad {
            pos_size: [80.0, 28.0, 48.0, 10.0],
            uv_rect: [0.0, 0.0, 48.0, 10.0],
            fg_color: [0.85, 0.15, 0.15, 1.0],
            bg_color: [8.0, 0.65, 8.0, 0.0],
            kind: 3,
            _pad: [0; 3],
        },
        GpuQuad {
            pos_size: [140.0, 24.0, 16.0, 16.0],
            uv_rect: [0.5, 0.0, 0.75, 0.25],
            fg_color: [1.0, 1.0, 1.0, 1.0],
            bg_color: [0.0; 4],
            kind: 4,
            _pad: [0; 3],
        },
    ];

    let mut cache = CpuDocumentCache::default();
    let (bg, strips) = collect_cpu_frame(
        &mut cache,
        CpuDrawParams {
            pane_id: 301,
            bounds: Rectangle::new(Point::ORIGIN, Size::new(w as f32, h as f32)),
            scale_factor: 1.0,
            scroll_y: 0.0,
            quads: &quads,
            atlas: &atlas_snap,
        },
    );
    assert_eq!(strips.len(), 2, "straddling quads must populate strips 0 and 1");
    let composed = compose_bgra_strips_to_rgba(bg.unwrap(), &strips, w, h);

    let ctx = ShaderCtx {
        u: Uniforms {
            viewport_px: Vec2f::new(w as f32, h as f32),
            target_is_srgb: 0,
            _pad: 0,
        },
        atlas_tex: AtlasTex {
            pixels: atlas_snap.pixels.as_slice(),
            width: atlas_w,
            height: atlas_h,
        },
    };
    let all_idx: Vec<usize> = (0..quads.len()).collect();
    let full_spec = StripSpec {
        doc_strip_idx: 0,
        x0: 0,
        y0: 0,
        width: w,
        height: h,
        atlas_epoch: atlas_snap.epoch,
        scale_bits: 1.0_f32.to_bits(),
    };
    let reference = rasterize_strip(&ctx, full_spec, None, &quads, &all_idx);
    assert_eq!(
        composed, reference,
        "submit_document_cpu drifted from uncached rasterize_strip across strip seams"
    );
}

#[test]
fn parallel_strip_dispatch_matches_uncached_rasterization_bit_for_bit() {
    let atlas = GlyphAtlas::new(32, 32);
    let atlas_snap = AtlasSnapshot::from_atlas(&atlas);
    let mut cache = CpuDocumentCache::default();
    // 20 strips x 2560 px x 32 px = 1,638,400 dirty pixels (>= 16 strips and >= 1,500,000 px).
    let w = 2560u32;
    let h = 640u32;
    let paper = [0.96, 0.95, 0.93, 1.0];
    let mut quads = vec![solid_quad(0.0, 0.0, w as f32, h as f32, paper)];
    for strip in 0..20u32 {
        let y = (strip * 32 + 4) as f32;
        let r = ((strip * 29 + 10) % 255) as f32 / 255.0;
        let g = ((strip * 53 + 20) % 255) as f32 / 255.0;
        let b = ((strip * 71 + 30) % 255) as f32 / 255.0;
        // Span full width so every strip allocates width = 2560 -> total > 1.5M dirty pixels.
        quads.push(solid_quad(0.0, y, w as f32, 18.0, [r, g, b, 0.85]));
    }

    let (bg, strips) = collect_cpu_frame(
        &mut cache,
        CpuDrawParams {
            pane_id: 401,
            bounds: Rectangle::new(Point::ORIGIN, Size::new(w as f32, h as f32)),
            scale_factor: 1.0,
            scroll_y: 0.0,
            quads: &quads,
            atlas: &atlas_snap,
        },
    );
    assert_eq!(strips.len(), 20);
    let composed = compose_bgra_strips_to_rgba(bg.unwrap(), &strips, w, h);
    let reference = rasterize_quads_rgba(&quads, &atlas, w, h);
    assert_eq!(
        composed, reference,
        "parallel strip rasterization drifted from uncached rasterize_quads_rgba"
    );
}

#[test]
fn rounded_rect_kind_5_renders_fill_and_hairline_border_across_strip_seams() {
    let atlas = GlyphAtlas::new(32, 32);
    let atlas_snap = AtlasSnapshot::from_atlas(&atlas);
    let w = 160u32;
    let h = 96u32;
    let paper = [0.98, 0.97, 0.95, 1.0];
    let fill = [0.20, 0.45, 0.85, 0.50];
    let border = [0.10, 0.20, 0.35, 0.90];
    let box_rect = [20.0_f32, 16.0, 100.0, 56.0]; // straddles y=32 and y=64 strip seams

    let quads = vec![
        solid_quad(0.0, 0.0, w as f32, h as f32, paper),
        // kind 5 fill (stroke == 0.0; bg_color packs [w, h, radius, stroke])
        GpuQuad {
            pos_size: box_rect,
            uv_rect: [0.0, 0.0, box_rect[2], box_rect[3]],
            fg_color: fill,
            bg_color: [box_rect[2], box_rect[3], 10.0, 0.0],
            kind: 5,
            _pad: [0; 3],
        },
        // kind 5 hairline border (stroke == 1.0)
        GpuQuad {
            pos_size: box_rect,
            uv_rect: [0.0, 0.0, box_rect[2], box_rect[3]],
            fg_color: border,
            bg_color: [box_rect[2], box_rect[3], 10.0, 1.0],
            kind: 5,
            _pad: [0; 3],
        },
    ];

    let mut cache = CpuDocumentCache::default();
    let (bg, strips) = collect_cpu_frame(
        &mut cache,
        CpuDrawParams {
            pane_id: 505,
            bounds: Rectangle::new(Point::ORIGIN, Size::new(w as f32, h as f32)),
            scale_factor: 1.0,
            scroll_y: 0.0,
            quads: &quads,
            atlas: &atlas_snap,
        },
    );
    assert_eq!(strips.len(), 3, "box spanning y=16..64 touches strips 0, 1, and 2");
    let composed = compose_bgra_strips_to_rgba(bg.unwrap(), &strips, w, h);
    let reference = rasterize_quads_rgba(&quads, &atlas, w, h);
    assert_eq!(
        composed, reference,
        "kind == 5 rounded box drifted across 32 px strip seams"
    );

    let paper_px = pixel_at(&composed, w, 4, 4);
    // Corner pixel just inside bounding box (20, 16) is outside the 10 px rounded corner -> paper.
    assert_eq!(
        pixel_at(&composed, w, 20, 16),
        paper_px,
        "rounded corner must clip outside corner pixel"
    );
    // Interior center pixel (70, 40) gets translucent blue fill blended over paper.
    let center_px = pixel_at(&composed, w, 70, 40);
    assert!(
        center_px[2] > center_px[0].saturating_add(30),
        "expected blue-tinted rounded fill at center, got {center_px:?}"
    );
    // Top border midpoint (70, 16) gets darker border hairline than center fill.
    let top_edge_px = pixel_at(&composed, w, 70, 16);
    assert!(
        top_edge_px[0] < center_px[0] && top_edge_px[1] < center_px[1],
        "expected darker hairline border on top edge ({top_edge_px:?}) vs fill ({center_px:?})"
    );
}

#[test]
fn cache_handles_atlas_epoch_invalidation_strip_eviction_empty_quads_and_evict_pane() {
    let mut atlas = GlyphAtlas::new(32, 32);
    let mut cache = CpuDocumentCache::default();
    let paper = [0.97, 0.96, 0.94, 1.0];
    let bounds = Rectangle::new(Point::ORIGIN, Size::new(256.0, 64.0));
    let quads = vec![
        solid_quad(0.0, 0.0, 256.0, 64.0, paper),
        solid_quad(20.0, 8.0, 40.0, 12.0, [0.2, 0.3, 0.7, 1.0]),
    ];

    // 1. atlas.clear() bumps atlas epoch -> cached strip must re-rasterize.
    let snap1 = AtlasSnapshot::from_atlas(&atlas);
    let (_, s1) = collect_cpu_frame(
        &mut cache,
        CpuDrawParams {
            pane_id: 501,
            bounds,
            scale_factor: 1.0,
            scroll_y: 0.0,
            quads: &quads,
            atlas: &snap1,
        },
    );
    atlas.clear();
    let snap2 = AtlasSnapshot::from_atlas(&atlas);
    assert_ne!(snap1.epoch, snap2.epoch);
    let (_, s2) = collect_cpu_frame(
        &mut cache,
        CpuDrawParams {
            pane_id: 501,
            bounds,
            scale_factor: 1.0,
            scroll_y: 0.0,
            quads: &quads,
            atlas: &snap2,
        },
    );
    assert!(!Arc::ptr_eq(&s1[0].pixels, &s2[0].pixels), "atlas.clear() must invalidate cached strips");

    // 2. Empty quads clears pane strips and emits no commands.
    let (bg_empty, s_empty) = collect_cpu_frame(
        &mut cache,
        CpuDrawParams {
            pane_id: 501,
            bounds,
            scale_factor: 1.0,
            scroll_y: 0.0,
            quads: &[],
            atlas: &snap2,
        },
    );
    assert!(bg_empty.is_none());
    assert!(s_empty.is_empty());
    assert!(cache.panes[&501].strips.is_empty());

    // 3. Horizontally offscreen-only bucket skips emitting a blank strip.
    let offscreen_only = vec![
        solid_quad(0.0, 0.0, 256.0, 64.0, paper),
        solid_quad(500.0, 8.0, 40.0, 12.0, [0.2, 0.3, 0.7, 1.0]),
    ];
    let (bg_off, s_off) = collect_cpu_frame(
        &mut cache,
        CpuDrawParams {
            pane_id: 501,
            bounds,
            scale_factor: 1.0,
            scroll_y: 0.0,
            quads: &offscreen_only,
            atlas: &snap2,
        },
    );
    assert!(bg_off.is_some());
    assert!(s_off.is_empty(), "horizontally offscreen bucket must skip emitting a blank strip");

    // 4. Scrolling through > MAX_CACHED_STRIPS_PER_PANE (128) strips evicts oldest strips.
    for page in 0..75usize {
        let scroll_y = (page * 64) as f64;
        let _ = collect_cpu_frame(
            &mut cache,
            CpuDrawParams {
                pane_id: 502,
                bounds,
                scale_factor: 1.0,
                scroll_y,
                quads: &[
                    solid_quad(0.0, 0.0, 256.0, 64.0, paper),
                    solid_quad(20.0, 8.0, 40.0, 12.0, [0.2, 0.3, 0.7, 1.0]),
                    solid_quad(20.0, 40.0, 40.0, 12.0, [0.2, 0.3, 0.7, 1.0]),
                ],
                atlas: &snap2,
            },
        );
    }
    assert!(
        cache.panes[&502].strips.len() <= MAX_CACHED_STRIPS_PER_PANE,
        "cached strips ({}) exceeded cap ({MAX_CACHED_STRIPS_PER_PANE})",
        cache.panes[&502].strips.len()
    );

    // 5. evict_pane removes the pane entry immediately.
    assert!(cache.panes.contains_key(&502));
    cache.evict_pane(502);
    assert!(!cache.panes.contains_key(&502));
}

#[test]
fn regression_cpu_blend_pixel_uses_linear_light_matching_srgb_gpu() {
    let mut dst = [0u8, 0, 0, 255];
    blend_pixel::<false>(&mut dst, Vec4f::new(1.0, 1.0, 1.0, 0.5));
    // Linear-light 50% white over black is sRGB(0.5) ~= 0.7353 * 255 = 188 (not gamma 128).
    assert!(
        (185..=191).contains(&dst[0])
            && (185..=191).contains(&dst[1])
            && (185..=191).contains(&dst[2])
            && dst[3] == 255,
        "expected linear-light sRGB blend around 188, got {dst:?}"
    );
}

#[test]
fn r11_wavy_underline_at_1x_scale_fits_inside_quad_bounds_without_clipping() {
    let atlas_px = vec![0u8; 4 * 4 * 4];
    let ctx = ShaderCtx {
        u: Uniforms {
            viewport_px: Vec2f::new(64.0, 32.0),
            target_is_srgb: 0,
            _pad: 0,
        },
        atlas_tex: AtlasTex {
            pixels: &atlas_px,
            width: 4,
            height: 4,
        },
    };
    let h = 4.5_f32;
    let quad = GpuQuad {
        pos_size: [4.0, 10.0, 32.0, h],
        uv_rect: [0.0, 0.0, 32.0, h],
        fg_color: [0.85, 0.15, 0.15, 1.0],
        bg_color: [5.5, 0.68, h, 0.0],
        kind: 3,
        _pad: [0; 3],
    };
    let mut frag = vs_main(&ctx, quad_vertex_in(&quad, 0));
    for step in 0..=55 {
        let x = step as f32 * 0.1;
        for edge_y in [0.0_f32, h] {
            frag.uv = Vec2f::new(x, edge_y);
            assert!(
                fs_main(&ctx, frag).is_none(),
                "R-11: wavy underline at 1.0x scale clipped against quad boundary y={edge_y} at x={x}"
            );
        }
    }
}

#[test]
fn r11_dimmed_color_emoji_desaturates_and_fades_across_light_and_dark_themes() {
    let mut atlas_px = vec![0u8; 4 * 4 * 4];
    // Vivid saturated blue-cyan emoji texel at (0, 0).
    atlas_px[0..4].copy_from_slice(&[20, 120, 240, 255]);
    let w = 24u32;
    let h = 12u32;
    let ctx = ShaderCtx {
        u: Uniforms {
            viewport_px: Vec2f::new(w as f32, h as f32),
            target_is_srgb: 0,
            _pad: 0,
        },
        atlas_tex: AtlasTex {
            pixels: &atlas_px,
            width: 4,
            height: 4,
        },
    };
    let spec = StripSpec {
        doc_strip_idx: 0,
        x0: 0,
        y0: 0,
        width: w,
        height: h,
        atlas_epoch: 1,
        scale_bits: 1.0_f32.to_bits(),
    };
    for bg in [
        [0.98, 0.98, 0.96, 1.0], // Paper Light
        [0.95, 0.91, 0.84, 1.0], // Warm Sepia
        [0.12, 0.12, 0.14, 1.0], // Dark Ink
    ] {
        let quads = vec![
            solid_quad(0.0, 0.0, w as f32, h as f32, bg),
            GpuQuad {
                pos_size: [2.0, 2.0, 6.0, 6.0],
                uv_rect: [0.0, 0.0, 0.25, 0.25],
                fg_color: [1.0, 1.0, 1.0, 1.0],
                bg_color: bg,
                kind: 4,
                _pad: [0; 3],
            },
            GpuQuad {
                pos_size: [12.0, 2.0, 6.0, 6.0],
                uv_rect: [0.0, 0.0, 0.25, 0.25],
                fg_color: [0.5, 0.5, 0.5, 0.35],
                bg_color: bg,
                kind: 4,
                _pad: [0; 3],
            },
        ];
        let rgba = rasterize_strip(&ctx, spec, None, &quads, &[0, 1, 2]);
        let full_px = pixel_at(&rgba, w, 4, 4);
        let dim_px = pixel_at(&rgba, w, 14, 4);
        let full_chroma = full_px[2].abs_diff(full_px[0]);
        let dim_chroma = dim_px[2].abs_diff(dim_px[0]);
        assert!(
            full_chroma > 120 && u32::from(dim_chroma) * 4 < u32::from(full_chroma),
            "R-11: dimmed color emoji on bg {bg:?} must both fade and desaturate (full={full_px:?}, dim={dim_px:?})"
        );
    }
}
