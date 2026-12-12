//! End-to-end integration tests, seeded invariant soak tests, and strict 200,000-word
//! latency verification across `folio-core`, `folio-typo`, `folio-cite`, and `folio-ui`.

use folio_cite::{
    BibliographyPlacement, BookmarkCitation, CitationKind, CitationSearchIndex, CitationStore,
    CitationStyle, SourceKind, export_bibtex, export_csl_json, export_hayagriva_yaml, export_html,
    export_markdown, format_document_citations, read_firefox_bookmarks_wal_safe,
};
use folio_core::{
    BibliographyEntrySpec, BlockType, DocPos, DocumentBuffer, EditorCommand, EditorSession,
    detect_active_citation_trigger, extract_document_citations, reconcile_bibliography,
};
use folio_typo::{
    FontLibrary, GlyphAtlas, MathLayoutEngine, ParagraphLayoutEngine, RasterMode, TypographyConfig,
};
use folio_ui::{
    DocId, DocumentFrameParams, DropZone, FocusDimmingMode, FrameRenderResources, PaperTheme,
    SplitAxis, UiBlockCache, WorkspaceLayout, build_document_frame,
};
use rusqlite::Connection;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;
use tempfile::TempDir;

/// Simple deterministic xorshift64 PRNG so soak tests are 100% reproducible.
struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, max: usize) -> usize {
        if max == 0 {
            0
        } else {
            (self.next_u64() as usize) % max
        }
    }
}

fn generate_200k_word_markdown() -> String {
    let sentence = "Typography organizes visual space so that every paragraph balances optical margin rhythm, ligatures, and readable cadence across long essays. ";
    let mut paragraph = String::with_capacity(sentence.len() * 4);
    for _ in 0..4 {
        paragraph.push_str(sentence);
    }
    // ~76 words per paragraph => 2,700 paragraphs ≈ 205,200 words.
    let mut doc = String::with_capacity(1_600_000);
    doc.push_str("# Long Monograph\n\n");
    for i in 0..2700 {
        if i % 250 == 0 {
            doc.push_str(&format!("## Chapter {}\n\n", i / 250 + 1));
        }
        doc.push_str(&paragraph);
        doc.push_str("\n\n");
    }
    doc
}

fn e2e_frame_params(
    viewport_width: f32,
    viewport_height: f32,
    scroll_y: f64,
) -> DocumentFrameParams {
    DocumentFrameParams {
        viewport_width,
        viewport_height,
        scroll_y,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: folio_ui::PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: true,
        drop_indicator_y: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
    }
}

