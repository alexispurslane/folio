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
