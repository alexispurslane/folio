//! Pure classification and path resolution for Markdown links and autolinks.

use std::path::{Component, Path, PathBuf};

/// Resolved destination of a clicked Markdown link or autolink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedLinkTarget {
    /// External URL to open in the system default browser or mail client (`http:`, `https:`, `mailto:`).
    ExternalUrl(String),
    /// Local filesystem path resolved from a `file:` URI, `~` path, absolute path, or relative path.
    LocalPath {
        path: PathBuf,
        /// Optional `#fragment` stripped from the link destination.
        fragment: Option<String>,
    },
    /// Relative local path inside an unsaved document that has no parent directory yet.
    UnresolvedRelative(String),
}

const FOLIO_TEXT_EXTENSIONS: &[&str] = &["md", "markdown", "mdown", "mkd", "txt"];

const BINARY_EXTENSIONS: &[&str] = &[
    "pdf", "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tiff", "tif", "avif", "heic", "mp4",
    "webm", "mov", "mkv", "m4v", "avi", "mp3", "wav", "flac", "ogg", "m4a", "zip", "tar", "gz",
    "bz2", "xz", "zst", "7z", "rar", "docx", "xlsx", "pptx", "odt", "ods", "odp", "epub", "dmg",
    "appimage", "exe", "dll", "so", "dylib", "wasm", "o", "a", "ttf", "otf", "woff", "woff2",
];

/// Classifies and resolves `raw_target` relative to `active_doc_dir` and `home_dir`.
///
/// Returns `None` for empty targets, pure in-document `#fragments`, remote `file://host/...`
/// URIs, `~` paths without `home_dir`, or unsupported URI schemes such as `javascript:` or `ftp:`.
pub fn resolve_link_target(
    raw_target: &str,
    active_doc_dir: Option<&Path>,
    home_dir: Option<&Path>,
) -> Option<ResolvedLinkTarget> {
    let trimmed = unwrap_angle_destination(raw_target.trim());

    if is_external_url(trimmed) {
        return Some(ResolvedLinkTarget::ExternalUrl(trimmed.to_owned()));
    }

    if let Some(after_file) = strip_prefix_ignore_ascii_case(trimmed, "file:") {
        return resolve_file_uri(after_file, active_doc_dir);
    }

    if has_uri_scheme(trimmed) {
        return None;
    }

    let (raw_path, fragment) = split_fragment(trimmed);
    if raw_path.is_empty() {
        return None;
    }
    let decoded = percent_decode_utf8(raw_path);

    if let Some(after_tilde) = decoded.strip_prefix("~/") {
        let home = home_dir?;
        return Some(ResolvedLinkTarget::LocalPath {
            path: normalize_lexical_path(&home.join(after_tilde)),
            fragment,
        });
    }
    if decoded == "~" {
        let home = home_dir?;
        return Some(ResolvedLinkTarget::LocalPath {
            path: normalize_lexical_path(home),
            fragment,
        });
    }

    if decoded.starts_with('/') {
        return Some(ResolvedLinkTarget::LocalPath {
            path: normalize_lexical_path(Path::new(&decoded)),
            fragment,
        });
    }

    match active_doc_dir {
        Some(dir) => Some(ResolvedLinkTarget::LocalPath {
            path: normalize_lexical_path(&dir.join(&decoded)),
            fragment,
        }),
        None => Some(ResolvedLinkTarget::UnresolvedRelative(raw_path.to_owned())),
    }
}

/// Returns `true` when a local path should open as a document tab in Folio rather than
/// being delegated to the system default opener.
pub fn should_open_local_path_in_folio(
    path: &Path,
    is_dir: bool,
    sample_bytes: Option<&[u8]>,
) -> bool {
    if is_dir {
        return false;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if FOLIO_TEXT_EXTENSIONS.contains(&lower.as_str()) {
            return true;
        }
        if BINARY_EXTENSIONS.contains(&lower.as_str()) {
            return false;
        }
    }
    sample_bytes.is_some_and(|bytes| {
        !bytes.contains(&0)
            && match std::str::from_utf8(bytes) {
                Ok(_) => true,
                Err(err) => err.error_len().is_none(),
            }
    })
}

fn unwrap_angle_destination(s: &str) -> &str {
    if let Some(inner) = s.strip_prefix('<').and_then(|rest| rest.strip_suffix('>'))
        && !inner.contains('<')
        && !inner.contains('>')
    {
        inner.trim()
    } else {
        s
    }
}

fn is_external_url(s: &str) -> bool {
    for prefix in ["https://", "http://", "mailto:"] {
        if let Some(rest) = strip_prefix_ignore_ascii_case(s, prefix) {
            return !rest.is_empty();
        }
    }
    false
}

fn resolve_file_uri(after_file: &str, active_doc_dir: Option<&Path>) -> Option<ResolvedLinkTarget> {
    let (without_frag, fragment) = split_fragment(after_file);
    let path_part = without_frag.split_once('?').map_or(without_frag, |(p, _)| p);
    if path_part.is_empty() {
        return None;
    }

    let raw_local = if let Some(after_slashes) = path_part.strip_prefix("//") {
        let slash_pos = after_slashes.find('/')?;
        let authority = &after_slashes[..slash_pos];
        if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
            return None;
        }
        &after_slashes[slash_pos..]
    } else {
        path_part
    };

    let decoded = percent_decode_utf8(raw_local);
    if decoded.starts_with('/') {
        Some(ResolvedLinkTarget::LocalPath {
            path: normalize_lexical_path(Path::new(&decoded)),
            fragment,
        })
    } else {
        match active_doc_dir {
            Some(dir) => Some(ResolvedLinkTarget::LocalPath {
                path: normalize_lexical_path(&dir.join(&decoded)),
                fragment,
            }),
            None => Some(ResolvedLinkTarget::UnresolvedRelative(raw_local.to_owned())),
        }
    }
}

fn split_fragment(s: &str) -> (&str, Option<String>) {
    match s.split_once('#') {
        Some((before, frag)) => (before, (!frag.is_empty()).then(|| frag.to_owned())),
        None => (s, None),
    }
}

fn has_uri_scheme(s: &str) -> bool {
    let bytes = s.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_alphabetic) {
        return false;
    }
    let Some(colon_pos) = bytes.iter().position(|&b| b == b':') else {
        return false;
    };
    colon_pos >= 2
        && bytes[1..colon_pos]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &s[prefix.len()..])
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) + lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) => {}
                _ => out.push(comp),
            },
            other => out.push(other),
        }
    }
    out
}
