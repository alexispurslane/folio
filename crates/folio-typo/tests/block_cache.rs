use folio_core::{
    BlockData, DisplayProjection, DocumentBuffer, project_block_data, resolve_citation_label,
};
use folio_typo::{
    AlignmentMode, BlockCacheKey, BlockCacheLookup, BlockCacheStage, ConvergenceJob,
    ConvergenceScope, FontLibrary, FullBlockPayload, GlyphAtlas, HeightConvergenceWorker,
    ParagraphLayoutEngine, SharedBlockCache, TypographyConfig, clamped_frame_typography,
    effective_block_typography, hash_typography_config,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

fn sample_shaped(
    engine: &mut ParagraphLayoutEngine,
    text: &str,
    cfg: &TypographyConfig,
) -> (Arc<DisplayProjection>, Arc<folio_typo::PositionedParagraph>) {
    let proj = Arc::new(project_block_data(&BlockData::text(text), None, |_| None));
    let laid = engine.layout_projection_cached(&proj, cfg);
    (proj, laid)
}

#[test]
fn block_cache_progresses_monotonically_from_not_cached_to_shaped_to_full() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();
    let cache: SharedBlockCache<u64, Vec<u32>> = SharedBlockCache::with_limits(64, 16);

    let key = BlockCacheKey::new(10, 0, &cfg);
    let style_a = 100u64;

    assert_eq!(cache.stage(key, Some(style_a)), BlockCacheStage::NotCached);
    assert!(matches!(
        cache.lookup(key, style_a),
        BlockCacheLookup::NotCached
    ));

    let (proj, laid) = sample_shaped(&mut engine, "First progressive block.", &cfg);
    cache.insert_worker_shaped(key, Arc::clone(&proj), Arc::clone(&laid));

    assert_eq!(cache.stage(key, Some(style_a)), BlockCacheStage::Shaped);
    match cache.lookup(key, style_a) {
        BlockCacheLookup::Shaped { projection, layout } => {
            assert!(Arc::ptr_eq(&projection, &proj));
            assert!(Arc::ptr_eq(&layout, &laid));
        }
        _ => panic!("expected Shaped hit after worker promotion"),
    }

    let full_a = Arc::new(vec![1u32, 2, 3, 4]);
    cache.promote_full(
        key,
        FullBlockPayload {
            style_key: style_a,
            projection: Arc::clone(&proj),
            layout: Arc::clone(&laid),
            full: Arc::clone(&full_a),
        },
    );
    assert_eq!(cache.stage(key, Some(style_a)), BlockCacheStage::Full);
    assert_eq!(cache.stage(key, None), BlockCacheStage::Full);

    match cache.lookup(key, style_a) {
        BlockCacheLookup::Full {
            projection,
            layout,
            full,
        } => {
            assert!(Arc::ptr_eq(&projection, &proj));
            assert!(Arc::ptr_eq(&layout, &laid));
            assert!(Arc::ptr_eq(&full, &full_a));
        }
        _ => panic!("expected Full hit after UI quad promotion"),
    }

    // Worker or UI shaped promotion must never downgrade an existing Full entry back to Shaped.
    let (proj2, laid2) = sample_shaped(&mut engine, "Duplicate worker pass.", &cfg);
    cache.insert_worker_shaped(key, Arc::clone(&proj2), Arc::clone(&laid2));
    cache.promote_shaped(key, proj2, laid2);
    assert_eq!(cache.stage(key, Some(style_a)), BlockCacheStage::Full);
    match cache.lookup(key, style_a) {
        BlockCacheLookup::Full { full, .. } => assert!(Arc::ptr_eq(&full, &full_a)),
        _ => panic!("Full entry must never be downgraded by shaped inserts"),
    }

    cache.check_invariants();
}

#[test]
fn block_cache_returns_shaped_when_style_key_changes_without_losing_shaping() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();
    let cache: SharedBlockCache<u64, String> = SharedBlockCache::with_limits(64, 16);

    let key = BlockCacheKey::new(7, 0, &cfg);
    let (proj, laid) = sample_shaped(&mut engine, "Theme switch preserves shaping.", &cfg);
    cache.promote_full(
        key,
        FullBlockPayload {
            style_key: 1,
            projection: Arc::clone(&proj),
            layout: Arc::clone(&laid),
            full: Arc::new("light".into()),
        },
    );

    assert_eq!(cache.stage(key, Some(1)), BlockCacheStage::Full);
    assert_eq!(cache.stage(key, Some(2)), BlockCacheStage::Shaped);

    match cache.lookup(key, 2) {
        BlockCacheLookup::Shaped { projection, layout } => {
            assert!(Arc::ptr_eq(&projection, &proj));
            assert!(Arc::ptr_eq(&layout, &laid));
        }
        _ => panic!("mismatched style_key should return Shaped without losing projection/layout"),
    }

    cache.promote_full(
        key,
        FullBlockPayload {
            style_key: 2,
            projection: Arc::clone(&proj),
            layout: Arc::clone(&laid),
            full: Arc::new("dark".into()),
        },
    );
    assert_eq!(cache.stats().full_entries, 1);
    assert_eq!(cache.stage(key, Some(2)), BlockCacheStage::Full);
    cache.check_invariants();
}

