//! Flexible N-Group Editor Grid (`grid.ts`, `editorGroupsService.ts`) and Tab Edge-Drop Splitting
//! (`editorDropTarget.ts`), ported from `reference/vscode/src/vs/workbench/browser/parts/editor/`.
//!
//! Supports arbitrary horizontal (left/right) and vertical (top/bottom) nested editor groups,
//! per-branch resizable sashes, `Ctrl+1`..`Ctrl+8` group focus, layout presets (`Single`,
//! `Two Columns`, `Two Rows`, `Three Columns`, `2×2 Grid`), and dragging any editor tab onto the
//! left/right/top/bottom edge of any editor group to split it with a translucent drop preview.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Bounds, Context, MouseButton, Pixels, canvas, div, prelude::*, px, relative};
use sabicode_core::session::SessionGridNode;
use sabicode_editor::EditorTab;

use crate::palette::tca;
use crate::{InputFocus, SabiWorkbench, SashDrag, SashKind};

/// Orientation of a branch in the recursive editor grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitOrientation {
    /// Children laid out left-to-right (`flex_row`), divided by vertical sashes.
    Horizontal,
    /// Children laid out top-to-bottom (`flex_col`), divided by horizontal sashes.
    Vertical,
}

/// Direction to split an editor group (`GroupDirection` in `editorGroupsService.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupDirection {
    Left,
    Right,
    Up,
    Down,
}

impl GroupDirection {
    pub fn orientation(self) -> SplitOrientation {
        match self {
            Self::Left | Self::Right => SplitOrientation::Horizontal,
            Self::Up | Self::Down => SplitOrientation::Vertical,
        }
    }

    pub fn is_before(self) -> bool {
        matches!(self, Self::Left | Self::Up)
    }
}

/// Drop zone computed while dragging a tab over an editor group's canvas (`editorDropTarget.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropZone {
    Center,
    Split(GroupDirection),
}

/// Recursive editor layout tree (`GridBranchNode` / `GridLeafNode` in VS Code `grid.ts`).
#[derive(Debug, Clone, PartialEq)]
pub enum GridNode {
    Leaf {
        group_idx: usize,
    },
    Branch {
        orientation: SplitOrientation,
        /// `(child, weight)` pairs whose weights are normalized to sum to `1.0`.
        children: Vec<(GridNode, f32)>,
    },
}

impl Default for GridNode {
    fn default() -> Self {
        Self::Leaf { group_idx: 0 }
    }
}

impl GridNode {
    /// Counts how many editor groups (leaves) are in the grid.
    pub fn leaf_count(&self) -> usize {
        match self {
            Self::Leaf { .. } => 1,
            Self::Branch { children, .. } => children.iter().map(|(c, _)| c.leaf_count()).sum(),
        }
    }

    /// Collects all group indices in visual traversal order (left-to-right, top-to-bottom).
    pub fn leaf_order(&self) -> Vec<usize> {
        let mut out = Vec::new();
        self.collect_leaves(&mut out);
        out
    }

    fn collect_leaves(&self, out: &mut Vec<usize>) {
        match self {
            Self::Leaf { group_idx } => out.push(*group_idx),
            Self::Branch { children, .. } => {
                for (c, _) in children {
                    c.collect_leaves(out);
                }
            }
        }
    }

    /// The grid as saved in the session (`SerializedGrid`), sizes in permille.
    pub fn to_session(&self) -> SessionGridNode {
        match self {
            Self::Leaf { group_idx } => SessionGridNode::Group(*group_idx),
            Self::Branch { orientation, children } => SessionGridNode::Branch {
                vertical: *orientation == SplitOrientation::Vertical,
                children: children
                    .iter()
                    .map(|(c, w)| (c.to_session(), (w * 1000.0).round().clamp(1.0, 1000.0) as u16))
                    .collect(),
            },
        }
    }

    /// A saved grid, when it holds groups `0..group_count` exactly once each.
    pub fn from_session(node: &SessionGridNode, group_count: usize) -> Option<Self> {
        fn build(node: &SessionGridNode) -> Option<GridNode> {
            match node {
                SessionGridNode::Group(g) => Some(GridNode::Leaf { group_idx: *g }),
                SessionGridNode::Branch { vertical, children } => {
                    if children.len() < 2 {
                        return None;
                    }
                    let mut kids = Vec::with_capacity(children.len());
                    for (c, w) in children {
                        kids.push((build(c)?, f32::from((*w).max(1)) / 1000.0));
                    }
                    normalize_weights(&mut kids);
                    let orientation = if *vertical { SplitOrientation::Vertical } else { SplitOrientation::Horizontal };
                    Some(GridNode::Branch { orientation, children: kids })
                }
            }
        }
        let grid = build(node)?;
        let mut groups = grid.leaf_order();
        groups.sort_unstable();
        (groups == (0..group_count).collect::<Vec<_>>()).then_some(grid)
    }

