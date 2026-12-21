//! Paragraph shaping and layout engine combining Parley, HarfRust, Knuth-Plass,
//! Liang hyphenation, and optical hanging punctuation.

mod edit_stable;

use crate::atlas::blob_font_id;
use crate::block_cache::hash_typography_config;
use crate::fonts::{ArticleFont, FontLibrary};
use crate::good_rag::{RagInputs, RagParagraph, break_lines_good_rag, rag_break_cost};
use crate::knuth_plass::{
    AlignmentMode, HeadingAlignment, KpColumn, KpItem, KpScratch,
    break_lines_knuth_plass_with_indent_scratch, hyphenate_word_en_us,
};
use crate::layout_assemble::{HardLineContext, position_broken_line};
use crate::math::MathLayoutEngine;
use crate::optical_margin::{OpticalFaceRef, OpticalMarginCache};
use folio_core::{DisplayProjection, InlineObject, RunStyle, StyledRun};
use parley::setting::Tag;
use parley::{
    FontFamily, FontFeature, FontFeatures, FontStyle, FontWeight, GenericFamily, InlineBox, Layout,
    StyleProperty, VerticalAlign,
};
use skrifa::{
    MetadataProvider,
    instance::{LocationRef, NormalizedCoord, Size as SkrifaSize},
};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

/// Default font slant for unstyled runs inside a prose block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BaseFontSlant {
    #[default]
    Normal,
    Italic,
}

/// User-facing typography configuration controlling font family, measure, alignment,
/// and OpenType features.
#[derive(Debug, Clone, PartialEq)]
pub struct TypographyConfig {
    pub article_font: ArticleFont,
    pub font_size_px: f32,
    pub line_height_mult: f32,
    pub measure_px: f32,
    pub alignment: AlignmentMode,
    pub heading_alignment: HeadingAlignment,
    pub base_slant: BaseFontSlant,
    pub enable_ligatures: bool,
    pub enable_hyphenation: bool,
    pub enable_hanging_punctuation: bool,
    pub hanging_indent_px: f32,
    pub display_scale: f32,
}

impl Default for TypographyConfig {
    fn default() -> Self {
        Self {
            article_font: ArticleFont::IaWriterQuattro,
            font_size_px: 18.0,
            line_height_mult: 1.65,
            measure_px: 680.0,
            alignment: AlignmentMode::Justified,
            heading_alignment: HeadingAlignment::Left,
            base_slant: BaseFontSlant::Normal,
            enable_ligatures: true,
            enable_hyphenation: true,
            enable_hanging_punctuation: true,
            hanging_indent_px: 0.0,
            display_scale: 1.0,
        }
    }
}

/// Axis-aligned rectangle in logical pixels relative to the top-left of a paragraph.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Stack-stored normalized variable-font axis coordinates (up to 4 axes, zero heap allocation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct VarCoords {
    coords: [i16; 4],
    len: u8,
}

impl VarCoords {
    pub fn as_slice(&self) -> &[i16] {
        &self.coords[..self.len as usize]
    }
}

impl FromIterator<i16> for VarCoords {
    fn from_iter<T: IntoIterator<Item = i16>>(iter: T) -> Self {
        let mut out = Self::default();
        for val in iter.into_iter().take(4) {
            out.coords[out.len as usize] = val;
            out.len += 1;
        }
        out
    }
}

/// One positioned glyph ready to upload into the GPU glyph atlas and draw.
#[derive(Debug, Clone)]
pub struct PositionedGlyph {
    pub font_data: fontique::Blob<u8>,
    pub font_index: u32,
    pub font_size: f32,
    pub normalized_coords: VarCoords,
    pub glyph_id: u32,
    pub x: f32,
    pub y: f32,
    pub advance: f32,
    pub style: RunStyle,
    pub display_byte_range: Range<usize>,
}

impl PositionedGlyph {
    /// Non-zero stable font identifier derived from the underlying zero-copy `fontique::Blob`.
    pub fn font_id(&self) -> u64 {
        blob_font_id(&self.font_data)
    }
}

/// Positioned inline math or image placeholder box.
#[derive(Debug, Clone)]
pub struct PositionedInlineObject {
    pub rect: Rect,
    pub baseline_y: f32,
    pub object: InlineObject,
    pub display_byte_range: Range<usize>,
}

/// Horizontal caret and selection span for one glyph, whitespace gap, or inline object.
#[derive(Debug, Clone, PartialEq)]
pub struct CaretSpan {
    pub x_start: f32,
    pub x_end: f32,
    pub display_byte_range: Range<usize>,
    pub is_rtl: bool,
}

/// One laid-out visual line within a paragraph.
#[derive(Debug, Clone)]
pub struct PositionedLine {
    pub y_top: f32,
    pub baseline_y: f32,
    pub line_height: f32,
    pub x_origin: f32,
    pub width: f32,
    pub left_hang_px: f32,
    pub right_hang_px: f32,
    pub ends_with_hyphen: bool,
    pub display_byte_range: Range<usize>,
    pub glyphs: Vec<PositionedGlyph>,
    pub inline_boxes: Vec<PositionedInlineObject>,
    /// Ordered visual spans covering every glyph, justified space, leading/trailing space,
    /// and inline object on this line. Drives caret placement, hit-testing, and selection.
    pub caret_spans: Vec<CaretSpan>,
}

/// Complete laid-out geometry for one Markdown block.
#[derive(Debug, Clone)]
pub struct PositionedParagraph {
    pub lines: Vec<PositionedLine>,
    pub total_height: f32,
    pub paragraph_gap_px: f32,
}

