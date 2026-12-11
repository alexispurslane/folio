//! Crisp geometric `zeno` vector icons rasterized directly into `GlyphAtlas` at physical DPI
//! for in-canvas semantic block headers (GFM Callouts) and placeholders (Todo warning cone).

use folio_core::CalloutKind;
use zeno::{Command, Vector};

/// Stable glyph-atlas icon IDs (disjoint from font glyphs because `GlyphKey::font_ptr == 0`).
pub(super) const ICON_CALLOUT_NOTE: u32 = 1;
pub(super) const ICON_CALLOUT_TIP: u32 = 2;
pub(super) const ICON_CALLOUT_IMPORTANT: u32 = 3;
pub(super) const ICON_CALLOUT_WARNING: u32 = 4;
pub(super) const ICON_CALLOUT_CAUTION: u32 = 5;

fn push_circle(cmds: &mut Vec<Command>, cx: f32, cy: f32, r: f32) {
    // 4-segment cubic Bezier circle approximation (`k = 0.55228475`).
    let k = r * 0.552_284_8;
    cmds.push(Command::MoveTo(Vector::new(cx + r, cy)));
    cmds.push(Command::CurveTo(
        Vector::new(cx + r, cy + k),
        Vector::new(cx + k, cy + r),
        Vector::new(cx, cy + r),
    ));
    cmds.push(Command::CurveTo(
        Vector::new(cx - k, cy + r),
        Vector::new(cx - r, cy + k),
        Vector::new(cx - r, cy),
    ));
    cmds.push(Command::CurveTo(
        Vector::new(cx - r, cy - k),
        Vector::new(cx - k, cy - r),
        Vector::new(cx, cy - r),
    ));
    cmds.push(Command::CurveTo(
        Vector::new(cx + k, cy - r),
        Vector::new(cx + r, cy - k),
        Vector::new(cx + r, cy),
    ));
    cmds.push(Command::Close);
}

/// Returns `(atlas_icon_id, stroke_width_in_24px_space, path_commands)` for a GFM callout icon.
pub(super) fn callout_icon_spec(kind: CalloutKind) -> (u32, f32, Vec<Command>) {
    let mut cmds = Vec::with_capacity(24);
    match kind {
        CalloutKind::Note => {
            // Info circle with vertical stem and dot.
            push_circle(&mut cmds, 12.0, 12.0, 9.0);
            cmds.push(Command::MoveTo(Vector::new(12.0, 11.0)));
            cmds.push(Command::LineTo(Vector::new(12.0, 16.5)));
            cmds.push(Command::MoveTo(Vector::new(12.0, 7.6)));
            cmds.push(Command::LineTo(Vector::new(12.0, 7.8)));
            (ICON_CALLOUT_NOTE, 2.0, cmds)
        }
        CalloutKind::Tip => {
            // Minimalist lightbulb silhouette.
            cmds.push(Command::MoveTo(Vector::new(9.0, 18.0)));
            cmds.push(Command::LineTo(Vector::new(15.0, 18.0)));
            cmds.push(Command::MoveTo(Vector::new(10.0, 21.0)));
            cmds.push(Command::LineTo(Vector::new(14.0, 21.0)));
            cmds.push(Command::MoveTo(Vector::new(9.0, 14.5)));
            cmds.push(Command::CurveTo(
                Vector::new(6.8, 13.0),
                Vector::new(6.0, 10.6),
                Vector::new(6.5, 8.2),
            ));
            cmds.push(Command::CurveTo(
                Vector::new(7.2, 5.2),
                Vector::new(9.5, 3.5),
                Vector::new(12.0, 3.5),
            ));
            cmds.push(Command::CurveTo(
                Vector::new(14.5, 3.5),
                Vector::new(16.8, 5.2),
                Vector::new(17.5, 8.2),
            ));
            cmds.push(Command::CurveTo(
                Vector::new(18.0, 10.6),
                Vector::new(17.2, 13.0),
                Vector::new(15.0, 14.5),
            ));
            cmds.push(Command::LineTo(Vector::new(14.5, 16.0)));
            cmds.push(Command::LineTo(Vector::new(9.5, 16.0)));
            cmds.push(Command::Close);
            (ICON_CALLOUT_TIP, 2.0, cmds)
        }
        CalloutKind::Important => {
            // Speech badge with exclamation mark.
            cmds.push(Command::MoveTo(Vector::new(4.0, 5.5)));
            cmds.push(Command::LineTo(Vector::new(20.0, 5.5)));
            cmds.push(Command::LineTo(Vector::new(20.0, 16.5)));
            cmds.push(Command::LineTo(Vector::new(9.5, 16.5)));
            cmds.push(Command::LineTo(Vector::new(5.0, 20.5)));
            cmds.push(Command::LineTo(Vector::new(5.0, 16.5)));
            cmds.push(Command::LineTo(Vector::new(4.0, 16.5)));
            cmds.push(Command::Close);
            cmds.push(Command::MoveTo(Vector::new(12.0, 8.5)));
            cmds.push(Command::LineTo(Vector::new(12.0, 12.0)));
            cmds.push(Command::MoveTo(Vector::new(12.0, 14.2)));
            cmds.push(Command::LineTo(Vector::new(12.0, 14.4)));
            (ICON_CALLOUT_IMPORTANT, 2.0, cmds)
        }
        CalloutKind::Warning => {
            // Warning triangle with exclamation mark.
            cmds.push(Command::MoveTo(Vector::new(12.0, 3.5)));
            cmds.push(Command::LineTo(Vector::new(21.0, 19.5)));
            cmds.push(Command::LineTo(Vector::new(3.0, 19.5)));
            cmds.push(Command::Close);
            cmds.push(Command::MoveTo(Vector::new(12.0, 9.5)));
            cmds.push(Command::LineTo(Vector::new(12.0, 13.8)));
            cmds.push(Command::MoveTo(Vector::new(12.0, 16.4)));
            cmds.push(Command::LineTo(Vector::new(12.0, 16.6)));
            (ICON_CALLOUT_WARNING, 2.0, cmds)
        }
        CalloutKind::Caution => {
            // Octagon alert with exclamation mark.
            cmds.push(Command::MoveTo(Vector::new(8.2, 3.5)));
            cmds.push(Command::LineTo(Vector::new(15.8, 3.5)));
            cmds.push(Command::LineTo(Vector::new(20.5, 8.2)));
            cmds.push(Command::LineTo(Vector::new(20.5, 15.8)));
            cmds.push(Command::LineTo(Vector::new(15.8, 20.5)));
            cmds.push(Command::LineTo(Vector::new(8.2, 20.5)));
            cmds.push(Command::LineTo(Vector::new(3.5, 15.8)));
            cmds.push(Command::LineTo(Vector::new(3.5, 8.2)));
            cmds.push(Command::Close);
            cmds.push(Command::MoveTo(Vector::new(12.0, 8.2)));
            cmds.push(Command::LineTo(Vector::new(12.0, 13.0)));
            cmds.push(Command::MoveTo(Vector::new(12.0, 15.8)));
            cmds.push(Command::LineTo(Vector::new(12.0, 16.0)));
            (ICON_CALLOUT_CAUTION, 2.0, cmds)
        }
    }
}