    /// Gives every child of every branch the same size (`applyLayout` with no explicit group sizes).
    pub fn equalize(&mut self) {
        if let Self::Branch { children, .. } = self {
            let w = 1.0 / children.len().max(1) as f32;
            for (child, weight) in children.iter_mut() {
                *weight = w;
                child.equalize();
            }
        }
    }

    /// Splits `target_group` by inserting `new_group` in `direction` (`Left`/`Right`/`Up`/`Down`).
    pub fn split_leaf(&mut self, target_group: usize, new_group: usize, direction: GroupDirection) -> bool {
        let want_orient = direction.orientation();
        match self {
            Self::Leaf { group_idx } => {
                if *group_idx != target_group {
                    return false;
                }
                let old_leaf = Self::Leaf { group_idx: *group_idx };
                let new_leaf = Self::Leaf { group_idx: new_group };
                let children = if direction.is_before() {
                    vec![(new_leaf, 0.5), (old_leaf, 0.5)]
                } else {
                    vec![(old_leaf, 0.5), (new_leaf, 0.5)]
                };
                *self = Self::Branch {
                    orientation: want_orient,
                    children,
                };
                true
            }
            Self::Branch { orientation, children } => {
                // If an immediate child is the target leaf AND this branch already matches `want_orient`,
                // insert directly into this branch (so splitting right twice gives 3 equal columns!).
                if *orientation == want_orient
                    && let Some(pos) = children
                        .iter()
                        .position(|(c, _)| matches!(c, Self::Leaf { group_idx } if *group_idx == target_group))
                {
                    let half = (children[pos].1 * 0.5).max(0.12);
                    children[pos].1 = half;
                    let insert_at = if direction.is_before() { pos } else { pos + 1 };
                    children.insert(insert_at, (Self::Leaf { group_idx: new_group }, half));
                    normalize_weights(children);
                    return true;
                }
                for (child, _) in children.iter_mut() {
                    if child.split_leaf(target_group, new_group, direction) {
                        return true;
                    }
                }
                false
            }
        }
    }

    /// Removes `removed_group` from the tree, collapsing single-child branches, and shifts any
    /// `group_idx > removed_group` down by 1 so indices stay compact `0..leaf_count()`.
    pub fn remove_and_compact(&mut self, removed_group: usize) -> bool {
        let removed = self.remove_leaf_inner(removed_group);
        if removed {
            self.shift_indices_above(removed_group);
        }
        removed
    }

    fn remove_leaf_inner(&mut self, target: usize) -> bool {
        match self {
            Self::Leaf { .. } => false,
            Self::Branch { children, .. } => {
                if let Some(pos) = children
                    .iter()
                    .position(|(c, _)| matches!(c, Self::Leaf { group_idx } if *group_idx == target))
                {
                    children.remove(pos);
                    if children.len() == 1 {
                        let (sole, _) = children.remove(0);
                        *self = sole;
                    } else {
                        normalize_weights(children);
                    }
                    return true;
                }
                for child in children.iter_mut() {
                    if child.0.remove_leaf_inner(target) {
                        return true;
                    }
                }
                false
            }
        }
    }

    fn shift_indices_above(&mut self, threshold: usize) {
        match self {
            Self::Leaf { group_idx } => {
                if *group_idx > threshold {
                    *group_idx -= 1;
                }
            }
            Self::Branch { children, .. } => {
                for (c, _) in children {
                    c.shift_indices_above(threshold);
                }
            }
        }
    }

    /// Looks up the branch at `path` and returns its `(orientation, weight_a, weight_b)` around `split_after`.
    pub fn branch_pair_weights(&self, path: &[usize], split_after: usize) -> Option<(SplitOrientation, f32, f32)> {
        let mut cur = self;
        for &step in path {
            let Self::Branch { children, .. } = cur else { return None };
            cur = &children.get(step)?.0;
        }
        let Self::Branch { orientation, children } = cur else { return None };
        let w_a = children.get(split_after)?.1;
        let w_b = children.get(split_after + 1)?.1;
        Some((*orientation, w_a, w_b))
    }