impl PositionedParagraph {
    /// Returns the visual line index containing `display_byte`.
    pub fn line_index_for_display_byte(&self, display_byte: usize) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        for (idx, line) in self.lines.iter().enumerate() {
            if idx + 1 < self.lines.len()
                && display_byte >= self.lines[idx + 1].display_byte_range.start
            {
                continue;
            }
            if display_byte <= line.display_byte_range.end {
                return idx;
            }
        }
        self.lines.len() - 1
    }

    /// Returns the caret bounding rectangle for `display_byte` in paragraph-local pixels.
    pub fn caret_rect_for_display_byte(&self, display_byte: usize) -> Rect {
        if self.lines.is_empty() {
            return Rect {
                x: 0.0,
                y: 0.0,
                width: 2.0,
                height: self.total_height.max(20.0),
            };
        }

        let line_idx = self.line_index_for_display_byte(display_byte);
        let chosen_line = &self.lines[line_idx];
        let caret_x = crate::layout_breaks::caret_x_on_line(chosen_line, display_byte);

        Rect {
            x: caret_x.max(0.0),
            y: chosen_line.y_top,
            width: 2.0,
            height: chosen_line.line_height.max(18.0),
        }
    }

    /// Maps a paragraph-local pointer `(x, y)` to the nearest `display_byte`.
    pub fn display_byte_at_point(&self, x: f32, y: f32) -> usize {
        if self.lines.is_empty() {
            return 0;
        }

        let mut chosen_idx = self.lines.len() - 1;
        if y < self.lines[0].y_top {
            chosen_idx = 0;
        } else {
            for (idx, line) in self.lines.iter().enumerate() {
                if y < line.y_top + line.line_height {
                    chosen_idx = idx;
                    break;
                }
            }
        }

        let chosen = &self.lines[chosen_idx];
        let byte = crate::layout_breaks::display_byte_on_line(chosen, x);
        // When clicking past the trailing edge of a wrapped line that ends with a consumed
        // wrap space, keep the caret at the visual end of that line rather than jumping
        // onto byte 0 of the next visual line.
        if chosen_idx + 1 < self.lines.len()
            && byte == self.lines[chosen_idx + 1].display_byte_range.start
            && let Some(wrap_span) = chosen
                .caret_spans
                .iter()
                .find(|s| s.display_byte_range.end == byte && s.display_byte_range.start < byte)
        {
            return wrap_span.display_byte_range.start;
        }
        byte
    }

    /// Steps one or more visual wrapped lines within this paragraph while preserving `preferred_x`.
    /// Returns `None` when stepping past the first or last visual line so the caller crosses blocks.
    pub fn move_vertical_visual(
        &self,
        display_byte: usize,
        delta_lines: isize,
        preferred_x: f32,
    ) -> Option<usize> {
        if self.lines.is_empty() {
            return None;
        }
        let cur_idx = self.line_index_for_display_byte(display_byte) as isize;
        let next_idx = cur_idx + delta_lines;
        if next_idx < 0 || next_idx >= self.lines.len() as isize {
            return None;
        }
        Some(crate::layout_breaks::display_byte_on_line(
            &self.lines[next_idx as usize],
            preferred_x,
        ))
    }

    /// Maps `preferred_x` onto either the first (`from_top == true`) or last visual line.
    pub fn display_byte_on_edge_line(&self, from_top: bool, preferred_x: f32) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let line = if from_top {
            &self.lines[0]
        } else {
            &self.lines[self.lines.len() - 1]
        };
        crate::layout_breaks::display_byte_on_line(line, preferred_x)
    }
}

/// Per-run shared font metadata stored once per Parley run instead of cloned per cluster.
pub(crate) struct RunFont {
    pub(crate) font_data: fontique::Blob<u8>,
    pub(crate) font_index: u32,
    pub(crate) font_size: f32,
    pub(crate) normalized_coords: VarCoords,
}

