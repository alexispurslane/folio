//! Binary split-pane tab workspace supporting intra-bar tab reordering, cross-pane tab
//! moves, and dropping tabs onto pane edges (Left, Right, Top, Bottom) to create splits.
//!
//! # Invariants (`WorkspaceLayout::check_invariants`)
//!
//! - Every `PaneNode::Leaf` holds at least one tab and `active_tab < tabs.len()`.
//! - `focused_pane` exists in `root`.
//! - Every `PaneId` and `TabId` in `root` is unique.

use folio_core::TabSaveState;
use std::collections::{BTreeMap, HashSet};

/// Unique identifier for a split leaf pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PaneId(pub u64);

/// Unique identifier for a single tab instance (each tab holds one document and its own view state).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TabId(pub u64);

/// Unique identifier for an open `DocumentBuffer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocId(pub u64);

/// Split direction of an interior node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitAxis {
    /// Side-by-side panes (left | right).
    Vertical,
    /// Stacked panes (top / bottom).
    Horizontal,
}

/// Target zone when dropping a dragged tab onto a pane or its top tab bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropZone {
    /// Insert at a specific slot index inside the target pane's top tab bar.
    TabSlot(usize),
    /// Append into the target pane's tab bar.
    Center,
    /// Split the target pane vertically and place the dropped tab on the left.
    Left,
    /// Split the target pane vertically and place the dropped tab on the right.
    Right,
    /// Split the target pane horizontally and place the dropped tab on the top.
    Top,
    /// Split the target pane horizontally and place the dropped tab on the bottom.
    Bottom,
}

/// One tab inside a pane's top bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabEntry {
    pub tab_id: TabId,
    pub doc_id: DocId,
    pub title: String,
    pub save_state: TabSaveState,
}

impl TabEntry {
    pub fn is_dirty(&self) -> bool {
        self.save_state != TabSaveState::Clean
    }
}

/// Normalized spatial rectangle of one visible leaf pane inside the workspace (`[0.0, 1.0]^2`).
///
/// Coordinates are unitless fractions of total workspace width and height, where `(0.0, 0.0)`
/// is the top-left corner and `(1.0, 1.0)` is the bottom-right corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaneRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl PaneRect {
    pub const FULL: Self = Self {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };

    pub fn approx_eq(self, other: Self, eps: f32) -> bool {
        (self.x - other.x).abs() <= eps
            && (self.y - other.y).abs() <= eps
            && (self.width - other.width).abs() <= eps
            && (self.height - other.height).abs() <= eps
    }

    pub fn split(self, axis: SplitAxis, first_frac: f32) -> (Self, Self) {
        match axis {
            SplitAxis::Vertical => {
                let w1 = self.width * first_frac;
                let w2 = self.width - w1;
                (
                    Self {
                        x: self.x,
                        y: self.y,
                        width: w1,
                        height: self.height,
                    },
                    Self {
                        x: self.x + w1,
                        y: self.y,
                        width: w2,
                        height: self.height,
                    },
                )
            }
            SplitAxis::Horizontal => {
                let h1 = self.height * first_frac;
                let h2 = self.height - h1;
                (
                    Self {
                        x: self.x,
                        y: self.y,
                        width: self.width,
                        height: h1,
                    },
                    Self {
                        x: self.x,
                        y: self.y + h1,
                        width: self.width,
                        height: h2,
                    },
                )
            }
        }
    }
}

/// Bitmask of faint 1 px seams a recessed (unfocused) leaf pane draws where it borders another
/// same-colored recessed surface (an open side panel or a sibling unfocused split pane).
///
/// Focused panes (`paper`) never draw seams against recessed surfaces (`paper_recessed`) because
/// the tonal surface step separates them without lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PaneEdgeSeams(u8);

impl PaneEdgeSeams {
    pub const NONE: Self = Self(0);
    pub const LEFT: Self = Self(1 << 0);
    pub const RIGHT: Self = Self(1 << 1);
    pub const TOP: Self = Self(1 << 2);
    pub const BOTTOM: Self = Self(1 << 3);

