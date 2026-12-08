//! Paragraph shaping and layout engine combining Parley, HarfRust, Knuth-Plass,
//! Liang hyphenation, and optical hanging punctuation.

use crate::fonts::{ArticleFont, FontLibrary};
use crate::knuth_plass::{
    AlignmentMode, KpItem, break_lines_knuth_plass, hyphenate_word_en_us,
    optical_protrusion_factors,
};
use crate::math::MathLayoutEngine;
use folio_core::{DisplayProjection, InlineObject, RunStyle, StyledRun};
use parley::setting::Tag;
use parley::{
    FontFamily, FontFeature, FontFeatures, FontStyle, FontWeight, GenericFamily, InlineBox,
    Layout, StyleProperty, VerticalAlign,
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
    pub enable_ligatures: bool,
    pub enable_hyphenation: bool,
    pub enable_hanging_punctuation: bool,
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
            enable_ligatures: true,
            enable_hyphenation: true,
            enable_hanging_punctuation: true,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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

/// One laid-out visual line within a paragraph.
#[derive(Debug, Clone)]
pub struct PositionedLine {
    pub y_top: f32,
    pub baseline_y: f32,
    pub line_height: f32,
    pub width: f32,
    pub left_hang_px: f32,
    pub right_hang_px: f32,
    pub ends_with_hyphen: bool,
    pub display_byte_range: Range<usize>,
    pub glyphs: Vec<PositionedGlyph>,
    pub inline_boxes: Vec<PositionedInlineObject>,
}

/// Complete laid-out geometry for one Markdown block.
#[derive(Debug, Clone)]
pub struct PositionedParagraph {
    pub lines: Vec<PositionedLine>,
    pub total_height: f32,
    pub paragraph_gap_px: f32,
}

impl PositionedParagraph {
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

        // Find the line whose display_byte_range covers `display_byte`.
        let mut chosen_line = &self.lines[self.lines.len() - 1];
        for line in &self.lines {
            if display_byte <= line.display_byte_range.end {
                chosen_line = line;
                break;
            }
        }

        let mut caret_x = -chosen_line.left_hang_px;
        for glyph in &chosen_line.glyphs {
            if display_byte <= glyph.display_byte_range.start {
                caret_x = glyph.x;
                break;
            }
            if display_byte < glyph.display_byte_range.end {
                let span = glyph.display_byte_range.len().max(1) as f32;
                let frac = (display_byte - glyph.display_byte_range.start) as f32 / span;
                caret_x = glyph.x + glyph.advance * frac;
                break;
            }
            caret_x = glyph.x + glyph.advance;
        }

        Rect {
            x: caret_x.max(0.0),
            y: chosen_line.y_top,
            width: 2.0,
            height: chosen_line.line_height,
        }
    }

    /// Maps a paragraph-local pointer `(x, y)` to the nearest `display_byte`.
    pub fn display_byte_at_point(&self, x: f32, y: f32) -> usize {
        if self.lines.is_empty() {
            return 0;
        }

        let mut chosen = &self.lines[self.lines.len() - 1];
        if y < self.lines[0].y_top {
            chosen = &self.lines[0];
        } else {
            for line in &self.lines {
                if y < line.y_top + line.line_height {
                    chosen = line;
                    break;
                }
            }
        }

        for glyph in &chosen.glyphs {
            let mid = glyph.x + glyph.advance * 0.5;
            if x < mid {
                return glyph.display_byte_range.start;
            }
        }
        chosen.display_byte_range.end
    }
}

/// Internal shaped cluster extracted from Parley/HarfRust before Knuth-Plass breaking.
#[derive(Debug, Clone)]
struct ShapedAtom {
    byte_range: Range<usize>,
    advance: f32,
    is_space: bool,
    is_newline: bool,
    font_data: Arc<Vec<u8>>,
    font_index: u32,
    font_size: f32,
    normalized_coords: VarCoords,
    style: RunStyle,
    glyphs: Vec<RawGlyph>,
    inline_object: Option<(InlineObject, f32, f32)>,
}

