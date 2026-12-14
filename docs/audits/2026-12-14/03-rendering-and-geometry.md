# Rendering, geometry, and media audit (Auditor 3)

Date: 2026-12-14
Scope: `crates/folio-ui/src/document.wgsl`, `crates/folio-ui/wgsl_to_rust.rs`, `crates/folio-ui/src/wgpu_doc.rs`, `crates/folio-ui/src/cpu_doc/`, `crates/folio-ui/src/doc_widget/`, `crates/folio-ui/src/render_list/`, `crates/folio-ui/src/video_player.rs`, and their direct callers in `crates/folio-ui/src/app/`, `crates/folio-typo/`, and `crates/folio-core/`.

## Executive summary

This read-only audit inspects Folio's GPU and CPU rendering parity, open geometry tickets (`fol-gld7`, `fol-gpmj`, `fol-tpzq`), pointer hit-testing and caching, video playback lifecycle, and frame-building performance hot paths.

| Severity | Count | Findings |
|---|---:|---|
| P0 | 1 | `R-01` |
| P1 | 7 | `R-02` (`fol-gpmj`), `R-03` (`fol-gld7`), `R-04`, `R-05`, `R-06`, `R-07`, `R-08` |
| P2 | 8 | `R-09` (`fol-tpzq`), `R-10`, `R-11`, `R-12`, `R-13`, `R-14`, `R-15`, `R-16` |
| P3 | 1 | `R-17` |
| Total | 17 | |

## Findings table