/// Internal shaped cluster extracted from Parley/HarfRust before Knuth-Plass breaking.
#[derive(Debug, Clone)]
pub(crate) struct ShapedAtom {
    pub(crate) byte_range: Range<usize>,
    pub(crate) advance: f32,
    pub(crate) is_space: bool,
    pub(crate) is_newline: bool,
    pub(crate) run_font_idx: u32,
    pub(crate) style: RunStyle,
    pub(crate) glyph_range: Range<u32>,
    pub(crate) inline_obj_idx: Option<u32>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RawGlyph {
    pub(crate) id: u32,
    pub(crate) x_offset: f32,
    pub(crate) y_offset: f32,
    pub(crate) advance: f32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct BoxPayload {
    pub(crate) atom_start: u32,
    pub(crate) atom_end: u32,
}

pub(crate) type InlineObjPlacement = (usize, InlineObject, f32, f32);

type HyphenCacheKey = (u64, u32, u32, VarCoords);
type HyphenGlyphMetrics = (u32, f32);

#[derive(Default)]
pub(crate) struct HyphenMetricsCache {
    entries: HashMap<HyphenCacheKey, Option<HyphenGlyphMetrics>>,
}

impl HyphenMetricsCache {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(crate) fn lookup(&mut self, rf: &RunFont) -> Option<(u32, f32)> {
        let key = (
            blob_font_id(&rf.font_data),
            rf.font_index,
            rf.font_size.to_bits(),
            rf.normalized_coords,
        );
        *self.entries.entry(key).or_insert_with(|| {
            lookup_hyphen_glyph(
                rf.font_data.data(),
                rf.font_index,
                rf.font_size,
                rf.normalized_coords.as_slice(),
            )
        })
    }
}

#[derive(Default)]
struct LayoutScratch {
    sub_runs: Vec<StyledRun>,
    inline_objs: Vec<InlineObjPlacement>,
    run_fonts: Vec<RunFont>,
    raw_glyphs: Vec<RawGlyph>,
    atoms: Vec<ShapedAtom>,
    kp_items: Vec<KpItem<BoxPayload>>,
    glue_ranges: Vec<Option<Range<usize>>>,
    word_splits: Vec<(usize, f32)>,
    kp_scratch: KpScratch,
    forced_items: Vec<usize>,
    rag_break_cost: Vec<f32>,
    rag_track_units: Vec<f32>,
}

struct CachedParagraph {
    display_text: String,
    runs: Vec<StyledRun>,
    config: TypographyConfig,
    layout: Arc<PositionedParagraph>,
    last_used: u64,
}

const PARA_CACHE_LIMIT: usize = 512;

/// Stateful paragraph shaper reusing Parley's `LayoutContext` and Knuth-Plass scratch buffers
/// across blocks.
pub struct ParagraphLayoutEngine {
    fonts: FontLibrary,
    math: Option<MathLayoutEngine>,
    layout_cx: parley::LayoutContext<RunStyle>,
    /// Per-face optical margin profiles derived once from OpenType metrics via `skrifa`.
    optical_cache: OpticalMarginCache,
    /// Cached hyphen glyph ID and variable-font advance width per `(font_id, index, size, coords)`.
    hyphen_cache: HyphenMetricsCache,
    /// Reusable per-hard-line shaping and Knuth-Plass scratch buffers.
    scratch: LayoutScratch,
    /// LRU-evicted memoization cache of shaped paragraphs so active-block cursor moves and
    /// repeated snippets skip re-shaping unchanged `(display_text, runs, config)` tuples.
    para_cache: HashMap<u64, CachedParagraph>,
    cache_clock: u64,
    /// Last observed `FontLibrary::font_epoch()`; mismatches automatically clear cached layouts.
    seen_font_epoch: u64,
    /// Per-document previous layout of the block being edited, for edit-stable reflow.
    stable_slots: Vec<edit_stable::StableSlot>,
}

impl ParagraphLayoutEngine {
    pub fn new(fonts: FontLibrary) -> Self {
        let seen_font_epoch = fonts.font_epoch();
        let math = fonts
            .math_font_data
            .as_ref()
            .map(|d| MathLayoutEngine::new(Arc::clone(d), 0));
        Self {
            fonts,
            math,
            layout_cx: parley::LayoutContext::new(),
            optical_cache: OpticalMarginCache::new(),
            hyphen_cache: HyphenMetricsCache::default(),
            scratch: LayoutScratch::default(),
            para_cache: HashMap::new(),
            cache_clock: 0,
            seen_font_epoch,
            stable_slots: Vec::new(),
        }
    }

    pub fn fonts(&self) -> &FontLibrary {
        &self.fonts
    }

    /// Clears cached paragraph layouts and per-face metric caches (for example after background
    /// system fonts finish registering into the shared `FontLibrary`).
    pub fn clear_caches(&mut self) {
        self.para_cache.clear();
        self.optical_cache = OpticalMarginCache::new();
        self.hyphen_cache.clear();
        self.stable_slots.clear();
        self.seen_font_epoch = self.fonts.font_epoch();
    }

    /// Shapes raw plain text with default paragraph styling, returning a shared cached `Arc`.
    pub fn layout_plain_cached(
        &mut self,
        text: &str,
        config: &TypographyConfig,
    ) -> Arc<PositionedParagraph> {
        let proj = folio_core::DisplayProjection::from_plain_text(text);
        self.layout_projection_cached(&proj, config)
    }

    /// Shapes raw plain text with default paragraph styling.
    pub fn layout_plain(&mut self, text: &str, config: &TypographyConfig) -> PositionedParagraph {
        (*self.layout_plain_cached(text, config)).clone()
    }

    /// Shapes and line-breaks a projected Markdown paragraph, returning a shared cached `Arc`
    /// when an identical `(display_text, runs, config)` was recently laid out.
    pub fn layout_projection_cached(
        &mut self,
        projection: &DisplayProjection,
        config: &TypographyConfig,
    ) -> Arc<PositionedParagraph> {
        if self.seen_font_epoch != self.fonts.font_epoch() {
            self.clear_caches();
        }
        self.cache_clock = self.cache_clock.wrapping_add(1);
        let tick = self.cache_clock;
        let key = hash_projection_key(projection, config);
        if let Some(entry) = self.para_cache.get_mut(&key)
            && entry.display_text == projection.display_text
            && entry.runs == projection.runs
            && entry.config == *config
        {
            entry.last_used = tick;
            return Arc::clone(&entry.layout);
        }

        let laid = Arc::new(self.layout_projection_frozen(projection, config, &[]));
        if self.para_cache.len() >= PARA_CACHE_LIMIT {
            evict_oldest_quarter(&mut self.para_cache, |v| v.last_used);
        }
        self.para_cache.insert(
            key,
            CachedParagraph {
                display_text: projection.display_text.clone(),
                runs: projection.runs.clone(),
                config: config.clone(),
                layout: Arc::clone(&laid),
                last_used: tick,
            },
        );
        laid
    }

    /// Shapes and line-breaks a projected Markdown paragraph into positioned glyphs and lines.
    pub fn layout_projection(
        &mut self,
        projection: &DisplayProjection,
        config: &TypographyConfig,
    ) -> PositionedParagraph {
        (*self.layout_projection_cached(projection, config)).clone()
    }

    /// Shapes and line-breaks `projection`. Every display byte in `frozen_line_starts` (ascending)
    /// that still begins a breakable line keeps beginning one; the longest such prefix is kept.
    fn layout_projection_frozen(
        &mut self,
        projection: &DisplayProjection,
        config: &TypographyConfig,
        frozen_line_starts: &[usize],
    ) -> PositionedParagraph {
        let mut frozen_rest = frozen_line_starts;
        let full_text = projection.display_text.as_str();
        let base_line_height = (config.font_size_px * config.line_height_mult).max(12.0);
        let (heading_top_pad, paragraph_gap_px) = paragraph_vertical_padding(projection, config);

        let empty_x_origin = if config.alignment == AlignmentMode::Centered {
            (config.measure_px * 0.5).max(0.0)
        } else {
            0.0
        };

        if full_text.is_empty() {
            return PositionedParagraph {
                lines: vec![empty_positioned_line(
                    heading_top_pad,
                    base_line_height,
                    empty_x_origin,
                    0..0,
                )],
                total_height: heading_top_pad + base_line_height + paragraph_gap_px,
                paragraph_gap_px,
            };
        }

        // Split explicitly on hard `\n` breaks so every explicit newline in Code, LaTeX,
        // Table, or multi-line prose produces an exact visual line break with exact byte ranges.
        let mut lines = Vec::new();
        let mut y_cursor = heading_top_pad;
        let mut hard_line_start = 0usize;

        for hard_line in full_text.split('\n') {
            let hard_line_end = hard_line_start + hard_line.len();
            if hard_line.is_empty() {
                lines.push(empty_positioned_line(
                    y_cursor,
                    base_line_height,
                    empty_x_origin,
                    hard_line_start..hard_line_start,
                ));
                y_cursor += base_line_height;
                hard_line_start = hard_line_end + 1;
                continue;
            }

            let mut layout = if hard_line_start == 0 && hard_line_end == full_text.len() {
                self.shape_with_parley(hard_line, &projection.runs, config)
            } else {
                clip_runs_to_slice(
                    &projection.runs,
                    hard_line_start..hard_line_end,
                    &mut self.scratch.sub_runs,
                );
                let runs_buf = std::mem::take(&mut self.scratch.sub_runs);
                let l = self.shape_with_parley(hard_line, &runs_buf, config);
                self.scratch.sub_runs = runs_buf;
                l
            };
            if crate::layout_breaks::has_rtl_run(&layout) {
                let bidi_lines = crate::layout_breaks::layout_bidi_hard_line(
                    &mut layout,
                    &crate::layout_breaks::BidiHardLineCtx {
                        hard_line,
                        hard_line_start,
                        inline_objs: &self.scratch.inline_objs,
                        config,
                        start_y: y_cursor,
                    },
                );
                if bidi_lines.is_empty() {
                    lines.push(empty_positioned_line(
                        y_cursor,
                        base_line_height,
                        empty_x_origin,
                        hard_line_start..hard_line_end,
                    ));
                    y_cursor += base_line_height;
                } else {
                    y_cursor += bidi_lines.iter().map(|l| l.line_height).sum::<f32>();
                    lines.extend(bidi_lines);
                }
                hard_line_start = hard_line_end + 1;
                continue;
            }
            extract_atoms(hard_line, hard_line_start, &layout, &mut self.scratch);

            if self.scratch.atoms.is_empty() {
                lines.push(empty_positioned_line(
                    y_cursor,
                    base_line_height,
                    empty_x_origin,
                    hard_line_start..hard_line_end,
                ));
                y_cursor += base_line_height;
                hard_line_start = hard_line_end + 1;
                continue;
            }

            build_kp_items(
                full_text,
                config,
                &mut self.scratch,
                &mut self.optical_cache,
                &mut self.hyphen_cache,
            );
            frozen_rest = edit_stable::forced_break_items(
                &self.scratch.kp_items,
                &self.scratch.atoms,
                frozen_rest,
                hard_line_end,
                &mut self.scratch.forced_items,
            );
            let broken = break_hard_line_items(full_text, config, &mut self.scratch);
            let last_line_idx = broken.len().saturating_sub(1);
            let ctx = HardLineContext {
                kp_items: &self.scratch.kp_items,
                glue_ranges: &self.scratch.glue_ranges,
                atoms: &self.scratch.atoms,
                raw_glyphs: &self.scratch.raw_glyphs,
                run_fonts: &self.scratch.run_fonts,
                inline_objs: &self.scratch.inline_objs,
                config,
                hard_line_start,
            };

            for (line_idx, bl) in broken.iter().enumerate() {
                let next_start = broken.get(line_idx + 1).map(|next| next.item_range.start);
                let line = position_broken_line(
                    bl,
                    (line_idx, last_line_idx, next_start),
                    &ctx,
                    y_cursor,
                    &mut self.hyphen_cache,
                );
                y_cursor += line.line_height;
                lines.push(line);
            }

            hard_line_start = hard_line_end + 1;
        }

        PositionedParagraph {
            lines,
            total_height: y_cursor + paragraph_gap_px,
            paragraph_gap_px,
        }
    }

    fn shape_with_parley(
        &mut self,
        text: &str,
        runs: &[StyledRun],
        config: &TypographyConfig,
    ) -> Layout<RunStyle> {
        let primary_family = self
            .fonts
            .family_by_preset
            .get(&config.article_font)
            .map_or(config.article_font.display_name(), String::as_str);
        let code_family = self.fonts.code_family.as_str();
        let no_bundled_faces = self.fonts.faces.is_empty();

        // Always shape in logical pixels (`scale = 1.0`) so line breaking, heights, and
        // pointer hit-testing remain strictly invariant across 1x/1.5x/2x HiDPI monitors;
        // `render_list` applies the physical display scale once when rasterizing glyphs.
        let mut builder = self
            .layout_cx
            .ranged_builder(&mut self.fonts.font_cx, text, 1.0, false);

        builder.push_default(StyleProperty::FontFamily(FontFamily::named(
            primary_family,
        )));
        builder.push_default(StyleProperty::FontSize(config.font_size_px));
        if matches!(
            config.article_font,
            ArticleFont::IaWriterQuattro | ArticleFont::IaWriterMono
        ) {
            // Optical "Text" weight (430) in iA Writer variable fonts prevents spindly hairlines.
            builder.push_default(StyleProperty::FontWeight(FontWeight::new(430.0)));
        }
        let italic_default = config.base_slant == BaseFontSlant::Italic;
        if italic_default {
            builder.push_default(StyleProperty::FontStyle(FontStyle::Italic));
        }
        builder.push_default(StyleProperty::Brush(RunStyle::default()));

        let lig_val = u16::from(config.enable_ligatures);
        let features = [
            FontFeature::new(Tag::new(b"liga"), lig_val),
            FontFeature::new(Tag::new(b"clig"), lig_val),
            FontFeature::new(Tag::new(b"dlig"), lig_val),
            FontFeature::new(Tag::new(b"calt"), lig_val),
            FontFeature::new(Tag::new(b"kern"), 1),
        ];
        builder.push_default(StyleProperty::FontFeatures(FontFeatures::List(
            std::borrow::Cow::Borrowed(&features),
        )));

        self.scratch.inline_objs.clear();
        for (obj_id, run) in runs.iter().enumerate() {
            let clamped_start = run.display_range.start.min(text.len());
            let clamped_end = run.display_range.end.min(text.len());
            if clamped_start >= clamped_end {
                continue;
            }
            let r = clamped_start..clamped_end;
            builder.push(StyleProperty::Brush(run.style), r.clone());

            if run.style.heading_level > 0 {
                let scale = match run.style.heading_level {
                    1 => 1.75,
                    2 => 1.45,
                    3 => 1.25,
                    4 => 1.12,
                    _ => 1.05,
                };
                builder.push(
                    StyleProperty::FontSize(config.font_size_px * scale),
                    r.clone(),
                );
                builder.push(StyleProperty::FontWeight(FontWeight::BOLD), r.clone());
            } else if run.style.is_bold() {
                builder.push(StyleProperty::FontWeight(FontWeight::BOLD), r.clone());
            }

            let effective_italic = if run.style.is_code() {
                false
            } else if italic_default {
                !run.style.is_italic()
            } else {
                run.style.is_italic()
            };
            if effective_italic {
                builder.push(StyleProperty::FontStyle(FontStyle::Italic), r.clone());
            } else if italic_default {
                builder.push(StyleProperty::FontStyle(FontStyle::Normal), r.clone());
            }
            if run.style.is_code() {
                builder.push(
                    StyleProperty::FontFamily(FontFamily::named(code_family)),
                    r.clone(),
                );
                builder.push(
                    StyleProperty::FontSize(config.font_size_px * 0.90),
                    r.clone(),
                );
            }

            if let Some(ref obj) = run.object {
                let (w, h) =
                    estimate_inline_object_size(obj, config.font_size_px, self.math.as_ref());
                builder.push_inline_box(InlineBox {
                    id: obj_id as u64,
                    index: clamped_start,
                    width: w,
                    height: h,
                    baseline: Some(h * 0.8),
                    vertical_align: VerticalAlign::BASELINE,
                });
                self.scratch
                    .inline_objs
                    .push((clamped_start, obj.clone(), w, h));
            }
        }

        // Fallback generic stack if bundled font was missing on an unusual environment.
        if no_bundled_faces {
            builder.push_default(StyleProperty::FontFamily(FontFamily::from(
                GenericFamily::Serif,
            )));
        }

        let mut layout = builder.build(text);
        layout.break_all_lines(None);
        layout
    }
}

fn extract_atoms(
    text: &str,
    hard_line_start: usize,
    layout: &Layout<RunStyle>,
    scratch: &mut LayoutScratch,
) {
    scratch.run_fonts.clear();
    scratch.raw_glyphs.clear();
    scratch.atoms.clear();

    for line in layout.lines() {
        for run in line.runs() {
            let font_data_ref = run.font();
            let run_font_idx = scratch.run_fonts.len() as u32;
            scratch.run_fonts.push(RunFont {
                font_data: font_data_ref.data.clone(),
                font_index: font_data_ref.index,
                font_size: run.font_size(),
                normalized_coords: run
                    .normalized_coords()
                    .iter()
                    .map(|c| c.to_bits())
                    .collect(),
            });

            for cluster in run.clusters() {
                let raw_range = cluster.text_range();
                let style = cluster.style().brush;
                let slice = text.get(raw_range.clone()).unwrap_or("");
                let is_newline = slice == "\n";
                let is_space =
                    !is_newline && !slice.is_empty() && slice.chars().all(char::is_whitespace);

                let g_start = scratch.raw_glyphs.len() as u32;
                for g in cluster.glyphs() {
                    scratch.raw_glyphs.push(RawGlyph {
                        id: g.id,
                        x_offset: g.x,
                        y_offset: g.y,
                        advance: g.advance,
                    });
                }
                let g_end = scratch.raw_glyphs.len() as u32;

                let inline_obj_idx = scratch
                    .inline_objs
                    .iter()
                    .position(|(idx, _, _, _)| *idx == raw_range.start)
                    .map(|idx| idx as u32);

                scratch.atoms.push(ShapedAtom {
                    byte_range: (raw_range.start + hard_line_start)
                        ..(raw_range.end + hard_line_start),
                    advance: cluster.advance(),
                    is_space,
                    is_newline,
                    run_font_idx,
                    style,
                    glyph_range: g_start..g_end,
                    inline_obj_idx,
                });
            }
        }
    }

    scratch.atoms.sort_by_key(|a| a.byte_range.start);
}

fn clip_runs_to_slice(runs: &[StyledRun], slice: Range<usize>, out: &mut Vec<StyledRun>) {
    out.clear();
    for r in runs {
        let s = r.display_range.start.max(slice.start);
        let e = r.display_range.end.min(slice.end);
        if s < e {
            out.push(StyledRun {
                display_range: (s - slice.start)..(e - slice.start),
                style: r.style,
                object: r.object.clone(),
            });
        }
    }
}

fn build_kp_items(
    text: &str,
    config: &TypographyConfig,
    scratch: &mut LayoutScratch,
    optical_cache: &mut OpticalMarginCache,
    hyphen_cache: &mut HyphenMetricsCache,
) {
    scratch.kp_items.clear();
    scratch.glue_ranges.clear();

    // Identify trailing whitespace run so trailing spaces stay visible/advanceable as Boxes.
    let trailing_space_start = scratch
        .atoms
        .iter()
        .rposition(|a| !a.is_space && !a.is_newline)
        .map_or(0, |last_non_space| last_non_space + 1);

    let mut seen_non_space = false;
    let mut i = 0usize;
    let atom_len = scratch.atoms.len();

    while i < atom_len {
        let is_newline = scratch.atoms[i].is_newline;
        if is_newline {
            scratch.kp_items.push(KpItem::Penalty {
                width: 0.0,
                penalty: -10_000.0,
                flagged: false,
                right_protrusion: 0.0,
            });
            scratch.glue_ranges.push(None);
            i += 1;
            continue;
        }
        if scratch.atoms[i].is_space {
            let space_w = scratch.atoms[i].advance.max(config.font_size_px * 0.25);
            if !seen_non_space || i >= trailing_space_start {
                // Keep leading indentation and trailing spaces as explicit advanceable Boxes.
                scratch.kp_items.push(KpItem::Box {
                    width: space_w,
                    left_protrusion: 0.0,
                    right_protrusion: 0.0,
                    payload: BoxPayload {
                        atom_start: i as u32,
                        atom_end: (i + 1) as u32,
                    },
                });
                scratch.glue_ranges.push(None);
            } else {
                scratch.kp_items.push(KpItem::Glue {
                    width: space_w,
                    stretch: space_w * 0.65,
                    shrink: space_w * 0.33,
                });
                scratch
                    .glue_ranges
                    .push(Some(scratch.atoms[i].byte_range.clone()));
            }
            i += 1;
            continue;
        }
        seen_non_space = true;
        if let Some(obj_idx) = scratch.atoms[i].inline_obj_idx {
            let w = scratch
                .inline_objs
                .get(obj_idx as usize)
                .map_or(scratch.atoms[i].advance, |(_, _, w, _)| *w);
            scratch.kp_items.push(KpItem::Box {
                width: w,
                left_protrusion: 0.0,
                right_protrusion: 0.0,
                payload: BoxPayload {
                    atom_start: i as u32,
                    atom_end: (i + 1) as u32,
                },
            });
            scratch.glue_ranges.push(None);
            i += 1;
            continue;
        }

        let word_start = i;
        while i < atom_len
            && !scratch.atoms[i].is_space
            && !scratch.atoms[i].is_newline
            && scratch.atoms[i].inline_obj_idx.is_none()
        {
            i += 1;
        }
        emit_word_with_hyphenation(
            text,
            word_start..i,
            config,
            scratch,
            (optical_cache, hyphen_cache),
        );
        scratch.glue_ranges.resize(scratch.kp_items.len(), None);
    }
}

/// Returns `true` when `config` breaks ragged-right proportional prose with Good Rag.
/// Monospace fonts (`IaWriterMono`, `CourierPrime`) keep rigid fixed-pitch character grids.
pub(crate) const fn uses_good_rag(config: &TypographyConfig) -> bool {
    matches!(config.alignment, AlignmentMode::RaggedRight) && !config.article_font.is_monospace()
}

/// Breaks the prepared `kp_items` of one hard line using Good Rag for proportional ragged-right
/// prose and Knuth-Plass for justified, centered, or monospace layouts.
fn break_hard_line_items(
    full_text: &str,
    config: &TypographyConfig,
    scratch: &mut LayoutScratch,
) -> Vec<crate::knuth_plass::BrokenLine> {
    if uses_good_rag(config) {
        populate_rag_inputs(full_text, scratch);
        break_lines_good_rag(&RagParagraph {
            items: &scratch.kp_items,
            line_width: config.measure_px,
            hanging_indent_px: config.hanging_indent_px,
            inputs: RagInputs {
                break_cost: &scratch.rag_break_cost,
                track_units: &scratch.rag_track_units,
                em_px: config.font_size_px,
            },
            forced: &scratch.forced_items,
        })
    } else {
        break_lines_knuth_plass_with_indent_scratch(
            &scratch.kp_items,
            KpColumn {
                line_width: config.measure_px,
                hanging_indent_px: config.hanging_indent_px,
                alignment: config.alignment,
            },
            &scratch.forced_items,
            &mut scratch.kp_scratch,
        )
    }
}

/// Fills `scratch.rag_break_cost` and `scratch.rag_track_units` parallel to `scratch.kp_items`.
fn populate_rag_inputs(text: &str, scratch: &mut LayoutScratch) {
    let items = &scratch.kp_items;
    let atoms = &scratch.atoms;
    scratch.rag_break_cost.clear();
    scratch.rag_track_units.clear();
    scratch.rag_break_cost.resize(items.len(), 0.0);
    scratch.rag_track_units.resize(items.len(), 0.0);

    for (i, item) in items.iter().enumerate() {
        match *item {
            KpItem::Box { payload, .. } => {
                let slice = &atoms[payload.atom_start as usize..payload.atom_end as usize];
                let track = slice
                    .iter()
                    .filter(|a| a.inline_obj_idx.is_none())
                    .count() as f32;
                scratch.rag_track_units[i] = track;
            }
            KpItem::Glue { .. } => {
                scratch.rag_track_units[i] = 1.0;
                let prev = word_slice_adjacent_to_glue(text, items, atoms, i, false);
                let next = word_slice_adjacent_to_glue(text, items, atoms, i, true);
                if !prev.is_empty() && !next.is_empty() {
                    scratch.rag_break_cost[i] = rag_break_cost(prev, next);
                }
            }
            KpItem::Penalty {
                penalty,
                flagged: false,
                ..
            } if penalty > 0.0 => {
                scratch.rag_break_cost[i] = penalty;
            }
            KpItem::Penalty { .. } => {}
        }
    }
}

/// Extracts the full word immediately before (`forward == false`) or after (`forward == true`)
/// the glue at `glue_idx`, spanning across any hyphenation or mid-word split penalties.
fn word_slice_adjacent_to_glue<'a>(
    text: &'a str,
    items: &[KpItem<BoxPayload>],
    atoms: &[ShapedAtom],
    glue_idx: usize,
    forward: bool,
) -> &'a str {
    let mut byte_start = usize::MAX;
    let mut byte_end = 0usize;
    let slice: &[KpItem<BoxPayload>] = if forward {
        &items[glue_idx + 1..]
    } else {
        &items[..glue_idx]
    };
    let mut collect = |item: &KpItem<BoxPayload>| -> bool {
        match *item {
            KpItem::Glue { .. } => return false,
            KpItem::Box { payload, .. } => {
                let s = &atoms[payload.atom_start as usize..payload.atom_end as usize];
                if let (Some(first), Some(last)) = (s.first(), s.last()) {
                    byte_start = byte_start.min(first.byte_range.start);
                    byte_end = byte_end.max(last.byte_range.end);
                }
            }
            KpItem::Penalty { .. } => {}
        }
        true
    };
    if forward {
        for item in slice {
            if !collect(item) {
                break;
            }
        }
    } else {
        for item in slice.iter().rev() {
            if !collect(item) {
                break;
            }
        }
    }
    if byte_start < byte_end {
        text.get(byte_start..byte_end).unwrap_or("")
    } else {
        ""
    }
}