#[test]
fn end_to_end_firefox_wal_to_citation_autocomplete_csl_render_and_exports() {
    // 1. Create a live WAL-mode Firefox places.sqlite with an open writer connection.
    let dir = TempDir::new().expect("tempdir");
    let places_path = dir.path().join("places.sqlite");
    let writer = Connection::open(&places_path).expect("open places.sqlite");
    writer
        .execute_batch(
            "
            PRAGMA journal_mode = WAL;
            CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT, title TEXT);
            CREATE TABLE moz_bookmarks (
                id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER, parent INTEGER,
                title TEXT, dateAdded INTEGER
            );
            INSERT INTO moz_bookmarks VALUES (1, 2, NULL, 0, 'root', 1000);
            INSERT INTO moz_bookmarks VALUES (2, 2, NULL, 1, 'Research', 1000);
            INSERT INTO moz_bookmarks VALUES (3, 2, NULL, 1, 'tags', 1000);
            INSERT INTO moz_bookmarks VALUES (4, 2, NULL, 3, 'typography', 1000);
            INSERT INTO moz_places VALUES (10, 'https://tug.org/knuth-plass', 'Breaking Paragraphs into Lines');
            INSERT INTO moz_bookmarks VALUES (100, 1, 10, 2, 'Breaking Paragraphs into Lines', 1700000000000000);
            INSERT INTO moz_bookmarks VALUES (101, 1, 10, 4, '', 1700000000000000);
            ",
        )
        .expect("seed places.sqlite");

    // Hold a live transaction open while reading WAL-safely.
    writer
        .execute(
            "INSERT INTO moz_places VALUES (11, 'https://example.org/elements', 'The Elements of Typographic Style')",
            [],
        )
        .expect("insert second place");
    writer
        .execute(
            "INSERT INTO moz_bookmarks VALUES (102, 1, 11, 2, 'The Elements of Typographic Style', 1700000001000000)",
            [],
        )
        .expect("insert second bookmark");

    let raw = read_firefox_bookmarks_wal_safe(&places_path).expect("WAL-safe read");
    assert_eq!(raw.len(), 2);

    // 2. Sync into CitationStore and build lock-free search index.
    let mut store = CitationStore::open_in_memory().expect("store");
    let stats = store.upsert_firefox_bookmarks(&raw).expect("upsert");
    assert_eq!(stats.inserted, 2);

    let index = CitationSearchIndex::build(store.list_all_with_usage().expect("list"));
    let hits = index.search("knuth-plass", 5);
    assert!(!hits.is_empty());
    let chosen_key = hits[0].cite_key.clone();

    // 3. Simulate typing `[@knuth` in a document, detecting trigger, pressing Tab to insert.
    let mut doc = DocumentBuffer::from_markdown("# Essay\n\nOptimal spacing matters [@knuth");
    let cursor = doc.end_pos();
    let slice = doc.block_text(cursor.block);
    let trigger = detect_active_citation_trigger(&slice, cursor.offset).expect("trigger");
    let replace_start = DocPos::new(cursor.block, trigger.replace_range.start);
    let replace_end = DocPos::new(cursor.block, trigger.replace_range.end);
    let inserted = format!("[@{chosen_key}]");
    doc.replace_range(replace_start..replace_end, &inserted, cursor);

    // 4. Record document usage tags and format with Hayagriva in MLA + Chicago + Footnotes.
    let occs = extract_document_citations(&doc);
    assert_eq!(occs.len(), 1);
    let keys: Vec<String> = occs
        .iter()
        .flat_map(|o| o.items.iter().map(|i| i.key.clone()))
        .collect();
    store
        .record_document_citations("monograph.md", &keys)
        .expect("record usage");

    let all_with_usage = store.list_all_with_usage().expect("list with usage");
    let cited_record = all_with_usage
        .iter()
        .find(|c| c.cite_key == chosen_key)
        .expect("cited record");
    assert_eq!(cited_record.used_in_docs, vec!["monograph.md"]);

    let library: HashMap<String, BookmarkCitation> = all_with_usage
        .iter()
        .cloned()
        .map(|c| (c.cite_key.clone(), c))
        .collect();

    let mla = format_document_citations(
        &occs,
        &library,
        CitationStyle::Mla,
        BibliographyPlacement::Bibliography,
    );
    reconcile_bibliography(&mut doc, &mla.heading_title, &mla.bibliography_specs());
    assert!(doc.text().contains("## Works Cited"));
    assert_eq!(doc.bibliography_entry_count(), 1);
    let rendered_mla_md = export_markdown(&doc, &mla);
    assert!(!rendered_mla_md.contains(&format!("[@{chosen_key}]")));
    assert!(rendered_mla_md.contains("## Works Cited"));

    let footnotes = format_document_citations(
        &occs,
        &library,
        CitationStyle::ChicagoNotes,
        BibliographyPlacement::Footnote,
    );
    assert_eq!(footnotes.inline_labels, vec!["¹"]);
    reconcile_bibliography(
        &mut doc,
        &footnotes.heading_title,
        &footnotes.bibliography_specs(),
    );
    assert!(doc.text().contains("## Notes"));
    assert!(!doc.text().contains("## Works Cited"));
    let rendered_fn_md = export_markdown(&doc, &footnotes);
    assert!(rendered_fn_md.contains("[^1]"));
    assert!(rendered_fn_md.contains("[^1]: "));
    assert!(!rendered_fn_md.contains(&format!("[@{chosen_key}]")));

    // 5. Render the frame cleanly with inline citation labels resolved.
    let fonts = FontLibrary::load_default();
    let math = fonts
        .math_font_data
        .as_ref()
        .map(|d| MathLayoutEngine::new(Arc::clone(d), 0));
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let session = EditorSession::new();
    let params = e2e_frame_params(1100.0, 800.0, 0.0);
    let cache = UiBlockCache::new();
    let frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: math.as_ref(),
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| Some("¹".into()),
    );
    assert!(!frame.quads.is_empty());

    // 6. Verify all four portable exporters produce valid content.
    let bib = export_bibtex(std::slice::from_ref(cited_record));
    let csl_json = export_csl_json(std::slice::from_ref(cited_record));
    let haya_yaml = export_hayagriva_yaml(std::slice::from_ref(cited_record));
    let html = export_html(&doc, &footnotes, "Monograph");
    assert!(bib.contains(&chosen_key));
    assert!(csl_json.contains(&chosen_key));
    assert!(haya_yaml.contains(&chosen_key));
    assert!(html.contains("<!DOCTYPE html>") && html.contains("Monograph"));

    drop(writer);
}

