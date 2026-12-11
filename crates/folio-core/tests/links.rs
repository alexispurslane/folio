use folio_core::{
    BlockData, CitationToken, InlineKind, ResolvedLinkTarget, parse_inlines, project_block_data,
    resolve_link_target, should_open_local_path_in_folio,
};
use std::path::{Path, PathBuf};

#[test]
fn parse_inlines_recognizes_markdown_angle_bracket_and_bare_autolinks() {
    let text = "See [Guide](./guide.md), <https://folio.dev/docs>, and https://en.wikipedia.org/wiki/Rust_(programming_language).";
    let spans = parse_inlines(text, 0);
    let links: Vec<(&str, &str)> = spans
        .iter()
        .filter_map(|s| match &s.kind {
            InlineKind::Link { url } => Some((&text[s.content_range.clone()], url.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        links,
        vec![
            ("Guide", "./guide.md"),
            ("https://folio.dev/docs", "https://folio.dev/docs"),
            (
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
            ),
        ]
    );
}

#[test]
fn parse_inlines_trims_trailing_punctuation_and_ignores_code_and_midword_urls() {
    let text = "Wrap (https://example.org/a(b)), bare file:///tmp/a.md! mailto <mailto:hi@example.org>, `https://in-code.test`, foohttps://midword.test, <u>under</u>, <not a link>.";
    let spans = parse_inlines(text, 0);
    let links: Vec<(&str, &str)> = spans
        .iter()
        .filter_map(|s| match &s.kind {
            InlineKind::Link { url } => Some((&text[s.content_range.clone()], url.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        links,
        vec![
            ("https://example.org/a(b)", "https://example.org/a(b)"),
            ("file:///tmp/a.md", "file:///tmp/a.md"),
            ("mailto:hi@example.org", "mailto:hi@example.org"),
        ]
    );
    assert!(spans.iter().any(|s| matches!(s.kind, InlineKind::Underline)));
    assert!(spans.iter().any(|s| matches!(s.kind, InlineKind::Code)));
}

#[test]
fn display_projection_records_only_unfocused_links() {
    let data = BlockData::text("First [one](a.md) and second https://example.org here.");

    // Unfocused block: both links are projected as clickable spans.
    let no_cite = |_: &[CitationToken]| None;
    let proj_unfocused = project_block_data(&data, None, no_cite);
    assert_eq!(proj_unfocused.links.len(), 2);
    assert_eq!(
        &proj_unfocused.display_text[proj_unfocused.links[0].display_range.clone()],
        "one"
    );
    assert_eq!(proj_unfocused.links[0].target, "a.md");
    assert_eq!(
        &proj_unfocused.display_text[proj_unfocused.links[1].display_range.clone()],
        "https://example.org"
    );
    assert_eq!(proj_unfocused.links[1].target, "https://example.org");

    // Cursor inside the first link: only the second link remains clickable.
    let inside_first = "First [on".len();
    let proj_cursor_first = project_block_data(&data, Some(inside_first), no_cite);
    assert_eq!(proj_cursor_first.links.len(), 1);
    assert_eq!(proj_cursor_first.links[0].target, "https://example.org");

    // Cursor in plain prose between both links: both links stay clickable.
    let between = "First [one](a.md) an".len();
    let proj_between = project_block_data(&data, Some(between), no_cite);
    assert_eq!(proj_between.links.len(), 2);
}

#[test]
fn resolve_link_target_classifies_external_file_absolute_home_and_relative_links() {
    let base = Path::new("/work/book/chapters");
    let home = Path::new("/home/alexis");

    // External URLs
    assert_eq!(
        resolve_link_target("https://example.org/a?b=1#c", Some(base), Some(home)),
        Some(ResolvedLinkTarget::ExternalUrl(
            "https://example.org/a?b=1#c".into()
        ))
    );
    assert_eq!(
        resolve_link_target("HTTP://example.org", Some(base), Some(home)),
        Some(ResolvedLinkTarget::ExternalUrl("HTTP://example.org".into()))
    );
    assert_eq!(
        resolve_link_target("mailto:test@example.org", Some(base), Some(home)),
        Some(ResolvedLinkTarget::ExternalUrl(
            "mailto:test@example.org".into()
        ))
    );

    // file: URIs (triple slash, localhost, single slash, relative, percent-encoded UTF-8, fragment)
    assert_eq!(
        resolve_link_target("file:///tmp/my%20notes.md#sec1", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/tmp/my notes.md"),
            fragment: Some("sec1".into()),
        })
    );
    assert_eq!(
        resolve_link_target("file://localhost/tmp/caf%C3%A9.md", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/tmp/café.md"),
            fragment: None,
        })
    );
    assert_eq!(
        resolve_link_target("file:/tmp/a/../b.md", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/tmp/b.md"),
            fragment: None,
        })
    );
    assert_eq!(
        resolve_link_target("file:sibling.md", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/work/book/chapters/sibling.md"),
            fragment: None,
        })
    );
    // Remote host file:// URI is rejected.
    assert_eq!(
        resolve_link_target("file://other-host/share/doc.md", Some(base), Some(home)),
        None
    );

    // Absolute, home-relative, and relative paths
    assert_eq!(
        resolve_link_target("/etc/hosts", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/etc/hosts"),
            fragment: None,
        })
    );
    assert_eq!(
        resolve_link_target("~/Notes/draft.folio#top", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/home/alexis/Notes/draft.folio"),
            fragment: Some("top".into()),
        })
    );
    assert_eq!(
        resolve_link_target("~/Notes/draft.folio", Some(base), None),
        None
    );
    assert_eq!(
        resolve_link_target("../outline.md", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/work/book/outline.md"),
            fragment: None,
        })
    );
    assert_eq!(
        resolve_link_target("<./part two.md>", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/work/book/chapters/part two.md"),
            fragment: None,
        })
    );
    assert_eq!(
        resolve_link_target("./unsaved.md", None, Some(home)),
        Some(ResolvedLinkTarget::UnresolvedRelative("./unsaved.md".into()))
    );

    // Rejected schemes, empty strings, and pure fragments
    for rejected in ["", "   ", "#local-heading", "javascript:alert(1)", "ftp://a/b", "https://", "mailto:"] {
        assert_eq!(
            resolve_link_target(rejected, Some(base), Some(home)),
            None,
            "expected None for {rejected:?}"
        );
    }
}

