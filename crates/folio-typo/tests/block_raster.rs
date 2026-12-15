//! Level 1 BDD scenarios and Level 2 stateless PBTs for `folio_typo::block_raster`
//! (pure-CPU high-DPI PNG rasterization of Markdown tables and display LaTeX equations).

use folio_typo::{
    BlockRasterOptions, FontLibrary, RenderedBlockPng, rasterize_math_png, rasterize_table_png,
};
use image::{GenericImageView, ImageFormat};
use proptest::prelude::*;

fn decode_and_verify_png(rendered: &RenderedBlockPng) -> image::RgbaImage {
    assert!(
        rendered.png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "output must begin with PNG signature"
    );
    assert!(rendered.width > 0 && rendered.height > 0);
    let img = image::load_from_memory_with_format(&rendered.png_bytes, ImageFormat::Png)
        .expect("output bytes must decode cleanly as PNG");
    let (w, h) = img.dimensions();
    assert_eq!(w, rendered.width);
    assert_eq!(h, rendered.height);
    img.to_rgba8()
}

fn count_dark_ink_pixels(rgba: &image::RgbaImage) -> usize {
    rgba.pixels()
        .filter(|p| p[3] == 255 && (p[0] < 180 || p[1] < 180 || p[2] < 180))
        .count()
}

fn count_light_paper_pixels(rgba: &image::RgbaImage) -> usize {
    rgba.pixels()
        .filter(|p| p[3] == 255 && p[0] > 240 && p[1] > 240 && p[2] > 240)
        .count()
}

// =========================================================================
// Level 1 BDD scenarios
// =========================================================================

#[test]
fn given_markdown_table_when_rasterized_then_produces_decodable_high_dpi_png_with_visible_ink() {
    let fonts = FontLibrary::load_default();
    let headers = vec![
        "Platform".to_owned(),
        "Protocol".to_owned(),
        "Notes".to_owned(),
    ];
    let rows = vec![
        vec![
            "**Offprint**".to_owned(),
            "`ATProto`".to_owned(),
            "Direct PDS write with OAuth 2.1 DPoP".to_owned(),
        ],
        vec![
            "**Substack**".to_owned(),
            "ProseMirror JSON".to_owned(),
            "Browser companion bridge over 127.0.0.1".to_owned(),
        ],
    ];

    // When rasterized at default 2x scale
    let out = rasterize_table_png(&headers, &rows, &fonts, &BlockRasterOptions::default())
        .expect("table must rasterize cleanly");

    // Then the PNG decodes with crisp 2x width and both light paper and dark ink pixels
    let rgba = decode_and_verify_png(&out);
    assert!(out.width >= 400 && out.width <= 1600, "unexpected width {}", out.width);
    assert!(out.height >= 80 && out.height <= 4000, "unexpected height {}", out.height);
    assert!(count_light_paper_pixels(&rgba) > 1000);
    assert!(count_dark_ink_pixels(&rgba) > 500);
}

#[test]
fn given_empty_table_when_rasterized_then_returns_validation_error() {
    let fonts = FontLibrary::load_default();
    let err = rasterize_table_png(&[], &[], &fonts, &BlockRasterOptions::default())
        .expect_err("empty table must fail cleanly");
    assert!(err.to_lowercase().contains("empty"));
}

#[test]
fn given_display_math_equation_when_rasterized_then_produces_decodable_png_with_fraction_and_ink() {
    let fonts = FontLibrary::load_default();
    let tex = r"\int_0^\infty \frac{x^3}{e^x - 1}\,dx = \frac{\pi^4}{15}";

    let out = rasterize_math_png(tex, &fonts, &BlockRasterOptions::default())
        .expect("display math must rasterize cleanly");
    let rgba = decode_and_verify_png(&out);

    assert!(out.width >= 100 && out.width <= 2000);
    assert!(out.height >= 40 && out.height <= 1200);
    assert!(count_light_paper_pixels(&rgba) > 500);
    assert!(count_dark_ink_pixels(&rgba) > 150);
}

#[test]
fn given_multiline_over_limit_math_when_rasterized_then_renders_all_lines_within_bounds() {
    let fonts = FontLibrary::load_default();
    let single = rasterize_math_png(r"a_1 + b_1 = c_1", &fonts, &BlockRasterOptions::default())
        .expect("single-line math");
    let multi_tex = (1..=8)
        .map(|i| format!(r"x_{i} = \frac{{a_{i}^2 + b_{i}^2}}{{c_{i} + 1}}"))
        .collect::<Vec<_>>()
        .join(" \\\\\n");
    let multi = rasterize_math_png(&multi_tex, &fonts, &BlockRasterOptions::default())
        .expect("multi-line math");
    let rgba = decode_and_verify_png(&multi);

    assert!(
        multi.height > single.height * 3,
        "8-line equation height {} should be substantially taller than single-line {}",
        multi.height,
        single.height
    );
    assert!(count_dark_ink_pixels(&rgba) > 400);
}