    /// Returns `true` when `edge` is set in this bitmask.
    pub const fn has(self, edge: Self) -> bool {
        (self.0 & edge.0) != 0
    }

    /// Returns a new bitmask with `edge` enabled.
    pub const fn with(self, edge: Self) -> Self {
        Self(self.0 | edge.0)
    }

    /// Returns a new bitmask with `edge` cleared.
    pub const fn without(self, edge: Self) -> Self {
        Self(self.0 & !edge.0)
    }
}

/// Binary split tree node.
#[derive(Debug, Clone)]
pub enum PaneNode {
    Leaf {
        pane_id: PaneId,
        tabs: Vec<TabEntry>,
        active_tab: usize,
    },
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<PaneNode>,
        second: Box<PaneNode>,
    },
}

/// Authoritative workspace split-pane and tab layout state.
#[derive(Debug, Clone)]
pub struct WorkspaceLayout {
    pub root: PaneNode,
    pub focused_pane: PaneId,
    next_pane_id: u64,
    next_tab_id: u64,
}

impl WorkspaceLayout {
    pub fn new_with_tab(doc_id: DocId, title: impl Into<String>) -> Self {
        let pane_id = PaneId(1);
        let tab_id = TabId(1);
        Self {
            root: PaneNode::Leaf {
                pane_id,
                tabs: vec![TabEntry {
                    tab_id,
                    doc_id,
                    title: title.into(),
                    save_state: TabSaveState::Clean,
                }],
                active_tab: 0,
            },
            focused_pane: pane_id,
            next_pane_id: 2,
            next_tab_id: 2,
        }
    }

    fn alloc_pane_id(&mut self) -> PaneId {
        let id = PaneId(self.next_pane_id);
        self.next_pane_id += 1;
        id
    }

    fn alloc_tab_id(&mut self) -> TabId {
        let id = TabId(self.next_tab_id);
        self.next_tab_id += 1;
        id
    }

    pub fn is_single_pane(&self) -> bool {
        matches!(self.root, PaneNode::Leaf { .. })
    }

    /// Returns the total number of visible leaf panes in the split tree.
    pub fn pane_count(&self) -> usize {
        fn count(node: &PaneNode) -> usize {
            match node {
                PaneNode::Leaf { .. } => 1,
                PaneNode::Split { first, second, .. } => count(first) + count(second),
            }
        }
        count(&self.root)
    }

    pub fn single_pane_leaf(&self) -> Option<(PaneId, &[TabEntry], usize)> {
        match &self.root {
            PaneNode::Leaf {
                pane_id,
                tabs,
                active_tab,
            } => Some((*pane_id, tabs.as_slice(), *active_tab)),
            PaneNode::Split { .. } => None,
        }
    }

    /// Returns `(pane_id, tabs, active_tab)` for the currently focused leaf pane, whether
    /// the workspace has one pane or multiple split panes.
    pub fn focused_leaf(&self) -> Option<(PaneId, &[TabEntry], usize)> {
        fn find(node: &PaneNode, target: PaneId) -> Option<(PaneId, &[TabEntry], usize)> {
            match node {
                PaneNode::Leaf {
                    pane_id,
                    tabs,
                    active_tab,
                } if *pane_id == target => Some((*pane_id, tabs.as_slice(), *active_tab)),
                PaneNode::Leaf { .. } => None,
                PaneNode::Split { first, second, .. } => {
                    find(first, target).or_else(|| find(second, target))
                }
            }
        }
        find(&self.root, self.focused_pane)
    }

    pub fn open_tab_in_pane(
        &mut self,
        pane_id: PaneId,
        doc_id: DocId,
        title: impl Into<String>,
    ) -> Option<TabId> {
        let tab_id = self.alloc_tab_id();
        let entry = TabEntry {
            tab_id,
            doc_id,
            title: title.into(),
            save_state: TabSaveState::Clean,
        };
        if let Some((tabs, active)) = find_leaf_mut(&mut self.root, pane_id) {
            tabs.push(entry);
            *active = tabs.len() - 1;
            self.focused_pane = pane_id;
            Some(tab_id)
        } else {
            None
        }
    }

