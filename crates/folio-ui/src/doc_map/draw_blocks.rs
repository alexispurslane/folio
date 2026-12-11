//! Geometric miniature silhouettes rendered inside `UnifiedDocumentMap` for structured
//! blocks (Code, LaTeX, Table, Image, and Todo warning-cone placeholders).

use iced::advanced::renderer::Quad;
use iced::{Background, Border, Color, Point, Rectangle, Shadow, Size};

use super::widget::{DrawPalette, ItemHighlight};

pub(super) fn fill_simple_quad<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    bounds: Rectangle,
    color: Color,
    radius: f32,
) {
    renderer.fill_quad(
        Quad {
            bounds,
            border: Border {
                radius: radius.into(),
                ..Border::default()
            },
            shadow: Shadow::default(),
            snap: true,
        },
        Background::Color(color),
    );
}

pub(super) fn fill_bordered_quad<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    bounds: Rectangle,
    fill: Color,
    border_col: Color,
    radius: f32,
) {
    renderer.fill_quad(
        Quad {
            bounds,
            border: Border {
                color: border_col,
                width: 1.0,
                radius: radius.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        },
        Background::Color(fill),
    );
}

pub(super) fn draw_code_item<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    line_count: u8,
    hit: ItemHighlight,
    dp: &DrawPalette,
) {
    let fill = if hit.is_focus {
        dp.focus_bg
    } else if let Some(col) = hit.color {
        Color::from_rgba(col.r, col.g, col.b, 0.16)
    } else {
        dp.code_bg
    };
    let border = if hit.is_focus {
        dp.accent
    } else if let Some(col) = hit.color {
        col
    } else {
        dp.border
    };
    fill_bordered_quad(renderer, rect, fill, border, 4.0);

    let vis_lines = line_count.clamp(2, 5);
    let inner_w = (rect.width - 12.0).max(12.0);
    let widths = [0.58_f32, 0.78, 0.44, 0.68, 0.36];
    let indents = [0.0_f32, 8.0, 8.0, 4.0, 0.0];
    let bar_col = hit.color.unwrap_or(dp.pill_normal);
    for i in 0..usize::from(vis_lines) {
        let bw = (inner_w * widths[i % widths.len()]).max(10.0);
        let bx = rect.x + 6.0 + indents[i % indents.len()].min(inner_w * 0.25);
        let by = rect.y + 4.5 + (i as f32) * 4.5;
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(bx, by), Size::new(bw, 2.5)),
            bar_col,
            1.25,
        );
    }
}

pub(super) fn draw_latex_item<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    hit: ItemHighlight,
    dp: &DrawPalette,
) {
    let fill = if hit.is_focus {
        dp.focus_bg
    } else if let Some(col) = hit.color {
        Color::from_rgba(col.r, col.g, col.b, 0.16)
    } else {
        dp.chrome_bg
    };
    let border = if hit.is_focus {
        dp.accent
    } else if let Some(col) = hit.color {
        col
    } else {
        dp.border
    };
    fill_bordered_quad(renderer, rect, fill, border, 4.0);

    let seg_col = hit.color.unwrap_or_else(|| {
        Color::from_rgba(dp.muted_ink.r, dp.muted_ink.g, dp.muted_ink.b, 0.55)
    });
    let cy = rect.y + rect.height * 0.5 - 1.5;
    let total_w = (rect.width * 0.46).clamp(32.0, 74.0);
    let start_x = rect.x + (rect.width - total_w) * 0.5;
    let w1 = total_w * 0.28;
    let w2 = total_w * 0.36;
    let w3 = total_w * 0.22;
    fill_simple_quad(
        renderer,
        Rectangle::new(Point::new(start_x, cy), Size::new(w1, 3.0)),
        seg_col,
        1.5,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(Point::new(start_x + w1 + 4.0, cy), Size::new(w2, 3.0)),
        seg_col,
        1.5,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(Point::new(start_x + w1 + w2 + 8.0, cy), Size::new(w3, 3.0)),
        seg_col,
        1.5,
    );
}

pub(super) fn draw_table_item<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    dims: (u8, u8),
    hit: ItemHighlight,
    dp: &DrawPalette,
) {
    let (rows, cols) = dims;
    let border = if hit.is_focus {
        dp.accent
    } else if let Some(col) = hit.color {
        col
    } else {
        dp.border
    };
    let header_fill = if hit.is_focus {
        dp.focus_bg
    } else if let Some(col) = hit.color {
        Color::from_rgba(col.r, col.g, col.b, 0.20)
    } else {
        dp.chrome_bg
    };
    fill_bordered_quad(renderer, rect, dp.paper, border, 3.0);

    let vis_rows = usize::from(rows.clamp(1, 4)) + 1;
    let vis_cols = usize::from(cols.clamp(2, 5));
    let row_h = (rect.height - 2.0) / (vis_rows as f32);
    fill_simple_quad(
        renderer,
        Rectangle::new(
            Point::new(rect.x + 1.0, rect.y + 1.0),
            Size::new((rect.width - 2.0).max(1.0), row_h),
        ),
        header_fill,
        1.5,
    );
    for r in 1..vis_rows {
        let ly = rect.y + 1.0 + (r as f32) * row_h;
        fill_simple_quad(
            renderer,
            Rectangle::new(
                Point::new(rect.x + 1.0, ly),
                Size::new((rect.width - 2.0).max(1.0), 1.0),
            ),
            dp.border,
            0.0,
        );
    }
    let col_w = (rect.width - 2.0) / (vis_cols as f32);
    for c in 1..vis_cols {
        let lx = rect.x + 1.0 + (c as f32) * col_w;
        fill_simple_quad(
            renderer,
            Rectangle::new(
                Point::new(lx, rect.y + 1.0),
                Size::new(1.0, (rect.height - 2.0).max(1.0)),
            ),
            dp.border,
            0.0,
        );
    }
}