#[test]
fn given_blank_math_when_rasterized_then_returns_validation_error() {
    let fonts = FontLibrary::load_default();
    let err = rasterize_math_png("   \n\t  ", &fonts, &BlockRasterOptions::default())
        .expect_err("blank math must fail cleanly");
    assert!(err.to_lowercase().contains("empty"));
}

#[test]
fn given_non_finite_options_wide_table_and_star_header_when_rasterized_then_stays_bounded_and_keeps_top_border()
{
    let fonts = FontLibrary::load_default();

    // 1. NaN / Inf options fall back safely to finite defaults instead of propagating NaN
    let nan_opts = BlockRasterOptions {
        max_width_pt: f32::NAN,
        font_size_pt: f32::INFINITY,
        scale: f32::NEG_INFINITY,
    };
    let nan_out = rasterize_table_png(
        &["Metric *USD*".to_owned(), "a * b".to_owned()],
        &[vec!["10".to_owned(), "20".to_owned()]],
        &fonts,
        &nan_opts,
    )
    .expect("non-finite options must sanitize cleanly");
    let nan_rgba = decode_and_verify_png(&nan_out);
    assert!(nan_out.width >= 400 && nan_out.width <= 1600);
    assert!(count_dark_ink_pixels(&nan_rgba) > 100);

    // Top border at y = TABLE_OUTER_PAD_PT (12 pt) * scale (2.0) = 24 px must not be overwritten by HEADER_BG
    let mid_x = nan_out.width / 2;
    let top_px = nan_rgba.get_pixel(mid_x, 24);
    assert_eq!(
        top_px.0,
        [220, 222, 226, 255],
        "1pt top border must remain visible above HEADER_BG"
    );

    // 2. Wide 18-column table must fit strictly inside max_width_pt * scale without clipping
    let headers: Vec<String> = (1..=18).map(|i| format!("C{i}")).collect();
    let rows = vec![(1..=18).map(|i| format!("{i}")).collect()];
    let opts = BlockRasterOptions {
        max_width_pt: 680.0,
        font_size_pt: 14.0,
        scale: 2.0,
    };
    let wide = rasterize_table_png(&headers, &rows, &fonts, &opts).expect("wide 18-col table");
    let _ = decode_and_verify_png(&wide);
    assert!(
        wide.width <= (opts.max_width_pt * opts.scale).ceil() as u32 + 2,
        "18-column table width {} must fit within max_width_pt * scale",
        wide.width
    );

    // 3. Pre-styled DisplayProjection table preserves inline runs without double-parsing literal *foo*
    let header_proj = vec![folio_core::DisplayProjection::from_styled_runs(
        "Literal *Header*".to_owned(),
        vec![folio_core::StyledRun {
            display_range: 0.."Literal *Header*".len(),
            style: folio_core::RunStyle::default(),
            object: None,
        }],
    )];
    let body_proj = vec![vec![folio_core::DisplayProjection::from_styled_runs(
        "Escaped *italic*".to_owned(),
        vec![folio_core::StyledRun {
            display_range: 0.."Escaped *italic*".len(),
            style: folio_core::RunStyle::default().with_italic(true),
            object: None,
        }],
    )]];
    let styled = folio_typo::rasterize_styled_table_png(&header_proj, &body_proj, &fonts, &opts)
        .expect("styled table rasterization");
    let styled_rgba = decode_and_verify_png(&styled);
    assert!(count_dark_ink_pixels(&styled_rgba) > 100);

    // 4. Exceeding 32 columns returns an explicit validation error instead of clipping
    let too_wide: Vec<String> = (1..=33).map(|i| format!("C{i}")).collect();
    assert!(rasterize_table_png(&too_wide, &[], &fonts, &opts).is_err());
}

