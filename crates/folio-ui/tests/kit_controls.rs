use folio_core::CalloutKind;
use folio_ui::{PaperTheme, kit};
use iced::Background;
use iced::widget::{button, checkbox, text_editor, text_input};

fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn wcag_luminance(c: iced::Color) -> f32 {
    0.2126 * srgb_to_linear(c.r) + 0.7152 * srgb_to_linear(c.g) + 0.0722 * srgb_to_linear(c.b)
}

fn blend_over(fg: iced::Color, bg: iced::Color) -> iced::Color {
    let a = fg.a.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    iced::Color::from_rgba(
        fg.r * a + bg.r * inv,
        fg.g * a + bg.g * inv,
        fg.b * a + bg.b * inv,
        1.0,
    )
}

fn wcag_contrast(fg: iced::Color, bg: iced::Color) -> f32 {
    let eff_fg = blend_over(fg, bg);
    let l1 = wcag_luminance(eff_fg);
    let l2 = wcag_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

fn color_luminance(c: iced::Color) -> f32 {
    wcag_luminance(c)
}

fn bg_color(bg: Background) -> iced::Color {
    match bg {
        Background::Color(c) => c,
        Background::Gradient(_) => panic!("expected solid background color"),
    }
}

#[test]
fn dropdown_trigger_lifts_off_chrome_surface_and_matches_secondary_button_across_themes() {
    for theme in PaperTheme::all() {
        let p = theme.palette();
        let chrome_lum = color_luminance(kit::rgba(p.chrome_bg));
        let pick_rest = kit::dropdown_trigger_style(button::Status::Active, p);
        let pick_hover = kit::dropdown_trigger_style(button::Status::Hovered, p);
        let btn_rest = kit::secondary_button_style(button::Status::Active, p);

        let pick_bg = bg_color(
            pick_rest
                .background
                .expect("dropdown trigger must have fill"),
        );
        let pick_hover_bg = bg_color(
            pick_hover
                .background
                .expect("hovered dropdown trigger must have fill"),
        );
        let btn_bg = bg_color(
            btn_rest
                .background
                .expect("secondary button must have fill"),
        );
        let pick_lum = color_luminance(pick_bg);

        assert!(
            pick_lum > chrome_lum && wcag_contrast(pick_bg, kit::rgba(p.chrome_bg)) >= 1.05,
            "{theme:?}: dropdown trigger background ({pick_lum:.4}) must lift visibly brighter than chrome_bg ({chrome_lum:.4})"
        );
        assert!(
            (pick_bg.r - btn_bg.r).abs() < 0.002
                && (pick_bg.g - btn_bg.g).abs() < 0.002
                && (pick_bg.b - btn_bg.b).abs() < 0.002,
            "{theme:?}: dropdown trigger fill ({pick_bg:?}) must match secondary button fill ({btn_bg:?})"
        );
        assert_ne!(
            pick_bg, pick_hover_bg,
            "{theme:?}: dropdown trigger fill must react on hover like a button"
        );
        assert_ne!(
            pick_rest.border.color,
            kit::rgba(p.border),
            "{theme:?}: dropdown trigger border should be crisper than flat hairline p.border"
        );
        assert_eq!(
            pick_rest.border.color, btn_rest.border.color,
            "{theme:?}: dropdown trigger and secondary button should share the same resting border"
        );
    }
}

#[test]
fn wcag_aa_contrast_holds_across_all_four_themes() {
    for theme in PaperTheme::all() {
        let p = theme.palette();
        let paper = kit::rgba(p.paper);
        let chrome = kit::rgba(p.chrome_bg);
        let code = kit::rgba(p.code_bg);
        let ink = kit::rgba(p.ink);
        let quote_ink = kit::rgba(p.quote_ink());
        let muted = kit::rgba(p.muted_ink);
        let accent = kit::rgba(p.accent);
        let selection = kit::rgba(p.selection);

        assert_ne!(
            p.quote_ink(),
            p.ink,
            "{theme:?}: quote_ink must be visibly softer/lighter than body ink"
        );
        assert!(
            wcag_contrast(quote_ink, paper) < wcag_contrast(ink, paper),
            "{theme:?}: quote_ink should sit slightly lighter than full body ink"
        );

        // Text pairs (WCAG 2.1 AA >= 4.5:1)
        let text_pairs = [
            ("ink / paper", ink, paper),
            ("quote_ink / paper", quote_ink, paper),
            ("quote_ink / paper_recessed", quote_ink, kit::rgba(p.paper_recessed)),
            ("ink / chrome_bg", ink, chrome),
            ("ink / code_bg", ink, code),
            ("ink / selection", ink, selection),
            ("accent / paper", accent, paper),
            ("accent / chrome_bg", accent, chrome),
            ("accent / selection", accent, selection),
            ("on_accent / accent", kit::on_accent_color(p), accent),
            ("ink / search_match", ink, kit::rgba(p.search_match)),
            (
                "ink / search_focus_match",
                ink,
                kit::rgba(p.search_focus_match),
            ),
            ("ink / spell_focus_bg", ink, kit::rgba(p.spell_focus_bg)),
            ("muted_ink / paper", muted, paper),
            ("muted_ink / chrome_bg", muted, chrome),
            ("muted_ink / code_bg", muted, code),
            (
                "spell_error / spell_badge_bg",
                kit::rgba(p.spell_error),
                blend_over(kit::spell_badge_bg(p), chrome),
            ),
        ];
        for (label, fg, bg) in text_pairs {
            let ratio = wcag_contrast(fg, bg);
            assert!(
                ratio >= 4.5,
                "{theme:?}: {label} contrast {ratio:.2}:1 is below WCAG AA 4.5:1"
            );
        }

        // Auto-contrasting pill & danger button foregrounds (>= 4.5:1)
        let opaque_danger = [p.spell_error[0], p.spell_error[1], p.spell_error[2], 1.0];
        for (label, bg) in [
            ("count_badge(search_minimap_pill)", p.search_minimap_pill),
            ("count_badge(spell_error)", p.spell_error),
            ("danger_primary_button", opaque_danger),
        ] {
            let fg = kit::rgba(p.contrasting_ink(bg));
            let eff_bg = blend_over(kit::rgba(bg), chrome);
            let ratio = wcag_contrast(fg, eff_bg);
            assert!(
                ratio >= 4.5,
                "{theme:?}: {label} contrasting_ink contrast {ratio:.2}:1 is below WCAG AA 4.5:1"
            );
        }

        // Iced semantic palette colors vs chrome_bg (>= 4.5:1)
        let iced_pal = theme.to_iced_theme().palette();
        for (label, col) in [
            ("to_iced_theme.success", iced_pal.success),
            ("to_iced_theme.warning", iced_pal.warning),
            ("to_iced_theme.danger", iced_pal.danger),
        ] {
            let ratio = wcag_contrast(col, chrome);
            assert!(
                ratio >= 4.5,
                "{theme:?}: {label} / chrome_bg contrast {ratio:.2}:1 is below WCAG AA 4.5:1"
            );
        }

        // All 5 GFM Callout accents over their surface_tint (>= 4.5:1)
        for kind in [
            CalloutKind::Note,
            CalloutKind::Tip,
            CalloutKind::Important,
            CalloutKind::Warning,
            CalloutKind::Caution,
        ] {
            let colors = p.callout_colors(kind);
            let ratio = wcag_contrast(kit::rgba(colors.accent), kit::rgba(colors.surface_tint));
            assert!(
                ratio >= 4.5,
                "{theme:?}: Callout {kind:?} accent / surface_tint contrast {ratio:.2}:1 < 4.5:1"
            );
        }

        // Non-text UI components (WCAG 2.1 SC 1.4.11 >= 3.0:1)
        let minimap_ratio = wcag_contrast(kit::rgba(p.search_minimap_pill), paper);
        assert!(
            minimap_ratio >= 3.0,
            "{theme:?}: search_minimap_pill / paper contrast {minimap_ratio:.2}:1 < 3.0:1"
        );

        let input_border = kit::text_input_style(text_input::Status::Active, p)
            .border
            .color;
        assert!(
            wcag_contrast(input_border, paper) >= 3.0,
            "{theme:?}: text_input border / paper contrast {:.2}:1 < 3.0:1",
            wcag_contrast(input_border, paper)
        );
        let editor_border = kit::text_editor_style(text_editor::Status::Active, p)
            .border
            .color;
        assert!(
            wcag_contrast(editor_border, paper) >= 3.0,
            "{theme:?}: text_editor border / paper contrast {:.2}:1 < 3.0:1",
            wcag_contrast(editor_border, paper)
        );
        let cb_border = kit::checkbox_style(checkbox::Status::Active { is_checked: false }, p)
            .border
            .color;
        assert!(
            wcag_contrast(cb_border, paper) >= 3.0,
            "{theme:?}: unchecked checkbox border / paper contrast {:.2}:1 < 3.0:1",
            wcag_contrast(cb_border, paper)
        );
        let btn_style = kit::secondary_button_style(button::Status::Active, p);
        let btn_bg = bg_color(btn_style.background.expect("secondary button fill"));
        assert!(
            wcag_contrast(btn_style.border.color, btn_bg) >= 3.0
                && wcag_contrast(btn_style.border.color, chrome) >= 3.0,
            "{theme:?}: secondary button border contrast {:.2}:1 (fill) / {:.2}:1 (chrome) < 3.0:1",
            wcag_contrast(btn_style.border.color, btn_bg),
            wcag_contrast(btn_style.border.color, chrome)
        );
    }
}

#[test]
fn kit_controls_distinguish_disabled_status_from_active_across_all_themes() {
    for theme in PaperTheme::all() {
        let p = theme.palette();

        let p_act = kit::primary_button_style(button::Status::Active, p);
        let p_dis = kit::primary_button_style(button::Status::Disabled, p);
        assert_ne!(
            (p_act.background, p_act.text_color),
            (p_dis.background, p_dis.text_color),
            "{theme:?}: primary_button_style must visually distinguish Disabled"
        );

        let s_act = kit::secondary_button_style(button::Status::Active, p);
        let s_dis = kit::secondary_button_style(button::Status::Disabled, p);
        assert_ne!(
            (s_act.background, s_act.text_color),
            (s_dis.background, s_dis.text_color),
            "{theme:?}: secondary_button_style must visually distinguish Disabled"
        );

        let d_act = kit::dropdown_trigger_style(button::Status::Active, p);
        let d_dis = kit::dropdown_trigger_style(button::Status::Disabled, p);
        assert_ne!(
            (d_act.background, d_act.text_color),
            (d_dis.background, d_dis.text_color),
            "{theme:?}: dropdown_trigger_style must visually distinguish Disabled"
        );

        let c_act = kit::chrome_toggle_style(false, button::Status::Active, p);
        let c_dis = kit::chrome_toggle_style(false, button::Status::Disabled, p);
        assert_ne!(
            c_act.text_color, c_dis.text_color,
            "{theme:?}: chrome_toggle_style must visually distinguish Disabled"
        );

        let t_act = kit::tab_toggle_style(false, button::Status::Active, p);
        let t_dis = kit::tab_toggle_style(false, button::Status::Disabled, p);
        assert_ne!(
            t_act.text_color, t_dis.text_color,
            "{theme:?}: tab_toggle_style must visually distinguish Disabled"
        );

        let m_act = kit::menu_row_style(button::Status::Active, p);
        let m_dis = kit::menu_row_style(button::Status::Disabled, p);
        assert_ne!(
            m_act.text_color, m_dis.text_color,
            "{theme:?}: menu_row_style must visually distinguish Disabled"
        );

        let n_act = kit::nav_item_style(false, button::Status::Active, p);
        let n_dis = kit::nav_item_style(false, button::Status::Disabled, p);
        assert_ne!(
            n_act.text_color, n_dis.text_color,
            "{theme:?}: nav_item_style must visually distinguish Disabled"
        );

        let cb_act = kit::checkbox_style(checkbox::Status::Active { is_checked: false }, p);
        let cb_dis = kit::checkbox_style(checkbox::Status::Disabled { is_checked: false }, p);
        assert_ne!(
            (cb_act.background, cb_act.text_color, cb_act.border.color),
            (cb_dis.background, cb_dis.text_color, cb_dis.border.color),
            "{theme:?}: checkbox_style must visually distinguish Disabled"
        );

        let ti_act = kit::text_input_style(text_input::Status::Active, p);
        let ti_dis = kit::text_input_style(text_input::Status::Disabled, p);
        assert_ne!(
            (ti_act.background, ti_act.value),
            (ti_dis.background, ti_dis.value),
            "{theme:?}: text_input_style must visually distinguish Disabled"
        );

        let te_act = kit::text_editor_style(text_editor::Status::Active, p);
        let te_dis = kit::text_editor_style(text_editor::Status::Disabled, p);
        assert_ne!(
            (te_act.background, te_act.value),
            (te_dis.background, te_dis.value),
            "{theme:?}: text_editor_style must visually distinguish Disabled"
        );
    }
}
