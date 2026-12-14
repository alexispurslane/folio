//! Paragraph shaping and layout engine combining Parley, HarfRust, Knuth-Plass,
//! Liang hyphenation, and optical hanging punctuation.

use crate::block_cache::hash_typography_config;
use crate::fonts::{ArticleFont, FontLibrary};
use crate::knuth_plass::{
    AlignmentMode, BrokenLine, HeadingAlignment, KpItem, break_lines_knuth_plass_with_indent,
    hyphenate_word_en_us,
};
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
    instance::{LocationRef, Size as SkrifaSize},
};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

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
    pub font_data: Arc<Vec<u8>>,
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

/// Internal shaped cluster extracted from Parley/HarfRust before Knuth-Plass breaking.
#[derive(Debug, Clone)]
pub(crate) struct ShapedAtom {
    pub(crate) byte_range: Range<usize>,
    pub(crate) advance: f32,
    pub(crate) is_space: bool,
    pub(crate) is_newline: bool,
    pub(crate) font_data: Arc<Vec<u8>>,
    pub(crate) font_index: u32,
    pub(crate) font_size: f32,
    pub(crate) normalized_coords: VarCoords,
    pub(crate) style: RunStyle,
    pub(crate) glyphs: Vec<RawGlyph>,
    pub(crate) inline_object: Option<(InlineObject, f32, f32)>,
}

#[derive(Debug, Clone)]
pub(crate) struct RawGlyph {
    pub(crate) id: u32,
    pub(crate) x_offset: f32,
    pub(crate) y_offset: f32,
    pub(crate) advance: f32,
}

#[derive(Debug, Clone)]
pub(crate) struct BoxPayload {
    pub(crate) atoms: Vec<ShapedAtom>,
}

type LastGlyphFont = (Arc<Vec<u8>>, u32, f32, VarCoords, RunStyle);
pub(crate) type InlineObjPlacement = (usize, InlineObject, f32, f32);

struct CachedParagraph {
    display_text: String,
    runs: Vec<StyledRun>,
    config: TypographyConfig,
    layout: Arc<PositionedParagraph>,
    last_used: u64,
}

const PARA_CACHE_LIMIT: usize = 512;

/// Stateful paragraph shaper reusing Parley's `LayoutContext` scratch buffers across blocks.
pub struct ParagraphLayoutEngine {
    fonts: FontLibrary,
    math: Option<MathLayoutEngine>,
    layout_cx: parley::LayoutContext<RunStyle>,
    /// Cache mapping font blob raw pointer -> `Arc<Vec<u8>>` to avoid copying font bytes per glyph.
    blob_cache: HashMap<usize, Arc<Vec<u8>>>,
    /// Per-face optical margin profiles derived once from OpenType metrics via `skrifa`.
    optical_cache: OpticalMarginCache,
    /// LRU-evicted memoization cache of shaped paragraphs so active-block cursor moves and
    /// repeated snippets skip re-shaping unchanged `(display_text, runs, config)` tuples.
    para_cache: HashMap<u64, CachedParagraph>,
    cache_clock: u64,
}

impl ParagraphLayoutEngine {
    pub fn new(fonts: FontLibrary) -> Self {
        let math = fonts
            .math_font_data
            .as_ref()
            .map(|d| MathLayoutEngine::new(Arc::clone(d), 0));
        Self {
            fonts,
            math,
            layout_cx: parley::LayoutContext::new(),
            blob_cache: HashMap::new(),
            optical_cache: OpticalMarginCache::new(),
            para_cache: HashMap::new(),
            cache_clock: 0,
        }
    }