    pub fn focus_pane(&mut self, pane_id: PaneId) -> bool {
        if self.focused_pane != pane_id && self.tabs_of(pane_id).is_some() {
            self.focused_pane = pane_id;
            true
        } else {
            false
        }
    }

    pub fn select_tab(&mut self, pane_id: PaneId, tab_idx: usize) -> bool {
        if let Some((tabs, active)) = find_leaf_mut(&mut self.root, pane_id)
            && tab_idx < tabs.len()
        {
            *active = tab_idx;
            self.focused_pane = pane_id;
            return true;
        }
        false
    }

    pub fn cycle_next_tab(&mut self, pane_id: PaneId) -> bool {
        if let Some((tabs, active)) = find_leaf_mut(&mut self.root, pane_id)
            && tabs.len() > 1
        {
            *active = (*active + 1) % tabs.len();
            return true;
        }
        false
    }

    /// Closes one tab. If it was the last tab in a non-root pane, collapses that pane.
    /// Refuses to close the very last tab of the final root pane so the workspace never empties.
    pub fn close_tab(&mut self, pane_id: PaneId, tab_idx: usize) -> Option<TabEntry> {
        let total_panes = self.pane_ids().len();
        let tabs_len = self.tabs_of(pane_id)?.len();
        if tab_idx >= tabs_len {
            return None;
        }
        if total_panes == 1 && tabs_len == 1 {
            return None;
        }
        let removed = {
            let (tabs, active) = find_leaf_mut(&mut self.root, pane_id)?;
            let r = tabs.remove(tab_idx);
            if !tabs.is_empty() {
                *active = (*active).min(tabs.len() - 1);
            }
            r
        };
        if tabs_len == 1 {
            self.remove_empty_pane(pane_id);
        }
        Some(removed)
    }

    /// Splits `pane_id` along `axis` and creates a new sibling pane holding one tab.
    pub fn split_pane(
        &mut self,
        pane_id: PaneId,
        axis: SplitAxis,
        doc_id: DocId,
        title: impl Into<String>,
    ) -> Option<(PaneId, TabId)> {
        let new_pane = self.alloc_pane_id();
        let new_tab = self.alloc_tab_id();
        let entry = TabEntry {
            tab_id: new_tab,
            doc_id,
            title: title.into(),
            save_state: TabSaveState::Clean,
        };
        let new_leaf = PaneNode::Leaf {
            pane_id: new_pane,
            tabs: vec![entry],
            active_tab: 0,
        };
        if split_leaf_node(&mut self.root, pane_id, axis, false, new_leaf) {
            self.focused_pane = new_pane;
            Some((new_pane, new_tab))
        } else {
            None
        }
    }

    /// Closes `pane_id` unless it is the sole remaining pane (`C-x 0`).
    pub fn close_pane(&mut self, pane_id: PaneId) -> bool {
        if self.pane_ids().len() <= 1 {
            return false;
        }
        self.remove_empty_pane(pane_id)
    }

    /// Keeps only `pane_id` as the root pane (`C-x 1`).
    pub fn keep_only_pane(&mut self, pane_id: PaneId) {
        if let Some(leaf) = clone_leaf(&self.root, pane_id) {
            self.root = leaf;
            self.focused_pane = pane_id;
        }
    }

    /// Cycles focus to the next pane in tree order (`C-x o`).
    pub fn focus_next_pane(&mut self) -> PaneId {
        let ids = self.pane_ids();
        if ids.is_empty() {
            return self.focused_pane;
        }
        let pos = ids
            .iter()
            .position(|&id| id == self.focused_pane)
            .unwrap_or(0);
        let next = ids[(pos + 1) % ids.len()];
        self.focused_pane = next;
        next
    }