#[derive(Debug, Clone)]
struct RawGlyph {
    id: u32,
    x_offset: f32,
    y_offset: f32,
    advance: f32,
}

#[derive(Debug, Clone)]
struct BoxPayload {
    atoms: Vec<ShapedAtom>,
}

type LastGlyphFont = (Arc<Vec<u8>>, u32, f32, VarCoords, RunStyle);
type InlineObjPlacement = (usize, InlineObject, f32, f32);

struct CachedParagraph {
    display_text: String,
    runs: Vec<StyledRun>,
    config: TypographyConfig,
    layout: Arc<PositionedParagraph>,
}

/// Stateful paragraph shaper reusing Parley's `LayoutContext` scratch buffers across blocks.
pub struct ParagraphLayoutEngine {
    fonts: FontLibrary,
    math: Option<MathLayoutEngine>,
    layout_cx: parley::LayoutContext<RunStyle>,
    /// Cache mapping font blob raw pointer -> `Arc<Vec<u8>>` to avoid copying font bytes per glyph.
    blob_cache: HashMap<usize, Arc<Vec<u8>>>,
    /// Bounded pure-memoization cache of shaped paragraphs so typing in one block skips
    /// re-shaping untouched visible paragraphs in the viewport.
    para_cache: HashMap<u64, CachedParagraph>,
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
            para_cache: HashMap::new(),
        }
    }

    pub fn fonts(&self) -> &FontLibrary {
        &self.fonts
    }

    /// Shapes raw plain text with default paragraph styling.
    pub fn layout_plain(&mut self, text: &str, config: &TypographyConfig) -> PositionedParagraph {
        let proj = folio_core::DisplayProjection::from_plain_text(text);
        self.layout_projection(&proj, config)
    }

    /// Shapes and line-breaks a projected Markdown paragraph, returning a shared cached `Arc`
    /// when an identical `(display_text, runs, config)` was recently laid out.
    pub fn layout_projection_cached(
        &mut self,
        projection: &DisplayProjection,
        config: &TypographyConfig,
    ) -> Arc<PositionedParagraph> {
        let key = hash_projection_key(projection, config);
        if let Some(entry) = self.para_cache.get(&key)
            && entry.display_text == projection.display_text
            && entry.runs == projection.runs
            && entry.config == *config
        {
            return Arc::clone(&entry.layout);
        }

        let laid = Arc::new(self.layout_projection_uncached(projection, config));
        if self.para_cache.len() >= 128 {
            self.para_cache.clear();
        }
        self.para_cache.insert(
            key,
            CachedParagraph {
                display_text: projection.display_text.clone(),
                runs: projection.runs.clone(),
                config: config.clone(),
                layout: Arc::clone(&laid),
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
        let text = projection.display_text.trim_end_matches('\n');
        let base_line_height = (config.font_size_px * config.line_height_mult).max(12.0);
        let heading_lvl = projection
            .runs
            .iter()
            .map(|r| r.style.heading_level)
            .max()
            .unwrap_or(0);
        // Editorial spacing: more breathing room above a heading than below it.
        let heading_top_pad = match heading_lvl {
            1 => config.font_size_px * 0.6,
            2 => config.font_size_px * 1.15,
            3..=6 => config.font_size_px * 0.85,
            _ => 0.0,
        };
        let paragraph_gap_px = if heading_lvl > 0 {
            config.font_size_px * 0.55
        } else {
            config.font_size_px * 0.80
        };

        if text.is_empty() {
            return PositionedParagraph {
                lines: vec![PositionedLine {
                    y_top: 0.0,
                    baseline_y: config.font_size_px * 0.82,
                    line_height: base_line_height,
                    width: 0.0,
                    left_hang_px: 0.0,
                    right_hang_px: 0.0,
                    ends_with_hyphen: false,
                    display_byte_range: 0..0,
                    glyphs: Vec::new(),
                    inline_boxes: Vec::new(),
                }],
                total_height: base_line_height + paragraph_gap_px,
                paragraph_gap_px,
            };
        }

        // Step 1: Shape the paragraph with Parley + HarfRust on an unbounded line so full
        // OpenType ligatures, kerning, fallback, and BiDi run across complete words.
        let (layout, inline_objs) = self.shape_with_parley(text, &projection.runs, config);
        let atoms = self.extract_atoms(text, &layout, &inline_objs);

        if atoms.is_empty() {
            return PositionedParagraph {
                lines: Vec::new(),
                total_height: base_line_height + paragraph_gap_px,
                paragraph_gap_px,
            };
        }

        // Step 2: Convert shaped atoms into a Knuth-Plass item stream with Liang hyphenation
        // and optical margin protrusion metadata.
        let kp_items = build_kp_items(text, &atoms, config);

        // Step 3: Run global Knuth-Plass optimization.
        let broken = break_lines_knuth_plass(&kp_items, config.measure_px, config.alignment);

        // Step 4: Assemble final positioned lines and glyphs.
        let mut lines = Vec::with_capacity(broken.len());
        let mut y_cursor = heading_top_pad;
        let last_line_idx = broken.len().saturating_sub(1);

        for (line_idx, bl) in broken.iter().enumerate() {
            let mut max_font_size = config.font_size_px;
            let mut max_obj_height = 0.0_f32;
            for item in &kp_items[bl.item_range.clone()] {
                if let KpItem::Box { payload, .. } = item {
                    for atom in &payload.atoms {
                        max_font_size = max_font_size.max(atom.font_size);
                        if let Some((_, _, h)) = atom.inline_object {
                            max_obj_height = max_obj_height.max(h);
                        }
                    }
                }
            }
            let line_height = (max_font_size * config.line_height_mult)
                .max(max_obj_height + 6.0)
                .max(12.0);
            let baseline_y = y_cursor + line_height * 0.74;

            let mut x = -bl.left_hang_px;
            let mut glyphs = Vec::new();
            let mut inline_boxes = Vec::new();
            let mut line_byte_start: Option<usize> = None;
            let mut line_byte_end: usize = 0;
            let mut last_glyph_font: Option<LastGlyphFont> = None;

            let is_justified_line = config.alignment == AlignmentMode::Justified
                && line_idx < last_line_idx
                && bl.adjustment_ratio.is_finite();

            for item in &kp_items[bl.item_range.clone()] {
                match item {
                    KpItem::Box { payload, .. } => {
                        for atom in &payload.atoms {
                            line_byte_start.get_or_insert(atom.byte_range.start);
                            line_byte_end = line_byte_end.max(atom.byte_range.end);

                            if let Some((ref obj, w, h)) = atom.inline_object {
                                inline_boxes.push(PositionedInlineObject {
                                    rect: Rect {
                                        x,
                                        y: baseline_y - h * 0.8,
                                        width: w,
                                        height: h,
                                    },
                                    baseline_y,
                                    object: obj.clone(),
                                    display_byte_range: atom.byte_range.clone(),
                                });
                                x += w;
                            } else {
                                let mut gx = x;
                                for rg in &atom.glyphs {
                                    glyphs.push(PositionedGlyph {
                                        font_data: Arc::clone(&atom.font_data),
                                        font_index: atom.font_index,
                                        font_size: atom.font_size,
                                        normalized_coords: atom.normalized_coords,
                                        glyph_id: rg.id,
                                        x: gx + rg.x_offset,
                                        y: baseline_y - rg.y_offset,
                                        advance: rg.advance,
                                        style: atom.style,
                                        display_byte_range: atom.byte_range.clone(),
                                    });
                                    gx += rg.advance;
                                }
                                last_glyph_font = Some((
                                    Arc::clone(&atom.font_data),
                                    atom.font_index,
                                    atom.font_size,
                                    atom.normalized_coords,
                                    atom.style,
                                ));
                                x += atom.advance;
                            }
                        }
                    }
                    KpItem::Glue {
                        width,
                        stretch,
                        shrink,
                    } => {
                        let w = if is_justified_line {
                            if bl.adjustment_ratio >= 0.0 {
                                width + bl.adjustment_ratio * stretch
                            } else {
                                (width + bl.adjustment_ratio * shrink).max(width * 0.5)
                            }
                        } else {
                            *width
                        };
                        x += w;
                    }
                    KpItem::Penalty { .. } => {}
                }
            }

            // Append discretionary hyphen glyph when Knuth-Plass broke inside a word.
            if bl.ends_with_hyphen
                && let Some((font_data, font_index, font_size, normalized_coords, style)) =
                    last_glyph_font
                && let Some((gid, adv)) = lookup_hyphen_glyph(&font_data, font_index, font_size)
            {
                glyphs.push(PositionedGlyph {
                    font_data,
                    font_index,
                    font_size,
                    normalized_coords,
                    glyph_id: gid,
                    x,
                    y: baseline_y,
                    advance: adv,
                    style,
                    display_byte_range: line_byte_end..line_byte_end,
                });
                x += adv;
            }

            let byte_start = line_byte_start.unwrap_or(0);
            lines.push(PositionedLine {
                y_top: y_cursor,
                baseline_y,
                line_height,
                width: x + bl.left_hang_px,
                left_hang_px: bl.left_hang_px,
                right_hang_px: bl.right_hang_px,
                ends_with_hyphen: bl.ends_with_hyphen,
                display_byte_range: byte_start..line_byte_end,
                glyphs,
                inline_boxes,
            });
            y_cursor += line_height;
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

        let mut builder = self.layout_cx.ranged_builder(
            &mut self.fonts.font_cx,
            text,
            config.display_scale.max(0.5),
            false,
        );

        builder.push_default(StyleProperty::FontFamily(FontFamily::named(&primary_family)));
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
                builder.push(StyleProperty::FontSize(config.font_size_px * scale), r.clone());
                builder.push(StyleProperty::FontWeight(FontWeight::BOLD), r.clone());
            } else if run.style.bold {
                builder.push(StyleProperty::FontWeight(FontWeight::BOLD), r.clone());
            }

            if run.style.italic {
                builder.push(StyleProperty::FontStyle(FontStyle::Italic), r.clone());
            }
            if run.style.code {
                builder.push(
                    StyleProperty::FontFamily(FontFamily::named(&code_family)),
                    r.clone(),
                );
                builder.push(StyleProperty::FontSize(config.font_size_px * 0.90), r.clone());
            }

            if let Some(ref obj) = run.object {
                let (w, h) = estimate_inline_object_size(obj, config.font_size_px, self.math.as_ref());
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

                for cluster in run.visual_clusters() {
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

        atoms
    }
}

fn build_kp_items(
    text: &str,
    atoms: &[ShapedAtom],
    config: &TypographyConfig,
) -> Vec<KpItem<BoxPayload>> {
    let mut items = Vec::with_capacity(atoms.len());
    let mut i = 0usize;

    while i < atoms.len() {
        let atom = &atoms[i];
        if atom.is_newline {
            items.push(KpItem::Penalty {
                width: 0.0,
                penalty: -10_000.0,
                flagged: false,
            });
            i += 1;
            continue;
        }
        if atom.is_space {
            let space_w = atom.advance.max(config.font_size_px * 0.25);
            items.push(KpItem::Glue {
                width: space_w,
                stretch: space_w * 0.65,
                shrink: space_w * 0.33,
            });
            i += 1;
            continue;
        }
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
            i += 1;
            continue;
        }

        // Collect one contiguous non-whitespace word (run of non-space/non-newline/non-object atoms).
        let word_start = i;
        while i < atoms.len()
            && !atoms[i].is_space
            && !atoms[i].is_newline
            && atoms[i].inline_object.is_none()
        {
            i += 1;
        }
        let word_atoms = &atoms[word_start..i];
        emit_word_with_hyphenation(text, word_atoms, config, &mut items);
    }

    items
}

fn emit_word_with_hyphenation(
    text: &str,
    word_atoms: &[ShapedAtom],
    config: &TypographyConfig,
    out: &mut Vec<KpItem<BoxPayload>>,
) {
    if word_atoms.is_empty() {
        return;
    }

    let first_byte = word_atoms.first().map_or(0, |a| a.byte_range.start);
    let last_byte = word_atoms.last().map_or(0, |a| a.byte_range.end);
    let word_str = text.get(first_byte..last_byte).unwrap_or("");

    let left_protrusion = if config.enable_hanging_punctuation {
        word_str
            .chars()
            .next()
            .map_or(0.0, |c| optical_protrusion_factors(c).0 * word_atoms[0].advance)
    } else {
        0.0
    };
    let right_protrusion = if config.enable_hanging_punctuation {
        word_str.chars().last().map_or(0.0, |c| {
            let last_adv = word_atoms.last().map_or(0.0, |a| a.advance);
            optical_protrusion_factors(c).1 * last_adv
        })
    } else {
        0.0
    };

    // Apply Liang hyphenation to pure alphabetic words (or words with trailing punctuation stripped).
    let alpha_word = word_str.trim_matches(|c: char| !c.is_alphabetic());
    let alpha_offset = word_str.find(alpha_word).unwrap_or(0);
    let breaks = if config.enable_hyphenation {
        hyphenate_word_en_us(alpha_word)
    } else {
        Vec::new()
    };

    if breaks.is_empty() {
        let width: f32 = word_atoms.iter().map(|a| a.advance).sum();
        out.push(KpItem::Box {
            width,
            left_protrusion,
            right_protrusion,
            payload: BoxPayload {
                atoms: word_atoms.to_vec(),
            },
        });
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
            let width: f32 = slice.iter().map(|a| a.advance).sum();
            out.push(KpItem::Box {
                width,
                left_protrusion: if !emitted_any { left_protrusion } else { 0.0 },
                right_protrusion: 0.0,
                payload: BoxPayload {
                    atoms: slice.to_vec(),
                },
            });
            out.push(KpItem::Penalty {
                width: hyphen_w,
                penalty: 50.0,
                flagged: true,
            });
            seg_start = idx;
            emitted_any = true;
            break_cursor += 1;
        }
    }

    let tail = &word_atoms[seg_start..];
    let width: f32 = tail.iter().map(|a| a.advance).sum();
    out.push(KpItem::Box {
        width,
        left_protrusion: if !emitted_any { left_protrusion } else { 0.0 },
        right_protrusion,
        payload: BoxPayload {
            atoms: tail.to_vec(),
        },
    });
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
                ((ml.width + 2.0).max(font_size * 0.5), ml.total_height().max(font_size * 1.15))
            } else {
                let chars = tex.chars().count().max(1) as f32;
                ((chars * font_size * 0.55).max(font_size), font_size * 1.35)
            }
        }
        InlineObject::Image { .. } => (font_size * 12.0, font_size * 8.0),
    }
}

fn hash_projection_key(projection: &DisplayProjection, config: &TypographyConfig) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    projection.display_text.hash(&mut h);
    projection.runs.len().hash(&mut h);
    for r in &projection.runs {
        r.display_range.start.hash(&mut h);
        r.display_range.end.hash(&mut h);
        r.style.bold.hash(&mut h);
        r.style.italic.hash(&mut h);
        r.style.strikethrough.hash(&mut h);
        r.style.code.hash(&mut h);
        r.style.heading_level.hash(&mut h);
        r.style.syntax_marker.hash(&mut h);
        r.style.link.hash(&mut h);
        r.style.citation.hash(&mut h);
        r.style.footnote_ref.hash(&mut h);
        r.object.is_some().hash(&mut h);
    }
    config.article_font.hash(&mut h);
    config.font_size_px.to_bits().hash(&mut h);
    config.line_height_mult.to_bits().hash(&mut h);
    config.measure_px.to_bits().hash(&mut h);
    config.alignment.hash(&mut h);
    config.enable_ligatures.hash(&mut h);
    config.enable_hyphenation.hash(&mut h);
    config.enable_hanging_punctuation.hash(&mut h);
    config.display_scale.to_bits().hash(&mut h);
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
