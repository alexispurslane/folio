//! Pure stateless screenplay interchange adapters for Fountain (`.fountain`),
//! Final Draft XML (`.fdx`), and Fade In / Open Screenplay Format (`.fadein`, `.osf`).

use crate::document::DocumentMetadata;

mod fadein;
mod fdx;
mod fountain;
mod xml;

pub use fadein::{import_fadein, import_osf_xml};
pub use fdx::{export_fdx, import_fdx};
pub use fountain::{export_fountain, import_fountain};

const MONTH_NAMES: &[&str] = &[
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
    "jan",
    "feb",
    "mar",
    "apr",
    "jun",
    "jul",
    "aug",
    "sep",
    "sept",
    "oct",
    "nov",
    "dec",
];

/// Populates screenplay title-page metadata from unlabeled paragraphs exported by Final Draft or
/// Fade In, classifying trailing footer lines into `draft`, `date`, and `contact`.
pub(super) fn populate_unlabeled_title_page(meta: &mut DocumentMetadata, lines: &[String]) {
    if let Some(first) = lines.first() {
        meta.title = first.clone();
    }
    let mut rest_idx = 1usize;
    if let Some(second) = lines.get(1) {
        if second.to_ascii_lowercase().contains("by") {
            meta.credit = second.clone();
            if let Some(third) = lines.get(2) {
                meta.author = third.clone();
                rest_idx = 3;
            } else {
                rest_idx = 2;
            }
        } else {
            meta.author = second.clone();
            rest_idx = 2;
        }
    }

    let mut contact_lines: Vec<&str> = Vec::new();
    for line in &lines[rest_idx..] {
        if meta.draft.is_empty() && looks_like_draft(line) {
            meta.draft = line.clone();
        } else if meta.date.is_empty() && looks_like_date(line) {
            meta.date = line.clone();
        } else {
            contact_lines.push(line.as_str());
        }
    }
    if !contact_lines.is_empty() {
        meta.contact = contact_lines.join("\n");
    }
}

pub(super) fn looks_like_draft(line: &str) -> bool {
    if line.contains('@') {
        return false;
    }
    let lower = line.to_ascii_lowercase();
    lower.contains("draft")
        || lower.contains("revision")
        || lower.contains("shooting script")
        || lower.contains("polish")
}

pub(super) fn looks_like_date(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.contains('@') {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("copyright") || lower.contains("(c)") {
        return false;
    }
    if has_month_and_year(&lower) {
        return true;
    }
    is_numeric_date(trimmed)
}

fn has_month_and_year(lower: &str) -> bool {
    let mut found_month = false;
    let mut found_year = false;
    for token in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
        if token.is_empty() {
            continue;
        }
        if MONTH_NAMES.contains(&token) {
            found_month = true;
        } else if token.len() == 4
            && token.parse::<u16>().is_ok_and(|y| (1900..=2199).contains(&y))
        {
            found_year = true;
        }
    }
    found_month && found_year
}

fn is_numeric_date(trimmed: &str) -> bool {
    for sep in ['-', '/', '.'] {
        let parts: Vec<&str> = trimmed.split(sep).collect();
        if parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.len() <= 4 && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return true;
        }
    }
    false
}