    /// Reorders a tab within a pane top bar, moves it to another pane's top bar, or splits
    /// `to_pane` along `Left | Right | Top | Bottom` and places the dragged tab in the new pane.
    pub fn drop_tab(
        &mut self,
        from_pane: PaneId,
        from_tab_idx: usize,
        to_pane: PaneId,
        zone: DropZone,
    ) -> bool {
        let Some(from_len) = self.tabs_of(from_pane).map(<[TabEntry]>::len) else {
            return false;
        };
        if from_tab_idx >= from_len || self.tabs_of(to_pane).is_none() {
            return false;
        }

        // Same-pane drops:
        if from_pane == to_pane {
            match zone {
                DropZone::Center => return false,
                DropZone::TabSlot(target_slot) => {
                    let Some((tabs, active)) = find_leaf_mut(&mut self.root, from_pane) else {
                        return false;
                    };
                    let item = tabs.remove(from_tab_idx);
                    let insert_at = if target_slot > from_tab_idx {
                        (target_slot - 1).min(tabs.len())
                    } else {
                        target_slot.min(tabs.len())
                    };
                    tabs.insert(insert_at, item);
                    *active = insert_at;
                    self.focused_pane = from_pane;
                    return true;
                }
                DropZone::Left | DropZone::Right | DropZone::Top | DropZone::Bottom => {
                    // Splitting a single-tab pane onto itself is a no-op.
                    if from_len <= 1 {
                        return false;
                    }
                }
            }
        }

        // Extract the dragged tab from `from_pane`.
        let dragged = {
            let Some((tabs, active)) = find_leaf_mut(&mut self.root, from_pane) else {
                return false;
            };
            let item = tabs.remove(from_tab_idx);
            if !tabs.is_empty() {
                *active = (*active).min(tabs.len() - 1);
            }
            item
        };

        let mut target_focus = to_pane;
        match zone {
            DropZone::Center => {
                if let Some((tabs, active)) = find_leaf_mut(&mut self.root, to_pane) {
                    tabs.push(dragged);
                    *active = tabs.len() - 1;
                }
            }
            DropZone::TabSlot(slot) => {
                if let Some((tabs, active)) = find_leaf_mut(&mut self.root, to_pane) {
                    let idx = slot.min(tabs.len());
                    tabs.insert(idx, dragged);
                    *active = idx;
                }
            }
            DropZone::Left | DropZone::Right | DropZone::Top | DropZone::Bottom => {
                let (axis, place_first) = match zone {
                    DropZone::Left => (SplitAxis::Vertical, true),
                    DropZone::Right => (SplitAxis::Vertical, false),
                    DropZone::Top => (SplitAxis::Horizontal, true),
                    DropZone::Bottom => (SplitAxis::Horizontal, false),
                    _ => unreachable!(),
                };
                let new_pane = self.alloc_pane_id();
                let new_leaf = PaneNode::Leaf {
                    pane_id: new_pane,
                    tabs: vec![dragged],
                    active_tab: 0,
                };
                split_leaf_node(&mut self.root, to_pane, axis, place_first, new_leaf);
                target_focus = new_pane;
            }
        }

        // If `from_pane` became empty, collapse it cleanly from the split tree.
        if from_pane != target_focus && self.tabs_of(from_pane).is_some_and(<[TabEntry]>::is_empty)
        {
            self.remove_empty_pane(from_pane);
        }

        self.focused_pane = target_focus;
        true
    }

    /// Marks every tab referencing `doc_id` with updated title and save state.
    pub fn update_doc_save_state(
        &mut self,
        doc_id: DocId,
        title: Option<&str>,
        save_state: TabSaveState,
    ) {
        update_doc_meta_node(&mut self.root, doc_id, title, save_state);
    }