#[test]
fn block_cache_demotes_oldest_full_entries_to_shaped_when_full_limit_is_reached() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();
    let cache: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(64, 4);

    let mut keys = Vec::new();
    for i in 0..4usize {
        let key = BlockCacheKey::new(100 + i as u64, 0, &cfg);
        let (p, l) = sample_shaped(&mut engine, &format!("Block {i}"), &cfg);
        cache.promote_full(
            key,
            FullBlockPayload {
                style_key: 1,
                projection: p,
                layout: l,
                full: Arc::new(i),
            },
        );
        keys.push(key);
    }

    // Touch key 0 so it is newer than key 1.
    assert!(matches!(
        cache.lookup(keys[0], 1),
        BlockCacheLookup::Full { .. }
    ));

    // Promoting a 5th block to Full must demote cold Full entry (key 1) to Shaped, not evict it.
    let key4 = BlockCacheKey::new(104, 0, &cfg);
    let (p4, l4) = sample_shaped(&mut engine, "Block 4", &cfg);
    cache.promote_full(
        key4,
        FullBlockPayload {
            style_key: 1,
            projection: p4,
            layout: l4,
            full: Arc::new(4),
        },
    );

    let stats = cache.stats();
    assert_eq!(
        stats.shaped_entries, 5,
        "demotion must keep all 5 blocks at least Shaped"
    );
    assert!(
        stats.full_entries <= 4,
        "full_entries {} exceeded limit 4",
        stats.full_entries
    );
    assert_eq!(
        cache.stage(keys[0], Some(1)),
        BlockCacheStage::Full,
        "hot entry must stay Full"
    );
    assert_eq!(
        cache.stage(keys[1], Some(1)),
        BlockCacheStage::Shaped,
        "oldest Full entry should demote to Shaped"
    );
    assert_eq!(cache.stage(key4, Some(1)), BlockCacheStage::Full);
    cache.check_invariants();
}

#[test]
fn worker_inserts_never_evict_full_or_ui_touched_blocks_when_shaped_limit_is_reached() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();
    let cache: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(8, 4);

    let mut full_keys = Vec::new();
    for i in 0..3usize {
        let k = BlockCacheKey::new(10 + i as u64, 0, &cfg);
        let (p, l) = sample_shaped(&mut engine, &format!("Visible Full {i}"), &cfg);
        cache.promote_full(
            k,
            FullBlockPayload {
                style_key: 1,
                projection: p,
                layout: l,
                full: Arc::new(i),
            },
        );
        full_keys.push(k);
    }
    let ui_shaped = BlockCacheKey::new(19, 0, &cfg);
    let (pu, lu) = sample_shaped(&mut engine, "UI touched shaped", &cfg);
    cache.promote_shaped(ui_shaped, pu, lu);

    // Worker scans 40 off-screen blocks through an 8-slot cache.
    let mut last_worker_key = BlockCacheKey::new(0, 0, &cfg);
    for w in 1000..1040u64 {
        let k = BlockCacheKey::new(w, 0, &cfg);
        let (pw, lw) = sample_shaped(&mut engine, &format!("Offscreen {w}"), &cfg);
        cache.insert_worker_shaped(k, pw, lw);
        last_worker_key = k;
    }

    for k in &full_keys {
        assert_eq!(
            cache.stage(*k, Some(1)),
            BlockCacheStage::Full,
            "worker must never evict Full block"
        );
    }
    assert_eq!(
        cache.stage(ui_shaped, None),
        BlockCacheStage::Shaped,
        "worker must prefer evicting worker entries over UI-touched blocks"
    );
    assert_eq!(
        cache.stage(last_worker_key, None),
        BlockCacheStage::Shaped,
        "worker inserts must still succeed by evicting older worker entries"
    );
    assert!(cache.stats().shaped_entries <= 8);
    cache.check_invariants();

    // Boundary case: shaped_limit == full_limit and every slot is Full -> worker drops hint safely.
    let tight: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(3, 3);
    for i in 0..3usize {
        let k = BlockCacheKey::new(200 + i as u64, 0, &cfg);
        let (p, l) = sample_shaped(&mut engine, &format!("Tight Full {i}"), &cfg);
        tight.promote_full(
            k,
            FullBlockPayload {
                style_key: 1,
                projection: p,
                layout: l,
                full: Arc::new(i),
            },
        );
    }
    let wk = BlockCacheKey::new(999, 0, &cfg);
    let (pw, lw) = sample_shaped(&mut engine, "Worker overflow", &cfg);
    tight.insert_worker_shaped(wk, pw, lw);
    assert_eq!(tight.stage(wk, None), BlockCacheStage::NotCached);
    assert_eq!(tight.stats().full_entries, 3);
    tight.check_invariants();
}

#[test]
fn effective_block_typography_matches_every_prose_block_kind_and_skips_non_prose() {
    let base = clamped_frame_typography(&TypographyConfig::default(), 1200.0);
    assert_eq!(base.measure_px, 680.0);
    assert_eq!(base.display_scale, 1.0);

    let narrow = clamped_frame_typography(&TypographyConfig::default(), 500.0);
    assert_eq!(narrow.measure_px, 436.0);

    let text_t = effective_block_typography(&BlockData::text("hello"), &base).unwrap();
    assert_eq!(text_t, base);

    let heading_t = effective_block_typography(&BlockData::heading(2, "Title"), &base).unwrap();
    assert_eq!(
        heading_t.alignment,
        AlignmentMode::RaggedRight,
        "headings must default to left-aligned and never inherit justified body alignment"
    );
    let mut centered_base = base.clone();
    centered_base.heading_alignment = folio_typo::HeadingAlignment::Centered;
    let centered_heading_t =
        effective_block_typography(&BlockData::heading(2, "Title"), &centered_base).unwrap();
    assert_eq!(centered_heading_t.alignment, AlignmentMode::Centered);
    assert_ne!(
        hash_typography_config(&base),
        hash_typography_config(&centered_base),
        "changing heading_alignment must invalidate typography cache keys"
    );

    let quote_t = effective_block_typography(&BlockData::quote("Quoted"), &base).unwrap();
    assert_eq!(quote_t.measure_px, 680.0 - folio_typo::QUOTE_INDENT_PX * 2.0);
    assert_eq!(quote_t.alignment, base.alignment);
    assert_eq!(quote_t.base_slant, folio_typo::BaseFontSlant::Italic);
    assert_ne!(
        hash_typography_config(&base),
        hash_typography_config(&quote_t),
        "quote symmetric indent and italic base slant must distinguish cache keys"
    );

    let bullet_t = effective_block_typography(&BlockData::bullet_item("Item"), &base).unwrap();
    assert_eq!(bullet_t.measure_px, 680.0 - 22.0);

    let num_t = effective_block_typography(&BlockData::numbered_item("Item"), &base).unwrap();
    assert_eq!(num_t.measure_px, 680.0 - 26.0);

    let bib_t =
        effective_block_typography(&BlockData::bibliography_entry("k", "Entry"), &base).unwrap();
    assert_eq!(bib_t.alignment, AlignmentMode::RaggedRight);
    assert_eq!(bib_t.hanging_indent_px, 28.0);
    assert!((bib_t.font_size_px - (18.0 * 0.94)).abs() < 0.01);

    assert!(effective_block_typography(&BlockData::Divider, &base).is_none());
    assert!(effective_block_typography(&BlockData::code("rs", "fn main() {}"), &base).is_none());
    assert!(effective_block_typography(&BlockData::latex("x^2"), &base).is_none());
}