#[test]
fn regression_math_rasterizer_preserves_latex_matrices_and_nested_environments() {
    let fonts = FontLibrary::load_default();
    let opts = BlockRasterOptions::default();

    let single_line = r"\begin{pmatrix} 1 & 2 \\ 3 & 4 \end{pmatrix}";
    let multi_line = "\\begin{pmatrix}\n1 & 2 \\\\\n3 & 4\n\\end{pmatrix}";

    let out_single = rasterize_math_png(single_line, &fonts, &opts)
        .expect("single-line pmatrix must rasterize");
    let out_multi = rasterize_math_png(multi_line, &fonts, &opts)
        .expect("multi-line formatted pmatrix must rasterize");

    let _ = decode_and_verify_png(&out_single);
    let _ = decode_and_verify_png(&out_multi);

    // Both representations of the exact same 2x2 matrix must produce identical PNG dimensions and
    // identical rendered pixels (neither should split on `\\` or `\n` inside `\begin{pmatrix}`).
    assert_eq!(
        out_single.png_bytes, out_multi.png_bytes,
        "single-line and multi-line formatted pmatrix must render identically without splitting inner \\\\ or \\n"
    );

    // Outer `\\` outside `\begin{...}...\end{...}` must still split into separate display lines.
    let two_lines = r"A = \begin{pmatrix} 1 & 2 \\ 3 & 4 \end{pmatrix} \\ B = \begin{bmatrix} 5 & 6 \\ 7 & 8 \end{bmatrix}";
    let out_two = rasterize_math_png(two_lines, &fonts, &opts)
        .expect("two-line expression with two matrices must rasterize");
    let _ = decode_and_verify_png(&out_two);
    assert!(
        out_two.height > (out_single.height as f32 * 1.5) as u32,
        "two stacked matrix lines (h={}) must be substantially taller than one matrix (h={})",
        out_two.height,
        out_single.height
    );
}

#[test]
fn regression_table_and_math_rasterizers_fit_canvas_bounds_without_silent_clipping() {
    let fonts = FontLibrary::load_default();

    // 1. Wide table at max_width_pt = 960.0 and scale = 3.0 (960 * 3 = 2880 > MAX_CANVAS_W_PX = 2048)
    // must scale down to fit MAX_CANVAS_W_PX so the rightmost outer border is NOT clipped off!
    let wide_opts = BlockRasterOptions {
        max_width_pt: 960.0,
        font_size_pt: 16.0,
        scale: 3.0,
    };
    let wide = rasterize_table_png(
        &["Col A".to_owned(), "Col B".to_owned(), "Col C".to_owned()],
        &[vec!["1".to_owned(), "2".to_owned(), "3".to_owned()]],
        &fonts,
        &wide_opts,
    )
    .expect("wide 960pt 3x table must fit by scaling down to MAX_CANVAS_W_PX");
    let wide_rgba = decode_and_verify_png(&wide);
    assert!(wide.width <= 2048);

    // Check that the right outer border (non-white pixel) exists inside the rightmost 40px margin.
    let mid_y = wide.height / 2;
    let right_border_present = (wide.width.saturating_sub(40)..wide.width).any(|x| {
        let p = wide_rgba.get_pixel(x, mid_y).0;
        p != [255, 255, 255, 255] && p != [245, 245, 247, 255] && p != [250, 250, 251, 255]
    });
    assert!(
        right_border_present,
        "right outer table border must remain visible inside the 2048px canvas (not silently clipped)"
    );

    // 2. Moderately tall multi-line math whose 2x height exceeds 4096 px (but 1x fits) must scale
    // down and render the bottom line cleanly instead of clipping it off.
    let tall_fit_tex = (1..=65)
        .map(|i| format!(r"x_{i} = \frac{{a_{i} + 1}}{{b_{i} + 2}}"))
        .collect::<Vec<_>>()
        .join(" \\\\\n");
    let tall_fit = rasterize_math_png(&tall_fit_tex, &fonts, &BlockRasterOptions::default())
        .expect("65-line equation must scale down to fit MAX_CANVAS_H_PX");
    let tall_rgba = decode_and_verify_png(&tall_fit);
    assert!(tall_fit.height <= 4096);
    // Verify the very bottom margin (~16pt * scale) is clean paper AND ink exists right above it.
    let bottom_band_y0 = tall_fit.height.saturating_sub(140);
    let bottom_band_y1 = tall_fit.height.saturating_sub(15);
    let mut bottom_ink = 0usize;
    for y in bottom_band_y0..bottom_band_y1 {
        for x in 0..tall_fit.width {
            let p = tall_rgba.get_pixel(x, y).0;
            if p[0] < 180 || p[1] < 180 || p[2] < 180 {
                bottom_ink += 1;
            }
        }
    }
    assert!(bottom_ink > 20, "bottom lines must remain visible after scale-to-fit");

    // 3. Extremely tall math exceeding MAX_CANVAS_H_PX even at scale 1.0 must return Err.
    let too_tall_tex = (1..=160)
        .map(|i| format!(r"y_{i} = \frac{{a_{i} + b_{i}}}{{c_{i} + 1}}"))
        .collect::<Vec<_>>()
        .join(" \\\\\n");
    assert!(
        rasterize_math_png(&too_tall_tex, &fonts, &BlockRasterOptions::default()).is_err(),
        "equation exceeding 4096px even at 1x must return Err instead of silently clipping"
    );
}

