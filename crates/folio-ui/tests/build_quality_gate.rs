#[path = "../quality_gate.rs"]
#[allow(dead_code)]
mod quality_gate;

use quality_gate::{
    SourceFile, count_production_lines, detect_token_clones, lex_rust_tokens,
    tokenize_production_rust,
};

#[test]
fn quality_gate_lexer_handles_raw_byte_c_strings_utf8_chars_and_ranges() {
    // 1. Raw byte strings (`br#"..."#`) with embedded quotes + URLs (`http://`) and multi-line odd quotes.
    let svg_src = r####"
const ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"></svg>"#;
const MULTILINE: &[u8] = br#"line with one " quote
and another line"#;
const BYTE_STR: &[u8] = b"hello \"world\"";
const C_STR: &std::ffi::CStr = c"null-terminated";
const C_RAW: &std::ffi::CStr = cr#"raw "c" string"#;
const BYTE_CH: u8 = b'x';
fn after_literals() -> usize { 42 }
"####;
    let toks: Vec<String> = lex_rust_tokens(svg_src)
        .into_iter()
        .map(|t| t.text)
        .collect();
    assert!(
        toks.iter().any(|t| t.starts_with("br#\"<svg") && t.ends_with("\"#")),
        "br#\"...\"# must lex as a single token: {toks:?}"
    );
    assert!(
        toks.iter().any(|t| t.starts_with("br#\"line with one") && t.ends_with("\"#")),
        "multi-line br#\"...\"# with odd quotes must lex as a single token: {toks:?}"
    );
    assert!(
        toks.iter().any(|t| t == "b\"hello \\\"world\\\"\""),
        "b\"...\" must lex as one token: {toks:?}"
    );
    assert!(
        toks.iter().any(|t| t == "c\"null-terminated\""),
        "c\"...\" must lex as one token: {toks:?}"
    );
    assert!(
        toks.iter().any(|t| t == "cr#\"raw \"c\" string\"#"),
        "cr#\"...\"# must lex as one token: {toks:?}"
    );
    assert!(
        toks.iter().any(|t| t == "b'x'"),
        "b'x' must lex as one token: {toks:?}"
    );
    assert!(
        toks.iter().any(|t| t == "after_literals"),
        "production function after raw byte strings must remain intact: {toks:?}"
    );

    // 2. Multi-byte UTF-8 char literals and numeric ranges `0..10` / `0..doc.len()`.
    let utf8_and_range = r#"
fn glyphs() {
    let a = '▾';
    let b = '✓';
    let c = '…';
    let d = '😀';
    for i in 0..10 {
        let _ = 0..doc.len();
        let _ = 3.14_f32;
    }
}
"#;
    let u_toks: Vec<String> = lex_rust_tokens(utf8_and_range)
        .into_iter()
        .map(|t| t.text)
        .collect();
    for expected in ["'▾'", "'✓'", "'…'", "'😀'", "3.14_f32"] {
        assert!(
            u_toks.iter().any(|t| t == expected),
            "expected literal token {expected} in {u_toks:?}"
        );
    }
    assert!(
        !u_toks.iter().any(|t| t.contains("..")),
        "numeric literal scanner must not swallow `..` range operator: {u_toks:?}"
    );
    let zero_pos = u_toks.iter().position(|t| t == "0").expect("0 token");
    assert_eq!(
        &u_toks[zero_pos..zero_pos + 4],
        &["0", ".", ".", "10"],
        "0..10 must tokenize as 0, ., ., 10"
    );
}