#[test]
fn seeded_invariant_soak_over_document_emacs_undo_kill_ring_and_workspace_tabs() {
    let seed = 0xF011_0C0D_E202_6001u64;
    let mut rng = Rng(seed);

    // Part A: 1,500 chaotic editing, Emacs kill-ring, UTF-8/kaomoji, and branching lossless undo ops.
    let mut doc =
        DocumentBuffer::from_markdown("# Soak Seed\n\nAlpha beta gamma.\n\nDelta epsilon.");
    let mut session = EditorSession::new();
    let snippets = [
        "hello ",
        "world\n\n",
        "**bold** ",
        "(=^ ◡ ^=) ",
        "[@cite] ",
        "$x^2$ ",
        "café ",
    ];

    for step in 0..1500 {
        let op = rng.range(14);
        match op {
            0..=3 => {
                let s = snippets[rng.range(snippets.len())];
                session.insert_text(&mut doc, s);
            }
            4 => {
                let _ = session.execute(&mut doc, EditorCommand::KillLine);
            }
            5 => {
                let _ = session.execute(&mut doc, EditorCommand::KillForwardWord);
            }
            6 => {
                let _ = session.execute(&mut doc, EditorCommand::Yank);
            }
            7 => {
                let _ = session.execute(&mut doc, EditorCommand::YankPop);
            }
            8 => {
                let _ = session.execute(&mut doc, EditorCommand::Undo);
            }
            9 => {
                let _ = session.execute(&mut doc, EditorCommand::KeyboardQuit);
            }
            10 => {
                let _ = session.execute(&mut doc, EditorCommand::ForwardWord);
            }
            11 => {
                let _ = session.execute(&mut doc, EditorCommand::BackwardWord);
            }
            12 => {
                let _ = session.execute(&mut doc, EditorCommand::SetMark);
                let _ = session.execute(&mut doc, EditorCommand::ForwardChar);
                let _ = session.execute(&mut doc, EditorCommand::CopyRegion);
            }
            _ => {
                let matches = session.kill_ring.fuzzy_search("bold");
                if let Some(first) = matches.first() {
                    session.yank_from_kill_ring(&mut doc, first.index);
                }
            }
        }
        assert!(
            session.cursor.block < doc.block_count(),
            "seed={seed:#x} step={step}: cursor block out of bounds"
        );
        assert!(
            session.cursor.offset <= doc.block_text_len(session.cursor.block),
            "seed={seed:#x} step={step}: cursor offset out of bounds"
        );
        doc.check_invariants();
    }

    // Verify native `.folio` JSON persistence round-trips empty placeholder blocks 1:1.
    let mut folio_doc = DocumentBuffer::from_markdown("# Title\n\nBody");
    folio_doc.insert_block(1, BlockType::Heading2.default_data(), DocPos::ZERO);
    folio_doc.insert_block(2, BlockType::Latex.default_data(), DocPos::ZERO);
    let json = folio_doc.to_folio_json().expect("serialize .folio");
    let restored = DocumentBuffer::from_folio_json(&json).expect("deserialize .folio");
    assert_eq!(restored.block_count(), folio_doc.block_count());
    assert_eq!(restored.block(1).data.block_type(), BlockType::Heading2);
    assert_eq!(restored.block(2).data.block_type(), BlockType::Latex);
    restored.check_invariants();

    // Part B: 1,000 chaotic split-pane tab opens, drags, edge splits, and Emacs pane ops.
    let mut ws = WorkspaceLayout::new_with_tab(DocId(1), "doc-1.md");
    let mut next_doc = 2u64;
    let zones = [
        DropZone::Center,
        DropZone::Left,
        DropZone::Right,
        DropZone::Top,
        DropZone::Bottom,
        DropZone::TabSlot(0),
        DropZone::TabSlot(2),
    ];

    for _ in 0..1000 {
        let panes = ws.pane_ids();
        let pane = panes[rng.range(panes.len())];
        match rng.range(8) {
            0 | 1 => {
                let id = DocId(next_doc);
                next_doc += 1;
                let _ = ws.open_tab_in_pane(pane, id, format!("doc-{}.md", id.0));
            }
            2 => {
                let to_pane = panes[rng.range(panes.len())];
                let tabs_len = ws.tabs_of(pane).map_or(0, <[folio_ui::TabEntry]>::len);
                if tabs_len > 0 {
                    let from_idx = rng.range(tabs_len);
                    let zone = zones[rng.range(zones.len())];
                    let _ = ws.drop_tab(pane, from_idx, to_pane, zone);
                }
            }
            3 => {
                let id = DocId(next_doc);
                next_doc += 1;
                let axis = if rng.range(2) == 0 {
                    SplitAxis::Vertical
                } else {
                    SplitAxis::Horizontal
                };
                if panes.len() < 8 {
                    let _ = ws.split_pane(pane, axis, id, format!("split-{}.md", id.0));
                }
            }
            4 => {
                let tabs_len = ws.tabs_of(pane).map_or(0, <[folio_ui::TabEntry]>::len);
                if tabs_len > 0 {
                    let _ = ws.close_tab(pane, rng.range(tabs_len));
                }
            }
            5 => {
                let _ = ws.close_pane(pane);
            }
            6 => {
                let _ = ws.focus_next_pane();
            }
            _ => {
                if panes.len() > 5 {
                    ws.keep_only_pane(pane);
                } else {
                    let _ = ws.cycle_next_tab(pane);
                }
            }
        }
        ws.check_invariants();
    }
}

