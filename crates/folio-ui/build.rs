//! Compile-time workspace code-quality gate enforced during `cargo clippy`, `cargo check`,
//! `cargo build`, and `cargo test`:
//! 1. Production Rust source files (`crates/*/src/**/*.rs`) must stay within 1,500 lines.
//! 2. Copy-paste code duplication across or within production Rust source files is rejected
//!    when an identical non-trivial Rust token sequence reaches `MIN_CLONE_TOKENS`.

mod quality_gate;
mod webgl2_glsl_gate;
mod wgsl_to_rust;

use quality_gate::{
    MAX_PRODUCTION_FILE_LINES, SourceFile, count_production_lines, detect_token_clones,
    tokenize_production_rust,
};
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    wgsl_to_rust::generate_document_shader_cpu(&manifest_dir, &out_dir);
    webgl2_glsl_gate::verify_webgl2_mali_glsl_es_safety(&manifest_dir);

    let Some(crates_dir) = manifest_dir.parent() else {
        return;
    };

    let mut rs_files = Vec::new();
    collect_workspace_src_files(crates_dir, &mut rs_files);
    rs_files.sort();

    let mut sources = Vec::with_capacity(rs_files.len());
    let mut length_errors = Vec::new();

    for path in rs_files {
        println!("cargo:rerun-if-changed={}", path.display());
        let rel_path = path
            .strip_prefix(crates_dir)
            .unwrap_or(&path)
            .display()
            .to_string();
        let text = fs::read_to_string(&path).expect("read production .rs file");
        let lines = count_production_lines(&text);
        if lines > MAX_PRODUCTION_FILE_LINES {
            length_errors.push(format!(
                "error: crates/{rel_path} has {lines} production lines (max {MAX_PRODUCTION_FILE_LINES})"
            ));
        }
        let tokens = tokenize_production_rust(&text);
        sources.push(SourceFile { rel_path, tokens });
    }

    let clones = detect_token_clones(&sources);

    if length_errors.is_empty() && clones.is_empty() {
        return;
    }

    for err in &length_errors {
        eprintln!("{err}");
    }
    for clone in &clones {
        eprintln!(
            "error: duplicated code ({} tokens): crates/{}:{}-{} matches crates/{}:{}-{}",
            clone.token_count,
            clone.file_a,
            clone.lines_a.0,
            clone.lines_a.1,
            clone.file_b,
            clone.lines_b.0,
            clone.lines_b.1,
        );
    }
    std::process::exit(1);
}

fn collect_workspace_src_files(crates_dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(crates_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let src_dir = entry.path().join("src");
        if src_dir.is_dir() {
            collect_rs_recursive(&src_dir, out);
        }
    }
}

fn collect_rs_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_recursive(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}