pub(super) fn draw_image_item<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    hit: ItemHighlight,
    dp: &DrawPalette,
) {
    let border = if hit.is_focus {
        dp.accent
    } else if let Some(col) = hit.color {
        col
    } else {
        dp.border
    };
    fill_bordered_quad(renderer, rect, dp.chrome_bg, border, 4.0);

    let sil = Color::from_rgba(dp.muted_ink.r, dp.muted_ink.g, dp.muted_ink.b, 0.28);
    let inner_x = rect.x + 6.0;
    let inner_w = (rect.width - 12.0).max(8.0);
    let base_y = rect.y + rect.height - 5.0;
    fill_simple_quad(
        renderer,
        Rectangle::new(Point::new(inner_x, base_y), Size::new(inner_w, 2.0)),
        sil,
        1.0,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(
            Point::new(inner_x + inner_w * 0.14, base_y - 4.0),
            Size::new(inner_w * 0.34, 4.0),
        ),
        sil,
        1.5,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(
            Point::new(inner_x + inner_w * 0.48, base_y - 6.0),
            Size::new(inner_w * 0.30, 6.0),
        ),
        sil,
        1.5,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(
            Point::new(rect.x + rect.width - 13.0, rect.y + 5.0),
            Size::new(4.0, 4.0),
        ),
        sil,
        2.0,
    );
}

/// Renders a miniature dark video player frame with a centered right-pointing play triangle.
pub(super) fn draw_video_item<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    hit: ItemHighlight,
    dp: &DrawPalette,
) {
    let border = if hit.is_focus {
        dp.accent
    } else if let Some(col) = hit.color {
        col
    } else {
        dp.border
    };
    let fill = Color::from_rgba(dp.ink.r, dp.ink.g, dp.ink.b, 0.14);
    fill_bordered_quad(renderer, rect, fill, border, 4.0);

    // Centered miniature play badge + right-pointing triangle steps.
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;
    let play_col = hit.color.unwrap_or(dp.accent);
    for (dx, half_h) in [(-2.5_f32, 4.0_f32), (-0.5, 3.0), (1.5, 2.0), (3.0, 1.0)] {
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(cx + dx, cy - half_h), Size::new(1.8, half_h * 2.0)),
            play_col,
            0.5,
        );
    }
}

pub(super) fn draw_callout_frame<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    kind: folio_core::CalloutKind,
    dp: &DrawPalette,
) {
    let colors = dp.palette.callout_colors(kind);
    let to_col = |c: [f32; 4]| Color::from_rgba(c[0], c[1], c[2], c[3]);
    fill_bordered_quad(
        renderer,
        rect,
        to_col(colors.surface_tint),
        to_col(colors.border),
        3.5,
    );
    fill_simple_quad(
        renderer,
        Rectangle::new(Point::new(rect.x + 5.0, rect.y + 3.0), Size::new(14.0, 2.0)),
        to_col(colors.accent),
        1.0,
    );
}

/// Renders a miniature warning-outlined Todo placeholder block with a centered traffic cone.
pub(super) fn draw_todo_item<Renderer: iced::advanced::graphics::core::Renderer>(
    renderer: &mut Renderer,
    rect: Rectangle,
    hit: ItemHighlight,
    dp: &DrawPalette,
) {
    let tc = dp.palette.todo_colors();
    let to_col = |c: [f32; 4]| Color::from_rgba(c[0], c[1], c[2], c[3]);
    let fill = if hit.is_focus {
        dp.focus_bg
    } else {
        to_col(tc.surface_tint)
    };
    let border = if hit.is_focus {
        dp.accent
    } else if let Some(col) = hit.color {
        col
    } else {
        to_col(tc.outline)
    };
    renderer.fill_quad(
        Quad {
            bounds: rect,
            border: Border {
                color: border,
                width: 1.5,
                radius: 4.0.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        },
        Background::Color(fill),
    );

    // Centered miniature traffic cone built from crisp horizontal bands.
    let cx = rect.x + rect.width * 0.5;
    let top_y = rect.y + (rect.height - 13.5) * 0.5;
    let orange = to_col(tc.cone_orange);
    let stripe = to_col(tc.cone_stripe);
    let base = to_col(tc.cone_base);

    let bands: [(f32, f32, f32, Color, f32); 6] = [
        (0.0, 2.5, 2.2, orange, 0.8),
        (2.2, 4.4, 1.8, stripe, 0.3),
        (4.0, 6.2, 2.5, orange, 0.3),
        (6.5, 7.8, 1.8, stripe, 0.3),
        (8.3, 9.4, 2.7, orange, 0.4),
        (11.0, 12.6, 2.2, base, 0.8),
    ];
    for (dy, w, h, col, r) in bands {
        fill_simple_quad(
            renderer,
            Rectangle::new(Point::new(cx - w * 0.5, top_y + dy), Size::new(w, h)),
            col,
            r,
        );
    }
}
