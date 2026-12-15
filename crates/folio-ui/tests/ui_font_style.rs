//! Verifies that registering `FontLibrary::ui_font_faces()` into Iced renders normal UI text
//! upright (never falling back to `InterVariable-Italic.ttf`) even on Linux systems with zero
//! host system fonts installed.

use iced::font::{Family, Style};
use iced::{Color, Element, Font, Length, Settings, Size, Theme};
use iced_test::Simulator;
use std::borrow::Cow;
use std::fs;
use tempfile::tempdir;

fn render_font_rgba(
    fonts: &[std::sync::Arc<Vec<u8>>],
    default_family: &'static str,
    font: Font,
) -> (u32, u32, Vec<u8>) {
    let settings = Settings {
        fonts: fonts.iter().map(|b| Cow::Owned((**b).clone())).collect(),
        default_font: Font::with_name(default_family),
        ..Settings::default()
    };
    let view: Element<'static, ()> = iced::widget::container(
        iced::widget::text("HHHHHH")
            .size(48.0)
            .font(font)
            .color(Color::BLACK),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .padding(16)
    .style(|_| iced::widget::container::Style {
        background: Some(Color::WHITE.into()),
        ..Default::default()
    })
    .into();

    let mut sim = Simulator::with_size(settings, Size::new(260.0, 96.0), view);
    let snap = sim.snapshot(&Theme::Light).expect("render UI font snapshot");
    let dir = tempdir().expect("tempdir");
    assert!(snap.matches_image(dir.path().join("ui_font")).expect("write png"));
    let png_path = fs::read_dir(dir.path())
        .expect("read_dir")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "png"))
        .expect("snapshot png written");
    let img = image::open(png_path).expect("decode png").to_rgba8();
    (img.width(), img.height(), img.into_raw())
}

/// Computes the mean x-coordinate of dark ink pixels in the top half minus the bottom half of the
/// glyph band. Upright glyphs have ~0 horizontal shear; italic glyphs lean strongly right at top
/// (`top_mean_x - bottom_mean_x > 2.0 px`).
fn ink_top_minus_bottom_x_shear(w: u32, h: u32, rgba: &[u8]) -> f64 {
    let mut min_y = h;
    let mut max_y = 0u32;
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            if rgba[idx] < 180 {
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    assert!(max_y > min_y + 10, "expected visible rendered glyph ink");
    let mid_y = (min_y + max_y) / 2;

    let mut top_sum = 0.0_f64;
    let mut top_cnt = 0.0_f64;
    let mut bot_sum = 0.0_f64;
    let mut bot_cnt = 0.0_f64;
    for y in min_y..=max_y {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            if rgba[idx] < 180 {
                if y < mid_y {
                    top_sum += f64::from(x);
                    top_cnt += 1.0;
                } else if y > mid_y {
                    bot_sum += f64::from(x);
                    bot_cnt += 1.0;
                }
            }
        }
    }
    (top_sum / top_cnt) - (bot_sum / bot_cnt)
}

#[test]
fn iced_renders_bundled_inter_ui_font_upright_for_normal_and_slanted_for_italic() {
    let fonts = folio_typo::FontLibrary::load_default();
    let mut all_faces = fonts.ui_font_faces();
    let code_faces = fonts.code_font_faces();
    assert!(all_faces.len() >= 2, "expected upright + italic bundled Inter");
    assert!(!code_faces.is_empty(), "expected upright bundled monospace code font");
    all_faces.extend(code_faces);

    let ui_family: &'static str = Box::leak(fonts.ui_family.clone().into_boxed_str());
    let code_family: &'static str = Box::leak(fonts.code_family.clone().into_boxed_str());
    folio_ui::kit::register_ui_fonts(ui_family, code_family);

    let normal_font = Font {
        family: Family::Name(ui_family),
        style: Style::Normal,
        ..Font::DEFAULT
    };
    let (nw, nh, normal_rgba) = render_font_rgba(&all_faces, ui_family, normal_font);
    let (sw, sh, semibold_rgba) =
        render_font_rgba(&all_faces, ui_family, folio_ui::kit::ui_font_semibold());
    let (iw, ih, italic_rgba) =
        render_font_rgba(&all_faces, ui_family, folio_ui::kit::ui_font_italic());
    let (mw, mh, mono_rgba) =
        render_font_rgba(&all_faces, ui_family, folio_ui::kit::ui_font_mono());

    let normal_shear = ink_top_minus_bottom_x_shear(nw, nh, &normal_rgba);
    let semibold_shear = ink_top_minus_bottom_x_shear(sw, sh, &semibold_rgba);
    let italic_shear = ink_top_minus_bottom_x_shear(iw, ih, &italic_rgba);
    let mono_shear = ink_top_minus_bottom_x_shear(mw, mh, &mono_rgba);

    assert!(
        normal_shear.abs() < 1.0,
        "Style::Normal UI text must render upright (near-zero shear), got {normal_shear:.2} px"
    );
    assert!(
        semibold_shear.abs() < 1.0,
        "kit::ui_font_semibold() must render visible upright ink, got {semibold_shear:.2} px"
    );
    assert!(
        italic_shear > 2.0,
        "kit::ui_font_italic() must render slanted right at top, got {italic_shear:.2} px"
    );
    assert!(
        mono_shear.abs() < 1.0,
        "kit::ui_font_mono() must render visible upright monospace ink, got {mono_shear:.2} px"
    );
}

