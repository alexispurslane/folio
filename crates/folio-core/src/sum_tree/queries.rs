//! Pruned tree-query walkers, node-sharing counters, and invariant verifiers for
//! [`super::BlockSumTree`].

use super::{BlockSummary, MAX_ITEMS, MIN_ITEMS, Node};
use crate::document::{Block, BlockData, ScriptElementKind};
use std::collections::HashSet;
use std::sync::Arc;

pub(super) fn collect_node_ptrs(node: &Arc<Node>, out: &mut HashSet<usize>) {
    out.insert(Arc::as_ptr(node) as usize);
    if let Node::Internal { children, .. } = node.as_ref() {
        for child in children {
            collect_node_ptrs(child, out);
        }
    }
}

pub(super) fn count_matching_node_ptrs(node: &Arc<Node>, ptrs: &HashSet<usize>) -> usize {
    let mut count = usize::from(ptrs.contains(&(Arc::as_ptr(node) as usize)));
    if let Node::Internal { children, .. } = node.as_ref() {
        for child in children {
            count += count_matching_node_ptrs(child, ptrs);
        }
    }
    count
}

pub(super) fn collect_bib_indices_node(node: &Node, base_idx: usize, out: &mut Vec<usize>) {
    match node {
        Node::Leaf { items, .. } => {
            for (offset, b) in items.iter().enumerate() {
                if b.transclusion_id.is_none()
                    && matches!(b.data, BlockData::BibliographyEntry { .. })
                {
                    out.push(base_idx + offset);
                }
            }
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut cur_base = base_idx;
            for (cs, child) in child_summaries.iter().zip(children.iter()) {
                if cs.bibliography_entry_count > 0 {
                    collect_bib_indices_node(child, cur_base, out);
                }
                cur_base += cs.block_count;
            }
        }
    }
}

pub(super) fn find_first_metadata_index(node: &Node, base_idx: usize) -> Option<usize> {
    match node {
        Node::Leaf { items, .. } => items
            .iter()
            .position(|b| matches!(b.data, BlockData::DocumentMetadata(_)))
            .map(|offset| base_idx + offset),
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut cur_base = base_idx;
            for (cs, child) in child_summaries.iter().zip(children.iter()) {
                if cs.metadata_block_count > 0 {
                    return find_first_metadata_index(child, cur_base);
                }
                cur_base += cs.block_count;
            }
            None
        }
    }
}

pub(super) fn select_child_by_block(child_summaries: &[BlockSummary], rem: &mut usize) -> (usize, f64) {
    let mut skipped_y = 0.0_f64;
    for (i, cs) in child_summaries.iter().enumerate() {
        if *rem < cs.block_count {
            return (i, skipped_y);
        }
        *rem -= cs.block_count;
        skipped_y += cs.total_height_px;
    }
    (child_summaries.len() - 1, skipped_y)
}

pub(super) fn select_leaf_by_y(
    items: &[Arc<Block>],
    mut rem_y: f64,
    base_idx: usize,
    total_len: usize,
) -> usize {
    for (i, b) in items.iter().enumerate() {
        let h = f64::from(b.height());
        if rem_y < h || i + 1 == items.len() {
            return (base_idx + i).min(total_len - 1);
        }
        rem_y -= h;
    }
    total_len - 1
}

pub(super) fn select_child_by_y(
    child_summaries: &[BlockSummary],
    rem_y: &mut f64,
    idx: &mut usize,
) -> usize {
    for (i, cs) in child_summaries.iter().enumerate() {
        if *rem_y < cs.total_height_px || i + 1 == child_summaries.len() {
            return i;
        }
        *rem_y -= cs.total_height_px;
        *idx += cs.block_count;
    }
    child_summaries.len() - 1
}