    /// Resizes the pair `(split_after, split_after + 1)` at `path` by `delta_frac` (clamped so neither collapses).
    pub fn resize_branch_pair(
        &mut self,
        path: &[usize],
        split_after: usize,
        start_a: f32,
        start_b: f32,
        delta_frac: f32,
    ) -> bool {
        let mut cur = self;
        for &step in path {
            let Self::Branch { children, .. } = cur else { return false };
            let Some(next) = children.get_mut(step) else { return false };
            cur = &mut next.0;
        }
        let Self::Branch { children, .. } = cur else { return false };
        if split_after + 1 >= children.len() {
            return false;
        }
        let pair_sum = (start_a + start_b).max(0.24);
        let min_w = (pair_sum * 0.15).min(0.12);
        let new_a = (start_a + delta_frac).clamp(min_w, pair_sum - min_w);
        let new_b = pair_sum - new_a;
        children[split_after].1 = new_a;
        children[split_after + 1].1 = new_b;
        true
    }
}

fn normalize_weights(children: &mut [(GridNode, f32)]) {
    let sum: f32 = children.iter().map(|(_, w)| *w).sum();
    if sum > 0.0 {
        for (_, w) in children.iter_mut() {
            *w /= sum;
        }
    } else if !children.is_empty() {
        let eq = 1.0 / children.len() as f32;
        for (_, w) in children.iter_mut() {
            *w = eq;
        }
    }
}

/// Exact port of VS Code's `findDropTargetDirection` from
/// `reference/vscode/src/vs/workbench/browser/parts/editor/editorDropTarget.ts` (lines 121–185).
///
/// Edge zones occupy 30% of width/height (split thresholds at 33%/66%); inside the central 40%×40%
/// box, returns `DropZone::Center` (move tab into group without splitting).
pub fn compute_drop_zone(local_x: f32, local_y: f32, width: f32, height: f32) -> DropZone {
    if width <= 1.0 || height <= 1.0 {
        return DropZone::Center;
    }
    let edge_w = width * 0.30;
    let edge_h = height * 0.30;
    if local_x > edge_w && local_x < width - edge_w && local_y > edge_h && local_y < height - edge_h {
        return DropZone::Center;
    }
    let split_w = width / 3.0;
    if local_x < split_w {
        DropZone::Split(GroupDirection::Left)
    } else if local_x > split_w * 2.0 {
        DropZone::Split(GroupDirection::Right)
    } else if local_y < height * 0.5 {
        DropZone::Split(GroupDirection::Up)
    } else {
        DropZone::Split(GroupDirection::Down)
    }
}

/// Storage for additional editor groups (`group_idx >= 2`) beyond Group 0 (`tabs`) and Group 1 (`split_tabs`).
pub struct ExtraEditorGroup {
    pub tabs: Vec<EditorTab>,
    pub active_idx: usize,
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl ExtraEditorGroup {
    pub fn new(tabs: Vec<EditorTab>) -> Self {
        Self {
            tabs,
            active_idx: 0,
            bounds: Rc::new(Cell::new(Bounds::default())),
        }
    }
}

/// Active sash drag inside a recursive `GridNode::Branch`.
#[derive(Debug, Clone)]
pub struct GridBranchSashDrag {
    pub path: Vec<usize>,
    pub split_after: usize,
    pub orientation: SplitOrientation,
    pub start_pos: f32,
    pub start_a: f32,
    pub start_b: f32,
    pub branch_extent: f32,
}

impl SabiWorkbench {
    /// Total number of active editor groups in the grid (`>= 1`).
    pub fn group_count(&self) -> usize {
        self.editor_grid.leaf_count().max(1)
    }