#[test]
fn quality_gate_preserves_rust_2024_use_capturing_and_non_trailing_cfg_test() {
    // 1. Rust 2024 `impl Iterator + use<'a>` must not swallow function signature/body.
    let use_cap = r#"
use std::fmt::Debug;

pub fn iter_items<'a>(items: &'a [u32]) -> impl Iterator<Item = &'a u32> + use<'a> {
    let sentinel_before_semi = items.len();
    items.iter().take(sentinel_before_semi)
}
"#;
    let cap_toks: Vec<String> = tokenize_production_rust(use_cap)
        .into_iter()
        .map(|t| t.text)
        .collect();
    assert!(
        !cap_toks.iter().any(|t| t == "Debug"),
        "regular `use` import must still be stripped"
    );
    assert!(
        cap_toks.iter().any(|t| t == "sentinel_before_semi"),
        "Rust 2024 `use<'a>` precise capturing must NOT eat the function body: {cap_toks:?}"
    );

    // 2. Mid-file `#[cfg(test)] pub fn helper()` followed by production code and trailing `#[cfg(test)] mod unit_tests`.
    let mid_cfg = r#"
pub fn top_prod() -> usize { 1 }

#[cfg(test)]
pub fn mid_test_helper() -> usize {
    let only_in_test_helper = 999;
    only_in_test_helper
}

pub fn bottom_prod() -> usize {
    let real_production_body = 2;
    real_production_body
}

#[cfg(test)]
mod unit_tests {
    #[test]
    fn custom_named_mod() {
        let inside_unit_tests = 3;
        assert_eq!(inside_unit_tests, 3);
    }
}
"#;
    let prod_toks: Vec<String> = tokenize_production_rust(mid_cfg)
        .into_iter()
        .map(|t| t.text)
        .collect();
    assert!(
        prod_toks.iter().any(|t| t == "top_prod"),
        "top production fn must remain"
    );
    assert!(
        !prod_toks.iter().any(|t| t == "only_in_test_helper"),
        "mid-file #[cfg(test)] item must be stripped"
    );
    assert!(
        prod_toks.iter().any(|t| t == "real_production_body"),
        "production code after mid-file #[cfg(test)] item MUST NOT be discarded: {prod_toks:?}"
    );
    assert!(
        !prod_toks.iter().any(|t| t == "inside_unit_tests"),
        "#[cfg(test)] mod unit_tests (non-`tests` name) must be stripped: {prod_toks:?}"
    );

    // 3. Production line count excludes `#[cfg(test)]` blocks so co-located unit tests never penalize the 1,500-line cap.
    let mut big_with_tests = String::new();
    for i in 0..10 {
        big_with_tests.push_str(&format!("pub fn p_{i}() -> usize {{ {i} }}\n"));
    }
    big_with_tests.push_str("#[cfg(test)]\nmod unit_tests {\n");
    for i in 0..40 {
        big_with_tests.push_str(&format!("    fn t_{i}() {{ assert_eq!({i}, {i}); }}\n"));
    }
    big_with_tests.push_str("}\n");
    let prod_lines = count_production_lines(&big_with_tests);
    assert!(
        prod_lines <= 12,
        "count_production_lines must exclude #[cfg(test)] blocks (expected <= 12, got {prod_lines})"
    );

    // 4. Clone detection still catches clones placed after a mid-file `#[cfg(test)]` helper.
    let mut repeated_fn = String::new();
    for i in 0..12 {
        repeated_fn.push_str(&format!("    let v{i} = (x + {i}) * 3 + 7;\n"));
    }
    let file_a = format!("pub fn a(x: usize) -> usize {{\n{repeated_fn}    v0\n}}\n");
    let file_b = format!(
        "#[cfg(test)]\nfn helper() {{}}\n\npub fn a(x: usize) -> usize {{\n{repeated_fn}    v0\n}}\n\n#[cfg(test)]\nmod tests {{}}\n"
    );
    let reports = detect_token_clones(&[
        SourceFile {
            rel_path: "a.rs".into(),
            tokens: tokenize_production_rust(&file_a),
        },
        SourceFile {
            rel_path: "b.rs".into(),
            tokens: tokenize_production_rust(&file_b),
        },
    ]);
    assert!(
        !reports.is_empty(),
        "clone after a mid-file #[cfg(test)] item must still be detected"
    );
}