fn assert_summary_eq(actual: BlockSummary, expected: BlockSummary, height_tol: f64, label: &str) {
    assert_eq!(actual.block_count, expected.block_count);
    assert_eq!(actual.total_words, expected.total_words);
    assert_eq!(actual.non_empty_blocks, expected.non_empty_blocks);
    assert_eq!(actual.metadata_block_count, expected.metadata_block_count);
    assert_eq!(actual.transclusion_count, expected.transclusion_count);
    assert_eq!(actual.unmeasured_count, expected.unmeasured_count);
    assert_eq!(
        actual.bibliography_entry_count,
        expected.bibliography_entry_count
    );
    assert_eq!(actual.heading_count, expected.heading_count);
    assert_eq!(actual.min_heading_level, expected.min_heading_level);
    assert_eq!(actual.script_block_count, expected.script_block_count);
    assert_eq!(actual.scene_heading_count, expected.scene_heading_count);
    assert_eq!(
        actual.entity_tag_block_count,
        expected.entity_tag_block_count
    );
    assert_eq!(actual.media_block_count, expected.media_block_count);
    assert!(
        (actual.total_height_px - expected.total_height_px).abs() < height_tol,
        "{label} height summary drift: {} vs {}",
        actual.total_height_px,
        expected.total_height_px
    );
    assert!(
        (actual.omitted_height_px - expected.omitted_height_px).abs() < height_tol,
        "{label} omitted height summary drift: {} vs {}",
        actual.omitted_height_px,
        expected.omitted_height_px
    );
}

fn verify_leaf(items: &[Arc<Block>], summary: BlockSummary, is_root: bool) -> (u8, BlockSummary) {
    assert!(items.len() <= MAX_ITEMS, "leaf overflow: {}", items.len());
    if !is_root {
        assert!(
            items.len() >= MIN_ITEMS,
            "non-root leaf underflow: {}",
            items.len()
        );
    }
    let exact = BlockSummary::sum_blocks(items);
    assert_summary_eq(summary, exact, 1e-4, "leaf");
    (0, summary)
}

fn verify_internal(
    height: u8,
    summary: BlockSummary,
    child_summaries: &[BlockSummary],
    children: &[Arc<Node>],
    is_root: bool,
) -> (u8, BlockSummary) {
    assert!(height >= 1, "internal node must have height >= 1");
    assert_eq!(children.len(), child_summaries.len());
    assert!(
        children.len() <= MAX_ITEMS,
        "internal overflow: {}",
        children.len()
    );
    let min_children = if is_root { 2 } else { MIN_ITEMS };
    assert!(
        children.len() >= min_children,
        "internal node underflow: {} < {min_children} (is_root={is_root})",
        children.len()
    );
    let mut exact = BlockSummary::default();
    for (c, cs) in children.iter().zip(child_summaries.iter()) {
        let (ch, c_sum) = verify_node(c, false);
        assert_eq!(
            ch + 1,
            height,
            "unbalanced child height {ch} under parent height {height}"
        );
        assert_summary_eq(*cs, c_sum, 1e-4, "child");
        exact.add_assign(c_sum);
    }
    assert_summary_eq(summary, exact, 1e-3, "internal");
    (height, summary)
}

pub(super) fn verify_node(node: &Node, is_root: bool) -> (u8, BlockSummary) {
    match node {
        Node::Leaf { summary, items } => verify_leaf(items, *summary, is_root),
        Node::Internal {
            height,
            summary,
            child_summaries,
            children,
        } => verify_internal(*height, *summary, child_summaries, children, is_root),
    }
}

pub(super) fn find_next_heading_le(
    node: &Node,
    base_idx: usize,
    start_idx: usize,
    max_level: u8,
) -> Option<usize> {
    let sum = node.summary();
    if sum.min_heading_level == 0
        || sum.min_heading_level > max_level
        || base_idx + sum.block_count <= start_idx
    {
        return None;
    }
    match node {
        Node::Leaf { items, .. } => {
            let local_start = start_idx.saturating_sub(base_idx);
            for (i, b) in items.iter().enumerate().skip(local_start) {
                if b.transclusion_id.is_none()
                    && let BlockData::Heading { level, .. } = b.data
                    && level.clamp(1, 6) <= max_level
                {
                    return Some(base_idx + i);
                }
            }
            None
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut cur = base_idx;
            for (c, cs) in children.iter().zip(child_summaries.iter()) {
                if cur + cs.block_count > start_idx
                    && cs.min_heading_level != 0
                    && cs.min_heading_level <= max_level
                    && let Some(found) = find_next_heading_le(c, cur, start_idx, max_level)
                {
                    return Some(found);
                }
                cur += cs.block_count;
            }
            None
        }
    }
}