    /// Marks every tab referencing `doc_id` with updated title and dirty status.
    pub fn update_doc_meta(&mut self, doc_id: DocId, title: Option<&str>, dirty: bool) {
        let save_state = if dirty {
            TabSaveState::Dirty
        } else {
            TabSaveState::Clean
        };
        update_doc_meta_node(&mut self.root, doc_id, title, save_state);
    }

    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut ids = Vec::new();
        collect_pane_ids(&self.root, &mut ids);
        ids
    }

    /// Computes each visible leaf pane's normalized `[0.0, 1.0]^2` rectangle in depth-first
    /// tree order, matching the clamped integer `FillPortion` split ratios rendered by `view_pane_node`.
    pub fn pane_rects(&self) -> Vec<(PaneId, PaneRect)> {
        let mut out = Vec::new();
        collect_pane_rects(&self.root, PaneRect::FULL, &mut out);
        out
    }

    /// Computes which edges of every leaf pane need a whisper-faint 1 px seam because an
    /// unfocused (`paper_recessed`) leaf meets an adjacent `paper_recessed` side panel or
    /// sibling unfocused pane. Every internal recessed-vs-recessed boundary is assigned to
    /// exactly one side so seams never double up, and focused panes always get `PaneEdgeSeams::NONE`.
    pub fn leaf_recessed_seams(
        &self,
        left_panel_open: bool,
        right_panel_open: bool,
    ) -> BTreeMap<PaneId, PaneEdgeSeams> {
        let mut out = BTreeMap::new();
        let mut root_neighbors = PaneEdgeSeams::NONE;
        if left_panel_open {
            root_neighbors = root_neighbors.with(PaneEdgeSeams::LEFT);
        }
        if right_panel_open {
            root_neighbors = root_neighbors.with(PaneEdgeSeams::RIGHT);
        }
        collect_recessed_seams(&self.root, self.focused_pane, root_neighbors, &mut out);
        out
    }

    pub fn active_tab_of(&self, pane_id: PaneId) -> Option<&TabEntry> {
        let (tabs, active) = find_leaf(&self.root, pane_id)?;
        tabs.get(active)
    }

    pub fn active_tab_index_of(&self, pane_id: PaneId) -> Option<usize> {
        let (_, active) = find_leaf(&self.root, pane_id)?;
        Some(active)
    }

    pub fn tabs_of(&self, pane_id: PaneId) -> Option<&[TabEntry]> {
        find_leaf(&self.root, pane_id).map(|(tabs, _)| tabs)
    }

    /// Verifies all split-tree and tab invariants on demand.
    pub fn check_invariants(&self) {
        let mut pane_ids = HashSet::new();
        let mut tab_ids = HashSet::new();
        check_node_invariants(&self.root, &mut pane_ids, &mut tab_ids);
        assert!(
            pane_ids.contains(&self.focused_pane),
            "focused_pane {:?} missing from tree",
            self.focused_pane
        );
        // Geometric tiling invariants: all leaf rects stay inside [0, 1]^2, have strictly
        // positive area, do not overlap, and partition the full workspace area (= 1.0).
        let rects = self.pane_rects();
        assert_eq!(rects.len(), pane_ids.len());
        let mut area_sum = 0.0_f32;
        for (i, &(_, a)) in rects.iter().enumerate() {
            assert!(
                a.width > 0.0 && a.height > 0.0,
                "non-positive pane rect {a:?}"
            );
            assert!(
                a.x >= -1e-5
                    && a.y >= -1e-5
                    && a.x + a.width <= 1.0 + 1e-5
                    && a.y + a.height <= 1.0 + 1e-5,
                "pane rect out of unit workspace bounds: {a:?}"
            );
            area_sum += a.width * a.height;
            for &(_, b) in rects.iter().skip(i + 1) {
                let x_overlap = a.x < b.x + b.width - 1e-5 && b.x < a.x + a.width - 1e-5;
                let y_overlap = a.y < b.y + b.height - 1e-5 && b.y < a.y + a.height - 1e-5;
                assert!(
                    !(x_overlap && y_overlap),
                    "overlapping split pane rects: {a:?} vs {b:?}"
                );
            }
        }
        assert!(
            (area_sum - 1.0).abs() <= 1e-4,
            "pane rects must partition full workspace area 1.0, got {area_sum}"
        );
    }

    fn remove_empty_pane(&mut self, pane_id: PaneId) -> bool {
        let removed = remove_pane_node(&mut self.root, pane_id);
        if removed
            && !self.pane_ids().contains(&self.focused_pane)
            && let Some(first) = self.pane_ids().first().copied()
        {
            self.focused_pane = first;
        }
        removed
    }
}