#[test]
fn centered_and_left_headings_never_justify_and_center_glyphs_caret_and_hit_testing() {
    let mut engine = folio_typo::ParagraphLayoutEngine::new(folio_typo::FontLibrary::load_default());
    let mut base = TypographyConfig {
        measure_px: 640.0,
        alignment: AlignmentMode::Justified,
        heading_alignment: folio_typo::HeadingAlignment::Left,
        ..TypographyConfig::default()
    };

    // Short heading in Left vs Centered mode.
    let short_h = BlockData::heading(1, "Chapters");
    let proj = project_block_data(&short_h, None, |_| None);
    let left_cfg = effective_block_typography(&short_h, &base).unwrap();
    let left_laid = engine.layout_projection(&proj, &left_cfg);
    let left_first_x = left_laid.lines[0].glyphs[0].x;
    assert!(
        left_first_x < 4.0,
        "left-aligned heading must start near x=0, got {left_first_x}"
    );

    base.heading_alignment = folio_typo::HeadingAlignment::Centered;
    let center_cfg = effective_block_typography(&short_h, &base).unwrap();
    let center_laid = engine.layout_projection(&proj, &center_cfg);
    let line = &center_laid.lines[0];
    let expected_origin = (640.0 - line.width) * 0.5;
    assert!(
        (line.x_origin - expected_origin).abs() < 1.5,
        "centered heading x_origin {} must equal midpoint margin {expected_origin}",
        line.x_origin
    );
    assert!(
        (line.glyphs[0].x - expected_origin).abs() < 4.0,
        "centered heading first glyph x {} must sit near {expected_origin}",
        line.glyphs[0].x
    );
    // Clicking left of centered text lands at byte 0; clicking past right lands at end.
    assert_eq!(center_laid.display_byte_at_point(4.0, line.y_top + 4.0), 0);
    assert_eq!(
        center_laid.display_byte_at_point(636.0, line.y_top + 4.0),
        "Chapters".len()
    );

    // Empty centered heading places caret right at measure_px * 0.5.
    let empty_h = BlockData::heading(2, "");
    let empty_proj = project_block_data(&empty_h, None, |_| None);
    let empty_laid = engine.layout_projection(&empty_proj, &center_cfg);
    let caret = empty_laid.caret_rect_for_display_byte(0);
    assert!(
        (caret.x - 320.0).abs() < 1.0,
        "empty centered heading caret x {} must equal 320.0",
        caret.x
    );

    // Multi-line wrapping heading under Justified body never stretches inter-word spaces.
    let long_h = BlockData::heading(
        2,
        "Short words before Supercalifragilisticexpialidocious continuation",
    );
    let long_proj = project_block_data(&long_h, None, |_| None);
    let mut left_long_cfg = effective_block_typography(&long_h, &TypographyConfig::default()).unwrap();
    left_long_cfg.measure_px = 360.0;
    let left_long_laid = engine.layout_projection(&long_proj, &left_long_cfg);
    assert!(left_long_laid.lines.len() >= 2);
    let mut forced_justified_cfg = left_long_cfg.clone();
    forced_justified_cfg.alignment = AlignmentMode::Justified;
    let justified_laid = engine.layout_projection(&long_proj, &forced_justified_cfg);
    assert!(
        left_long_laid.lines[0].width + 20.0 < justified_laid.lines[0].width,
        "wrapped left heading line width {} must stay natural, never stretched to justified width {}",
        left_long_laid.lines[0].width,
        justified_laid.lines[0].width
    );
    // Centered multi-line heading keeps natural unstretched line widths and centers each line.
    let mut centered_long_cfg = left_long_cfg;
    centered_long_cfg.alignment = AlignmentMode::Centered;
    let centered_long_laid = engine.layout_projection(&long_proj, &centered_long_cfg);
    assert!(centered_long_laid.lines.len() >= 2);
    assert!(
        centered_long_laid.lines[0].width + 20.0 < justified_laid.lines[0].width,
        "centered heading line 0 width {} must stay natural, never stretched to justified width {}",
        centered_long_laid.lines[0].width,
        justified_laid.lines[0].width
    );
    for cl in &centered_long_laid.lines {
        let expected_x = (360.0 - cl.width) * 0.5;
        assert!(
            (cl.x_origin - expected_x).abs() < 1.5,
            "centered wrapped line x_origin {} must equal {expected_x}",
            cl.x_origin
        );
    }
}

#[test]
fn glyph_atlas_increments_epoch_on_clear() {
    let mut atlas = GlyphAtlas::new(128, 128);
    assert_eq!(atlas.epoch(), 0);
    atlas.clear();
    assert_eq!(atlas.epoch(), 1);
    atlas.clear();
    assert_eq!(atlas.epoch(), 2);
}