    /// Immutable iterator across all open tabs in every editor group (`0..group_count()`).
    pub(crate) fn all_tabs(&self) -> impl Iterator<Item = &EditorTab> {
        self.tabs
            .iter()
            .chain(self.split_tabs.iter())
            .chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter()))
    }

    /// Mutable iterator across all open tabs in every editor group (`0..group_count()`).
    pub(crate) fn all_tabs_mut(&mut self) -> impl Iterator<Item = &mut EditorTab> {
        self.tabs
            .iter_mut()
            .chain(self.split_tabs.iter_mut())
            .chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut()))
    }

    pub(crate) fn group_tabs(&self, group_idx: usize) -> &[EditorTab] {
        match group_idx {
            0 => &self.tabs,
            1 => &self.split_tabs,
            n => self.extra_groups.get(n - 2).map_or(&[], |g| g.tabs.as_slice()),
        }
    }

    pub(crate) fn group_tabs_mut(&mut self, group_idx: usize) -> Option<&mut Vec<EditorTab>> {
        match group_idx {
            0 => Some(&mut self.tabs),
            1 => Some(&mut self.split_tabs),
            n => self.extra_groups.get_mut(n - 2).map(|g| &mut g.tabs),
        }
    }

    pub(crate) fn group_active_idx(&self, group_idx: usize) -> usize {
        match group_idx {
            0 => self.active_tab_idx,
            1 => self.active_split_tab_idx,
            n => self.extra_groups.get(n - 2).map_or(0, |g| g.active_idx),
        }
    }

    pub(crate) fn set_group_active_idx(&mut self, group_idx: usize, idx: usize) {
        match group_idx {
            0 => self.active_tab_idx = idx,
            1 => self.active_split_tab_idx = idx,
            n => {
                if let Some(g) = self.extra_groups.get_mut(n - 2) {
                    g.active_idx = idx;
                }
            }
        }
    }

    pub(crate) fn group_bounds_slot(&self, group_idx: usize) -> Rc<Cell<Bounds<Pixels>>> {
        match group_idx {
            0 => Rc::clone(&self.editor_bounds[0]),
            1 => Rc::clone(&self.editor_bounds[1]),
            n => self
                .extra_groups
                .get(n - 2)
                .map(|g| Rc::clone(&g.bounds))
                .unwrap_or_else(|| Rc::clone(&self.editor_bounds[0])),
        }
    }

    /// The focused editor group, or group 0 when the focus points at a group that no longer exists.
    pub(crate) fn focused_group_or_first(&self) -> usize {
        if self.focused_group < self.group_count() { self.focused_group } else { 0 }
    }

    /// Appends `tab` to the focused editor group and makes it that group's active tab.
    pub(crate) fn push_tab_in_focused_group(&mut self, tab: EditorTab) {
        let g = self.focused_group_or_first();
        if let Some(tabs) = self.group_tabs_mut(g) {
            tabs.push(tab);
            let idx = tabs.len() - 1;
            self.set_group_active_idx(g, idx);
        }
        self.focused_group = g;
    }

    /// Synchronizes legacy `split_editor_active` flag with `editor_grid`.
    pub(crate) fn sync_grid_flags(&mut self) {
        self.split_editor_active = self.editor_grid.leaf_count() > 1;
        let max_g = self.group_count().saturating_sub(1);
        if self.focused_group > max_g {
            self.focused_group = max_g;
        }
    }

    /// Allocates a new editor group index containing `initial_tabs` and splits `target_group` in `direction`.
    pub(crate) fn create_split_group(
        &mut self,
        target_group: usize,
        direction: GroupDirection,
        initial_tabs: Vec<EditorTab>,
    ) -> usize {
        let new_group = if self.editor_grid.leaf_count() == 1 {
            self.split_tabs = initial_tabs;
            self.active_split_tab_idx = 0;
            1
        } else {
            let idx = 2 + self.extra_groups.len();
            self.extra_groups.push(ExtraEditorGroup::new(initial_tabs));
            idx
        };
        if !self.editor_grid.split_leaf(target_group, new_group, direction) {
            self.editor_grid.split_leaf(0, new_group, direction);
        }
        self.sync_grid_flags();
        self.focused_group = new_group;
        new_group
    }

    /// Splits the active editor into a new group in `direction` (`Left`, `Right`, `Up`, `Down`).
    pub(crate) fn split_editor_in_direction(&mut self, direction: GroupDirection) {
        let source = self
            .active_tab()
            .filter(|t| {
                t.webview.is_none()
                    && !matches!(
                        t.special,
                        Some(sabicode_editor::SpecialTab::Media(_) | sabicode_editor::SpecialTab::MergeEditor(_))
                    )
            })
            .map(EditorTab::share_split_view);
        if let Some(tab) = source {
            let target = self.focused_group;
            self.create_split_group(target, direction, vec![tab]);
            self.input_focus = InputFocus::Editor;
        }
    }

    /// Closes tab `idx` inside any editor group `0..N`, collapsing and compacting empty groups cleanly.
    pub(crate) fn close_tab_in_group(&mut self, group_idx: usize, idx: usize) {
        let Some(tabs) = self.group_tabs_mut(group_idx) else {
            return;
        };
        if idx >= tabs.len() {
            return;
        }
        let closed = tabs.remove(idx);
        let remaining_len = tabs.len();
        self.files.note_closed(&closed);
        if let Some(h) = closed.webview {
            self.webview_closed(h);
        }
        if let Some(p) = &closed.file_path
            && !self.all_tabs().any(|t| t.file_path.as_ref() == Some(p))
        {
            self.lsp.did_close(p, &closed.language.id);
            self.lsp_synced.remove(p);
        }

        if remaining_len > 0 {
            let cur = self.group_active_idx(group_idx);
            if cur >= remaining_len {
                self.set_group_active_idx(group_idx, remaining_len - 1);
            }
            return;
        }

        // Last remaining group: keep it empty (shows watermark).
        if self.editor_grid.leaf_count() <= 1 {
            self.set_group_active_idx(group_idx, 0);
            return;
        }

        // Collapse the now-empty group and compact indices so `0..leaf_count()` stay dense.
        self.remove_empty_group(group_idx);
    }

    /// Removes an empty group `group_idx` (when `leaf_count() > 1`) and compacts higher groups down by 1.
    pub(crate) fn remove_empty_group(&mut self, group_idx: usize) {
        if self.editor_grid.leaf_count() <= 1 {
            return;
        }
        match group_idx {
            0 => {
                // Shift group 1 into group 0, and first extra group into group 1.
                self.tabs = std::mem::take(&mut self.split_tabs);
                self.active_tab_idx = self.active_split_tab_idx;
                if !self.extra_groups.is_empty() {
                    let g = self.extra_groups.remove(0);
                    self.split_tabs = g.tabs;
                    self.active_split_tab_idx = g.active_idx;
                } else {
                    self.active_split_tab_idx = 0;
                }
            }
            1 => {
                if !self.extra_groups.is_empty() {
                    let g = self.extra_groups.remove(0);
                    self.split_tabs = g.tabs;
                    self.active_split_tab_idx = g.active_idx;
                } else {
                    self.split_tabs.clear();
                    self.active_split_tab_idx = 0;
                }
            }
            n => {
                if n - 2 < self.extra_groups.len() {
                    self.extra_groups.remove(n - 2);
                }
            }
        }
        self.editor_grid.remove_and_compact(group_idx);
        if self.focused_group == group_idx {
            self.focused_group = group_idx.saturating_sub(1);
        } else if self.focused_group > group_idx {
            self.focused_group -= 1;
        }
        self.sync_grid_flags();
    }

    /// Moves a tab from `(from_group, from_idx)` into a brand-new split group on `direction` edge
    /// of `target_group` (triggered by dragging a tab onto an editor edge).
    pub(crate) fn drop_tab_to_split_edge(
        &mut self,
        from_group: usize,
        from_idx: usize,
        target_group: usize,
        direction: GroupDirection,
    ) {
        // Don't split a single-tab group with itself (would be a no-op move).
        if from_group == target_group && self.group_tabs(from_group).len() <= 1 {
            return;
        }
        let Some(src_tabs) = self.group_tabs_mut(from_group) else {
            return;
        };
        if from_idx >= src_tabs.len() {
            return;
        }
        let tab = src_tabs.remove(from_idx);
        let src_empty = src_tabs.is_empty();
        let src_len = src_tabs.len();
        if !src_empty {
            let cur = self.group_active_idx(from_group);
            if cur >= src_len {
                self.set_group_active_idx(from_group, src_len - 1);
            }
        }
        let new_g = self.create_split_group(target_group, direction, vec![tab]);
        if src_empty {
            self.remove_empty_group(from_group);
            self.focused_group = if from_group < new_g { new_g - 1 } else { new_g };
        }
        self.sync_grid_flags();
        self.input_focus = InputFocus::Editor;
    }

    /// Merges all editor groups back into Group 0 (`workbench.action.joinAllGroups` / `editorLayoutSingle`).
    /// A file open in two groups keeps one editor: the first group's when both views share a buffer or the
    /// moved one has no unsaved changes, else the one with unsaved changes (both, if both have them). A diff
    /// and a plain editor of the same file are different editors. The active editor stays active.
    pub(crate) fn join_all_editor_groups(&mut self) {
        let active = self.active_tab().map(|t| (t.id, t.file_path.clone()));
        let mut extras = std::mem::take(&mut self.split_tabs);
        for mut g in self.extra_groups.drain(..) {
            extras.append(&mut g.tabs);
        }
        for tab in extras {
            let same = self.tabs.iter_mut().find(|t| {
                let same_source =
                    t.buffer.ptr_eq(&tab.buffer) || (tab.file_path.is_some() && t.file_path == tab.file_path);
                same_source && t.diff.is_some() == tab.diff.is_some() && t.special.is_some() == tab.special.is_some() && t.title == tab.title
            });
            match same {
                Some(t) if t.buffer.ptr_eq(&tab.buffer) || !tab.is_dirty() => t.cursors = tab.cursors,
                Some(t) if !t.is_dirty() => *t = tab,
                _ => self.tabs.push(tab),
            }
        }
        self.editor_grid = GridNode::Leaf { group_idx: 0 };
        self.active_split_tab_idx = 0;
        self.focused_group = 0;
        if let Some((id, path)) = active {
            let by_id = self.tabs.iter().position(|t| t.id == id);
            let by_path = || self.tabs.iter().position(|t| path.is_some() && t.file_path == path);
            if let Some(i) = by_id.or_else(by_path) {
                self.active_tab_idx = i;
            }
        }
        self.sync_grid_flags();
        self.input_focus = InputFocus::Editor;
    }

    /// Applies multi-group layout presets (`TwoRows`, `ThreeColumns`, `TwoByTwo`).
    pub(crate) fn apply_editor_layout_preset(&mut self, preset: &str) {
        match preset {
            "single" => self.join_all_editor_groups(),
            "twoColumns" => {
                self.join_all_editor_groups();
                self.split_editor_in_direction(GroupDirection::Right);
            }
            "twoRows" => {
                self.join_all_editor_groups();
                self.split_editor_in_direction(GroupDirection::Down);
            }
            "threeColumns" => {
                self.join_all_editor_groups();
                self.split_editor_in_direction(GroupDirection::Right);
                self.split_editor_in_direction(GroupDirection::Right);
            }
            "twoByTwo" => {
                self.join_all_editor_groups();
                self.split_editor_in_direction(GroupDirection::Right);
                self.focused_group = 0;
                self.split_editor_in_direction(GroupDirection::Down);
                self.focused_group = 1;
                self.split_editor_in_direction(GroupDirection::Down);
            }
            _ => {}
        }
        self.editor_grid.equalize();
    }

    /// Focuses editor group by 0-based visual index (`Ctrl+1`..`Ctrl+8`).
    pub(crate) fn focus_editor_group_by_index(&mut self, visual_idx: usize) {
        let order = self.editor_grid.leaf_order();
        if let Some(&gid) = order.get(visual_idx) {
            self.focused_group = gid;
            self.input_focus = InputFocus::Editor;
        }
    }

    /// Cycles focus to the next (`delta = 1`) or previous (`delta = -1`) editor group.
    pub(crate) fn focus_adjacent_editor_group(&mut self, delta: isize) {
        let order = self.editor_grid.leaf_order();
        if order.len() <= 1 {
            return;
        }
        let pos = order.iter().position(|&g| g == self.focused_group).unwrap_or(0) as isize;
        let next = (pos + delta).rem_euclid(order.len() as isize) as usize;
        self.focused_group = order[next];
        self.input_focus = InputFocus::Editor;
    }

    /// Renders the entire recursive `EditorGrid` tree with live draggable sashes at every branch split.
    pub(crate) fn render_editor_grid(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let grid = self.editor_grid.clone();
        self.render_grid_node(&grid, Vec::new(), cx)
    }

    fn render_grid_node(&mut self, node: &GridNode, path: Vec<usize>, cx: &mut Context<Self>) -> gpui::Div {
        match node {
            GridNode::Leaf { group_idx } => {
                let gid = *group_idx;
                let inner = if gid == 0 && self.settings_ui.active {
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .h_full()
                        .flex()
                        .overflow_hidden()
                        .child(self.render_settings_editor(cx))
                } else if gid == 0 && self.keybindings_ui.active {
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .h_full()
                        .flex()
                        .overflow_hidden()
                        .child(self.render_keybindings_editor(cx))
                } else if gid == 0 && self.ext.details_active && self.ext.details.is_some() {
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .h_full()
                        .flex()
                        .overflow_hidden()
                        .child(self.render_extension_details(cx))
                } else {
                    self.render_editor_group(gid, cx)
                };

                // Translucent VS Code drop-target preview overlay when dragging a tab over this group.
                let drop_overlay = self
                    .tab_drag
                    .filter(|d| d.moved)
                    .and_then(|d| d.drop_zone)
                    .filter(|(g, _)| *g == gid)
                    .map(|(_, zone)| {
                        let fill = tca(0x53595D66);
                        let border = self.c("focusBorder", 0x0078D4);
                        let mut ov = div()
                            .absolute()
                            .bg(fill)
                            .border_1()
                            .border_color(border);
                        ov = match zone {
                            DropZone::Center => ov.top_0().left_0().right_0().bottom_0(),
                            DropZone::Split(GroupDirection::Left) => ov.top_0().left_0().bottom_0().w(relative(0.5)),
                            DropZone::Split(GroupDirection::Right) => ov.top_0().right_0().bottom_0().w(relative(0.5)),
                            DropZone::Split(GroupDirection::Up) => ov.top_0().left_0().right_0().h(relative(0.5)),
                            DropZone::Split(GroupDirection::Down) => ov.bottom_0().left_0().right_0().h(relative(0.5)),
                        };
                        ov
                    });

                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .size_full()
                    .relative()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                        if ev.pressed_button == Some(MouseButton::Left)
                            && this.tab_drag.is_some_and(|d| d.moved)
                        {
                            let b = this.group_bounds_slot(gid).get();
                            let w = f32::from(b.size.width);
                            let h = f32::from(b.size.height);
                            if w > 1.0 && h > 1.0 {
                                let lx = (f32::from(ev.position.x) - f32::from(b.origin.x)).clamp(0.0, w);
                                let ly = (f32::from(ev.position.y) - f32::from(b.origin.y)).clamp(0.0, h);
                                let zone = compute_drop_zone(lx, ly, w, h);
                                if let Some(d) = this.tab_drag.as_mut()
                                    && d.drop_zone != Some((gid, zone))
                                {
                                    d.drop_zone = Some((gid, zone));
                                    cx.notify();
                                }
                            }
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.tab_drag.is_some_and(|d| d.moved) {
                                this.finish_tab_drag();
                                cx.notify();
                            }
                        }),
                    )
                    .child(inner)
                    .children(drop_overlay)
            }
            GridNode::Branch { orientation, children } => {
                let border_col = self.c("sideBar.border", 0x2B2B2B);
                let sash_hover = self.c("sash.hoverBorder", 0x0078D4);
                let horiz = *orientation == SplitOrientation::Horizontal;
                let extent_slot = Rc::new(Cell::new(0.0f32));
                let slot_for_canvas = Rc::clone(&extent_slot);

                let mut container = div()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .size_full()
                    .relative()
                    .flex()
                    .overflow_hidden()
                    .child(
                        canvas(
                            move |bounds: Bounds<Pixels>, _, _| {
                                let ext = if horiz {
                                    f32::from(bounds.size.width)
                                } else {
                                    f32::from(bounds.size.height)
                                };
                                slot_for_canvas.set(ext);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    );
                container = if horiz { container.flex_row() } else { container.flex_col() };

                for (i, (child, weight)) in children.iter().enumerate() {
                    let mut child_path = path.clone();
                    child_path.push(i);
                    let child_el = self.render_grid_node(child, child_path, cx);
                    let wrapped = if horiz {
                        div()
                            .w(relative(*weight))
                            .min_w(px(120.0))
                            .h_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(child_el)
                    } else {
                        div()
                            .h(relative(*weight))
                            .min_h(px(90.0))
                            .w_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(child_el)
                    };
                    container = container.child(wrapped);

                    // Insert draggable 4px sash between adjacent siblings.
                    if i + 1 < children.len() {
                        let sash_path = path.clone();
                        let orient = *orientation;
                        let ext_ref = Rc::clone(&extent_slot);
                        let is_dragging = self.grid_sash_drag.as_ref().is_some_and(|d| {
                            d.path == sash_path && d.split_after == i
                        });
                        let sash = if horiz {
                            div()
                                .w(px(4.0))
                                .h_full()
                                .flex_shrink_0()
                                .border_l_1()
                                .border_color(border_col)
                                .cursor_col_resize()
                        } else {
                            div()
                                .h(px(4.0))
                                .w_full()
                                .flex_shrink_0()
                                .border_t_1()
                                .border_color(border_col)
                                .cursor_row_resize()
                        };
                        let w_a = *weight;
                        let w_b = children[i + 1].1;
                        container = container.child(
                            sash.bg(if is_dragging { sash_hover } else { tca(0x00000000) })
                                .hover(move |s| s.bg(sash_hover))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        let pos = if horiz {
                                            f32::from(ev.position.x)
                                        } else {
                                            f32::from(ev.position.y)
                                        };
                                        this.grid_sash_drag = Some(GridBranchSashDrag {
                                            path: sash_path.clone(),
                                            split_after: i,
                                            orientation: orient,
                                            start_pos: pos,
                                            start_a: w_a,
                                            start_b: w_b,
                                            branch_extent: ext_ref.get().max(200.0),
                                        });
                                        // Clear legacy sash drag if any.
                                        this.sash_drag = Some(SashDrag {
                                            kind: SashKind::Split,
                                            start_pos: pos,
                                            start_val: w_a,
                                        });
                                        cx.notify();
                                    }),
                                ),
                        );
                    }
                }
                container
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_splits_horizontally_vertically_resizes_and_compacts() {
        let mut g = GridNode::default();
        assert_eq!(g.leaf_count(), 1);
        assert_eq!(g.leaf_order(), vec![0]);

        // Split 0 right -> [0, 1]
        assert!(g.split_leaf(0, 1, GroupDirection::Right));
        assert_eq!(g.leaf_count(), 2);
        assert_eq!(g.leaf_order(), vec![0, 1]);

        // Split 1 right -> [0, 1, 2] in same horizontal branch
        assert!(g.split_leaf(1, 2, GroupDirection::Right));
        assert_eq!(g.leaf_count(), 3);
        assert_eq!(g.leaf_order(), vec![0, 1, 2]);

        // Split 1 down -> vertical branch nested inside horizontal branch: [0, (1/3), 2]
        assert!(g.split_leaf(1, 3, GroupDirection::Down));
        assert_eq!(g.leaf_count(), 4);
        assert_eq!(g.leaf_order(), vec![0, 1, 3, 2]);

        // Resize vertical pair at path [1]
        let (orient, wa, wb) = g.branch_pair_weights(&[1], 0).unwrap();
        assert_eq!(orient, SplitOrientation::Vertical);
        assert!(g.resize_branch_pair(&[1], 0, wa, wb, 0.1));
        let (_, new_a, new_b) = g.branch_pair_weights(&[1], 0).unwrap();
        assert!((new_a - 0.6).abs() < 0.01);
        assert!((new_b - 0.4).abs() < 0.01);

        // Remove group 1 and compact -> remaining groups are 0, 1 (was 2), 2 (was 3)
        assert!(g.remove_and_compact(1));
        assert_eq!(g.leaf_count(), 3);
        assert_eq!(g.leaf_order(), vec![0, 2, 1]);
    }

    #[test]
    fn drop_zone_matches_vscode_edge_thresholds() {
        assert_eq!(compute_drop_zone(500.0, 300.0, 1000.0, 600.0), DropZone::Center);
        assert_eq!(compute_drop_zone(100.0, 300.0, 1000.0, 600.0), DropZone::Split(GroupDirection::Left));
        assert_eq!(compute_drop_zone(900.0, 300.0, 1000.0, 600.0), DropZone::Split(GroupDirection::Right));
        assert_eq!(compute_drop_zone(500.0, 60.0, 1000.0, 600.0), DropZone::Split(GroupDirection::Up));
        assert_eq!(compute_drop_zone(500.0, 540.0, 1000.0, 600.0), DropZone::Split(GroupDirection::Down));
    }
}