#[test]
fn should_open_local_path_in_folio_distinguishes_text_docs_from_binaries_and_dirs() {
    assert!(should_open_local_path_in_folio(Path::new("notes.md"), false, None));
    assert!(should_open_local_path_in_folio(Path::new("BOOK.FOLIO"), false, None));
    assert!(should_open_local_path_in_folio(Path::new("readme.txt"), false, None));
    assert!(!should_open_local_path_in_folio(Path::new("notes.md"), true, None));
    assert!(!should_open_local_path_in_folio(Path::new("paper.pdf"), false, Some(b"%PDF-1.7")));
    assert!(!should_open_local_path_in_folio(Path::new("photo.PNG"), false, None));
    assert!(!should_open_local_path_in_folio(Path::new("clip.mp4"), false, None));
    assert!(should_open_local_path_in_folio(
        Path::new("Makefile"),
        false,
        Some(b"all:\n\techo hello\n")
    ));
    assert!(!should_open_local_path_in_folio(
        Path::new("program"),
        false,
        Some(b"\x7fELF\x02\x01\x01\x00")
    ));
    assert!(!should_open_local_path_in_folio(
        Path::new("raw.bin"),
        false,
        Some(&[0xff, 0xfe, 0xfd])
    ));
}

#[test]
fn autolink_and_target_resolver_handle_boundary_punctuation_escapes_and_path_normalization() {
    // Angle-bracket autolinks reject empty brackets, nested `<`, whitespace, and empty bodies,
    // and consume the exact closing `>` in DisplayProjection.
    let bad_angles = "<> <mailto:a<b.org> <mailto:a b.org> <https://> <mailto:> <file:>";
    assert!(parse_inlines(bad_angles, 0).is_empty());

    let no_cite = |_: &[CitationToken]| None;
    let angle_proj = project_block_data(&BlockData::text("<https://folio.dev>!"), None, no_cite);
    assert_eq!(angle_proj.display_text, "https://folio.dev!");
    assert_eq!(angle_proj.links.len(), 1);
    assert_eq!(angle_proj.links[0].raw_range, 0..19);

    // Bare autolinks keep balanced `[]` and `{}` while stripping unmatched outer closers.
    let brackets =
        "[see https://example.org/a[0]] and {see https://example.org/b{1}} and https://example.org/c[2] and https://example.org/d{3}";
    let bracket_urls: Vec<String> = parse_inlines(brackets, 0)
        .into_iter()
        .filter_map(|s| match s.kind {
            InlineKind::Link { url } => Some(url),
            _ => None,
        })
        .collect();
    assert_eq!(
        bracket_urls,
        vec![
            "https://example.org/a[0]",
            "https://example.org/b{1}",
            "https://example.org/c[2]",
            "https://example.org/d{3}",
        ]
    );

    let base = Path::new("/work/book");
    let home = Path::new("/home/alexis");

    // Lowercase hex percent-decoding, leading `%20`, truncated `%2`, invalid `%ZZ`, and trailing `%`.
    assert_eq!(
        resolve_link_target("file:///tmp/caf%c3%a9%21.md", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/tmp/café!.md"),
            fragment: None,
        })
    );
    assert_eq!(
        resolve_link_target("%20spaced.md", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/work/book/ spaced.md"),
            fragment: None,
        })
    );
    assert_eq!(
        resolve_link_target("notes%2", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/work/book/notes%2"),
            fragment: None,
        })
    );
    assert_eq!(
        resolve_link_target("100%_a%ZZ.md", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/work/book/100%_a%ZZ.md"),
            fragment: None,
        })
    );

    // Paths containing `:` after `/` or single-letter prefix are local paths, not URI schemes.
    assert_eq!(
        resolve_link_target("dir/a:b.md", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/work/book/dir/a:b.md"),
            fragment: None,
        })
    );
    assert_eq!(
        resolve_link_target("c:notes.md", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/work/book/c:notes.md"),
            fragment: None,
        })
    );

    // Lexical normalization clamps `..` at filesystem root for absolute paths and preserves
    // leading `..` when resolving relative to a relative directory.
    assert_eq!(
        resolve_link_target("/../../etc/hosts", Some(base), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("/etc/hosts"),
            fragment: None,
        })
    );
    assert_eq!(
        resolve_link_target("../../../outside.md", Some(Path::new("sub")), Some(home)),
        Some(ResolvedLinkTarget::LocalPath {
            path: PathBuf::from("../../outside.md"),
            fragment: None,
        })
    );
}