#[test]
fn convergence_worker_writes_shaped_entries_with_citation_labels_directly_into_shared_cache() {
    let md = "See [@smith2020] for details.\n\n> Quoted insight.\n\n- Bullet note.\n\n---";
    let mut doc = DocumentBuffer::from_markdown(md);
    let base = clamped_frame_typography(&TypographyConfig::default(), 1200.0);

    let cache: Arc<SharedBlockCache<u64, String>> = Arc::new(SharedBlockCache::new());
    let worker = HeightConvergenceWorker::spawn_with_cache(Arc::clone(&cache));

    let mut labels = HashMap::new();
    labels.insert("smith2020".to_string(), "(Smith 2020)".to_string());
    let labels = Arc::new(labels);

    // Sanity check shared citation resolver helper.
    let cited_occs = folio_core::extract_block_citations(&doc.block(0).data);
    let cited_occ = &cited_occs[0];
    assert_eq!(
        resolve_citation_label(&cited_occ.items, &labels).as_deref(),
        Some("(Smith 2020)")
    );

    worker.submit_job(ConvergenceJob {
        doc_id: 0,
        snapshot: doc.snapshot(),
        config: base.clone(),
        citation_labels: Arc::clone(&labels),
        labels_epoch: 3,
        scope: ConvergenceScope::OnlyUnmeasured,
        viewport_center: 0,
    });

    let mut measured = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while measured.len() < doc.block_count() && Instant::now() < deadline {
        if let Some(m) = worker.recv_timeout(Duration::from_millis(500)) {
            let _ = doc.apply_measured_height(m.block_idx, m.generation, m.height_px);
            measured.push(m);
        }
    }
    assert_eq!(measured.len(), doc.block_count());

    // Cited block 0 uses labels_epoch=3 and contains formatted "(Smith 2020)".
    let b0 = doc.block(0);
    let t0 = effective_block_typography(&b0.data, &base).unwrap();
    let k0 = BlockCacheKey::new(b0.generation, 3, &t0);
    assert_eq!(cache.stage(k0, None), BlockCacheStage::Shaped);
    let (p0, l0) = cache
        .lookup_shaped(k0)
        .expect("cited block must be Shaped in shared cache");
    assert!(
        p0.display_text.contains("(Smith 2020)"),
        "expected formatted citation in worker projection, got {:?}",
        p0.display_text
    );
    assert!((l0.total_height - b0.height()).abs() < 0.05);

    // Uncited Quote block 1 uses labels_epoch=0 and symmetric quote measure (680 - 2 * QUOTE_INDENT_PX).
    let b1 = doc.block(1);
    let t1 = effective_block_typography(&b1.data, &base).unwrap();
    let k1 = BlockCacheKey::new(b1.generation, 0, &t1);
    assert_eq!(cache.stage(k1, None), BlockCacheStage::Shaped);

    // Uncited Bullet block 2 uses labels_epoch=0 and bullet measure (680 - 22).
    let b2 = doc.block(2);
    let t2 = effective_block_typography(&b2.data, &base).unwrap();
    let k2 = BlockCacheKey::new(b2.generation, 0, &t2);
    assert_eq!(cache.stage(k2, None), BlockCacheStage::Shaped);

    // Now simulate a citation style change (labels_epoch=4) with ConvergenceScope::AllBlocks even
    // though BlockSumTree already marked every block as Measured.
    let mut labels2 = HashMap::new();
    labels2.insert("smith2020".to_string(), "(Smith, 2020)".to_string());
    worker.submit_job(ConvergenceJob {
        doc_id: 0,
        snapshot: doc.snapshot(),
        config: base.clone(),
        citation_labels: Arc::new(labels2),
        labels_epoch: 4,
        scope: ConvergenceScope::AllBlocks,
        viewport_center: 0,
    });

    let k0_new = BlockCacheKey::new(b0.generation, 4, &t0);
    let deadline2 = Instant::now() + Duration::from_secs(5);
    while cache.stage(k0_new, None) != BlockCacheStage::Shaped && Instant::now() < deadline2 {
        let _ = worker.recv_timeout(Duration::from_millis(50));
    }
    let (p0_new, _) = cache
        .lookup_shaped(k0_new)
        .expect("AllBlocks re-convergence must populate new labels_epoch");
    assert!(p0_new.display_text.contains("(Smith, 2020)"));
    cache.check_invariants();
}

#[test]
fn shared_block_cache_concurrent_worker_and_ui_soak_preserves_invariants() {
    let cache: Arc<SharedBlockCache<u64, u64>> = Arc::new(SharedBlockCache::with_limits(64, 16));
    let cfg = TypographyConfig::default();

    let cache_bg = Arc::clone(&cache);
    let cfg_bg = cfg.clone();
    let worker_handle = thread::spawn(move || {
        let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
        for i in 0..250u64 {
            let k = BlockCacheKey::new(i, 0, &cfg_bg);
            let (p, l) = sample_shaped(&mut engine, &format!("Concurrent line {i}"), &cfg_bg);
            cache_bg.insert_worker_shaped(k, p, l);
        }
    });

    let mut ui_engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    for i in 0..250u64 {
        let k = BlockCacheKey::new(i % 40, 0, &cfg);
        let style = (i % 3) + 1;
        match cache.lookup(k, style) {
            BlockCacheLookup::Full { .. } => {}
            BlockCacheLookup::Shaped { projection, layout } => {
                cache.promote_full(
                    k,
                    FullBlockPayload {
                        style_key: style,
                        projection,
                        layout,
                        full: Arc::new(i),
                    },
                );
            }
            BlockCacheLookup::NotCached => {
                let (p, l) = sample_shaped(&mut ui_engine, &format!("UI line {}", i % 40), &cfg);
                cache.promote_full(
                    k,
                    FullBlockPayload {
                        style_key: style,
                        projection: p,
                        layout: l,
                        full: Arc::new(i),
                    },
                );
            }
        }
        if i % 25 == 0 {
            cache.check_invariants();
        }
    }

    worker_handle
        .join()
        .expect("worker thread must finish cleanly");
    cache.check_invariants();
}