pub(super) fn find_prev_heading_before(
    node: &Node,
    base_idx: usize,
    limit_idx: usize,
) -> Option<(usize, u8)> {
    let sum = node.summary();
    if sum.heading_count == 0 || base_idx >= limit_idx {
        return None;
    }
    match node {
        Node::Leaf { items, .. } => {
            let local_end = (limit_idx - base_idx).min(items.len());
            for i in (0..local_end).rev() {
                if items[i].transclusion_id.is_none()
                    && let BlockData::Heading { level, .. } = items[i].data
                {
                    return Some((base_idx + i, level.clamp(1, 6)));
                }
            }
            None
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut end_idx = base_idx + sum.block_count;
            for (c, cs) in children.iter().zip(child_summaries.iter()).rev() {
                let start_idx = end_idx - cs.block_count;
                if start_idx < limit_idx
                    && cs.heading_count > 0
                    && let Some(found) = find_prev_heading_before(c, start_idx, limit_idx)
                {
                    return Some(found);
                }
                end_idx = start_idx;
            }
            None
        }
    }
}

pub(super) fn collect_heading_locs_node(
    node: &Node,
    base_idx: usize,
    out: &mut Vec<(usize, u64, u8)>,
) {
    if node.summary().heading_count == 0 {
        return;
    }
    match node {
        Node::Leaf { items, .. } => {
            for (i, b) in items.iter().enumerate() {
                if b.transclusion_id.is_none()
                    && let BlockData::Heading { level, .. } = b.data
                {
                    out.push((base_idx + i, b.id, level.clamp(1, 6)));
                }
            }
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut cur = base_idx;
            for (c, cs) in children.iter().zip(child_summaries.iter()) {
                if cs.heading_count > 0 {
                    collect_heading_locs_node(c, cur, out);
                }
                cur += cs.block_count;
            }
        }
    }
}

fn height_before_node(mut cur: &Node, mut rem: usize, count_omitted: bool) -> f64 {
    let mut sum = 0.0_f64;
    loop {
        match cur {
            Node::Leaf { items, .. } => {
                for b in items.iter().take(rem) {
                    if b.omitted == count_omitted {
                        sum += f64::from(b.height());
                    }
                }
                return sum;
            }
            Node::Internal {
                child_summaries,
                children,
                ..
            } => {
                let mut chosen = child_summaries.len() - 1;
                for (i, cs) in child_summaries.iter().enumerate() {
                    if rem < cs.block_count {
                        chosen = i;
                        break;
                    }
                    rem -= cs.block_count;
                    sum += if count_omitted {
                        cs.omitted_height_px
                    } else {
                        (cs.total_height_px - cs.omitted_height_px).max(0.0)
                    };
                }
                cur = &children[chosen];
            }
        }
    }
}

pub(super) fn omitted_height_before_node(cur: &Node, rem: usize) -> f64 {
    height_before_node(cur, rem, true)
}

pub(super) fn non_omitted_height_before_node(cur: &Node, rem: usize) -> f64 {
    let sum_root = cur.summary();
    if rem >= sum_root.block_count {
        return (sum_root.total_height_px - sum_root.omitted_height_px).max(0.0);
    }
    height_before_node(cur, rem, false)
}

fn find_nth_scene_heading_in_leaf(
    items: &[Arc<Block>],
    base_idx: usize,
    mut n: usize,
) -> Option<usize> {
    for (i, b) in items.iter().enumerate() {
        if b.data.script_kind() != Some(ScriptElementKind::SceneHeading) {
            continue;
        }
        if n == 0 {
            return Some(base_idx + i);
        }
        n -= 1;
    }
    None
}

