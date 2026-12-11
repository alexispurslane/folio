use folio_ui::{PaperTheme, kit};
use iced::Background;
use iced::widget::button;

fn color_luminance(c: iced::Color) -> f32 {
    0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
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
            pick_lum > chrome_lum + 0.015,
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