| ID | Severity | Area | Primary location | Summary |
|---|---|---|---|---|
| `R-01` | P0 | Video lifecycle | [video_player.rs:229-238](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L229-L238) | `ActiveStream::stop_and_cleanup` joins the decode thread on the UI thread without killing `ffmpeg`, stalling or deadlocking the UI. |
| `R-02` | P1 | Geometry (`fol-gpmj`) | [update.rs:320-377](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L320-L377) | Height convergence writebacks leave `tab.visible_images` stale while `(last_drawn_scroll_y - scroll_y).abs() < 0.5`, and `measure_block_height` shapes `Image` blocks as ~30 px caption prose. |
| `R-03` | P1 | Geometry (`fol-gld7`) | [prose.rs:471-480](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/prose.rs#L471-L480) | Three search-highlight defects: opaque `paper` glyph boxes overwrite highlights, `raw_to_display` shifts same-length replacement spans rightward by `+1` byte, and `SearchHighlightOverlay` lacks `doc_version` checks. |
| `R-04` | P1 | GPU/CPU parity | [wgpu_doc.rs:232-269](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L232-L269) | GPU never checks `atlas.epoch()` after `GlyphAtlas::clear()`, leaving stale GPU texels while CPU reads the cleared atlas; mid-frame clears corrupt earlier blocks in the same frame. |
| `R-05` | P1 | GPU/CPU parity | [wgpu_doc.rs:214](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L214), [cpu_doc/mod.rs:275](file:///home/alexis/Development/folio/crates/folio-ui/src/cpu_doc/mod.rs#L275) | GPU blends translucent quads, wavy underlines, and color emojis in linear light with straight alpha; CPU hardcodes `target_is_srgb = 0` and blends in sRGB with premultiplied clamping. |
| `R-06` | P1 | GPU/CPU parity | [wgpu_doc.rs:399-405](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L399-L405), [cpu_doc/mod.rs:264-274](file:///home/alexis/Development/folio/crates/folio-ui/src/cpu_doc/mod.rs#L264-L274) | GPU passes unrounded `bounds * quad_scale` as `viewport_px` while CPU rounds `phys_w` and `phys_h` and snaps pane origin; first-frame scale mismatches stretch differently. |
| `R-07` | P1 | Hit-testing / drag | [pointer.rs:212-230](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/pointer.rs#L212-L230) | `apply_drag_move` mutates `tab.scroll_y` without shifting `tab.visible_blocks`, then immediately hit-tests against the stale pre-scroll block rectangles. |
| `R-08` | P1 | Video lifecycle | [video_player.rs:142-212](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L142-L212), [video_ops.rs:100](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L100) | `ffprobe`/`ffmpeg` run synchronously on the UI thread during load, scroll, and paused seek; `(pane_id, block_idx)` sessions leak audio and worker threads on pane close, block shifts, and offscreen scroll. |
| `R-09` | P2 | Geometry (`fol-tpzq`) | [selection_toolbar.rs:69-71](file:///home/alexis/Development/folio/crates/folio-ui/src/app/selection_toolbar.rs#L69-L71), [render_list/mod.rs:179-195](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L179-L195) | Selection toolbar stays pinned at the top of the viewport after the selection scrolls offscreen due to unclipped selection rects, dummy caret fallback, missing viewport checks, and unshifted `last_selection_rect`. |
| `R-10` | P2 | GPU resources | [wgpu_doc.rs:67](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L67), [wgpu_doc.rs:237-239](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L237-L239) | `DocumentPipeline::panes` leaks a `>= 1.31 MB` vertex buffer per closed pane; `upload_dirty_atlas` silently drops uploads if atlas dimensions differ from `2048x2048`. |
| `R-11` | P2 | Shader parity | [document.wgsl:95-143](file:///home/alexis/Development/folio/crates/folio-ui/src/document.wgsl#L95-L143), [decorations.rs:101-121](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/decorations.rs#L101-L121) | Wavy underlines clip vertically at `scale = 1.0` and reset wave phase per span; color emojis ignore `fg_color.rgb` dimming; opaque glyph quads notch overlapping italic/kerned strokes. |
| `R-12` | P2 | CPU strip tiling | [doc_widget/mod.rs:920,953-956](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L920) | Unclamped `scroll_y` passed to `cpu_doc` desynchronizes strip tiling from quads rendered at clamped `effective_scroll`. |
| `R-13` | P2 | Caret & drag | [geometry.rs:258-293](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/geometry.rs#L258-L293), [doc_widget/mod.rs:354-367](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L354-L367), [pointer.rs:135-143](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/pointer.rs#L135-L143) | Vertical arrow movement uses block-local X instead of viewport X; block drop target ignores Dual Dialogue X columns; repeated Shift+click across blocks loses the original anchor. |
| `R-14` | P2 | Cache invalidation | [update.rs:509-515](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L509-L515), [block_cache.rs:152-168](file:///home/alexis/Development/folio/crates/folio-typo/src/block_cache.rs#L152-L168), [render_list/mod.rs:1096](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L1096) | `SystemFontsReady` fails to clear `ParagraphLayoutEngine` caches; `BlockCacheKey` lacks structural equality verification; `Callout` always bypasses `Full` quad caching. |
| `R-15` | P2 | Video robustness | [video_player.rs:156,375-489](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L156), [doc_widget/mod.rs:1286-1335](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L1286-L1335) | Flag injection on leading-`-` filenames, masked spawn/decode errors, unclipped `UnclampedPin` pointer input on partially scrolled-off controls, `62 MB/s` frame allocations, and unbounded `video_cache`. |
| `R-16` | P2 | Performance | [doc_widget/mod.rs:823-828](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L823-L828), [render_list/mod.rs:376-381,1168](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L376-L381), [wgpu_doc.rs:350,429](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L350) | Per-frame `HashMap` clone of `image_dimensions`, per-frame `EntityFocusMatcher` Aho-Corasick rebuild, `O(L)` `numbered_ordinal` walk per visible item, uncached table/marker shaping, and unconditional vertex buffer re-uploads. |
| `R-17` | P3 | Transpiler / caches | [wgsl_to_rust.rs:182-194,691](file:///home/alexis/Development/folio/crates/folio-ui/wgsl_to_rust.rs#L182-L194), [cpu_doc/mod.rs:334-344,888-891](file:///home/alexis/Development/folio/crates/folio-ui/src/cpu_doc/mod.rs#L334-L344) | `scan_block_calls` skips `Switch`/`Loop`, `emit_image_sample` ignores sampler state, unchanged strips re-insert into `HashMap`, and `hash_projection_key` omits underline and entity-tag flags. |

---

## 1. Open geometry tickets (root causes and patch blueprints)

### `fol-gpmj` (`R-02`, P1): Editor image overlay rects out of sync after height convergence on large jumps

#### Root cause

Two bugs combine when the user jumps to an unmeasured chapter (for example via `scrub_active_pane_from_map` at [document_ops.rs:983-1003](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L983-L1003)):

```mermaid
sequenceDiagram
    participant User
    participant App as FolioApp (view/update)
    participant Tree as BlockSumTree
    participant Worker as HeightConvergenceWorker
    participant Widget as DocumentWidget::draw

    User->>App: ScrubActivePaneFromMap(fraction)
    App->>Widget: Draw frame 1 (unmeasured chapter)
    Widget-->>App: FrameGeometryReady (visible_images at Y=400, last_drawn_scroll_y=S)
    Worker->>Tree: WritebackReady (blocks above image grow +120px; Image block shaped as 30px caption)
    App->>Tree: drain_index_hub_writebacks restores scroll_y only for anchor_blk
    Note over App: (last_drawn_scroll_y - scroll_y).abs() < 0.5 stays TRUE
    App->>App: view() calls visible_media_for_tab() -> returns STALE visible_images (Y=400)
    App->>Widget: Same frame draw() reads post-convergence snapshot -> draws placeholder at Y=520
    Note over App,Widget: Iced image overlay sits at Y=400 (over table) while canvas frame sits at Y=520
```

First, `FolioApp::drain_index_hub_writebacks` ([update.rs:320-377](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L320-L377)) applies `EditOrigin::DerivedLayout` height batches and calls `restore_doc_scroll_anchors` ([update.rs:44-63](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L44-L63)), which adjusts `tab.scroll_y` only by the Y delta of `anchor_blk` (the top-most visible block). When blocks between `anchor_blk` and an image block converge to taller heights, the image moves downward in `BlockSumTree`, while `tab.scroll_y` changes by less than `0.5` logical pixels (or `0.0`). `drain_index_hub_writebacks` never clears or invalidates `tab.visible_images`, `tab.visible_videos`, `tab.visible_metadata`, or `tab.visible_blocks`.

On the `view()` rebuild immediately following `WorkerEvent::WritebackReady`, [workspace_view.rs:131-148](file:///home/alexis/Development/folio/crates/folio-ui/src/app/workspace_view.rs#L131-L148) calls `visible_media_for_tab` ([document_ops.rs:320-328](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L320-L328)):

```rust
    pub(super) fn visible_media_for_tab(
        &self,
        tab: &LiveTabModel,
    ) -> (Vec<VisibleImageRect>, Vec<VisibleVideoRect>) {
        if (tab.last_drawn_scroll_y - tab.scroll_y).abs() < 0.5
            && (!tab.visible_images.is_empty() || !tab.visible_videos.is_empty())
        {
            return (tab.visible_images.to_vec(), tab.visible_videos.to_vec());
        }
        ...
```

where

- `tab.last_drawn_scroll_y` = the document scroll offset (in logical pixels) recorded during the previous `DocumentWidget::draw` call.
- `tab.scroll_y` = the tab's current document scroll offset (in logical pixels).
- `tab.visible_images` = the cached list of image overlay rectangles (pane-local logical pixels) from the previous `FrameGeometryReady` event.
- `tab.visible_videos` = the cached list of video overlay rectangles (pane-local logical pixels) from the previous `FrameGeometryReady` event.

Because `(tab.last_drawn_scroll_y - tab.scroll_y).abs() < 0.5` remains true after `WritebackReady`, `view()` pins the Iced `image` widget at the pre-convergence Y coordinate (overlapping the preceding table row). During the exact same frame's paint pass, `DocumentWidget::draw` ([doc_widget/mod.rs:889-921](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L889-L921)) takes a fresh `DocumentSnapshot` and draws the image placeholder border at the post-convergence Y coordinate. Even though `DocumentWidget::draw` posts a `FrameGeometryReady` event ([doc_widget/mod.rs:991-1012](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L991-L1012)), the desync persists across the current frame and any coalesced frame until a subsequent `view()` rebuild runs.

Second, `HeightConvergenceWorker::measure_block_height` ([convergence.rs:568-594](file:///home/alexis/Development/folio/crates/folio-typo/src/convergence.rs#L568-L594)) corrupts offscreen `Image`, `Video`, `Code`, `Latex`, and `DocumentMetadata` heights:

```rust
fn measure_block_height<S, F>(
    engine: &mut ParagraphLayoutEngine,
    cache: &SharedBlockCache<S, F>,
    job: &ConvergenceJob,
    block_idx: usize,
) -> f32
...
{
    if let Some(pair) = dual_dialogue_pair_at(&job.snapshot, block_idx) {
        return measure_dual_dialogue_block_height(engine, cache, job, &pair, block_idx);
    }
    let block = job.snapshot.block(block_idx);
    if let Some(block_typo) = effective_block_typography(&block.data, &job.config) {
        return measure_shaped_prose_height(engine, cache, job, block_idx, &block_typo);
    }
    if matches!(block.data, BlockData::Divider) {
        return 28.0;
    }
    if let BlockData::Table { rows, .. } = &block.data {
        let row_h = (job.config.font_size_px * 1.9).max(30.0);
        return row_h + 2.0 + (rows.len() as f32) * row_h + 16.0;
    }
    let proj = project_block_data(&block.data, None, |_| None);
    engine.layout_projection(&proj, &job.config).total_height
}
```

where

- `effective_block_typography(&block.data, &job.config)` = returns `None` for `Divider`, `DocumentMetadata`, `Code`, `Latex`, `Table`, `Image`, and `Video` ([block_cache.rs:124-130](file:///home/alexis/Development/folio/crates/folio-typo/src/block_cache.rs#L124-L130)).
- `project_block_data(&block.data, None, |_| None)` = projects `Image` or `Video` into its raw Markdown string (`![alt](path)`), yielding a ~30 px prose height instead of the loaded image aspect-ratio height (`img_h + 20.0` or `img_h + 40.0`) or `68.0 + 14.0` placeholder height.

Writing that ~30 px height into `BlockSumTree` marks the image block as `Measured` at the wrong height, causing further jumps when the viewport reaches it and `DocumentWidget::draw` corrects it back to `img_h + 20.0`.

#### Patch blueprint

1. Add a monotonic `layout_generation: u64` counter on `OpenDocument` (or directly on `DocumentBuffer` as `layout_epoch`, bumped inside `apply_tree_writeback` whenever `DerivedLayout` modifies any block height) and record `last_drawn_layout_epoch: u64` on `LiveTabModel` and `FrameGeometryUpdate`.
2. In `drain_index_hub_writebacks` ([update.rs:344-352](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L344-L352)), whenever `outcome.changed && outcome.origin == EditOrigin::DerivedLayout`, clear `tab.visible_images`, `tab.visible_videos`, and `tab.visible_metadata` (or compare `tab.last_drawn_layout_epoch == doc_layout_epoch` inside `visible_media_for_tab` at [document_ops.rs:324](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L324) and `visible_metadata_for_tab` at [document_ops.rs:375](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L375)). That immediately forces `visible_media_for_tab` to compute fresh `BlockSumTree` Y positions on the exact `view()` pass triggered by `WritebackReady`, matching `DocumentWidget::draw` on the same frame with zero one-frame lag.
3. In `HeightConvergenceWorker::measure_block_height` ([convergence.rs:585-594](file:///home/alexis/Development/folio/crates/folio-typo/src/convergence.rs#L585-L594)), stop overwriting `Image`, `Video`, `DocumentMetadata`, and display `Latex` blocks with prose-shaped fallback text. Skip them (keep `Estimated` or compute exact media height from a shared `image_dimensions` handle, and compute `Code` height with the actual `mono_framed_typography` + `28.0 + 14.0` frame padding).

---

### `fol-gld7` (`R-03`, P1): Focused search highlight alignment and rendering defects

#### Root cause analysis

Inspecting the full coordinate chain from search match discovery to emitted pixels reveals one clean baseline fact and three concrete defects in the current code:

1. Baseline check on plain prose: On current HEAD, for an unedited plain-prose paragraph with up-to-date `SearchMatchSpan`s and no same-length replacement segments, `CompiledSearchPattern::find_block_spans` ([search.rs:249-258](file:///home/alexis/Development/folio/crates/folio-core/src/search.rs#L249-L258)) produces UTF-8 byte offsets into `block.data.editable_text()`, `block_selection_and_search_ranges` ([render_list/mod.rs:228-230](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L228-L230)) maps them via `proj.raw_to_display`, `LineAssembler::emit_atom` ([layout.rs:1185-1219](file:///home/alexis/Development/folio/crates/folio-typo/src/layout.rs#L1185-L1219)) records `PositionedGlyph::x` and `CaretSpan::{x_start, x_end}` from the identical cursor `self.x` and `atom.byte_range`, and `emit_range_highlight` ([prose.rs:1015-1046](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/prose.rs#L1015-L1046)) emits the highlight rect using the same `spec.origin.0` passed to `emit_positioned_glyph`. Plain prose therefore has no hardcoded `+1` glyph offset in `LineAssembler` or `emit_range_highlight`.

2. Defect A: `DisplayProjection::raw_to_display` shifts matches right by `+1` byte inside same-length replacement segments ([projection.rs:250-269](file:///home/alexis/Development/folio/crates/folio-core/src/markdown/projection.rs#L250-L269)):

```rust
    pub fn raw_to_display(&self, raw_byte: usize) -> usize {
        let clamped = raw_byte.min(self.raw_len);
        for (raw_r, disp_r) in &self.segments {
            if clamped < raw_r.start {
                return disp_r.start;
            }
            if clamped <= raw_r.end {
                let raw_span = raw_r.len();
                let disp_span = disp_r.len();
                if raw_span == disp_span {
                    return disp_r.start + (clamped - raw_r.start);
                }
                if clamped == raw_r.end {
                    return disp_r.end;
                }
                return disp_r.start;
            }
        }
        self.display_text.len()
    }
```

where

- `self.segments` = ordered list of `(raw_range, display_range)` byte pairs emitted by `ProjectionBuilder`, with no boolean distinguishing a verbatim byte copy from a text replacement (`Citation`, `FootnoteRef`, `InlineMath`, `Image`).
- `clamped` = raw UTF-8 byte index into `block.data.editable_text()`, clamped to `self.raw_len`.
- `raw_span` and `disp_span` = byte lengths of `raw_r` and `disp_r`.

When a Pandoc citation or footnote replacement happens to satisfy `raw_span == disp_span` (for example, raw `[@phenomenology]` of 16 bytes replaced by a 16-byte resolved label starting with `(`), `raw_to_display` treats the replacement as verbatim. Because raw starts with `[@` (2 bytes) while the display label starts with `(` (1 byte), raw bytes `2..15` (`phenomenology`) map to display bytes `2..15`, shifting the highlight rightward by `+1` byte (and risking mid-UTF-8 byte indices). When `raw_span != disp_span`, any match strictly inside `raw_r` maps both endpoints to `disp_r.start`, collapsing the highlight into a 2.5 px vertical bar ([prose.rs:302-321](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/prose.rs#L302-L321)).

3. Defect B: `SearchHighlightOverlay` carries no `doc_version` guard ([frame_types.rs:292-296](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/frame_types.rs#L292-L296), [doc_widget/mod.rs:843-845](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L843-L845)):

```rust
pub struct SearchHighlightOverlay {
    pub doc_id: u64,
    pub matches: Arc<Vec<SearchMatchSpan>>,
    pub focused_idx: Option<usize>,
}
```

where

- `doc_id` = document identifier matched by `DocumentWidget::draw`, without checking `snap.version`.
- `matches` = sorted array of `(block_idx, start, end)` UTF-8 byte offsets from the last completed `SearchWorker` wave.

On large manuscripts above `SYNC_SEARCH_BLOCK_THRESHOLD` (512 blocks), `SearchWorker` runs asynchronously. Any single-byte edit before a match (or before `SearchUpdated` reaches the UI) shifts the raw text relative to `matches`, immediately offsetting the rendered highlight by `+1` byte rightward (`'phenomenology'` becomes `'henomenology '` after a 1-byte deletion earlier in the block).

4. Defect C: Opaque glyph quads overwrite search and spell highlights with paper background ([prose.rs:471-480](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/prose.rs#L471-L480), [blocks.rs:90-131](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/blocks.rs#L90-L131)):

```rust
        let in_sel = highlights.sel_disp.as_ref().is_some_and(|sr| {
            g.display_byte_range.start < sr.end && g.display_byte_range.end > sr.start
        });
        let bg = if in_sel || spec.is_selected {
            ctx.palette.selection
        } else if g.style.is_code() {
            ctx.palette.code_bg
        } else {
            spec.bg_override.unwrap_or(ctx.palette.paper)
        };
```

where

- `in_sel` = whether glyph `g` intersects the active text selection range `highlights.sel_disp`.
- `bg` = background RGBA color passed into `document.wgsl` (`in.bg_color`), which composites `mix(in.bg_color.rgb, in.fg_color.rgb, adj_cov)` and outputs opaque `alpha = 1.0` for every pixel with coverage `> 0.002` ([document.wgsl:129-143](file:///home/alexis/Development/folio/crates/folio-ui/src/document.wgsl#L129-L143)).

`emit_live_prose_line` ignores `highlights.panel_search_disp`, `highlights.search_disp`, and `highlights.spell_focus_disp` when computing `bg`. Every glyph inside a focused search highlight stamps an opaque `paper`-colored halo across its bitmap box over `search_focus_match`. `render_framed_editable_block` ([blocks.rs:90-131](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/blocks.rs#L90-L131)) has the same bug for both selections and search matches (hardcoding `bg: ctx.palette.code_bg`). In addition, inactive `BlockData::Table` blocks ([blocks.rs:457-590](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/blocks.rs#L457-L590)) omit search highlights entirely.

#### Patch blueprint

1. Add a `verbatim: bool` flag (or `SegmentKind::{Verbatim, Replacement}`) to `DisplayProjection::segments` ([projection.rs:224](file:///home/alexis/Development/folio/crates/folio-core/src/markdown/projection.rs#L224)). Set `Verbatim` only in `push_verbatim` and `Replacement` in `push_replacement`. In `raw_to_display`, use `disp_r.start + (clamped - raw_r.start)` only for `Verbatim` segments. Add a `raw_range_to_display_range(&self, raw: Range<usize>) -> Range<usize>` helper so any search/spell match overlapping a `Replacement` segment highlights the entire `disp_r` range cleanly.
2. Add `doc_version: u64` to `SearchHighlightOverlay` ([frame_types.rs:292](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/frame_types.rs#L292)) and populate it from `SearchSnapshotMeta::doc_version` in `sync_search_highlights`. In `DocumentWidget::draw` ([doc_widget/mod.rs:843-845](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L843-L845)), discard stale overlays when `search_ov.doc_version != snap.version` (or rebase offsets via `snap.composed_delta_since(search_ov.doc_version)`).
3. In `emit_live_prose_line` ([prose.rs:471-480](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/prose.rs#L471-L480)) and `render_framed_editable_block` ([blocks.rs:127-130](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/blocks.rs#L127-L130)), resolve glyph `bg` in exact paint order: `panel_search_disp` (focused `search_focus_match`, else `search_match`), then `search_disp` (`search_match`), then `in_sel || spec.is_selected` (`selection`), then `spell_focus_disp` (`spell_focus_bg`), then `is_code()` (`code_bg`), then `bg_override` / `paper`.
4. Add a regression test in `crates/folio-ui/tests/search_replace.rs` that constructs a paragraph with leading punctuation, inline formatting, citations, and `"phenomenology"` on `The Starting Point`, runs `build_document_frame`, and asserts that the emitted `search_focus_match` quad's `[x, x + width]` equals the exact `[first_glyph.x, last_glyph.x + last_glyph.advance]` of `'p'..='y'` within `0.5` px and that every glyph inside the range carries `bg_color == palette.search_focus_match`.

---

### `fol-tpzq` (`R-09`, P2): Floating selection toolbar stays visible when selected text scrolls offscreen

#### Root cause

Four cooperating defects keep the floating selection toolbar pinned at the top of the viewport after the user scrolls past the selected block:

1. `FrameContext::record_selection_rect` ([render_list/mod.rs:179-195](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L179-L195)) unions every highlighted line rect inside `visible_blocks` (which extends `+180.0` px below the viewport at [render_list/mod.rs:463](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L463) and includes lines above `y = 0.0` of partially visible top blocks) without checking whether `rect.y + rect.height > 0.0 && rect.y < self.params.viewport_height`.
2. When the selected block scrolls completely offscreen, `ctx.selection_viewport_rect` stays `None` ([render_list/mod.rs:368](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L368)), and `ctx.caret_viewport_rect` stays at its dummy initial rectangle at the top of the viewport ([render_list/mod.rs:369-374](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L369-L374)):

```rust
        selection_viewport_rect: None,
        caret_viewport_rect: Rect {
            x: margin_x,
            y: top_pad,
            width: 2.0,
            height: frame_typo.font_size_px * frame_typo.line_height_mult,
        },
```

where

- `selection_viewport_rect` = union of visible selection line rectangles in pane-local logical pixels (`None` when the selected block did not render).
- `caret_viewport_rect` = active caret rectangle in pane-local logical pixels, initialized to `(margin_x, 20.0)` and written unconditionally into `shared_caret_rect` at [doc_widget/mod.rs:958-962](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L958-L962) even when `caret_visible` is `false`.

3. `FolioApp::active_selection_for_toolbar` ([selection_toolbar.rs:69-71](file:///home/alexis/Development/folio/crates/folio-ui/src/app/selection_toolbar.rs#L69-L71)) falls back unconditionally to that dummy `y = 20.0` caret rect and performs no viewport visibility check:

```rust
        let local_anchor = tab
            .last_selection_rect
            .unwrap_or_else(|| tab.current_caret_rect());
```

where

- `tab.last_selection_rect` = pane-local selection bounding rectangle from the last `FrameGeometryReady` event (`None` when offscreen or before first draw).
- `tab.current_caret_rect()` = the dummy `y = 20.0` caret rectangle stored in `shared_caret_rect` once the caret scrolls offscreen.

Then `view_selection_toolbar` ([selection_toolbar.rs:297-304](file:///home/alexis/Development/folio/crates/folio-ui/src/app/selection_toolbar.rs#L297-L304)) clamps `py` with `.max(info.min_window_y)` and `UnclampedPin::clamped(..., 8.0)`, pinning the toolbar near the top of the pane.

4. `LiveTabModel::apply_scroll_delta` ([pointer.rs:380-443](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/pointer.rs#L380-L443)) shifts `visible_images`, `visible_videos`, `visible_metadata`, `visible_blocks`, `visible_citations`, and `visible_links` by `-applied_dy`, but omits `self.last_selection_rect`, leaving the toolbar stationary during wheel scroll until `FrameGeometryReady` arrives.

#### Patch blueprint

1. In `FrameContext::record_selection_rect` ([render_list/mod.rs:179-195](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L179-L195)), ignore any selection line rectangle that does not intersect the visible canvas height (`rect.y + rect.height <= 0.0 || rect.y >= self.params.viewport_height`).
2. In `LiveTabModel::apply_scroll_delta` ([pointer.rs:411-413](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/pointer.rs#L411-L413)), also shift `self.last_selection_rect` by `-applied_dy` when `Some`.
3. In `FolioApp::active_selection_for_toolbar` ([selection_toolbar.rs:69-71](file:///home/alexis/Development/folio/crates/folio-ui/src/app/selection_toolbar.rs#L69-L71)):
   - If `tab.visible_blocks` is non-empty (meaning at least one draw pass has completed), require `let local_anchor = tab.last_selection_rect?;` and hide the toolbar (`return None`) if `local_anchor.y + local_anchor.height <= 0.0 || local_anchor.y >= tab.last_viewport_height`.
   - If `tab.visible_blocks` is empty (headless pre-draw tests such as [selection_toolbar.rs:63-88](file:///home/alexis/Development/folio/crates/folio-ui/tests/selection_toolbar.rs#L63-L88)), compute the selected block's Y span from `BlockSumTree` (`doc.block_y_offset(b_idx) + top_pad - tab.scroll_y`) and return `None` if that block does not intersect `[0.0, tab.last_viewport_height.max(120.0)]`, otherwise fall back to `tab.current_caret_rect()`.
4. Call `self.sync_selection_toolbar_on_change()` when `FrameGeometryReady` hides an offscreen selection so an open `SelectionLinkEditor` overlay closes cleanly when scrolled out of view.

---

## 2. GPU vs CPU rendering parity

### Overview of GPU and CPU pipelines

```mermaid
flowchart LR
    RL["render_list::build_document_frame\n(GpuQuad[] in physical px at scale_factor)"]
    RL --> GPU["wgpu_doc.rs\nDocumentPrimitive::prepare/draw"]
    RL --> CPU["cpu_doc/mod.rs\ndraw_document_cpu (32px strip cache)"]
    WGSL["document.wgsl"] --> GPU
    WGSL --> TRANS["wgsl_to_rust.rs (Naga -> Rust)"] --> CPU
    GPU --> SWAP["wgpu Swapchain\n(Bgra8UnormSrgb, linear hardware blend,\nunrounded viewport_px, no epoch check)"]
    CPU --> SKIA["iced_tiny_skia\n(target_is_srgb=0, sRGB premul blend,\nrounded phys_w/phys_h, nearest stretch)"]
```

### `R-04` (P1): GPU glyph atlas corruption after `GlyphAtlas::clear()` and mid-frame clears

`GlyphAtlas::clear()` ([atlas.rs:191-197](file:///home/alexis/Development/folio/crates/folio-typo/src/atlas.rs#L191-L197)) zeroes the CPU pixel buffer, clears `self.dirty`, and increments `self.epoch`. On the GPU side, `DocumentPipeline::upload_dirty_atlas` ([wgpu_doc.rs:232-269](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L232-L269)) tracks only a one-shot `uploaded_full_once: bool`:

```rust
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
            queue.write_texture(..., atlas.pixels(), ...);
            self.uploaded_full_once = true;
            return;
        }
        let dirty = atlas.take_dirty_regions();
        let pixels = atlas.pixels();
        for rect in dirty {
            upload_dirty_rect(queue, &self.atlas_texture, pixels, aw, rect);
        }
    }
```

where

- `self.uploaded_full_once` = flag that becomes `true` after the very first upload and never resets when `atlas.epoch()` increments.
- `DocumentPrimitive::atlas_generation` ([wgpu_doc.rs:37](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L37), [doc_widget/mod.rs:1033](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L1033)) = hardcoded `0` and never read.

After an atlas overflow triggers `clear()`, GPU keeps stale pre-clear glyph pixels everywhere outside the newly dirtied rects, whereas `cpu_doc` reads the zeroed `AtlasSnapshot` directly. In addition, `emit_static_block_quads` ([prose.rs:556-570](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/prose.rs#L556-L570)) retries a single static block if `atlas.epoch()` bumps mid-block, but neither `render_live_prose` ([prose.rs:496](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/prose.rs#L496)) nor `build_document_frame_from_snapshot` ([render_list/mod.rs:399-400](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L399-L400)) retries the frame when `atlas.epoch()` changes mid-frame. Earlier blocks in that frame keep stale UVs pointing to zeroed or overwritten glyphs on both GPU and CPU.

Fix: Store `uploaded_epoch: Option<u64>` on `DocumentPipeline` and trigger a full texture upload whenever `self.uploaded_epoch != Some(atlas.epoch())`. In `build_document_frame_from_snapshot`, check `atlas.epoch()` before and after `render_visible_blocks`; if it changed, rebuild the frame once so every quad in the frame belongs to the new epoch.

### `R-05` (P1): Linear-light vs gamma-space alpha blending and premultiplied vs straight alpha

`wgpu_doc.rs` sets `target_is_srgb = format.is_srgb()` ([wgpu_doc.rs:319](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L319)) and attaches `wgpu::BlendState::ALPHA_BLENDING` ([wgpu_doc.rs:214](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L214)). On sRGB swapchains (`Bgra8UnormSrgb`), `document.wgsl` converts `fg_color` (`kind == 0 | 3`, [document.wgsl:78-82](file:///home/alexis/Development/folio/crates/folio-ui/src/document.wgsl#L78-L82)) and color emoji texels (`kind == 4`, [document.wgsl:121-124](file:///home/alexis/Development/folio/crates/folio-ui/src/document.wgsl#L121-L124)) to linear light, and GPU hardware blends in linear light using straight alpha (`src.rgb * src.a + dst.rgb * (1 - src.a)`).

By contrast, `cpu_doc` hardcodes `target_is_srgb: 0` ([cpu_doc/mod.rs:275](file:///home/alexis/Development/folio/crates/folio-ui/src/cpu_doc/mod.rs#L275)) and composites with `blend_pixel` ([cpu_doc/mod.rs:990-1013](file:///home/alexis/Development/folio/crates/folio-ui/src/cpu_doc/mod.rs#L990-L1013)):

```rust
    let inv = 1.0 - a;
    let sr = src.x.clamp(0.0, 1.0) * 255.0;
    let sg = src.y.clamp(0.0, 1.0) * 255.0;
    let sb = src.z.clamp(0.0, 1.0) * 255.0;
    let da = f32::from(dst[3]) * (1.0 / 255.0);
    let out_a = ((a + da * inv).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    dst[r_i] = ((sr * a + f32::from(dst[r_i]) * inv + 0.5) as u8).min(out_a);
    dst[1] = ((sg * a + f32::from(dst[1]) * inv + 0.5) as u8).min(out_a);
    dst[b_i] = ((sb * a + f32::from(dst[b_i]) * inv + 0.5) as u8).min(out_a);
    dst[3] = out_a;
```

where

- `src` = straight sRGB `Vec4f` returned by `fs_main` when `target_is_srgb == 0`.
- `dst` = 4-byte BGRA/RGBA destination pixel in the cached strip buffer.
- `out_a` = blended output alpha in `0..=255`.

Three divergences follow:
1. All translucent overlays (`kind == 0` selection/landing pulse, `kind == 3` wavy underlines, `kind == 4` color emojis) blend in gamma-encoded sRGB on CPU versus linear light on GPU, producing visibly darker anti-aliased edges and shifted tints on translucent highlights.
2. When `bg_color.is_none()` (transparent strip), `blend_pixel` produces premultiplied output clamped to `out_a`, whereas GPU writes straight alpha (`dst[c]` is not premultiplied).
3. On `Non-sRGB` swapchains (`target_is_srgb == 0`), GPU and CPU match for `kind == 0 | 3 | 4`, while on `sRGB` swapchains (standard macOS Metal / Wayland Vulkan), only `kind == 1 | 2` glyphs perform linear-light blending on both backends.

Fix: In `cpu_doc/mod.rs::blend_pixel`, convert `src.rgb` and `dst.rgb` through a 256-entry `SRGB_TO_LINEAR` lookup table, blend in linear light, and convert back with `LINEAR_TO_SRGB` (keeping premultiplied encoding only when `bg_color.is_none()` for `iced_tiny_skia::blend_premul_pixel`).

### `R-06` (P1): Fractional HiDPI viewport uniforms and first-frame scale divergence

`DocumentPrimitive::prepare` ([wgpu_doc.rs:399-405](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L399-L405)) writes unrounded `[bounds.width * quad_scale, bounds.height * quad_scale]` into `Uniforms::viewport_px`. Iced's `wgpu` primitive viewport maps NDC `[-1, 1]` onto an integer physical scissor/viewport size, so at fractional DPI scales (such as `1.15`, `1.25`, `1.5`), a `0.5` physical pixel discrepancy in `viewport_px` introduces a subtle non-1:1 horizontal and vertical scale across the entire pane, slightly shifting glyph texel centers relative to physical pixels.

On CPU, `cpu_doc` rounds `phys_w = (bounds.width * scale).round()` and `phys_h = (bounds.height * scale).round()` ([cpu_doc/mod.rs:264-265,274](file:///home/alexis/Development/folio/crates/folio-ui/src/cpu_doc/mod.rs#L264-L265)), and `patches/iced_tiny_skia/src/engine.rs` ([engine.rs:458-459](file:///home/alexis/Development/folio/patches/iced_tiny_skia/src/engine.rs#L458-L459)) snaps pane origin with `.round()`. Furthermore, if `blit.source_scale != scale` on the first frame or across a DPI monitor move, `iced_tiny_skia` nearest-neighbor stretches the strip ([engine.rs:535-558](file:///home/alexis/Development/folio/patches/iced_tiny_skia/src/engine.rs#L535-L558)), while `wgpu_doc` rescales geometry smoothly in NDC (keeping sharp edges on rects and wavy underlines, though resampling glyphs at non-native scale).

Fix: Compute `viewport_px` in `wgpu_doc.rs` from the exact integer physical pixel dimensions matching Iced's `wgpu` viewport (`(bounds.width * actual_scale).round()`, `(bounds.height * actual_scale).round()`, scaled by `quad_scale / actual_scale` only on a mismatched-scale frame).

### `R-10` (P2): GPU `PaneGpuSlot` VRAM leak and hardcoded `2048x2048` atlas dimension check

- `DocumentPipeline::panes` ([wgpu_doc.rs:67,271-312](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L67)) inserts a `PaneGpuSlot` allocating `16_384 * 80 = 1,310,720` bytes (~1.31 MB) of GPU vertex buffer memory for each `pane_id`. Unlike `cpu_doc`'s `STALE_PANE_TICKS` + `retain_panes` eviction ([cpu_doc/mod.rs:250-252](file:///home/alexis/Development/folio/crates/folio-ui/src/cpu_doc/mod.rs#L250-L252), [document_ops.rs:148-150](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L148-L150)), `DocumentPipeline` never evicts closed panes.
- `DocumentPipeline::new` hardcodes `2048x2048` ([wgpu_doc.rs:317-318](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L317-L318)), and `upload_dirty_atlas` ([wgpu_doc.rs:237-239](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L237-L239)) returns silently if `atlas.dimensions() != (self.atlas_width, self.atlas_height)`, rendering invisible glyphs instead of recreating `atlas_texture` and pane bind groups.

Fix: Track `last_used_frame: u64` on `PaneGpuSlot` and evict panes unused for `> 64` frames. Recreate `atlas_texture`, `atlas_view`, and pane bind groups if `atlas.dimensions()` changes.

### `R-11` (P2): Wavy underline clipping and phase reset, undimmed color emojis, and overlapping glyph notches

1. Wavy underline vertical clipping ([document.wgsl:99-112](file:///home/alexis/Development/folio/crates/folio-ui/src/document.wgsl#L99-L112), [decorations.rs:108-117](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/decorations.rs#L108-L117)): At `scale = 1.0`, `h_phys = 3.6`, `half_stroke = 0.68`, `mid_y = 1.8`, and `amp = max((3.6 - 1.36 - 0.8) * 0.5, 0.75) = 0.75`. The outer anti-aliased edge of the wave crest reaches `mid_y + amp + half_stroke + 0.55 = 3.78 > 3.6` (and `-0.18 < 0.0` at the trough), clipping wave peaks flat against the quad top and bottom. Setting `h_phys = (4.5 * scale).max(4.5)` eliminates the clipping.
2. Wavy underline phase reset ([decorations.rs:114](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/decorations.rs#L114)): `uv_rect` always passes `u0 = 0.0`, resetting wave phase to `0` at every word span and wrapped line instead of advancing continuously in screen X (`x_phys.rem_euclid(period)`).
3. Undimmed color emojis ([document.wgsl:115-125](file:///home/alexis/Development/folio/crates/folio-ui/src/document.wgsl#L115-L125)): `kind == 4` multiplies `tex.a * in.fg_color.a` but never modulates color or desaturates toward `dimmed_ink` in Focus Dimming mode (where `dimmed_ink` lowers RGB contrast while keeping `a = 1.0`).
4. Opaque glyph overwrite notches ([document.wgsl:129-143](file:///home/alexis/Development/folio/crates/folio-ui/src/document.wgsl#L129-L143)): Because `kind == 1 | 2` outputs `alpha = 1.0` for all pixels with `cov > 0.002`, overlapping italic overhangs, tightly kerned pairs (`AV`, `To`), and math diacritics overwrite the preceding glyph's ink with `bg_color`. Using dual-source blending (`Src1Color`) for LCD subpixel glyphs and straight alpha for grayscale glyphs (`kind == 1`) eliminates both neighbor-notching and highlight-halo bugs at the root.

### `R-12` (P2): `cpu_doc` strip tiling desynchronizes on unclamped `scroll_y`

In `DocumentWidget::sync_frame_geometry_and_heights` ([doc_widget/mod.rs:953-956](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L953-L956)):

```rust
        let typewriter_target_scroll_y = (self.flags.is_typewriter_scroll()
            && (prepared.target_scroll_y - self.view.viewport.scroll_y).abs() > 0.01)
            .then_some(prepared.target_scroll_y);
        let drawn_scroll_y = typewriter_target_scroll_y.unwrap_or(self.view.viewport.scroll_y);
```

where

- `prepared.target_scroll_y` = the clamped `effective_scroll` ([render_list/mod.rs:436-441](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L436-L441)) actually used to position every quad in `prepared.quads`.
- `self.view.viewport.scroll_y` = the tab's raw scroll offset, which can temporarily exceed `max_scroll` after blocks shrink or delete.

When `typewriter_scroll` is `false` and `self.view.viewport.scroll_y > max_scroll`, `drawn_scroll_y` passes the unclamped `scroll_y` to `draw_document_cpu` ([doc_widget/mod.rs:927](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L927)). `cpu_doc` computes `scroll_y_phys` and strip indices from the unclamped value while quads sit at the clamped offset, invalidating cached strips on every frame until `scroll_y` is clamped elsewhere.

Fix: Pass `prepared.target_scroll_y` directly as `drawn_scroll_y`.

### `R-17` (P3): `wgsl_to_rust.rs` transpiler fragility and `cpu_doc` minor inefficiencies

1. `scan_block_calls` ([wgsl_to_rust.rs:182-194](file:///home/alexis/Development/folio/crates/folio-ui/wgsl_to_rust.rs#L182-L194)) recurses only into `Block` and `If`, omitting `Statement::Switch` and `Statement::Loop`. Any future WGSL helper call placed inside a `switch` or `loop` will be dropped by `collect_reachable_callees` and fail to compile generated Rust.
2. `emit_image_sample` ([wgsl_to_rust.rs:689-691](file:///home/alexis/Development/folio/crates/folio-ui/wgsl_to_rust.rs#L689-L691)) hardcodes `.sample_nearest({uv})` without inspecting the sampler descriptor. This matches today only because `wgpu_doc.rs:116-117` uses `FilterMode::Nearest`. Document or assert this coupling in `build.rs` or support linear filtering when needed.
3. `cpu_doc/mod.rs:334-344` calls `pane_cache.strips.insert(...)` for every slot on every frame, even cache-hit strips that were already updated in `plan_frame_strips` ([cpu_doc/mod.rs:411-422](file:///home/alexis/Development/folio/crates/folio-ui/src/cpu_doc/mod.rs#L411-L422)). Track `was_cached: bool` on `FrameStripSlot` and insert only newly rasterized strips.
4. `rasterize_one_quad` ([cpu_doc/mod.rs:888-891](file:///home/alexis/Development/folio/crates/folio-ui/src/cpu_doc/mod.rs#L888-L891)) reconstructs `qx0, qy0, qx1, qy1` via an NDC round-trip through `vs_main`, while `rasterize_glyph_quad_fast` ([cpu_doc/mod.rs:826-855](file:///home/alexis/Development/folio/crates/folio-ui/src/cpu_doc/mod.rs#L826-L855)) reads `q.pos_size` directly, allowing 1-ULP rounding differences on quad boundary clips.

---

## 3. Hit-testing, caret geometry, selection, drag, and block-local caching

### `R-07` (P1): `apply_drag_move` edge auto-scroll hit-tests stale `visible_blocks`

In `apply_drag_move` ([pointer.rs:212-230](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/pointer.rs#L212-L230)):

```rust
        // Gentle edge auto-scroll when dragging past top/bottom of viewport.
        if local_y < 16.0 {
            tab.scroll_y = (tab.scroll_y - 24.0).max(0.0);
        } else if local_y > viewport_height - 16.0 {
            let max_s = (doc.total_height() - f64::from(viewport_height) + 200.0).max(0.0);
            tab.scroll_y = (tab.scroll_y + 24.0).min(max_s);
        }

        let pos = hit_test_pos_in_tab(
            env.services,
            env.typo,
            doc,
            tab,
            HitTestPoint {
                local_x,
                local_y: local_y.clamp(0.0, viewport_height),
                viewport_width,
            },
        );
```

where

- `tab.scroll_y` = document vertical scroll offset (logical pixels), modified directly without shifting `tab.visible_blocks`.
- `hit_test_pos_in_tab` = resolves pointer `(local_x, local_y)` by searching `tab.visible_blocks` first before falling back to `BlockSumTree`.

Because `tab.visible_blocks` still holds pre-scroll Y coordinates, the hit test selects the block that was previously at the edge rather than the newly revealed block.

Fix: Replace the raw `tab.scroll_y` assignments with `tab.apply_scroll_delta(doc, -24.0, viewport_height)` and `tab.apply_scroll_delta(doc, 24.0, viewport_height)`.

### `R-13` (P2): Vertical caret X jump, Dual Dialogue drop target, and repeated Shift+click anchor loss

1. Block-local X used for cross-block vertical navigation ([geometry.rs:257-293](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/geometry.rs#L257-L293)):

```rust
    let disp_cur = proj.raw_to_display(cur.offset);
    let caret_local = laid.caret_rect_for_display_byte(disp_cur);
    let pref_x = *tab.preferred_visual_x.get_or_insert(caret_local.x);
    ...
    let disp_target = next_laid.display_byte_on_edge_line(from_top, pref_x);
```

where

- `caret_local.x` = horizontal caret offset relative to the current block's text origin (excluding `cur_geom.origin_x`).
- `pref_x` = stored sticky X column in `tab.preferred_visual_x`, passed directly into `next_laid` even when `next_geom.origin_x != cur_geom.origin_x`.

Crossing between blocks with different horizontal origins (`Text`, `Quote` `+18 px`, `BulletItem` `+22 px`, `NumberedItem` `+26 px`, `Callout` `+14 px`, or screenplay `Character` / `Dialogue` / `Action` / Dual Dialogue columns) jumps the caret horizontally by the difference in indents.

Fix: Store viewport-space X (`cur_geom.origin_x + caret_local.x`) in `tab.preferred_visual_x`, and subtract `cur_geom.origin_x` or `next_geom.origin_x` before calling `move_vertical_visual` or `display_byte_on_edge_line`.

2. Dual Dialogue ignored in `compute_block_drop_target` ([doc_widget/mod.rs:354-367](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L354-L367)): `compute_block_drop_target` takes only `local_y` (not `local_x`) and returns the first `VisibleBlockRect` whose `mid_y > local_y`. Because Dual Dialogue places left and right columns at overlapping Y ranges, dragging onto the lower half of the right column can target an earlier left-column block, and dragging below the pair computes `last.y + last.height` from whichever column ended last in `visible_blocks` (which may be shorter than the left column).

Fix: Group Dual Dialogue pairs into one visual row span `(pair_top_y, pair_bottom_y)` (or reject drops inside a pair by snapping above `left_range.start` or below `right_range.end`).

3. Repeated Shift+click across blocks loses the original anchor ([pointer.rs:104,135-143,446-452](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/pointer.rs#L104)): `select_block_range` calls `tab.session.clear_selection()` and sets `tab.session.cursor = DocPos::new(target_block, 0)`. On a second Shift+click to extend or adjust the multi-block range, line 104 clears `tab.selected_blocks`, and line 137 computes `anchor = tab.session.mark.unwrap_or(tab.session.cursor)`, re-anchoring on the previous click target instead of the original starting block.

Fix: Store `block_selection_anchor: Option<usize>` on `LiveTabModel`, preserve it while Shift is held, and clear it on non-Shift clicks or edits.

### `R-14` (P2): Stale `ParagraphLayoutEngine` caches on `SystemFontsReady`, unverified `BlockCacheKey` hash, and Callout cache bypass

1. Missing `ParagraphLayoutEngine` invalidation on `SystemFontsReady` ([update.rs:509-515](file:///home/alexis/Development/folio/crates/folio-ui/src/app/update.rs#L509-L515)):

```rust
            WorkerEvent::SystemFontsReady => {
                self.services.block_cache.clear();
                if let Ok(mut cpu) = self.services.cpu_doc_cache.lock() {
                    cpu.retain_panes(|_| false);
                }
                Task::none()
            }
```

where

- `self.services.block_cache` = the shared progressive block cache (cleared).
- `self.services.layout` (`ParagraphLayoutEngine`, [layout.rs:340-347](file:///home/alexis/Development/folio/crates/folio-typo/src/layout.rs#L340-L347)) = holds `para_cache` (512 shaped paragraphs), `blob_cache`, and `optical_cache` (NOT cleared).

After system fonts finish loading, `block_cache.clear()` forces a miss, but `layout_projection_cached` immediately hits `para_cache` and hands back fallback-font `PositionedParagraph` layouts with stale glyph IDs and metrics for every previously laid-out block (including active blocks, code blocks, and tables).

Fix: Add `ParagraphLayoutEngine::clear_caches(&mut self)` clearing `para_cache`, `blob_cache`, and `optical_cache`, and call it inside `WorkerEvent::SystemFontsReady` (along with clearing `self.services.atlas` and re-submitting `HeightConvergenceWorker` with `ConvergenceScope::AllBlocks`).

2. Unverified 64-bit `config_hash` in `BlockCacheKey` ([block_cache.rs:152-168](file:///home/alexis/Development/folio/crates/folio-typo/src/block_cache.rs#L152-L168)): `BlockCacheKey` stores only `config_hash: u64` without storing or comparing `TypographyConfig` on lookup (unlike `ParagraphLayoutEngine::para_cache` at [layout.rs:396-400](file:///home/alexis/Development/folio/crates/folio-typo/src/layout.rs#L396-L400)). A 64-bit hash collision would silently serve a mis-shaped paragraph. Also, `hash_projection_key` ([layout.rs:1398-1418](file:///home/alexis/Development/folio/crates/folio-typo/src/layout.rs#L1398-L1418)) omits `r.style.is_underline()` and `r.style.is_entity_tag()`, increasing collision rate.

3. `BlockData::Callout` bypasses `Full` quad caching on every frame ([render_list/mod.rs:1096](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L1096), [render_list/prose.rs:136](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/prose.rs#L136)): `render_callout_block` always sets `bg_override: Some(colors.surface_tint)`, while `render_prose_block` enters `render_cached_static_prose` only when `spec.bg_override.is_none()`. Every visible Callout therefore re-projects and re-emits live quads every frame. Adding `callout_kind: Option<CalloutKind>` to `BlockQuadStyleKey` enables full caching for inactive Callouts.

---

## 4. Video playback lifecycle, FFmpeg error handling, clipping, and memory (`video_player.rs`)

### `R-01` (P0): UI-thread stall / deadlock in `ActiveStream::stop_and_cleanup()`

In `crates/folio-ui/src/video_player.rs` ([video_player.rs:221-239](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L221-L239) and [454-507](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L454-L507)):

```rust
struct ActiveStream {
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<StreamShared>>,
    audio_child: Option<Child>,
    worker: Option<JoinHandle<()>>,
}

impl ActiveStream {
    fn stop_and_cleanup(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(mut audio) = self.audio_child.take() {
            let _ = audio.kill();
            let _ = audio.wait();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}
```

where

- `self.stop` = atomic flag read by `run_video_decode_loop` only at the top of its `loop` ([video_player.rs:486](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L486)), never while blocked inside `stdout.read_exact(&mut buf)` ([video_player.rs:490](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L490)).
- `self.worker` = `JoinHandle` joined synchronously on the UI thread inside `pause()`, `seek()`, `toggle_mute()`, `on_active_document_changed()`, and `Drop`.

Because `ActiveStream` does not hold the `ffmpeg` `Child` handle, `stop_and_cleanup()` cannot kill `ffmpeg`. The UI thread blocks in `handle.join()` until `ffmpeg -re` emits the next real-time frame (up to `1.0 s` on low-FPS videos) or hangs permanently if `ffmpeg` stalls on a corrupt container, remote URL, or broken codec.

Fix: Spawn the `ffmpeg` `Child` in `restart_stream_at`, store `video_child: Option<Child>` (or `Arc<Mutex<Option<Child>>>`) on `ActiveStream`, and call `child.kill()` before `handle.join()` so `stdout.read_exact` immediately wakes with EOF/BrokenPipe. Better yet, move `kill()` + `wait()` + `join()` onto a tiny cleanup thread or non-blocking reaper so the UI thread never blocks on subprocess teardown.

### `R-08` (P1): Synchronous UI-thread `ffprobe`/`ffmpeg` calls and leaked `(pane_id, block_idx)` video sessions

1. Synchronous UI-thread subprocesses:
   - `ensure_video_loaded` ([video_ops.rs:59-75](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L59-L75)) calls `probe_and_decode_poster` ([video_player.rs:142-176](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L142-L176)) synchronously on the UI thread during document open (`ensure_document_images_loaded`) and scroll (`ensure_visible_images_loaded`), launching both `ffprobe` and `ffmpeg` inline and freezing input for hundreds of milliseconds per video.
   - `VideoPlaybackSession::seek` ([video_player.rs:343-355](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L343-L355)) spawns and waits for `ffmpeg` synchronously on the UI thread for every `0.05 s` slider drag event while paused.
2. Orphaned video sessions and audio leaks:
   - `video_players` is keyed by `(PaneId, usize)` ([app_state.rs:149](file:///home/alexis/Development/folio/crates/folio-ui/src/app/app_state.rs#L149), [video_ops.rs:100](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L100)).
   - `prune_orphaned_tab_models` ([document_ops.rs:146-179](file:///home/alexis/Development/folio/crates/folio-ui/src/app/document_ops.rs#L146-L179)) never prunes `self.media.video_players`. Closing a split pane or tab leaves the `VideoPlaybackSession` alive; if playing, `ffplay` audio and `ffmpeg` decoding continue in the background until app exit.
   - Inserting or deleting any block above a playing video shifts `block_idx`, stranding the playing session under the old key so the user loses all play/pause/mute controls for it.
   - Scrolling a playing video offscreen never pauses it, leaving `ffplay` audio playing and `ffmpeg` decoding 62 MB/s for an invisible block.

Fix: Key sessions by `(PaneId, DocId, block_id: u64)`, move poster probing and paused seeks to a background worker publishing via `WorkerEvent`, prune `video_players` inside `prune_orphaned_tab_models` and on block deletion, and pause sessions whose `block_id` leaves `visible_videos`.

### `R-15` (P2): Flag injection, silent error masking, unclipped overlay pointer input, and `62 MB/s` frame churn

1. CLI flag injection ([video_player.rs:156,406](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L156)): `ffprobe` (line 156) and `ffplay` (line 406) pass `path` directly as a positional argument without `-i` (for `ffprobe`/`ffplay`) or `--`. A relative path starting with `-` (such as `-clip.mp4`) is parsed as an option flag. Pass `"-i"` before `path` (or prefix relative filenames starting with `-` with `./`).
2. Masked decoder and thread failures ([video_player.rs:375-382,425-437,467-481](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L375-L382)):
   - If `ffmpeg` fails to spawn or errors mid-stream, `run_video_decode_loop` sets `s.finished = true`, which causes `poll_latest_frame` to jump `position_secs` to `duration_secs` and silently pretend playback reached EOF instead of surfacing an error state.
   - If `thread::Builder::spawn` fails (`worker == None`), `self.playing` stays `true`, `audio_child` (`ffplay`) keeps playing audio, `finished` never flips, and the `33 ms` `VideoPlayerAction::Tick` timer stays active forever.
   - `ffplay` and `ffmpeg -re` run as independent processes with no shared clock, causing A/V drift on long videos, and `ffplay` spawn failure is ignored silently (`spawn().ok()`).
3. Unclipped pointer events in `UnclampedPin` ([doc_widget/mod.rs:1286-1335](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L1286-L1335)): `UnclampedPin::draw` clips visually via `renderer.with_layer(clip, ...)`, but `UnclampedPin::update` and `mouse_interaction` pass the unclipped `cursor` to children while only changing `viewport` to `&clip`. Standard Iced widgets (`mouse_area`, `button`, `slider`) test `cursor.is_over(layout.bounds())` and ignore `viewport`. A video overlay scrolled partially above the top pane seam (`y < 0`) or below the bottom of the pane therefore intercepts clicks and hover events outside the pane bounds. Fix: pass `cursor.position_over(clip).map_or(mouse::Cursor::Unavailable, mouse::Cursor::Available)` to child `update` and `mouse_interaction`.
4. Memory churn and unbounded poster cache:
   - `run_video_decode_loop` ([video_player.rs:489](file:///home/alexis/Development/folio/crates/folio-ui/src/video_player.rs#L489)) allocates `vec![0u8; frame_bytes]` (up to `960 * 540 * 4 = 2.07 MB`) on every decoded frame (`62.2 MB/s` at 30 fps) instead of recycling two scratch buffers through `StreamShared`.
   - `self.media.video_cache` ([video_ops.rs:71](file:///home/alexis/Development/folio/crates/folio-ui/src/app/video_ops.rs#L71)) grows without bound and never evicts posters for closed documents.

---

## 5. Performance hot paths (`render_list/` and `doc_widget/`)

### `R-16` (P2): Per-frame allocations, `O(L)` loops, and redundant GPU uploads

1. Full `image_dimensions` `HashMap` cloned on every `draw()` call ([doc_widget/mod.rs:823-828](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L823-L828)):

```rust
        let img_dims_guard = self.services.image_dimensions.load();
        let image_dimensions = if img_dims_guard.is_empty() {
            HashMap::new()
        } else {
            (**img_dims_guard).clone()
        };
```

where

- `self.services.image_dimensions` = `ArcSwap<HashMap<String, (u32, u32)>>` storing natural pixel dimensions for every loaded image and video.

Cloning the entire map on every 60/120 Hz draw pass (typing, scrolling, caret glide) allocates every path `String` and bucket array repeatedly. Change `DocumentFrameParams::image_dimensions` ([frame_types.rs:414](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/frame_types.rs#L414)) to `Arc<HashMap<String, (u32, u32)>>` (or borrow via `FrameRenderResources`) for `O(1)` cloning.

2. Per-frame `EntityFocusMatcher` Aho-Corasick build ([render_list/mod.rs:376-381](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L376-L381), [entity_index/matcher.rs:326-379](file:///home/alexis/Development/folio/crates/folio-core/src/entity_index/matcher.rs#L326-L379)): Whenever `FocusFilter::Entity { canonical_name }` is active, `build_document_frame_from_snapshot` calls `EntityFocusMatcher::from_snapshot(doc, canonical_name)` on every draw call (and `screenplay::block_matches_focus_filter` at [render_list/screenplay.rs:40](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/screenplay.rs#L40) rebuilds it per block if called directly). Building `EntityDictionary` constructs an Aho-Corasick automaton on every frame. Cache `Arc<EntityFocusMatcher>` in `SharedRenderServices` keyed by `(doc_id, metadata_generation, canonical_name)`.

3. `O(L)` backward walk per visible numbered list item ([document/mod.rs:378-391](file:///home/alexis/Development/folio/crates/folio-core/src/document/mod.rs#L378-L391), [render_list/mod.rs:1168](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L1168)): `doc.numbered_ordinal(block_idx)` walks backward through `BlockSumTree` one `O(log B)` `block(i - 1)` lookup at a time to the start of the contiguous numbered list for every visible item. In a 10,000-item numbered list scrolled near the end, rendering 30 visible items performs `30 * 10,000 = 300,000` tree lookups per frame on the UI thread, violating Folio's `O(viewport)` rule. Fix: track the current list ordinal across consecutive `NumberedItem` blocks inside `render_visible_blocks` (calling `numbered_ordinal` at most once for the first visible item) and add a `numbered_run_tail` summary or reverse tree iterator to `BlockSumTree`.

4. Uncached per-frame shaping and deep `PositionedParagraph` clones inside `render_list`:
   - `render_gfm_table` ([blocks.rs:533-590](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/blocks.rs#L533-L590)): every cell allocates `format!("**{}**", ...)`, `BlockData::text`, and a fresh `DisplayProjection` every frame, bypassing `SharedBlockCache`.
   - `render_numbered_block` ([render_list/mod.rs:1174](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/mod.rs#L1174)), empty LaTeX placeholder ([blocks.rs:207](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/blocks.rs#L207)), `emit_active_word_ghost` ([decorations.rs:439](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/decorations.rs#L439)), and screenplay page-break labels ([screenplay.rs:445](file:///home/alexis/Development/folio/crates/folio-ui/src/render_list/screenplay.rs#L445)) call `layout_plain` or `layout_projection` (which deep-clones the entire `PositionedParagraph` out of `para_cache`) instead of `layout_plain_cached` / `layout_projection_cached`.

5. Redundant GPU uploads and staging allocations ([wgpu_doc.rs:350,428-431](file:///home/alexis/Development/folio/crates/folio-ui/src/wgpu_doc.rs#L350)):
   - `upload_dirty_rect` allocates a fresh `Vec<u8>` staging buffer for every dirty glyph rectangle instead of reusing a scratch `Vec<u8>` on `DocumentPipeline`.
   - `DocumentPrimitive::prepare` calls `queue.write_buffer(&slot.instance_buffer, ...)` for the entire `self.quads` slice on every redraw (for example when chrome hovers or cursor blinks in another pane) without comparing a quad buffer generation or `Arc::ptr_eq` / fingerprint.
   - `DocumentWidget::sync_frame_geometry_and_heights` ([doc_widget/mod.rs:969-975](file:///home/alexis/Development/folio/crates/folio-ui/src/doc_widget/mod.rs#L969-L975)) element-wise compares six `Vec`s on every draw call even when nothing scrolled or edited.