pub(super) fn find_nth_scene_heading(mut cur: &Node, mut base_idx: usize, mut n: usize) -> Option<usize> {
    loop {
        match cur {
            Node::Leaf { items, .. } => return find_nth_scene_heading_in_leaf(items, base_idx, n),
            Node::Internal {
                child_summaries,
                children,
                ..
            } => {
                let mut found = None;
                for (i, cs) in child_summaries.iter().enumerate() {
                    if n < cs.scene_heading_count {
                        found = Some(i);
                        break;
                    }
                    n -= cs.scene_heading_count;
                    base_idx += cs.block_count;
                }
                cur = &children[found?];
            }
        }
    }
}

pub(super) fn find_next_scene_heading_from(
    node: &Node,
    base_idx: usize,
    start_idx: usize,
) -> Option<usize> {
    let sum = node.summary();
    if sum.scene_heading_count == 0 || base_idx + sum.block_count <= start_idx {
        return None;
    }
    match node {
        Node::Leaf { items, .. } => {
            let local_start = start_idx.saturating_sub(base_idx);
            for (i, b) in items.iter().enumerate().skip(local_start) {
                if b.data.script_kind() == Some(ScriptElementKind::SceneHeading) {
                    return Some(base_idx + i);
                }
            }
            None
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut cur = base_idx;
            for (c, cs) in children.iter().zip(child_summaries.iter()) {
                if cur + cs.block_count > start_idx
                    && cs.scene_heading_count > 0
                    && let Some(found) = find_next_scene_heading_from(c, cur, start_idx)
                {
                    return Some(found);
                }
                cur += cs.block_count;
            }
            None
        }
    }
}

pub(super) fn collect_outline_landmark_locs_node(
    node: &Node,
    base_idx: usize,
    out: &mut Vec<(usize, u64, u8)>,
) {
    let sum = node.summary();
    if sum.heading_count == 0 && sum.scene_heading_count == 0 {
        return;
    }
    match node {
        Node::Leaf { items, .. } => {
            for (i, b) in items.iter().enumerate() {
                if b.transclusion_id.is_some() {
                    continue;
                }
                match b.data {
                    BlockData::Heading { level, .. } => {
                        out.push((base_idx + i, b.id, level.clamp(1, 6)));
                    }
                    BlockData::Script {
                        kind: ScriptElementKind::SceneHeading,
                        ..
                    } => {
                        out.push((base_idx + i, b.id, 7));
                    }
                    _ => {}
                }
            }
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut cur = base_idx;
            for (c, cs) in children.iter().zip(child_summaries.iter()) {
                if cs.heading_count > 0 || cs.scene_heading_count > 0 {
                    collect_outline_landmark_locs_node(c, cur, out);
                }
                cur += cs.block_count;
            }
        }
    }
}

pub(super) fn find_prev_scene_heading_before(
    node: &Node,
    base_idx: usize,
    limit_idx: usize,
) -> Option<usize> {
    let sum = node.summary();
    if sum.scene_heading_count == 0 || base_idx >= limit_idx {
        return None;
    }
    match node {
        Node::Leaf { items, .. } => {
            let local_end = (limit_idx - base_idx).min(items.len());
            for i in (0..local_end).rev() {
                if items[i].data.script_kind() == Some(ScriptElementKind::SceneHeading) {
                    return Some(base_idx + i);
                }
            }
            None
        }
        Node::Internal {
            child_summaries,
            children,
            ..
        } => {
            let mut end_idx = base_idx + sum.block_count;
            for (c, cs) in children.iter().zip(child_summaries.iter()).rev() {
                let start_idx = end_idx - cs.block_count;
                if start_idx < limit_idx
                    && cs.scene_heading_count > 0
                    && let Some(found) = find_prev_scene_heading_before(c, start_idx, limit_idx)
                {
                    return Some(found);
                }
                end_idx = start_idx;
            }
            None
        }
    }
}