#[test]
fn block_cache_key_distinguishes_typography_changes_and_peek_does_not_mark_ui_touched() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg_a = TypographyConfig::default();
    let cfg_b = TypographyConfig {
        measure_px: 540.0,
        ..TypographyConfig::default()
    };
    let cfg_c = TypographyConfig {
        font_size_px: 20.0,
        ..TypographyConfig::default()
    };

    let key_a = BlockCacheKey::new(1, 0, &cfg_a);
    let key_b = BlockCacheKey::new(1, 0, &cfg_b);
    let key_c = BlockCacheKey::new(1, 0, &cfg_c);
    assert_ne!(
        key_a, key_b,
        "measure change must produce a distinct BlockCacheKey"
    );
    assert_ne!(
        key_a, key_c,
        "font size change must produce a distinct BlockCacheKey"
    );

    let cache: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(4, 2);
    let (pa, la) = sample_shaped(&mut engine, "Worker peekable block", &cfg_a);
    cache.insert_worker_shaped(key_a, Arc::clone(&pa), Arc::clone(&la));

    // peek_shaped returns the exact Arc without flipping ui_touched=true.
    let (peek_p, peek_l) = cache
        .peek_shaped(key_a)
        .expect("peek_shaped must return cached entry");
    assert!(Arc::ptr_eq(&peek_p, &pa));
    assert!(Arc::ptr_eq(&peek_l, &la));

    // Mark 3 other blocks UI-touched; a 5th worker insert must evict peeked-only key_a first.
    for g in 2..=4u64 {
        let k = BlockCacheKey::new(g, 0, &cfg_a);
        let (p, l) = sample_shaped(&mut engine, &format!("UI {g}"), &cfg_a);
        cache.promote_shaped(k, p, l);
    }
    let key_extra = BlockCacheKey::new(99, 0, &cfg_a);
    let (pe, le) = sample_shaped(&mut engine, "Extra worker", &cfg_a);
    cache.insert_worker_shaped(key_extra, pe, le);

    assert_eq!(cache.stage(key_a, None), BlockCacheStage::NotCached);
    assert_eq!(cache.stage(key_extra, None), BlockCacheStage::Shaped);
    cache.check_invariants();
}

#[test]
fn quarter_demotion_and_eviction_boundaries_maintain_exact_counts_and_invariants() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();

    // 1. Demoting from full_limit=8 demotes a quarter (2 oldest Full -> Shaped), keeping 6+1=7 Full.
    let cache8: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(32, 8);
    for i in 0..8usize {
        let k = BlockCacheKey::new(i as u64, 0, &cfg);
        let (p, l) = sample_shaped(&mut engine, &format!("F {i}"), &cfg);
        cache8.promote_full(
            k,
            FullBlockPayload {
                style_key: 1,
                projection: p,
                layout: l,
                full: Arc::new(i),
            },
        );
    }
    let k8 = BlockCacheKey::new(8, 0, &cfg);
    let (p8, l8) = sample_shaped(&mut engine, "F 8", &cfg);
    cache8.promote_full(
        k8,
        FullBlockPayload {
            style_key: 1,
            projection: p8,
            layout: l8,
            full: Arc::new(8),
        },
    );
    assert_eq!(cache8.stats().shaped_entries, 9);
    assert_eq!(
        cache8.stats().full_entries,
        7,
        "quarter of 8 (2) demotes, then +1 leaves 7 Full"
    );
    assert_eq!(
        cache8.stage(BlockCacheKey::new(0, 0, &cfg), Some(1)),
        BlockCacheStage::Shaped
    );
    assert_eq!(
        cache8.stage(BlockCacheKey::new(1, 0, &cfg), Some(1)),
        BlockCacheStage::Shaped
    );
    assert_eq!(
        cache8.stage(BlockCacheKey::new(2, 0, &cfg), Some(1)),
        BlockCacheStage::Full
    );
    cache8.check_invariants();

    // 2. Single-slot full_limit=1 boundary (demote_count == full_keys.len() == 1).
    let cache1: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(8, 1);
    let a = BlockCacheKey::new(1, 0, &cfg);
    let b = BlockCacheKey::new(2, 0, &cfg);
    let (pa, la) = sample_shaped(&mut engine, "A", &cfg);
    let (pb, lb) = sample_shaped(&mut engine, "B", &cfg);
    cache1.promote_full(
        a,
        FullBlockPayload {
            style_key: 1,
            projection: pa,
            layout: la,
            full: Arc::new(1),
        },
    );
    cache1.promote_full(
        b,
        FullBlockPayload {
            style_key: 1,
            projection: pb,
            layout: lb,
            full: Arc::new(2),
        },
    );
    assert_eq!(cache1.stats().full_entries, 1);
    assert_eq!(cache1.stage(a, Some(1)), BlockCacheStage::Shaped);
    assert_eq!(cache1.stage(b, Some(1)), BlockCacheStage::Full);
    cache1.check_invariants();

    // 3. Shaped quarter eviction on shaped_limit=12 evicts 3 oldest entries, leaving 10 after insert.
    let cache12: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(12, 2);
    for i in 0..12u64 {
        let k = BlockCacheKey::new(i, 0, &cfg);
        let (p, l) = sample_shaped(&mut engine, &format!("S {i}"), &cfg);
        cache12.insert_worker_shaped(k, p, l);
    }
    let k12 = BlockCacheKey::new(12, 0, &cfg);
    let (p12, l12) = sample_shaped(&mut engine, "S 12", &cfg);
    cache12.insert_worker_shaped(k12, p12, l12);
    assert_eq!(
        cache12.stats().shaped_entries,
        10,
        "quarter of 12 (3) evicts, then +1 leaves 10"
    );
    cache12.check_invariants();

    // 4. Single-slot shaped_limit=1, full_limit=0 boundary (evict_count == candidates.len() == 1).
    let tiny: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(1, 0);
    let (p0, l0) = sample_shaped(&mut engine, "Tiny 0", &cfg);
    let (p1, l1) = sample_shaped(&mut engine, "Tiny 1", &cfg);
    tiny.promote_full(
        a,
        FullBlockPayload {
            style_key: 1,
            projection: p0,
            layout: l0,
            full: Arc::new(0),
        },
    );
    assert_eq!(tiny.stats().full_entries, 0);
    assert_eq!(tiny.stage(a, None), BlockCacheStage::Shaped);
    tiny.promote_shaped(b, p1, l1);
    assert_eq!(tiny.stats().shaped_entries, 1);
    assert_eq!(tiny.stage(b, None), BlockCacheStage::Shaped);
    tiny.check_invariants();

    // 5. UI insert when shaped_limit == full_limit == 4 evicts oldest Full entry and updates full_count cleanly.
    let tight_ui: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(4, 4);
    for i in 0..4usize {
        let k = BlockCacheKey::new(300 + i as u64, 0, &cfg);
        let (p, l) = sample_shaped(&mut engine, &format!("TightUI {i}"), &cfg);
        tight_ui.promote_full(
            k,
            FullBlockPayload {
                style_key: 1,
                projection: p,
                layout: l,
                full: Arc::new(i),
            },
        );
    }
    let k_new = BlockCacheKey::new(304, 0, &cfg);
    let (pn, ln) = sample_shaped(&mut engine, "TightUI 4", &cfg);
    tight_ui.promote_full(
        k_new,
        FullBlockPayload {
            style_key: 1,
            projection: pn,
            layout: ln,
            full: Arc::new(4),
        },
    );
    assert_eq!(tight_ui.stats().shaped_entries, 4);
    assert_eq!(tight_ui.stats().full_entries, 4);
    assert_eq!(tight_ui.stage(k_new, Some(1)), BlockCacheStage::Full);
    tight_ui.check_invariants();
}