fn find_leaf(node: &PaneNode, target: PaneId) -> Option<(&[TabEntry], usize)> {
    match node {
        PaneNode::Leaf {
            pane_id,
            tabs,
            active_tab,
        } if *pane_id == target => Some((tabs, *active_tab)),
        PaneNode::Leaf { .. } => None,
        PaneNode::Split { first, second, .. } => {
            find_leaf(first, target).or_else(|| find_leaf(second, target))
        }
    }
}

fn find_leaf_mut(node: &mut PaneNode, target: PaneId) -> Option<(&mut Vec<TabEntry>, &mut usize)> {
    match node {
        PaneNode::Leaf {
            pane_id,
            tabs,
            active_tab,
        } if *pane_id == target => Some((tabs, active_tab)),
        PaneNode::Leaf { .. } => None,
        PaneNode::Split { first, second, .. } => {
            find_leaf_mut(first, target).or_else(|| find_leaf_mut(second, target))
        }
    }
}

fn clone_leaf(node: &PaneNode, target: PaneId) -> Option<PaneNode> {
    match node {
        PaneNode::Leaf { pane_id, .. } if *pane_id == target => Some(node.clone()),
        PaneNode::Leaf { .. } => None,
        PaneNode::Split { first, second, .. } => {
            clone_leaf(first, target).or_else(|| clone_leaf(second, target))
        }
    }
}

fn split_leaf_node(
    node: &mut PaneNode,
    target: PaneId,
    axis: SplitAxis,
    place_new_first: bool,
    new_leaf: PaneNode,
) -> bool {
    match node {
        PaneNode::Leaf { pane_id, .. } if *pane_id == target => {
            let placeholder = PaneNode::Leaf {
                pane_id: PaneId(0),
                tabs: Vec::new(),
                active_tab: 0,
            };
            let existing = std::mem::replace(node, placeholder);
            let (first, second) = if place_new_first {
                (Box::new(new_leaf), Box::new(existing))
            } else {
                (Box::new(existing), Box::new(new_leaf))
            };
            *node = PaneNode::Split {
                axis,
                ratio: 0.5,
                first,
                second,
            };
            true
        }
        PaneNode::Leaf { .. } => false,
        PaneNode::Split { first, second, .. } => {
            if contains_pane(first, target) {
                split_leaf_node(first, target, axis, place_new_first, new_leaf)
            } else {
                split_leaf_node(second, target, axis, place_new_first, new_leaf)
            }
        }
    }
}

fn remove_pane_node(node: &mut PaneNode, target: PaneId) -> bool {
    let PaneNode::Split { first, second, .. } = node else {
        return false;
    };
    if matches!(first.as_ref(), PaneNode::Leaf { pane_id, .. } if *pane_id == target) {
        let survivor = std::mem::replace(
            second.as_mut(),
            PaneNode::Leaf {
                pane_id: PaneId(0),
                tabs: Vec::new(),
                active_tab: 0,
            },
        );
        *node = survivor;
        return true;
    }
    if matches!(second.as_ref(), PaneNode::Leaf { pane_id, .. } if *pane_id == target) {
        let survivor = std::mem::replace(
            first.as_mut(),
            PaneNode::Leaf {
                pane_id: PaneId(0),
                tabs: Vec::new(),
                active_tab: 0,
            },
        );
        *node = survivor;
        return true;
    }
    remove_pane_node(first, target) || remove_pane_node(second, target)
}

fn contains_pane(node: &PaneNode, target: PaneId) -> bool {
    match node {
        PaneNode::Leaf { pane_id, .. } => *pane_id == target,
        PaneNode::Split { first, second, .. } => {
            contains_pane(first, target) || contains_pane(second, target)
        }
    }
}

fn collect_pane_ids(node: &PaneNode, out: &mut Vec<PaneId>) {
    match node {
        PaneNode::Leaf { pane_id, .. } => out.push(*pane_id),
        PaneNode::Split { first, second, .. } => {
            collect_pane_ids(first, out);
            collect_pane_ids(second, out);
        }
    }
}

