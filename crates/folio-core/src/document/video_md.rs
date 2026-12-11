//! Markdown and HTML `<video>` serialization and parsing for embedded Video blocks.

use super::block::parse_image_markdown;

const VIDEO_EXTENSIONS: [&str; 6] = ["mp4", "webm", "mov", "mkv", "m4v", "ogv"];

/// Returns `true` when `path` ends with a supported video file extension (ignoring query strings
/// and URL fragments, case-insensitively).
pub fn is_video_path(path: &str) -> bool {
    let trimmed = path.trim();
    let without_frag = trimmed.split('#').next().unwrap_or("");
    let clean = without_frag.split('?').next().unwrap_or("");
    let Some((_, ext)) = clean.rsplit_once('.') else {
        return false;
    };
    VIDEO_EXTENSIONS
        .iter()
        .any(|known| ext.eq_ignore_ascii_case(known))
}

/// Formats a `BlockData::Video` block as portable HTML5 Markdown (`<video ... controls></video>`).
pub fn format_video_markdown(caption: &str, path: &str) -> String {
    let esc_path = escape_html_attr(path);
    if caption.is_empty() {
        format!("<video src=\"{esc_path}\" controls></video>")
    } else {
        let esc_cap = escape_html_attr(caption);
        format!("<video src=\"{esc_path}\" title=\"{esc_cap}\" controls></video>")
    }
}

/// Parses either a standalone `<video src="..." ...></video>` (or self-closing `<video ... />`)
/// HTML tag or a Markdown `![caption](path.mp4)` embed whose target has a video file extension.
/// Returns `Some((caption, path))`.
pub fn parse_video_markdown(trimmed: &str) -> Option<(String, String)> {
    if let Some(parsed) = parse_html_video_tag(trimmed) {
        return Some(parsed);
    }
    let (alt, path) = parse_image_markdown(trimmed)?;
    is_video_path(&path).then_some((alt, path))
}

fn parse_html_video_tag(trimmed: &str) -> Option<(String, String)> {
    if !trimmed.get(..6)?.eq_ignore_ascii_case("<video") {
        return None;
    }
    let after_name = *trimmed.as_bytes().get(6)?;
    if !matches!(after_name, b' ' | b'\t' | b'>' | b'/') {
        return None;
    }
    let open_end = trimmed.find('>')?;
    let tail = trimmed[open_end + 1..].trim();
    let self_closing = trimmed[..open_end].trim_end().ends_with('/');
    if self_closing {
        if !tail.is_empty() {
            return None;
        }
    } else if !tail.eq_ignore_ascii_case("</video>") {
        return None;
    }

    let attrs = trimmed[6..open_end].trim().trim_end_matches('/').trim();
    let src = extract_html_attr(attrs, "src")?;
    if src.trim().is_empty() {
        return None;
    }
    let caption = extract_html_attr(attrs, "title")
        .or_else(|| extract_html_attr(attrs, "alt"))
        .unwrap_or("");
    Some((unescape_html_attr(caption), unescape_html_attr(src)))
}

fn extract_html_attr<'a>(mut rest: &'a str, name: &str) -> Option<&'a str> {
    while !rest.is_empty() {
        rest = rest.trim_start();
        let key_end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '=')
            .unwrap_or(rest.len());
        let key = &rest[..key_end];
        rest = rest[key_end..].trim_start();
        let Some(after_eq) = rest.strip_prefix('=') else {
            if key.is_empty() {
                break;
            }
            continue;
        };
        let after_eq = after_eq.trim_start();
        let (val, tail) = match after_eq.as_bytes().first().copied() {
            Some(q @ (b'"' | b'\'')) => after_eq[1..].split_once(q as char)?,
            Some(_) => {
                let end = after_eq
                    .find(|c: char| c.is_ascii_whitespace())
                    .unwrap_or(after_eq.len());
                (&after_eq[..end], &after_eq[end..])
            }
            None => return None,
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(val);
        }
        rest = tail;
    }
    None
}

fn escape_html_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn unescape_html_attr(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}
