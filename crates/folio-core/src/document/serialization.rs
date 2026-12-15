//! Parallel and sequential canonical Markdown (`.md`) exporter for [`DocumentBuffer`].

use super::block::BlockData;
use super::flags::write_block_annotations_markdown;
use super::script_md::write_text_directive_markdown;
use super::{DocumentBuffer, DocumentSnapshot};
use crate::block_eval::BlockEvalPool;
use std::ops::Range;

/// Minimum block count before `to_markdown` fans out serialization across worker threads.
const PARALLEL_EXPORT_MIN_BLOCKS: usize = 4_096;

impl DocumentSnapshot {
    /// Exports this immutable snapshot to canonical portable Markdown (`.md`), fanning out across
    /// `BlockEvalPool::global()` threads on large documents.
    pub fn to_markdown(&self) -> String {
        let total = self.block_count();
        let pool = BlockEvalPool::global();
        let workers = pool.worker_count();
        if total < PARALLEL_EXPORT_MIN_BLOCKS || workers <= 1 {
            return self.to_markdown_sequential();
        }

        let chunk_count = workers.min(total / 2_048).max(1);
        let chunk_size = total.div_ceil(chunk_count);
        let mut ranges: Vec<(Range<usize>, usize)> = Vec::with_capacity(chunk_count);
        let mut start = 0usize;
        while start < total {
            let end = (start + chunk_size).min(total);
            let prior_ordinal = if start == 0 {
                0
            } else {
                self.numbered_ordinal(start - 1)
            };
            ranges.push((start..end, prior_ordinal));
            start = end;
        }

        let snapshot = self.clone();
        let frontmatter = format_leading_metadata_markdown(&snapshot);
        let parts = pool.map_parallel(ranges, move |(range, prior_ord)| {
            format_markdown_snapshot_range(&snapshot, range, prior_ord, true)
        });

        let non_empty_parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
        let extra = frontmatter.as_ref().map_or(0, |f| f.len() + 2);
        let sep_bytes = non_empty_parts.len().saturating_sub(1) * 2;
        let total_bytes: usize =
            extra + non_empty_parts.iter().map(String::len).sum::<usize>() + sep_bytes;
        let mut out = String::with_capacity(total_bytes);
        if let Some(fm) = frontmatter {
            out.push_str(&fm);
            if !non_empty_parts.is_empty() {
                out.push_str("\n\n");
            }
        }
        for (i, part) in non_empty_parts.into_iter().enumerate() {
            if i > 0 {
                out.push_str("\n\n");
            }
            out.push_str(&part);
        }
        out
    }

    /// Sequential Markdown exporter on an immutable snapshot.
    pub fn to_markdown_sequential(&self) -> String {
        let body = format_markdown_snapshot_range(self, 0..self.block_count(), 0, true);
        if let Some(fm) = format_leading_metadata_markdown(self) {
            if body.is_empty() {
                fm
            } else {
                format!("{fm}\n\n{body}")
            }
        } else {
            body
        }
    }
}

impl DocumentBuffer {
    /// Exports the entire document to canonical portable Markdown (`.md`), fanning out across
    /// `BlockEvalPool::global()` threads on large documents.
    pub fn to_markdown(&self) -> String {
        self.snapshot().to_markdown()
    }

    /// Sequential Markdown exporter (used for small files and differential tests).
    pub fn to_markdown_sequential(&self) -> String {
        self.snapshot().to_markdown_sequential()
    }

    pub fn text(&self) -> String {
        self.to_markdown()
    }
}

fn format_leading_metadata_markdown(snapshot: &DocumentSnapshot) -> Option<String> {
    let meta_idx = snapshot.metadata_block_index()?;
    let b = snapshot.block(meta_idx);
    let mut out = String::new();
    b.data.write_markdown(0, &mut out);
    let ann = snapshot.block_annotations_or_empty(b.id);
    if !ann.is_empty() {
        out.push('\n');
        write_block_annotations_markdown(ann, &mut out);
        if out.ends_with('\n') {
            out.pop();
        }
    }
    Some(out)
}

fn format_markdown_snapshot_range(
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
    initial_ordinal: usize,
    skip_metadata: bool,
) -> String {
    let est_bytes = range.len().saturating_mul(160);
    let mut out = String::with_capacity(est_bytes);
    let mut numbered_ordinal = initial_ordinal;
    let mut emitted = 0usize;
    let total_blocks = snapshot.block_count();
    let mut last_emitted_tid = if range.start > 0 {
        snapshot.block(range.start - 1).transclusion_id
    } else {
        None
    };
    for b in snapshot.iter_blocks(range) {
        if let Some(tid) = b.transclusion_id {
            numbered_ordinal = 0;
            if last_emitted_tid == Some(tid) {
                continue;
            }
            last_emitted_tid = Some(tid);
            if emitted > 0 {
                out.push_str("\n\n");
            }
            emitted += 1;
            let ann = snapshot.block_annotations_or_empty(tid);
            write_block_annotations_markdown(ann, &mut out);
            let target = snapshot
                .transclusion_slot(tid)
                .map_or("", |s| s.target.as_str());
            out.push_str(&super::format_transclusion_markdown(target));
            continue;
        }
        last_emitted_tid = None;
        if skip_metadata && matches!(b.data, BlockData::DocumentMetadata(_)) {
            numbered_ordinal = 0;
            continue;
        }
        let ann = snapshot.block_annotations_or_empty(b.id);
        let is_sole_unannotated_empty_text = total_blocks == 1
            && ann.is_empty()
            && matches!(&b.data, BlockData::Text { text } if text.len_bytes() == 0);
        if matches!(b.data, BlockData::NumberedItem { .. }) {
            numbered_ordinal += 1;
        } else {
            numbered_ordinal = 0;
        }
        if emitted > 0 {
            out.push_str("\n\n");
        }
        emitted += 1;
        write_block_annotations_markdown(ann, &mut out);
        match &b.data {
            BlockData::Text { text } if !text.has_non_whitespace() => {
                if is_sole_unannotated_empty_text {
                    // Sole unannotated empty document emits "".
                } else if text.len_bytes() == 0 && !ann.is_empty() {
                    if out.ends_with('\n') {
                        out.pop();
                    }
                } else {
                    write_text_directive_markdown(text, &mut out);
                }
            }
            _ => b.data.write_markdown(numbered_ordinal, &mut out),
        }
    }
    out
}