#[test]
fn seeded_chaotic_block_cache_soak_preserves_all_invariants_across_3000_ops() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();
    let (proj, laid) = sample_shaped(&mut engine, "Soak sample paragraph.", &cfg);
    let cache: SharedBlockCache<u64, u64> = SharedBlockCache::with_limits(24, 8);

    let mut rng = 0x5EED_CAFE_1234_5678u64;
    let mut next_u64 = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    for step in 0..3000u64 {
        let key = BlockCacheKey::new(next_u64() % 48, next_u64() % 2, &cfg);
        let style = (next_u64() % 3) + 1;
        match next_u64() % 6 {
            0 => cache.insert_worker_shaped(key, Arc::clone(&proj), Arc::clone(&laid)),
            1 => cache.promote_shaped(key, Arc::clone(&proj), Arc::clone(&laid)),
            2 => cache.promote_full(
                key,
                FullBlockPayload {
                    style_key: style,
                    projection: Arc::clone(&proj),
                    layout: Arc::clone(&laid),
                    full: Arc::new(step),
                },
            ),
            3 => {
                let _ = cache.lookup(key, style);
            }
            4 => {
                let _ = cache.lookup_shaped(key);
            }
            _ => {
                let _ = cache.peek_shaped(key);
            }
        }
        cache.check_invariants();
    }
}

#[test]
fn convergence_worker_prioritizes_viewport_center_and_bounds_large_docs() {
    use folio_core::BlockData;

    // 1. Outward radial ordering from `viewport_center = 25` on a 40-block document.
    let small_blocks: Vec<BlockData> = (0..40).map(|_| BlockData::Divider).collect();
    let small_doc = DocumentBuffer::from_blocks(small_blocks);
    let worker = HeightConvergenceWorker::spawn();
    let cfg = TypographyConfig::default();

    worker.submit_job(ConvergenceJob {
        doc_id: 0,
        snapshot: small_doc.snapshot(),
        config: cfg.clone(),
        citation_labels: Arc::new(HashMap::new()),
        labels_epoch: 0,
        scope: ConvergenceScope::OnlyUnmeasured,
        viewport_center: 25,
    });

    let mut order = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while order.len() < 40 && Instant::now() < deadline {
        if let Some(m) = worker.recv_timeout(Duration::from_millis(200)) {
            order.push(m.block_idx);
        }
    }
    assert_eq!(order.len(), 40);
    assert_eq!(
        order[0],
        25,
        "viewport_center block must be measured first, got {:?}",
        &order[..5]
    );
    let pos_26 = order.iter().position(|&i| i == 26).unwrap();
    let pos_24 = order.iter().position(|&i| i == 24).unwrap();
    let pos_0 = order.iter().position(|&i| i == 0).unwrap();
    assert!(
        pos_26 < pos_0 && pos_24 < pos_0,
        "immediate neighbors of viewport_center must be measured before distant block 0"
    );

    // 2. Bounded window around `viewport_center` on > DEFAULT_SHAPED_LIMIT (10,000 blocks)
    //    finishes cleanly and reaches idle without measuring the entire manuscript.
    let big_blocks: Vec<BlockData> = (0..10_000).map(|_| BlockData::Divider).collect();
    let big_doc = DocumentBuffer::from_blocks(big_blocks);
    worker.submit_job(ConvergenceJob {
        doc_id: 0,
        snapshot: big_doc.snapshot(),
        config: cfg,
        citation_labels: Arc::new(HashMap::new()),
        labels_epoch: 0,
        scope: ConvergenceScope::OnlyUnmeasured,
        viewport_center: 5_000,
    });

    // Give the worker a moment to buffer results, then test `drain_ready_up_to`.
    let mut big_measured = Vec::new();
    let big_deadline = Instant::now() + Duration::from_secs(5);
    let mut checked_cap = false;
    while Instant::now() < big_deadline {
        let batch = worker.drain_ready_up_to(128);
        assert!(
            batch.len() <= 128,
            "drain_ready_up_to(128) must never exceed its budget"
        );
        if batch.len() == 128 {
            checked_cap = true;
        }
        big_measured.extend(batch);
        if !worker.has_pending_work() {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        !worker.has_pending_work(),
        "large-doc convergence must finish its viewport window and go idle"
    );
    assert!(
        checked_cap || big_measured.len() > 128,
        "expected bounded window measurement to produce > 128 blocks"
    );
    assert!(
        big_measured.len() < 4_096,
        "large-doc convergence should bound its window around viewport_center, measured {}",
        big_measured.len()
    );
    assert!(
        big_measured.iter().any(|m| m.block_idx == 5_000),
        "viewport_center block 5000 must be measured"
    );
    assert!(
        !big_measured.iter().any(|m| m.block_idx == 0),
        "distant block 0 must not be measured when viewport_center is 5000"
    );
}

#[test]
fn typo13_promote_full_with_zero_full_limit_updates_ui_touched_and_recency() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();
    let (proj, laid) = sample_shaped(&mut engine, "Zero full limit block.", &cfg);

    // 1. Worker inserts 4 blocks; UI calls promote_full on the oldest (k0) when full_limit == 0.
    //    k0 must become ui_touched so a 5th worker insert evicts worker-only k1, not k0.
    let cache: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(4, 0);
    let keys: Vec<BlockCacheKey> = (0..5u64).map(|g| BlockCacheKey::new(g, 0, &cfg)).collect();
    for &k in &keys[..4] {
        cache.insert_worker_shaped(k, Arc::clone(&proj), Arc::clone(&laid));
    }
    cache.promote_full(
        keys[0],
        FullBlockPayload {
            style_key: 1,
            projection: Arc::clone(&proj),
            layout: Arc::clone(&laid),
            full: Arc::new(0),
        },
    );
    cache.insert_worker_shaped(keys[4], Arc::clone(&proj), Arc::clone(&laid));
    assert_eq!(
        cache.stage(keys[0], None),
        BlockCacheStage::Shaped,
        "promote_full with full_limit==0 must mark existing entry ui_touched"
    );
    assert_eq!(
        cache.stage(keys[1], None),
        BlockCacheStage::NotCached,
        "oldest worker-only entry k1 should be evicted instead of UI-promoted k0"
    );
    cache.check_invariants();

    // 2. When all 4 entries are UI-touched, promote_full on k0 must also refresh its last_used
    //    timestamp so a 5th UI insert evicts k1 (oldest), not k0.
    let cache_ui: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(4, 0);
    for &k in &keys[..4] {
        cache_ui.promote_shaped(k, Arc::clone(&proj), Arc::clone(&laid));
    }
    cache_ui.promote_full(
        keys[0],
        FullBlockPayload {
            style_key: 1,
            projection: Arc::clone(&proj),
            layout: Arc::clone(&laid),
            full: Arc::new(0),
        },
    );
    cache_ui.promote_shaped(keys[4], Arc::clone(&proj), Arc::clone(&laid));
    assert_eq!(
        cache_ui.stage(keys[0], None),
        BlockCacheStage::Shaped,
        "promote_full with full_limit==0 must refresh last_used on existing UI-touched entry"
    );
    assert_eq!(
        cache_ui.stage(keys[1], None),
        BlockCacheStage::NotCached,
        "oldest UI-touched entry k1 should be evicted instead of refreshed k0"
    );
    cache_ui.check_invariants();
}