#[test]
fn icon_rasterization_fills_transparent_rgb_applies_alpha_and_normalizes_stroke_width() {
    use folio_ui::icons;

    let tint = Color::from_rgba(0.92, 0.91, 0.89, 0.5);
    let expected_r = (tint.r * 255.0).round() as u8;
    let expected_g = (tint.g * 255.0).round() as u8;
    let expected_b = (tint.b * 255.0).round() as u8;

    let (w, h, rgba) = icons::rasterize_icon_rgba(icons::CLOSE_SVG, 14.0, tint);
    assert_eq!(w, 28);
    assert_eq!(h, 28);

    let mut saw_transparent = false;
    let mut max_alpha = 0u8;
    for chunk in rgba.as_chunks::<4>().0 {
        if chunk[3] == 0 {
            saw_transparent = true;
        }
        max_alpha = max_alpha.max(chunk[3]);
        assert_eq!(
            (chunk[0], chunk[1], chunk[2]),
            (expected_r, expected_g, expected_b),
            "every pixel (including alpha == 0) must carry tint RGB to prevent dark-theme bilinear fringing"
        );
    }
    assert!(saw_transparent, "icon bitmap must include transparent background pixels");
    assert!(
        max_alpha > 0 && max_alpha <= 128,
        "color.a = 0.5 must scale pixel alpha (got max_alpha = {max_alpha})"
    );

    let lucide_strokes: &[(&str, &[u8])] = &[
        ("PLUS_SVG", icons::PLUS_SVG),
        ("MINUS_SVG", icons::MINUS_SVG),
        ("CLOSE_SVG", icons::CLOSE_SVG),
        ("CHEVRON_UP_SVG", icons::CHEVRON_UP_SVG),
        ("CHEVRON_DOWN_SVG", icons::CHEVRON_DOWN_SVG),
        ("CHEVRON_RIGHT_SVG", icons::CHEVRON_RIGHT_SVG),
        ("VOLUME_ON_SVG", icons::VOLUME_ON_SVG),
        ("VOLUME_MUTE_SVG", icons::VOLUME_MUTE_SVG),
        ("LINK_SVG", icons::LINK_SVG),
    ];
    for (name, bytes) in lucide_strokes {
        let svg = std::str::from_utf8(bytes).expect("utf8 svg");
        assert!(
            svg.contains("stroke-width=\"1.75\""),
            "{name} must normalize stroke-width to 1.75, got: {svg}"
        );
    }
}

#[test]
fn kit_rgba_alpha_clamps_and_elevated_popover_surface_scales_shadow_for_dark_themes() {
    use folio_ui::{PaperTheme, kit};

    assert!(
        kit::rgba_alpha([1.0, 0.5, 0.25, 0.8], 2.0).a <= 1.0,
        "rgba_alpha must clamp alpha <= 1.0"
    );
    assert!(
        kit::rgba_alpha([1.0, 0.5, 0.25, 0.8], -1.0).a >= 0.0,
        "rgba_alpha must clamp alpha >= 0.0"
    );

    let light_shadow = kit::elevated_popover_surface(PaperTheme::PaperLight.palette()).shadow.color.a;
    let sepia_shadow = kit::elevated_popover_surface(PaperTheme::WarmSepia.palette()).shadow.color.a;
    let dark_shadow = kit::elevated_popover_surface(PaperTheme::DarkInk.palette()).shadow.color.a;
    let oled_shadow = kit::elevated_popover_surface(PaperTheme::OledBlack.palette()).shadow.color.a;
    assert!(
        dark_shadow > light_shadow && oled_shadow > sepia_shadow,
        "dark themes must use stronger popover shadow alpha (light={light_shadow}, dark={dark_shadow}, oled={oled_shadow})"
    );
}

#[test]
fn cli_arg_parser_stops_at_double_dash_and_rejects_unknown_flags() {
    use folio_ui::{CliAction, parse_cli_args};
    use std::path::PathBuf;

    assert_eq!(parse_cli_args(["-V"]), Ok(CliAction::PrintVersion));
    assert_eq!(parse_cli_args(["--version"]), Ok(CliAction::PrintVersion));
    assert_eq!(parse_cli_args(["-h"]), Ok(CliAction::PrintHelp));
    assert_eq!(parse_cli_args(["--help"]), Ok(CliAction::PrintHelp));
    assert_eq!(
        parse_cli_args(["a.md", "b.md"]),
        Ok(CliAction::Run(vec![PathBuf::from("a.md"), PathBuf::from("b.md")]))
    );
    assert_eq!(
        parse_cli_args(["--", "-h", "--unknown"]),
        Ok(CliAction::Run(vec![
            PathBuf::from("-h"),
            PathBuf::from("--unknown"),
        ]))
    );
    let err = parse_cli_args(["--unknown"]).expect_err("unknown flag before -- must fail");
    assert!(
        err.contains("--unknown") && err.contains("Usage"),
        "error must name the unknown flag and print usage: {err}"
    );
    assert!(
        parse_cli_args(["-v"]).is_err(),
        "unrecognized short flag -v must fail with usage error"
    );
}