fn run_font_face_ref(rf: &RunFont) -> OpticalFaceRef<'_> {
    OpticalFaceRef {
        font_id: blob_font_id(&rf.font_data),
        data: rf.font_data.data(),
        index: rf.font_index,
        coords: rf.normalized_coords,
    }
}

fn word_margin_protrusions(
    word_str: &str,
    word_atoms: &[ShapedAtom],
    run_fonts: &[RunFont],
    config: &TypographyConfig,
    optical_cache: &mut OpticalMarginCache,
) -> (f32, f32) {
    if !config.enable_hanging_punctuation {
        return (0.0, 0.0);
    }
    let left = word_str.chars().next().map_or(0.0, |c| {
        let rf = &run_fonts[word_atoms[0].run_font_idx as usize];
        optical_cache.left_protrusion_px(run_font_face_ref(rf), c, rf.font_size)
    });
    let right = word_str.chars().last().map_or(0.0, |c| {
        word_atoms.last().map_or(0.0, |last| {
            let rf = &run_fonts[last.run_font_idx as usize];
            optical_cache.right_protrusion_px(run_font_face_ref(rf), c, rf.font_size)
        })
    });
    (left, right)
}

fn emit_word_with_hyphenation(
    text: &str,
    word_range: Range<usize>,
    config: &TypographyConfig,
    scratch: &mut LayoutScratch,
    caches: (&mut OpticalMarginCache, &mut HyphenMetricsCache),
) {
    let (optical_cache, hyphen_cache) = caches;
    if word_range.start >= word_range.end {
        return;
    }

    let word_atoms = &scratch.atoms[word_range.clone()];
    let first_byte = word_atoms.first().map_or(0, |a| a.byte_range.start);
    let last_byte = word_atoms.last().map_or(0, |a| a.byte_range.end);
    let word_str = text.get(first_byte..last_byte).unwrap_or("");
    let (left_protrusion, right_protrusion) = word_margin_protrusions(
        word_str,
        word_atoms,
        &scratch.run_fonts,
        config,
        optical_cache,
    );

    // Apply English Liang hyphenation only to non-CJK alphabetic tokens.
    let has_cjk = crate::layout_breaks::token_has_cjk(word_str);
    let alpha_word = word_str.trim_matches(|c: char| !c.is_alphabetic());
    let alpha_offset = word_str.find(alpha_word).unwrap_or(0);
    let breaks = if config.enable_hyphenation && !has_cjk {
        hyphenate_word_en_us(alpha_word)
    } else {
        Vec::new()
    };

    if breaks.is_empty() {
        crate::layout_breaks::collect_word_split_points(
            text,
            &scratch.atoms[word_range.clone()],
            &mut scratch.word_splits,
        );
        if scratch.word_splits.is_empty() {
            crate::layout_breaks::emit_segment_with_emergency_wrap(
                &scratch.atoms,
                word_range,
                (left_protrusion, right_protrusion),
                config.measure_px,
                &mut scratch.kp_items,
            );
            return;
        }
        let mut seg_start = 0usize;
        let word_len = word_range.end - word_range.start;
        for split_idx in 0..scratch.word_splits.len() {
            let (split_at, penalty) = scratch.word_splits[split_idx];
            if split_at > seg_start {
                crate::layout_breaks::emit_segment_with_emergency_wrap(
                    &scratch.atoms,
                    (word_range.start + seg_start)..(word_range.start + split_at),
                    (if seg_start == 0 { left_protrusion } else { 0.0 }, 0.0),
                    config.measure_px,
                    &mut scratch.kp_items,
                );
                scratch.kp_items.push(KpItem::Penalty {
                    width: 0.0,
                    penalty,
                    flagged: false,
                    right_protrusion: 0.0,
                });
                seg_start = split_at;
            }
        }
        if seg_start < word_len {
            crate::layout_breaks::emit_segment_with_emergency_wrap(
                &scratch.atoms,
                (word_range.start + seg_start)..word_range.end,
                (
                    if seg_start == 0 { left_protrusion } else { 0.0 },
                    right_protrusion,
                ),
                config.measure_px,
                &mut scratch.kp_items,
            );
        }
        return;
    }

    // Partition `word_atoms` cleanly at Liang byte break offsets (only where an atom boundary aligns,
    // so OpenType ligatures are never split mid-glyph), measuring hyphen width and protrusion from
    // the exact atom immediately preceding each break point (`idx - 1`).
    let base_byte = first_byte + alpha_offset;
    let word_len = word_range.end - word_range.start;
    let mut seg_start = 0usize;
    let mut break_cursor = 0usize;
    let mut emitted_any = false;

    for idx in 0..word_len {
        let atom_start_byte = scratch.atoms[word_range.start + idx].byte_range.start;
        while break_cursor < breaks.len() && base_byte + breaks[break_cursor] < atom_start_byte {
            break_cursor += 1;
        }
        if break_cursor < breaks.len()
            && idx > seg_start
            && base_byte + breaks[break_cursor] == atom_start_byte
        {
            let prev_rf = &scratch.run_fonts[scratch.atoms[word_range.start + idx - 1].run_font_idx as usize];
            let hyphen_w = hyphen_cache
                .lookup(prev_rf)
                .map_or(prev_rf.font_size * 0.33, |(_, adv)| adv);
            let hyphen_right_protrusion = if config.enable_hanging_punctuation {
                optical_cache.right_protrusion_px(run_font_face_ref(prev_rf), '-', prev_rf.font_size)
            } else {
                0.0
            };
            crate::layout_breaks::emit_segment_with_emergency_wrap(
                &scratch.atoms,
                (word_range.start + seg_start)..(word_range.start + idx),
                (if !emitted_any { left_protrusion } else { 0.0 }, 0.0),
                config.measure_px,
                &mut scratch.kp_items,
            );
            scratch.kp_items.push(KpItem::Penalty {
                width: hyphen_w,
                penalty: 50.0,
                flagged: true,
                right_protrusion: hyphen_right_protrusion,
            });
            seg_start = idx;
            emitted_any = true;
            break_cursor += 1;
        }
    }

    crate::layout_breaks::emit_segment_with_emergency_wrap(
        &scratch.atoms,
        (word_range.start + seg_start)..word_range.end,
        (
            if !emitted_any { left_protrusion } else { 0.0 },
            right_protrusion,
        ),
        config.measure_px,
        &mut scratch.kp_items,
    );
}