fn collect_pane_rects(node: &PaneNode, area: PaneRect, out: &mut Vec<(PaneId, PaneRect)>) {
    match node {
        PaneNode::Leaf { pane_id, .. } => out.push((*pane_id, area)),
        PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let first_portion = ((*ratio * 100.0).round() as u16).clamp(10, 90);
            let first_frac = f32::from(first_portion) / 100.0;
            let (a, b) = area.split(*axis, first_frac);
            collect_pane_rects(first, a, out);
            collect_pane_rects(second, b, out);
        }
    }
}

fn collect_recessed_seams(
    node: &PaneNode,
    focused: PaneId,
    recessed_neighbors: PaneEdgeSeams,
    out: &mut BTreeMap<PaneId, PaneEdgeSeams>,
) {
    match node {
        PaneNode::Leaf { pane_id, .. } => {
            let seams = if *pane_id == focused {
                PaneEdgeSeams::NONE
            } else {
                recessed_neighbors
            };
            out.insert(*pane_id, seams);
        }
        PaneNode::Split {
            axis,
            first,
            second,
            ..
        } => {
            let first_has_focused = contains_pane(first, focused);
            let (first_neighbors, second_neighbors) = match axis {
                SplitAxis::Vertical => {
                    let mut a = recessed_neighbors.without(PaneEdgeSeams::RIGHT);
                    let mut b = recessed_neighbors.without(PaneEdgeSeams::LEFT);
                    if first_has_focused {
                        a = a.with(PaneEdgeSeams::RIGHT);
                    } else {
                        b = b.with(PaneEdgeSeams::LEFT);
                    }
                    (a, b)
                }
                SplitAxis::Horizontal => {
                    let mut a = recessed_neighbors.without(PaneEdgeSeams::BOTTOM);
                    let mut b = recessed_neighbors.without(PaneEdgeSeams::TOP);
                    if first_has_focused {
                        a = a.with(PaneEdgeSeams::BOTTOM);
                    } else {
                        b = b.with(PaneEdgeSeams::TOP);
                    }
                    (a, b)
                }
            };
            collect_recessed_seams(first, focused, first_neighbors, out);
            collect_recessed_seams(second, focused, second_neighbors, out);
        }
    }
}

fn update_doc_meta_node(
    node: &mut PaneNode,
    doc_id: DocId,
    title: Option<&str>,
    save_state: TabSaveState,
) {
    match node {
        PaneNode::Leaf { tabs, .. } => {
            for t in tabs {
                if t.doc_id == doc_id {
                    if let Some(new_title) = title {
                        t.title = new_title.to_owned();
                    }
                    t.save_state = save_state;
                }
            }
        }
        PaneNode::Split { first, second, .. } => {
            update_doc_meta_node(first, doc_id, title, save_state);
            update_doc_meta_node(second, doc_id, title, save_state);
        }
    }
}

fn check_node_invariants(
    node: &PaneNode,
    pane_ids: &mut HashSet<PaneId>,
    tab_ids: &mut HashSet<TabId>,
) {
    match node {
        PaneNode::Leaf {
            pane_id,
            tabs,
            active_tab,
        } => {
            assert!(pane_ids.insert(*pane_id), "duplicate pane_id {pane_id:?}");
            assert!(!tabs.is_empty(), "pane {pane_id:?} has zero tabs");
            assert!(
                *active_tab < tabs.len(),
                "active_tab {active_tab} out of bounds for pane {pane_id:?}"
            );
            for t in tabs {
                assert!(tab_ids.insert(t.tab_id), "duplicate tab_id {:?}", t.tab_id);
            }
        }
        PaneNode::Split {
            ratio,
            first,
            second,
            ..
        } => {
            assert!(ratio.is_finite() && *ratio > 0.0 && *ratio < 1.0);
            check_node_invariants(first, pane_ids, tab_ids);
            check_node_invariants(second, pane_ids, tab_ids);
        }
    }
}