fn build_50k_bookmark_index() -> CitationSearchIndex {
    let entries: Vec<BookmarkCitation> = (0..50_000usize)
        .map(|i| BookmarkCitation {
            id: i as i64,
            cite_key: format!("ref-{i}"),
            title: if i == 42_123 {
                "Knuth-Plass Digital Typography Archive".into()
            } else {
                format!("Research Note {i} on Distributed Systems")
            },
            url: format!("https://archive.example.org/papers/{i}"),
            folder: "Reading".into(),
            firefox_tags: Vec::new(),
            authors: Vec::new(),
            date: None,
            publisher: None,
            doi: None,
            entry_type: CitationKind::Webpage,
            container_title: None,
            volume: None,
            issue: None,
            pages: None,
            accessed_at: "2026-12-08".into(),
            enriched: false,
            used_in_docs: Vec::new(),
            is_bookmark: true,
            visit_count: 0,
            last_visit_secs: 0,
            frecency: 100,
            source: SourceKind::Bookmark,
        })
        .collect();
    CitationSearchIndex::build(entries)
}

fn benchmark_200k_word_citations(doc: &mut DocumentBuffer) -> (f64, f64) {
    let total_blocks = doc.block_count();
    let mut specs = Vec::with_capacity(50);
    for i in 0..50usize {
        let b = ((i + 1) * (total_blocks / 55)).min(total_blocks - 1);
        let len = doc.block_text_len(b);
        let key = format!("ref_{i}");
        doc.insert_text(DocPos::new(b, len), &format!(" [@{key}]"));
        specs.push(BibliographyEntrySpec {
            cite_key: key,
            formatted_markdown: format!("Author {i}. *Work {i}*. 2024."),
        });
    }
    let t_cite = Instant::now();
    for _ in 0..100 {
        let occs = extract_document_citations(doc);
        assert_eq!(occs.len(), 50);
    }
    let avg_cite_extract_us = (t_cite.elapsed().as_secs_f64() * 1_000_000.0) / 100.0;

    let t_reconcile = Instant::now();
    assert!(reconcile_bibliography(doc, "Works Cited", &specs));
    let reconcile_us = t_reconcile.elapsed().as_secs_f64() * 1_000_000.0;
    assert_eq!(doc.bibliography_entry_count(), 50);
    (avg_cite_extract_us, reconcile_us)
}