    pub fn fonts(&self) -> &FontLibrary {
        &self.fonts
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

        let laid = Arc::new(self.layout_projection_uncached(projection, config));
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

    fn layout_projection_uncached(
        &mut self,
        projection: &DisplayProjection,
        config: &TypographyConfig,
    ) -> PositionedParagraph {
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

            let sub_runs = clip_runs_to_slice(&projection.runs, hard_line_start..hard_line_end);
            let (mut layout, inline_objs) = self.shape_with_parley(hard_line, &sub_runs, config);
            if crate::layout_breaks::has_rtl_run(&layout) {
                let bidi_lines = crate::layout_breaks::layout_bidi_hard_line(
                    &mut layout,
                    &mut self.blob_cache,
                    &crate::layout_breaks::BidiHardLineCtx {
                        hard_line,
                        hard_line_start,
                        inline_objs: &inline_objs,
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
            let mut atoms = self.extract_atoms(hard_line, &layout, &inline_objs);
            for atom in &mut atoms {
                atom.byte_range = (atom.byte_range.start + hard_line_start)
                    ..(atom.byte_range.end + hard_line_start);
            }

            if atoms.is_empty() {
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

            let (kp_items, glue_ranges) =
                build_kp_items(full_text, &atoms, config, &mut self.optical_cache);
            let broken = break_lines_knuth_plass_with_indent(
                &kp_items,
                config.measure_px,
                config.hanging_indent_px,
                config.alignment,
            );
            let last_line_idx = broken.len().saturating_sub(1);
            let ctx = HardLineContext {
                kp_items: &kp_items,
                glue_ranges: &glue_ranges,
                config,
                hard_line_start,
            };

            for (line_idx, bl) in broken.iter().enumerate() {
                let line = position_broken_line(bl, line_idx, last_line_idx, &ctx, y_cursor);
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
    ) -> (Layout<RunStyle>, Vec<InlineObjPlacement>) {
        let primary_family = self.fonts.family_name(config.article_font).to_owned();
        let code_family = self.fonts.code_family.clone();
        let no_bundled_faces = self.fonts.faces.is_empty();

        // Always shape in logical pixels (`scale = 1.0`) so line breaking, heights, and
        // pointer hit-testing remain strictly invariant across 1x/1.5x/2x HiDPI monitors;
        // `render_list` applies the physical display scale once when rasterizing glyphs.
        let mut builder = self
            .layout_cx
            .ranged_builder(&mut self.fonts.font_cx, text, 1.0, false);

        builder.push_default(StyleProperty::FontFamily(FontFamily::named(
            &primary_family,
        )));
        builder.push_default(StyleProperty::FontSize(config.font_size_px));
        if matches!(
            config.article_font,
            ArticleFont::IaWriterQuattro | ArticleFont::IaWriterMono
        ) {
            // Optical "Text" weight (430) in iA Writer variable fonts prevents spindly hairlines.
            builder.push_default(StyleProperty::FontWeight(FontWeight::new(430.0)));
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

        let mut inline_objs = Vec::new();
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

            if run.style.is_italic() {
                builder.push(StyleProperty::FontStyle(FontStyle::Italic), r.clone());
            }
            if run.style.is_code() {
                builder.push(
                    StyleProperty::FontFamily(FontFamily::named(&code_family)),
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
                inline_objs.push((clamped_start, obj.clone(), w, h));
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
        (layout, inline_objs)
    }

    fn extract_atoms(
        &mut self,
        text: &str,
        layout: &Layout<RunStyle>,
        inline_objs: &[InlineObjPlacement],
    ) -> Vec<ShapedAtom> {
        let mut atoms = Vec::new();

        for line in layout.lines() {
            for run in line.runs() {
                let font_data_ref = run.font();
                let ptr = font_data_ref.data.as_ref().as_ptr() as usize;
                let font_arc = self
                    .blob_cache
                    .entry(ptr)
                    .or_insert_with(|| Arc::new(font_data_ref.data.as_ref().to_vec()))
                    .clone();
                let font_index = font_data_ref.index;
                let font_size = run.font_size();
                let normalized_coords: VarCoords = run
                    .normalized_coords()
                    .iter()
                    .map(|c| c.to_bits())
                    .collect();

                for cluster in run.clusters() {
                    let byte_range = cluster.text_range();
                    let style = cluster.style().brush;
                    let slice = text.get(byte_range.clone()).unwrap_or("");
                    let is_newline = slice == "\n";
                    let is_space =
                        !is_newline && !slice.is_empty() && slice.chars().all(char::is_whitespace);

                    let glyphs: Vec<RawGlyph> = cluster
                        .glyphs()
                        .map(|g| RawGlyph {
                            id: g.id,
                            x_offset: g.x,
                            y_offset: g.y,
                            advance: g.advance,
                        })
                        .collect();

                    let inline_object = inline_objs
                        .iter()
                        .find(|(idx, _, _, _)| *idx == byte_range.start)
                        .map(|(_, obj, w, h)| (obj.clone(), *w, *h));

                    atoms.push(ShapedAtom {
                        byte_range,
                        advance: cluster.advance(),
                        is_space,
                        is_newline,
                        font_data: Arc::clone(&font_arc),
                        font_index,
                        font_size,
                        normalized_coords,
                        style,
                        glyphs,
                        inline_object,
                    });
                }
            }
        }

        atoms.sort_by_key(|a| a.byte_range.start);
        atoms
    }
}

fn clip_runs_to_slice(runs: &[StyledRun], slice: Range<usize>) -> Vec<StyledRun> {
    let mut out = Vec::new();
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
    out
}

fn build_kp_items(
    text: &str,
    atoms: &[ShapedAtom],
    config: &TypographyConfig,
    optical_cache: &mut OpticalMarginCache,
) -> (Vec<KpItem<BoxPayload>>, Vec<Option<Range<usize>>>) {
    let mut items = Vec::with_capacity(atoms.len());
    let mut glue_ranges: Vec<Option<Range<usize>>> = Vec::with_capacity(atoms.len());

    // Identify trailing whitespace run so trailing spaces stay visible/advanceable as Boxes.
    let trailing_space_start = atoms
        .iter()
        .rposition(|a| !a.is_space && !a.is_newline)
        .map_or(0, |last_non_space| last_non_space + 1);

    let mut seen_non_space = false;
    let mut i = 0usize;

    while i < atoms.len() {
        let atom = &atoms[i];
        if atom.is_newline {
            items.push(KpItem::Penalty {
                width: 0.0,
                penalty: -10_000.0,
                flagged: false,
                right_protrusion: 0.0,
            });
            glue_ranges.push(None);
            i += 1;
            continue;
        }
        if atom.is_space {
            let space_w = atom.advance.max(config.font_size_px * 0.25);
            if !seen_non_space || i >= trailing_space_start {
                // Keep leading indentation and trailing spaces as explicit advanceable Boxes.
                items.push(KpItem::Box {
                    width: space_w,
                    left_protrusion: 0.0,
                    right_protrusion: 0.0,
                    payload: BoxPayload {
                        atoms: vec![atom.clone()],
                    },
                });
                glue_ranges.push(None);
            } else {
                items.push(KpItem::Glue {
                    width: space_w,
                    stretch: space_w * 0.65,
                    shrink: space_w * 0.33,
                });
                glue_ranges.push(Some(atom.byte_range.clone()));
            }
            i += 1;
            continue;
        }
        seen_non_space = true;
        if atom.inline_object.is_some() {
            let w = atom
                .inline_object
                .as_ref()
                .map_or(atom.advance, |(_, w, _)| *w);
            items.push(KpItem::Box {
                width: w,
                left_protrusion: 0.0,
                right_protrusion: 0.0,
                payload: BoxPayload {
                    atoms: vec![atom.clone()],
                },
            });
            glue_ranges.push(None);
            i += 1;
            continue;
        }

        let word_start = i;
        while i < atoms.len()
            && !atoms[i].is_space
            && !atoms[i].is_newline
            && atoms[i].inline_object.is_none()
        {
            i += 1;
        }
        let word_atoms = &atoms[word_start..i];
        let before_len = items.len();
        emit_word_with_hyphenation(text, word_atoms, config, optical_cache, &mut items);
        glue_ranges.resize(items.len(), None);
        let _ = before_len;
    }

    (items, glue_ranges)
}

fn atom_face_ref(atom: &ShapedAtom) -> OpticalFaceRef<'_> {
    OpticalFaceRef {
        data: &atom.font_data,
        index: atom.font_index,
        coords: atom.normalized_coords,
    }
}

fn word_margin_protrusions(
    word_str: &str,
    word_atoms: &[ShapedAtom],
    config: &TypographyConfig,
    optical_cache: &mut OpticalMarginCache,
) -> (f32, f32) {
    if !config.enable_hanging_punctuation {
        return (0.0, 0.0);
    }
    let left = word_str.chars().next().map_or(0.0, |c| {
        let first = &word_atoms[0];
        optical_cache.left_protrusion_px(atom_face_ref(first), c, first.font_size)
    });
    let right = word_str.chars().last().map_or(0.0, |c| {
        word_atoms.last().map_or(0.0, |last| {
            optical_cache.right_protrusion_px(atom_face_ref(last), c, last.font_size)
        })
    });
    (left, right)
}

fn emit_word_with_hyphenation(
    text: &str,
    word_atoms: &[ShapedAtom],
    config: &TypographyConfig,
    optical_cache: &mut OpticalMarginCache,
    out: &mut Vec<KpItem<BoxPayload>>,
) {
    if word_atoms.is_empty() {
        return;
    }

    let first_byte = word_atoms.first().map_or(0, |a| a.byte_range.start);
    let last_byte = word_atoms.last().map_or(0, |a| a.byte_range.end);
    let word_str = text.get(first_byte..last_byte).unwrap_or("");
    let (left_protrusion, right_protrusion) =
        word_margin_protrusions(word_str, word_atoms, config, optical_cache);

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
        let split_points = crate::layout_breaks::collect_word_split_points(text, word_atoms);
        if split_points.is_empty() {
            crate::layout_breaks::emit_segment_with_emergency_wrap(
                word_atoms,
                (left_protrusion, right_protrusion),
                config.measure_px,
                out,
            );
            return;
        }
        let mut seg_start = 0usize;
        for &(split_at, penalty) in &split_points {
            if split_at > seg_start {
                let slice = &word_atoms[seg_start..split_at];
                crate::layout_breaks::emit_segment_with_emergency_wrap(
                    slice,
                    (if seg_start == 0 { left_protrusion } else { 0.0 }, 0.0),
                    config.measure_px,
                    out,
                );
                out.push(KpItem::Penalty {
                    width: 0.0,
                    penalty,
                    flagged: false,
                    right_protrusion: 0.0,
                });
                seg_start = split_at;
            }
        }
        if seg_start < word_atoms.len() {
            let slice = &word_atoms[seg_start..];
            crate::layout_breaks::emit_segment_with_emergency_wrap(
                slice,
                (
                    if seg_start == 0 { left_protrusion } else { 0.0 },
                    right_protrusion,
                ),
                config.measure_px,
                out,
            );
        }
        return;
    }

    // Partition `word_atoms` cleanly at Liang byte break offsets (only where an atom boundary aligns,
    // so OpenType ligatures are never split mid-glyph).
    let hyphen_w = lookup_hyphen_glyph(
        &word_atoms[0].font_data,
        word_atoms[0].font_index,
        word_atoms[0].font_size,
    )
    .map_or(word_atoms[0].font_size * 0.33, |(_, adv)| adv);
    let hyphen_right_protrusion = if config.enable_hanging_punctuation {
        let first = &word_atoms[0];
        optical_cache.right_protrusion_px(atom_face_ref(first), '-', first.font_size)
    } else {
        0.0
    };

    let abs_breaks: Vec<usize> = breaks
        .into_iter()
        .map(|b| first_byte + alpha_offset + b)
        .collect();

    let mut seg_start = 0usize;
    let mut break_cursor = 0usize;
    let mut emitted_any = false;

    for (idx, atom) in word_atoms.iter().enumerate() {
        while break_cursor < abs_breaks.len() && abs_breaks[break_cursor] < atom.byte_range.start {
            break_cursor += 1;
        }
        if break_cursor < abs_breaks.len()
            && idx > seg_start
            && abs_breaks[break_cursor] == atom.byte_range.start
        {
            let slice = &word_atoms[seg_start..idx];
            crate::layout_breaks::emit_segment_with_emergency_wrap(
                slice,
                (if !emitted_any { left_protrusion } else { 0.0 }, 0.0),
                config.measure_px,
                out,
            );
            out.push(KpItem::Penalty {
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

    let tail = &word_atoms[seg_start..];
    crate::layout_breaks::emit_segment_with_emergency_wrap(
        tail,
        (
            if !emitted_any { left_protrusion } else { 0.0 },
            right_protrusion,
        ),
        config.measure_px,
        out,
    );
}

fn lookup_hyphen_glyph(font_data: &[u8], font_index: u32, font_size: f32) -> Option<(u32, f32)> {
    let font = skrifa::FontRef::from_index(font_data, font_index).ok()?;
    let gid = font.charmap().map('-')?;
    let metrics = font.glyph_metrics(SkrifaSize::new(font_size), LocationRef::default());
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

struct HardLineContext<'a> {
    kp_items: &'a [KpItem<BoxPayload>],
    glue_ranges: &'a [Option<Range<usize>>],
    config: &'a TypographyConfig,
    hard_line_start: usize,
}

fn compute_line_height(items: &[KpItem<BoxPayload>], config: &TypographyConfig) -> f32 {
    let mut max_font_size = config.font_size_px;
    let mut max_obj_height = 0.0_f32;
    for item in items {
        let KpItem::Box { payload, .. } = item else {
            continue;
        };
        for atom in &payload.atoms {
            max_font_size = max_font_size.max(atom.font_size);
            if let Some((_, _, h)) = atom.inline_object {
                max_obj_height = max_obj_height.max(h);
            }
        }
    }
    (max_font_size * config.line_height_mult)
        .max(max_obj_height + 6.0)
        .max(12.0)
}

fn adjusted_glue_width(width: f32, stretch: f32, shrink: f32, justified_ratio: Option<f32>) -> f32 {
    let Some(ratio) = justified_ratio else {
        return width;
    };
    if ratio >= 0.0 {
        width + ratio * stretch
    } else {
        (width + ratio * shrink).max(width * 0.5)
    }
}

struct LineAssembler {
    y_top: f32,
    line_height: f32,
    baseline_y: f32,
    x: f32,
    glyphs: Vec<PositionedGlyph>,
    inline_boxes: Vec<PositionedInlineObject>,
    caret_spans: Vec<CaretSpan>,
    byte_start: Option<usize>,
    byte_end: usize,
    last_glyph_font: Option<LastGlyphFont>,
}

impl LineAssembler {
    fn new(y_top: f32, line_height: f32, start_x: f32, hard_line_start: usize) -> Self {
        Self {
            y_top,
            line_height,
            baseline_y: y_top + line_height * 0.74,
            x: start_x,
            glyphs: Vec::new(),
            inline_boxes: Vec::new(),
            caret_spans: Vec::new(),
            byte_start: None,
            byte_end: hard_line_start,
            last_glyph_font: None,
        }
    }

    fn emit_box(&mut self, payload: &BoxPayload) {
        for atom in &payload.atoms {
            self.emit_atom(atom);
        }
    }

    fn emit_atom(&mut self, atom: &ShapedAtom) {
        self.byte_start = Some(
            self.byte_start
                .map_or(atom.byte_range.start, |cur| cur.min(atom.byte_range.start)),
        );
        self.byte_end = self.byte_end.max(atom.byte_range.end);

        if let Some((ref obj, w, h)) = atom.inline_object {
            self.inline_boxes.push(PositionedInlineObject {
                rect: Rect {
                    x: self.x,
                    y: self.baseline_y - h * 0.8,
                    width: w,
                    height: h,
                },
                baseline_y: self.baseline_y,
                object: obj.clone(),
                display_byte_range: atom.byte_range.clone(),
            });
            self.caret_spans.push(CaretSpan {
                x_start: self.x,
                x_end: self.x + w,
                display_byte_range: atom.byte_range.clone(),
                is_rtl: false,
            });
            self.x += w;
            return;
        }

        if atom.is_space {
            let space_w = atom.advance.max(atom.font_size * 0.25);
            self.caret_spans.push(CaretSpan {
                x_start: self.x,
                x_end: self.x + space_w,
                display_byte_range: atom.byte_range.clone(),
                is_rtl: false,
            });
            self.x += space_w;
            return;
        }

        let mut gx = self.x;
        for rg in &atom.glyphs {
            self.glyphs.push(PositionedGlyph {
                font_data: Arc::clone(&atom.font_data),
                font_index: atom.font_index,
                font_size: atom.font_size,
                normalized_coords: atom.normalized_coords,
                glyph_id: rg.id,
                x: gx + rg.x_offset,
                y: self.baseline_y - rg.y_offset,
                advance: rg.advance,
                style: atom.style,
                display_byte_range: atom.byte_range.clone(),
            });
            gx += rg.advance;
        }
        let span_w = if atom.advance > 0.0 {
            atom.advance
        } else {
            (gx - self.x).max(0.0)
        };
        self.caret_spans.push(CaretSpan {
            x_start: self.x,
            x_end: self.x + span_w,
            display_byte_range: atom.byte_range.clone(),
            is_rtl: false,
        });
        self.last_glyph_font = Some((
            Arc::clone(&atom.font_data),
            atom.font_index,
            atom.font_size,
            atom.normalized_coords,
            atom.style,
        ));
        self.x += atom.advance;
    }

    fn emit_glue(&mut self, width: f32, range: Option<&Range<usize>>) {
        if let Some(gr) = range {
            self.byte_start = Some(
                self.byte_start
                    .map_or(gr.start, |cur| cur.min(gr.start)),
            );
            self.byte_end = self.byte_end.max(gr.end);
            self.caret_spans.push(CaretSpan {
                x_start: self.x,
                x_end: self.x + width,
                display_byte_range: gr.clone(),
                is_rtl: false,
            });
        }
        self.x += width;
    }

    fn append_wrap_space(&mut self, width: f32, range: &Range<usize>) {
        self.byte_end = self.byte_end.max(range.end);
        self.caret_spans.push(CaretSpan {
            x_start: self.x,
            x_end: self.x + width,
            display_byte_range: range.clone(),
            is_rtl: false,
        });
    }

    fn append_discretionary_hyphen(&mut self) {
        let Some((font_data, font_index, font_size, normalized_coords, style)) =
            self.last_glyph_font.take()
        else {
            return;
        };
        let Some((gid, adv)) = lookup_hyphen_glyph(&font_data, font_index, font_size) else {
            return;
        };
        self.glyphs.push(PositionedGlyph {
            font_data,
            font_index,
            font_size,
            normalized_coords,
            glyph_id: gid,
            x: self.x,
            y: self.baseline_y,
            advance: adv,
            style,
            display_byte_range: self.byte_end..self.byte_end,
        });
        self.x += adv;
    }

    fn shift_x(&mut self, dx: f32) {
        if dx.abs() <= 1e-4 {
            return;
        }
        for g in &mut self.glyphs {
            g.x += dx;
        }
        for ib in &mut self.inline_boxes {
            ib.rect.x += dx;
        }
        for cs in &mut self.caret_spans {
            cs.x_start += dx;
            cs.x_end += dx;
        }
        self.x += dx;
    }

    fn finish(
        self,
        bl: &BrokenLine,
        default_start: usize,
        geom: (f32, f32, f32),
    ) -> PositionedLine {
        let (x_origin, left_hang_px, width) = geom;
        let byte_start = self.byte_start.unwrap_or(default_start);
        PositionedLine {
            y_top: self.y_top,
            baseline_y: self.baseline_y,
            line_height: self.line_height,
            x_origin,
            width,
            left_hang_px,
            right_hang_px: bl.right_hang_px,
            ends_with_hyphen: bl.ends_with_hyphen,
            display_byte_range: byte_start..self.byte_end,
            glyphs: self.glyphs,
            inline_boxes: self.inline_boxes,
            caret_spans: self.caret_spans,
        }
    }
}

fn position_broken_line(
    bl: &BrokenLine,
    line_idx: usize,
    last_line_idx: usize,
    ctx: &HardLineContext<'_>,
    y_cursor: f32,
) -> PositionedLine {
    let line_height = compute_line_height(&ctx.kp_items[bl.item_range.clone()], ctx.config);
    let line_indent = if line_idx > 0 {
        ctx.config.hanging_indent_px.max(0.0)
    } else {
        0.0
    };
    let is_centered = ctx.config.alignment == AlignmentMode::Centered;
    let left_hang = if is_centered { 0.0 } else { bl.left_hang_px };
    let start_x = line_indent - left_hang;
    let mut assembler = LineAssembler::new(y_cursor, line_height, start_x, ctx.hard_line_start);

    let justified_ratio = (ctx.config.alignment == AlignmentMode::Justified
        && line_idx < last_line_idx
        && bl.adjustment_ratio.is_finite())
    .then_some(bl.adjustment_ratio);

    for item_idx in bl.item_range.clone() {
        match &ctx.kp_items[item_idx] {
            KpItem::Box { payload, .. } => assembler.emit_box(payload),
            KpItem::Glue {
                width,
                stretch,
                shrink,
            } => {
                let w = adjusted_glue_width(*width, *stretch, *shrink, justified_ratio);
                assembler.emit_glue(w, ctx.glue_ranges[item_idx].as_ref());
            }
            KpItem::Penalty { .. } => {}
        }
    }

    // Include the consumed wrap-boundary space at the end of a wrapped line so
    // caret movement and selection highlight pass smoothly through wrap spaces.
    if line_idx < last_line_idx
        && bl.item_range.end < ctx.kp_items.len()
        && let KpItem::Glue { width, .. } = ctx.kp_items[bl.item_range.end]
        && let Some(ref gr) = ctx.glue_ranges[bl.item_range.end]
    {
        assembler.append_wrap_space(width, gr);
    }

    // Append discretionary hyphen glyph when Knuth-Plass broke inside a word.
    if bl.ends_with_hyphen {
        assembler.append_discretionary_hyphen();
    }

    let content_w = (assembler.x - start_x).max(0.0);
    let x_origin = if is_centered {
        let shift = ((ctx.config.measure_px - line_indent - content_w) * 0.5).max(0.0);
        assembler.shift_x(shift);
        line_indent + shift
    } else {
        line_indent
    };
    let line_width = if is_centered {
        content_w
    } else {
        assembler.x + left_hang
    };

    assembler.finish(
        bl,
        ctx.hard_line_start,
        (x_origin, left_hang, line_width),
    )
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
        r.style.is_bold().hash(&mut h);
        r.style.is_italic().hash(&mut h);
        r.style.is_strikethrough().hash(&mut h);
        r.style.is_code().hash(&mut h);
        r.style.heading_level.hash(&mut h);
        r.style.is_syntax_marker().hash(&mut h);
        r.style.is_link().hash(&mut h);
        r.style.is_citation().hash(&mut h);
        r.style.is_footnote_ref().hash(&mut h);
        r.object.is_some().hash(&mut h);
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