#[test]
fn typo13_poisoned_write_lock_resets_cache_invariants_cleanly() {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct PanicOnceDrop {
        armed: Arc<AtomicBool>,
    }

    impl Drop for PanicOnceDrop {
        fn drop(&mut self) {
            if self.armed.swap(false, Ordering::SeqCst) {
                panic!("simulated panic during Full demotion drop");
            }
        }
    }

    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();
    let (proj, laid) = sample_shaped(&mut engine, "Poison recovery block.", &cfg);

    let cache: SharedBlockCache<u64, PanicOnceDrop> = SharedBlockCache::with_limits(4, 1);
    let armed = Arc::new(AtomicBool::new(true));
    let k0 = BlockCacheKey::new(1, 0, &cfg);
    let k1 = BlockCacheKey::new(2, 0, &cfg);
    let k2 = BlockCacheKey::new(3, 0, &cfg);

    cache.promote_full(
        k0,
        FullBlockPayload {
            style_key: 1,
            projection: Arc::clone(&proj),
            layout: Arc::clone(&laid),
            full: Arc::new(PanicOnceDrop {
                armed: Arc::clone(&armed),
            }),
        },
    );

    // Trigger demotion of k0 while holding the exclusive write lock, poisoning the RwLock
    // right between `entry.full.take()` and `inner.full_count -= 1`.
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        cache.promote_full(
            k1,
            FullBlockPayload {
                style_key: 1,
                projection: Arc::clone(&proj),
                layout: Arc::clone(&laid),
                full: Arc::new(PanicOnceDrop {
                    armed: Arc::new(AtomicBool::new(false)),
                }),
            },
        );
    }));
    assert!(res.is_err(), "expected simulated panic to poison write lock");

    // Cache must NOT silently continue with drifted full_count; invariants must be restored clean.
    cache.check_invariants();
    let stats = cache.stats();
    assert_eq!(stats.shaped_entries, 0);
    assert_eq!(stats.full_entries, 0);

    // Subsequent promotions work cleanly after recovery.
    cache.promote_full(
        k2,
        FullBlockPayload {
            style_key: 1,
            projection: proj,
            layout: laid,
            full: Arc::new(PanicOnceDrop {
                armed: Arc::new(AtomicBool::new(false)),
            }),
        },
    );
    assert_eq!(cache.stage(k2, Some(1)), BlockCacheStage::Full);
    cache.check_invariants();
}

#[test]
fn typo13_full_of_full_worker_inserts_short_circuit_without_eviction_spin() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();
    let (proj, laid) = sample_shaped(&mut engine, "Full-of-Full fast path.", &cfg);

    let cap = 2_048usize;
    let cache: SharedBlockCache<u64, usize> = SharedBlockCache::with_limits(cap, cap);
    for i in 0..cap {
        let k = BlockCacheKey::new(i as u64, 0, &cfg);
        cache.promote_full(
            k,
            FullBlockPayload {
                style_key: 1,
                projection: Arc::clone(&proj),
                layout: Arc::clone(&laid),
                full: Arc::new(i),
            },
        );
    }
    assert_eq!(cache.stats().full_entries, cap);

    let start = Instant::now();
    for i in 0..5_000u64 {
        let k = BlockCacheKey::new(100_000 + i, 0, &cfg);
        cache.insert_worker_shaped(k, Arc::clone(&proj), Arc::clone(&laid));
    }
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(100),
        "5,000 worker inserts into full-of-Full cache took {elapsed:?} (expected O(1) short-circuit)"
    );
    assert_eq!(cache.stats().full_entries, cap);
    assert_eq!(cache.stats().shaped_entries, cap);
    cache.check_invariants();
}