#[test]
fn regression_table_cells_render_inline_math_with_visible_ink() {
    let fonts = FontLibrary::load_default();
    let opts = BlockRasterOptions::default();

    let empty_body = rasterize_table_png(
        &["Formula".to_owned()],
        &[vec!["".to_owned()]],
        &fonts,
        &opts,
    )
    .expect("empty-cell baseline table");
    let math_body = rasterize_table_png(
        &["Formula".to_owned()],
        &[vec![r"$\frac{\alpha + \beta}{\gamma} + x^2$".to_owned()]],
        &fonts,
        &opts,
    )
    .expect("inline-math table");

    let empty_rgba = decode_and_verify_png(&empty_body);
    let math_rgba = decode_and_verify_png(&math_body);

    let empty_ink = count_dark_ink_pixels(&empty_rgba);
    let math_ink = count_dark_ink_pixels(&math_rgba);
    assert!(
        math_ink > empty_ink + 80,
        "table cell containing inline LaTeX must render visible math ink (math_ink={math_ink}, empty_ink={empty_ink})"
    );
}

// =========================================================================
// Level 2 stateless PBTs
// =========================================================================

fn arb_table_cell() -> impl Strategy<Value = String> {
    prop_oneof![
        "[A-Za-z0-9 ,.-]{1,22}",
        "[A-Za-z0-9]{1,10}".prop_map(|s| format!("**{s}**")),
        "[A-Za-z0-9_]{1,10}".prop_map(|s| format!("`{s}`")),
        Just("α + β ≤ γ".to_owned()),
        Just(String::new()),
    ]
}

fn arb_math_expr() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(r"E = mc^2".to_owned()),
        Just(r"\frac{\alpha + \beta}{\gamma^2 + 1}".to_owned()),
        Just(r"\sum_{i=1}^{n} x_i^2 = \sqrt{y}".to_owned()),
        Just(r"a = b \\ c = \frac{d}{e}".to_owned()),
        Just(r"\begin{pmatrix} 1 & 2 \\ 3 & 4 \end{pmatrix}".to_owned()),
        "[a-z]{1,3}".prop_map(|v| format!(r"{v}_0 + {v}_1 = 1")),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 24,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_table_rasterizer_produces_valid_deterministic_bounded_pngs_across_ragged_tables(
        headers in prop::collection::vec(arb_table_cell(), 1..5),
        rows in prop::collection::vec(prop::collection::vec(arb_table_cell(), 0..6), 0..5),
        scale in prop_oneof![Just(1.0f32), Just(2.0f32)],
    ) {
        let fonts = FontLibrary::load_default();
        let opts = BlockRasterOptions {
            max_width_pt: 640.0,
            font_size_pt: 15.0,
            scale,
        };
        let first = rasterize_table_png(&headers, &rows, &fonts, &opts)
            .expect("non-empty table must rasterize");
        let second = rasterize_table_png(&headers, &rows, &fonts, &opts)
            .expect("second rasterize must succeed");

        prop_assert_eq!(&first.png_bytes, &second.png_bytes);
        let rgba = decode_and_verify_png(&first);
        prop_assert!(first.width <= 1600);
        prop_assert!(first.height <= 4096);
        prop_assert!(count_light_paper_pixels(&rgba) > 0);
        let has_text = headers.iter().any(|c| !c.trim().is_empty())
            || rows.iter().flatten().any(|c| !c.trim().is_empty());
        if has_text {
            prop_assert!(count_dark_ink_pixels(&rgba) > 0);
        } else {
            let non_white = rgba
                .pixels()
                .filter(|p| p[0] < 250 || p[1] < 250 || p[2] < 250)
                .count();
            prop_assert!(non_white > 0);
        }
    }

    #[test]
    fn pbt_math_rasterizer_produces_valid_deterministic_bounded_pngs(
        tex in arb_math_expr(),
        scale in prop_oneof![Just(1.0f32), Just(2.0f32)],
    ) {
        let fonts = FontLibrary::load_default();
        let opts = BlockRasterOptions {
            max_width_pt: 640.0,
            font_size_pt: 16.0,
            scale,
        };
        let first = rasterize_math_png(&tex, &fonts, &opts)
            .expect("non-empty math must rasterize");
        let second = rasterize_math_png(&tex, &fonts, &opts)
            .expect("second rasterize must succeed");

        prop_assert_eq!(&first.png_bytes, &second.png_bytes);
        let rgba = decode_and_verify_png(&first);
        prop_assert!(first.width <= 2048);
        prop_assert!(first.height <= 4096);
        prop_assert!(count_light_paper_pixels(&rgba) > 0);
        prop_assert!(count_dark_ink_pixels(&rgba) > 0);
    }
}