fn lookup_hyphen_glyph(
    font_data: &[u8],
    font_index: u32,
    font_size: f32,
    normalized_coords: &[i16],
) -> Option<(u32, f32)> {
    let font = skrifa::FontRef::from_index(font_data, font_index).ok()?;
    let gid = font.charmap().map('-')?;
    let mut coords_buf = [NormalizedCoord::default(); 4];
    let count = normalized_coords.len().min(4);
    for (dst, &bits) in coords_buf.iter_mut().take(count).zip(normalized_coords) {
        *dst = NormalizedCoord::from_bits(bits);
    }
    let location = if count == 0 {
        LocationRef::default()
    } else {
        LocationRef::new(&coords_buf[..count])
    };
    let metrics = font.glyph_metrics(SkrifaSize::new(font_size), location);
    let adv = metrics.advance_width(gid).unwrap_or(font_size * 0.33);
    Some((gid.to_u32(), adv))
}

fn estimate_inline_object_size(
    obj: &InlineObject,
    font_size: f32,
    math: Option<&MathLayoutEngine>,
) -> (f32, f32) {
    match obj {
        InlineObject::Math { tex } => {
            if let Some(eng) = math {
                let ml = eng.layout(tex, font_size, false);
                (
                    (ml.width + 2.0).max(font_size * 0.5),
                    ml.total_height().max(font_size * 1.15),
                )
            } else {
                let chars = tex.chars().count().max(1) as f32;
                ((chars * font_size * 0.55).max(font_size), font_size * 1.35)
            }
        }
        InlineObject::Image { .. } => (font_size * 12.0, font_size * 8.0),
    }
}