#[test]
fn verifies_200k_word_open_edit_resize_and_50k_bookmark_search_budgets() {
    let text = generate_200k_word_markdown();

    // 1. Open 200,000-word file.
    let t_open = Instant::now();
    let mut doc = DocumentBuffer::from_markdown(&text);
    let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;
    assert!(
        doc.total_words() >= 200_000,
        "got {} words",
        doc.total_words()
    );

    let fonts = FontLibrary::load_default();
    let math = fonts
        .math_font_data
        .as_ref()
        .map(|d| MathLayoutEngine::new(Arc::clone(d), 0));
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(2048, 2048);

    // 2. First viewport frame at middle of 200k-word file.
    let mid_block = doc.block_count() / 2;
    let mid_y = doc.block_y_offset(mid_block);
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(mid_block, 12);

    let mut params = e2e_frame_params(1280.0, 820.0, mid_y);

    let cache = UiBlockCache::new();
    // Warm the glyph atlas once (standard startup frame), then measure steady-state edits, scroll & resize.
    let _ = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: math.as_ref(),
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );

    // 3. Steady-state keystroke edit + viewport frame rebuild (average over 20 keystrokes).
    let t_edits = Instant::now();
    for _ in 0..20 {
        session.insert_text(&mut doc, "a");
        let _ = build_document_frame(
            &mut doc,
            &session,
            FrameRenderResources {
                layout_engine: &mut layout,
                math_engine: math.as_ref(),
                atlas: &mut atlas,
                block_cache: &cache,
            },
            &params,
            |_| None,
        );
    }
    let avg_keystroke_frame_ms = (t_edits.elapsed().as_secs_f64() * 1000.0) / 20.0;

    // 3b. Steady-state smooth scroll over Full-cached blocks (average over 30 scroll frames).
    let t_scroll = Instant::now();
    for step in 0..30 {
        params.scroll_y = mid_y + f64::from(step) * 3.0;
        let _ = build_document_frame(
            &mut doc,
            &session,
            FrameRenderResources {
                layout_engine: &mut layout,
                math_engine: math.as_ref(),
                atlas: &mut atlas,
                block_cache: &cache,
            },
            &params,
            |_| None,
        );
    }
    let avg_cached_scroll_ms = (t_scroll.elapsed().as_secs_f64() * 1000.0) / 30.0;
    params.scroll_y = mid_y;

    // 4. Resize reflow (change viewport width + measure and compute first visible frame).
    params.viewport_width = 920.0;
    params.typo.measure_px = 580.0;
    let t_resize = Instant::now();
    let resized = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: math.as_ref(),
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    let resize_ms = t_resize.elapsed().as_secs_f64() * 1000.0;
    assert!(!resized.quads.is_empty());
    cache.check_invariants();

    // 5. 50,000-bookmark fuzzy search.
    let index = build_50k_bookmark_index();
    let t_search = Instant::now();
    let hits = index.search("knuth typography", 10);
    let search_ms = t_search.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(hits[0].cite_key, "ref-42123");

    // 6. Verify O(C log B) SumTree citation extraction + O(E log B) bibliography reconciliation
    // on a 200,000-word manuscript with 50 scattered citations (zero full-prose scan).
    let (avg_cite_extract_us, reconcile_us) = benchmark_200k_word_citations(&mut doc);

    eprintln!(
        "[200k-word perf] open={open_ms:.2}ms avg_keystroke_frame={avg_keystroke_frame_ms:.2}ms avg_cached_scroll={avg_cached_scroll_ms:.3}ms resize={resize_ms:.2}ms search_50k={search_ms:.2}ms cite_extract_50={avg_cite_extract_us:.1}us reconcile_50={reconcile_us:.1}us"
    );

    if !cfg!(debug_assertions) {
        // Shared CI VMs and Nix sandboxes experience noisy CPU jitter; keep strict desktop
        // release budgets locally and allow a 3.5x headroom factor only inside CI/Nix sandboxes.
        let scale =
            if std::env::var_os("CI").is_some() || std::env::var_os("NIX_BUILD_TOP").is_some() {
                3.5
            } else {
                1.0
            };
        let open_budget = 16.0 * scale;
        let keystroke_budget = 2.0 * scale;
        let resize_budget = 16.0 * scale;
        let search_budget = 5.0 * scale;
        let cite_budget = 250.0 * scale;
        assert!(
            open_ms < open_budget,
            "release open took {open_ms:.2}ms (budget < {open_budget:.1}ms)"
        );
        assert!(
            avg_keystroke_frame_ms < keystroke_budget,
            "release keystroke+frame took {avg_keystroke_frame_ms:.2}ms (budget < {keystroke_budget:.1}ms)"
        );
        assert!(
            resize_ms < resize_budget,
            "release resize frame took {resize_ms:.2}ms (budget < {resize_budget:.1}ms)"
        );
        assert!(
            search_ms < search_budget,
            "release 50k search took {search_ms:.2}ms (budget < {search_budget:.1}ms)"
        );
        assert!(
            avg_cite_extract_us < cite_budget,
            "release 200k-word SumTree citation extraction took {avg_cite_extract_us:.1}us (budget < {cite_budget:.1}us)"
        );
    } else {
        assert!(open_ms < 350.0, "debug open took {open_ms:.2}ms");
        assert!(resize_ms < 150.0, "debug resize took {resize_ms:.2}ms");
        assert!(search_ms < 30.0, "debug 50k search took {search_ms:.2}ms");
        assert!(
            avg_cite_extract_us < 5_000.0,
            "debug 200k-word SumTree citation extraction took {avg_cite_extract_us:.1}us"
        );
    }
}
