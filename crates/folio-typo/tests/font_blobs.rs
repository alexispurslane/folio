//! Level 1 BDD scenarios for `FontLibrary::from_named_font_blobs`:
//! constructing a complete typography font registry from raw `.ttf`/`.ttc`/`.otf` byte slices
//! with zero filesystem scanning.

use folio_core::{parse_block, project_block};
use folio_typo::{
    ArticleFont, FontLibrary, MathLayoutEngine, ParagraphLayoutEngine, TypographyConfig,
};
use std::collections::HashSet;

#[test]
fn bdd_from_named_font_blobs_classifies_prose_ui_code_and_math_fonts_without_fs_access() {
    // Given raw `(file_name, Vec<u8>)` blobs copied upfront from the bundled fonts
    let bundled = FontLibrary::load_default();
    let mut seen_names = HashSet::new();
    let mut blobs: Vec<(String, Vec<u8>)> = Vec::new();
    for face in &bundled.faces {
        if let Some(name) = face.path.file_name().and_then(|n| n.to_str())
            && seen_names.insert(name.to_owned())
        {
            blobs.push((name.to_owned(), face.data.as_ref().to_vec()));
        }
    }
    if let Some(math_bytes) = &bundled.math_font_data
        && seen_names.insert("STIXTwoMath-Regular.otf".to_owned())
    {
        blobs.push(("STIXTwoMath-Regular.otf".to_owned(), math_bytes.as_ref().clone()));
    }
    assert!(
        !blobs.is_empty(),
        "test fixture requires bundled fonts in FOLIO_FONT_DIR"
    );

    // When constructing FontLibrary purely from named byte blobs
    let lib = FontLibrary::from_named_font_blobs(blobs);

    // Then every prose preset resolves to a concrete bundled family (never generic sans-serif)
    for preset in ArticleFont::all() {
        let family = lib.family_name(preset);
        assert_ne!(
            family, "sans-serif",
            "preset {preset:?} must classify from named font blobs"
        );
    }

    // UI font (`Inter`), code font (`iA Writer Mono`), and math font (`STIXTwoMath`) are wired
    assert!(
        lib.ui_family.to_ascii_lowercase().contains("inter"),
        "expected Inter ui_family, got {:?}",
        lib.ui_family
    );
    assert!(lib.ui_font_bytes().is_some(), "expected upright UI font bytes");
    assert!(
        lib.ui_font_faces().len() >= 2,
        "expected both upright and italic UI font faces"
    );
    assert!(
        lib.code_family.to_ascii_lowercase().contains("mono"),
        "expected iA Writer Mono code_family, got {:?}",
        lib.code_family
    );
    assert!(
        !lib.code_font_faces().is_empty(),
        "expected upright code font faces"
    );
    assert!(
        lib.math_font_data.is_some(),
        "expected STIXTwoMath raw font bytes"
    );

    // Every registered face uses owned heap bytes (zero OS mmap)
    assert!(
        lib.faces.iter().all(|f| !f.data.is_mmap()),
        "blob-constructed faces must never be backed by OS mmap"
    );

    // Shaping prose + italic runs and laying out math both succeed from the blob library
    let math_bytes = lib.math_font_data.clone().expect("math font bytes");
    let mut engine = ParagraphLayoutEngine::new(lib);
    let raw = "Plain prose, **bold**, and *italic emphasis*.";
    let parsed = parse_block(raw);
    let proj = project_block(raw, &parsed, None, |_| None);
    let laid = engine.layout_projection(&proj, &TypographyConfig::default());
    assert!(laid.total_height > 0.0);
    assert!(!laid.lines.is_empty());

    let math_engine = MathLayoutEngine::new(math_bytes, 0);
    let math_layout = math_engine.layout(r"\frac{a+b}{c}", 18.0, true);
    assert!(math_layout.width > 0.0 && (math_layout.ascent + math_layout.descent) > 0.0);
}

#[test]
fn bdd_from_named_font_blobs_handles_empty_and_corrupt_blobs_cleanly() {
    // Given an empty iterator or malformed non-font bytes
    let empty = FontLibrary::from_named_font_blobs(Vec::<(String, Vec<u8>)>::new());
    assert!(empty.faces.is_empty());
    assert!(empty.math_font_data.is_none());
    assert_eq!(empty.family_name(ArticleFont::IaWriterQuattro), "sans-serif");

    let corrupt = FontLibrary::from_named_font_blobs(vec![(
        "not-a-font.ttf".to_owned(),
        b"definitely not sfnt bytes".to_vec(),
    )]);
    assert!(corrupt.faces.is_empty());
    assert!(corrupt.math_font_data.is_none());
}