fn paragraph_vertical_padding(
    projection: &DisplayProjection,
    config: &TypographyConfig,
) -> (f32, f32) {
    let heading_lvl = projection
        .runs
        .iter()
        .map(|r| r.style.heading_level)
        .max()
        .unwrap_or(0);
    // Editorial spacing: more breathing room above a heading than below it.
    let heading_top_pad = match heading_lvl {
        1 => config.font_size_px * 0.55,
        2 => config.font_size_px * 1.05,
        3..=6 => config.font_size_px * 0.80,
        _ => 0.0,
    };
    let paragraph_gap_px = if heading_lvl > 0 {
        config.font_size_px * 0.55
    } else {
        config.font_size_px * 0.78
    };
    (heading_top_pad, paragraph_gap_px)
}

fn empty_positioned_line(
    y_top: f32,
    line_height: f32,
    x_origin: f32,
    display_byte_range: Range<usize>,
) -> PositionedLine {
    PositionedLine {
        y_top,
        baseline_y: y_top + line_height * 0.74,
        line_height,
        x_origin,
        width: 0.0,
        left_hang_px: 0.0,
        right_hang_px: 0.0,
        ends_with_hyphen: false,
        display_byte_range,
        glyphs: Vec::new(),
        inline_boxes: Vec::new(),
        caret_spans: Vec::new(),
    }
}