#[test]
fn r14_block_cache_key_verifies_exact_typography_config_even_under_hash_collision() {
    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg_a = TypographyConfig {
        measure_px: 640.0,
        font_size_px: 16.0,
        ..TypographyConfig::default()
    };
    let cfg_b = TypographyConfig {
        measure_px: 420.0,
        font_size_px: 20.0,
        ..TypographyConfig::default()
    };
    let (proj_a, laid_a) = sample_shaped(&mut engine, "Exact config verification.", &cfg_a);

    let key_a = BlockCacheKey::new(7, 0, &cfg_a);
    let mut key_b = BlockCacheKey::new(7, 0, &cfg_b);
    // Simulate a 64-bit hash collision by forcing identical `config_hash` values.
    key_b.config_hash = key_a.config_hash;

    assert_ne!(
        key_a, key_b,
        "R-14: BlockCacheKey equality must compare exact TypographyConfig fields, not config_hash alone"
    );

    let cache: SharedBlockCache<u64, usize> = SharedBlockCache::new();
    cache.promote_shaped(key_a, proj_a, laid_a);
    assert!(
        cache.lookup_shaped(key_b).is_none(),
        "R-14: simulated 64-bit config_hash collision must not serve mis-shaped paragraph"
    );
}

#[test]
fn r14_layout_projection_cached_distinguishes_underline_and_entity_tag_styles() {
    use folio_core::{BlockData, project_block_data};

    let mut engine = ParagraphLayoutEngine::new(FontLibrary::load_default());
    let cfg = TypographyConfig::default();

    let plain = project_block_data(&BlockData::text("Captain Mara"), None, |_| None);
    let underlined = project_block_data(&BlockData::text("<u>Captain Mara</u>"), None, |_| None);
    let tagged = project_block_data(&BlockData::text("[[Captain Mara]]"), None, |_| None);

    assert_eq!(plain.display_text, "Captain Mara");
    assert_eq!(underlined.display_text, "Captain Mara");
    assert_eq!(tagged.display_text, "Captain Mara");

    let laid_plain = engine.layout_projection_cached(&plain, &cfg);
    let laid_underlined = engine.layout_projection_cached(&underlined, &cfg);
    let laid_tagged = engine.layout_projection_cached(&tagged, &cfg);

    assert!(!laid_plain.lines[0].glyphs[0].style.is_underline());
    assert!(
        laid_underlined.lines[0].glyphs[0].style.is_underline(),
        "R-14: para_cache must distinguish underlined runs from plain runs"
    );
    assert!(
        laid_tagged.lines[0].glyphs[0].style.is_entity_tag(),
        "R-14: para_cache must distinguish entity-tag runs from plain runs"
    );
}

proptest::proptest! {
    #[test]
    fn responsive_margins_and_clamped_frame_typography_hold_across_all_viewport_widths(
        w1 in 280.0f32..=3840.0,
        w2 in 280.0f32..=3840.0,
        base_measure in 440.0f32..=960.0,
    ) {
        let m1 = folio_typo::responsive_horizontal_margin_px(w1);
        let m2 = folio_typo::responsive_horizontal_margin_px(w2);
        proptest::prop_assert!(m1.is_finite() && (16.0..=48.0).contains(&m1));
        if w1 >= 680.0 {
            proptest::prop_assert_eq!(m1, 48.0);
        }
        if w1 <= 320.0 {
            proptest::prop_assert_eq!(m1, 16.0);
        }
        if w1 <= w2 {
            proptest::prop_assert!(
                m1 <= m2,
                "margin must be monotonic: w1={w1} m1={m1}, w2={w2} m2={m2}"
            );
        }

        let base = TypographyConfig {
            measure_px: base_measure,
            ..Default::default()
        };
        let clamped = clamped_frame_typography(&base, w1);
        proptest::prop_assert!(clamped.measure_px.is_finite() && clamped.measure_px >= 160.0);
        proptest::prop_assert!(clamped.measure_px <= base_measure);
        proptest::prop_assert!(
            2.0 * m1 + clamped.measure_px <= w1,
            "2*margin + measure must fit inside viewport: w={w1}, margin={m1}, measure={}",
            clamped.measure_px
        );

        let q_indent = folio_typo::effective_quote_indent_px(clamped.measure_px);
        if clamped.measure_px >= 340.0 {
            proptest::prop_assert_eq!(q_indent, folio_typo::QUOTE_INDENT_PX);
        } else {
            proptest::prop_assert!((14.0..folio_typo::QUOTE_INDENT_PX).contains(&q_indent));
        }

        for kind in folio_core::ScriptElementKind::ALL {
            let (st, sm) = folio_typo::script_block_typography(&clamped, kind);
            proptest::prop_assert!(st.measure_px.is_finite() && st.measure_px >= 120.0);
            proptest::prop_assert!(
                sm.left_indent_px + st.measure_px <= clamped.measure_px + 0.5,
                "script {:?} overflowed at measure {}: indent={}, w={}",
                kind,
                clamped.measure_px,
                sm.left_indent_px,
                st.measure_px
            );
            let (_, dm) = folio_typo::dual_dialogue_column_typography(&clamped, kind);
            proptest::prop_assert!(
                2.0 * dm.column_width_px + dm.column_gap_px <= clamped.measure_px + 0.5,
                "dual dialogue overflowed at measure {}: col_w={}, gap={}",
                clamped.measure_px,
                dm.column_width_px,
                dm.column_gap_px
            );
        }
    }
}