#[cfg(test)]
mod equalize_tests {
    use super::*;

    #[test]
    fn layout_presets_get_equal_sizes() {
        let mut g = GridNode::Leaf { group_idx: 0 };
        assert!(g.split_leaf(0, 1, GroupDirection::Right));
        assert!(g.split_leaf(1, 2, GroupDirection::Right));
        g.equalize();
        let GridNode::Branch { children, .. } = &g else { panic!("expected a branch") };
        assert_eq!(children.len(), 3);
        assert!(children.iter().all(|(_, w)| (w - 1.0 / 3.0).abs() < 1e-6));
    }
}

#[cfg(test)]
mod session_grid_tests {
    use super::*;

    #[test]
    fn grid_round_trips_through_the_session() {
        let mut g = GridNode::Leaf { group_idx: 0 };
        assert!(g.split_leaf(0, 1, GroupDirection::Right));
        assert!(g.split_leaf(0, 2, GroupDirection::Down));
        assert!(g.split_leaf(1, 3, GroupDirection::Down));
        let saved = g.to_session();
        let back = GridNode::from_session(&saved, 4).expect("valid grid");
        assert_eq!(back.leaf_order(), g.leaf_order());
        assert_eq!(back.to_session(), saved);
        // A grid that does not hold exactly the restored groups is not used.
        assert!(GridNode::from_session(&saved, 3).is_none());
        assert!(GridNode::from_session(&SessionGridNode::Branch { vertical: false, children: vec![(SessionGridNode::Group(0), 1000)] }, 1).is_none());
    }
}