fn evict_oldest_quarter<K, V, F>(map: &mut HashMap<K, V>, stamp: F)
where
    K: Eq + Hash + Copy,
    F: Fn(&V) -> u64,
{
    let evict_count = (map.len() / 4).max(1);
    let mut entries: Vec<(u64, K)> = map.iter().map(|(&k, v)| (stamp(v), k)).collect();
    if evict_count < entries.len() {
        entries.select_nth_unstable_by_key(evict_count, |&(t, _)| t);
    }
    for &(_, k) in entries.iter().take(evict_count) {
        map.remove(&k);
    }
}

fn hash_projection_key(projection: &DisplayProjection, config: &TypographyConfig) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    projection.display_text.hash(&mut h);
    projection.runs.len().hash(&mut h);
    for r in &projection.runs {
        r.display_range.start.hash(&mut h);
        r.display_range.end.hash(&mut h);
        r.style.hash(&mut h);
        match &r.object {
            None => 0u8.hash(&mut h),
            Some(InlineObject::Math { tex }) => {
                1u8.hash(&mut h);
                tex.hash(&mut h);
            }
            Some(InlineObject::Image { alt, path }) => {
                2u8.hash(&mut h);
                alt.hash(&mut h);
                path.hash(&mut h);
            }
        }
    }
    hash_typography_config(config).hash(&mut h);
    h.finish()
}

/// Extension trait helper so `layout_plain` can build a single-run `DisplayProjection` cleanly.
trait PlainProjectionExt {
    fn from_plain_text(text: &str) -> DisplayProjection;
}

impl PlainProjectionExt for DisplayProjection {
    fn from_plain_text(text: &str) -> DisplayProjection {
        let parsed = folio_core::ParsedBlock {
            kind: folio_core::BlockKind::Paragraph,
            inlines: Vec::new(),
        };
        folio_core::project_block(text, &parsed, None, |_| None)
    }
}
