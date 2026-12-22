use unicode_segmentation::UnicodeSegmentation;

use crate::doc::ChapterDoc;
use crate::epub::toc::TocItem;
use crate::layout::{WidthPolicy, is_no_line_end, is_no_line_start};

pub const WIDE_SCREEN_COLS: u16 = 110;
pub const TOC_SIDEBAR_WIDTH: u16 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TocLayoutMode {
    Sidebar,
    Overlay,
}

#[derive(Debug, Clone)]
pub struct TocNode {
    pub title: String,
    pub chapter_idx: Option<usize>,
    pub anchor: Option<String>,
    pub depth: u8,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub expanded: bool,
}

#[derive(Debug, Clone)]
pub struct TocVisualRow {
    pub visible_idx: usize,
    pub node_idx: usize,
    pub is_first_line: bool,
    pub indent_cols: u16,
    pub has_children: bool,
    pub expanded: bool,
    pub arrow_col: Option<u16>,
    pub text: String,
}

pub struct TocState {
    pub nodes: Vec<TocNode>,
    pub roots: Vec<usize>,
    pub visible: Vec<usize>,
    pub is_open: bool,
    pub focused: bool,
    pub cursor: usize,
    pub scroll_row: usize,
}

impl TocState {
    pub fn from_items(items: &[TocItem]) -> Self {
        let mut nodes = Vec::new();
        let mut roots = Vec::new();
        for item in items {
            let id = flatten_item(item, 0, None, &mut nodes);
            roots.push(id);
        }
        let mut state = Self {
            nodes,
            roots,
            visible: Vec::new(),
            is_open: false,
            focused: false,
            cursor: 0,
            scroll_row: 0,
        };
        state.rebuild_visible();
        state
    }

    pub fn layout_mode(cols: u16) -> TocLayoutMode {
        if cols >= WIDE_SCREEN_COLS {
            TocLayoutMode::Sidebar
        } else {
            TocLayoutMode::Overlay
        }
    }

    pub fn panel_width(cols: u16) -> u16 {
        match Self::layout_mode(cols) {
            TocLayoutMode::Sidebar => TOC_SIDEBAR_WIDTH,
            TocLayoutMode::Overlay => TOC_SIDEBAR_WIDTH.min(cols.saturating_sub(4)).max(16),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn rebuild_visible(&mut self) {
        self.visible.clear();
        let roots = self.roots.clone();
        for root in roots {
            self.collect_visible(root);
        }
        if self.visible.is_empty() {
            self.cursor = 0;
        } else if self.cursor >= self.visible.len() {
            self.cursor = self.visible.len() - 1;
        }
    }

    fn collect_visible(&mut self, node_idx: usize) {
        self.visible.push(node_idx);
        if self.nodes[node_idx].expanded {
            let children = self.nodes[node_idx].children.clone();
            for c in children {
                self.collect_visible(c);
            }
        }
    }

    pub fn open_at_position(
        &mut self,
        active_chapter: usize,
        active_block: u32,
        doc: Option<&ChapterDoc>,
        panel_w: u16,
        panel_h: usize,
        policy: &WidthPolicy,
    ) {
        self.is_open = true;
        self.focused = true;
        if let Some(target_node) = self.find_node_for_position(active_chapter, active_block, doc) {
            let mut cur = self.nodes[target_node].parent;
            while let Some(p) = cur {
                self.nodes[p].expanded = true;
                cur = self.nodes[p].parent;
            }
            self.rebuild_visible();
            if let Some(vis_pos) = self.visible.iter().position(|&n| n == target_node) {
                self.cursor = vis_pos;
            }
        }
        self.ensure_cursor_visible(panel_w, panel_h, policy, true);
    }

    pub fn open_at_chapter(
        &mut self,
        active_chapter: usize,
        panel_w: u16,
        panel_h: usize,
        policy: &WidthPolicy,
    ) {
        self.open_at_position(active_chapter, 0, None, panel_w, panel_h, policy);
    }

    pub fn close(&mut self) {
        self.is_open = false;
        self.focused = false;
    }

    pub fn find_node_for_position(
        &self,
        chapter_idx: usize,
        block_idx: u32,
        doc: Option<&ChapterDoc>,
    ) -> Option<usize> {
        if let Some(doc) = doc {
            let mut best: Option<(u32, usize)> = None;
            for (idx, node) in self.nodes.iter().enumerate() {
                if node.chapter_idx != Some(chapter_idx) {
                    continue;
                }
                let node_blk = node
                    .anchor
                    .as_deref()
                    .and_then(|id| doc.anchors.get(id).map(|&(b, _)| b))
                    .unwrap_or(0);
                if node_blk <= block_idx && best.is_none_or(|(best_blk, _)| node_blk >= best_blk) {
                    best = Some((node_blk, idx));
                }
            }
            if let Some((_, idx)) = best {
                return Some(idx);
            }
        }
        self.find_node_for_chapter(chapter_idx)
    }

    pub fn find_node_for_chapter(&self, chapter_idx: usize) -> Option<usize> {
        let mut exact = None;
        let mut preceding: Option<(usize, usize)> = None;
        for (idx, node) in self.nodes.iter().enumerate() {
            if let Some(ch) = node.chapter_idx {
                if ch == chapter_idx {
                    exact = Some(idx);
                    break;
                }
                if ch < chapter_idx && preceding.is_none_or(|(best_ch, _)| ch >= best_ch) {
                    preceding = Some((ch, idx));
                }
            }
        }
        exact.or_else(|| preceding.map(|(_, idx)| idx))
    }

    pub fn move_down(&mut self, panel_w: u16, panel_h: usize, policy: &WidthPolicy) {
        if self.cursor + 1 < self.visible.len() {
            self.cursor += 1;
            self.ensure_cursor_visible(panel_w, panel_h, policy, false);
        }
    }

    pub fn move_up(&mut self, panel_w: u16, panel_h: usize, policy: &WidthPolicy) {
        if self.cursor > 0 {
            self.cursor -= 1;
            self.ensure_cursor_visible(panel_w, panel_h, policy, false);
        }
    }

    pub fn collapse_or_parent(&mut self, panel_w: u16, panel_h: usize, policy: &WidthPolicy) {
        let Some(&node_idx) = self.visible.get(self.cursor) else {
            return;
        };
        if !self.nodes[node_idx].children.is_empty() && self.nodes[node_idx].expanded {
            self.nodes[node_idx].expanded = false;
            self.rebuild_visible();
        } else if let Some(parent) = self.nodes[node_idx].parent
            && let Some(pos) = self.visible.iter().position(|&n| n == parent)
        {
            self.cursor = pos;
        }
        self.ensure_cursor_visible(panel_w, panel_h, policy, false);
    }

    pub fn expand_or_child(&mut self, panel_w: u16, panel_h: usize, policy: &WidthPolicy) {
        let Some(&node_idx) = self.visible.get(self.cursor) else {
            return;
        };
        if !self.nodes[node_idx].children.is_empty() {
            if !self.nodes[node_idx].expanded {
                self.nodes[node_idx].expanded = true;
                self.rebuild_visible();
            } else if self.cursor + 1 < self.visible.len() {
                self.cursor += 1;
            }
        }
        self.ensure_cursor_visible(panel_w, panel_h, policy, false);
    }

    pub fn collapse_all(&mut self, panel_w: u16, panel_h: usize, policy: &WidthPolicy) {
        let mut focus_node = self.visible.get(self.cursor).copied();
        while let Some(n) = focus_node {
            if let Some(p) = self.nodes[n].parent {
                focus_node = Some(p);
            } else {
                break;
            }
        }
        for node in &mut self.nodes {
            node.expanded = false;
        }
        self.rebuild_visible();
        if let Some(target) = focus_node
            && let Some(pos) = self.visible.iter().position(|&n| n == target)
        {
            self.cursor = pos;
        }
        self.scroll_row = 0;
        self.ensure_cursor_visible(panel_w, panel_h, policy, false);
    }

    pub fn expand_all(&mut self, panel_w: u16, panel_h: usize, policy: &WidthPolicy) {
        let current_node = self.visible.get(self.cursor).copied();
        for node in &mut self.nodes {
            if !node.children.is_empty() {
                node.expanded = true;
            }
        }
        self.rebuild_visible();
        if let Some(target) = current_node
            && let Some(pos) = self.visible.iter().position(|&n| n == target)
        {
            self.cursor = pos;
        }
        self.ensure_cursor_visible(panel_w, panel_h, policy, false);
    }

    pub fn toggle_node(&mut self, node_idx: usize) {
        if let Some(node) = self.nodes.get_mut(node_idx)
            && !node.children.is_empty()
        {
            node.expanded = !node.expanded;
            self.rebuild_visible();
        }
    }

    pub fn selected_target(&self) -> Option<(usize, Option<String>)> {
        let &node_idx = self.visible.get(self.cursor)?;
        self.target_for_node(node_idx)
    }

    pub fn target_for_node(&self, node_idx: usize) -> Option<(usize, Option<String>)> {
        let node = self.nodes.get(node_idx)?;
        if let Some(ch) = node.chapter_idx {
            return Some((ch, node.anchor.clone()));
        }
        for &c in &node.children {
            if let Some(t) = self.target_for_node(c) {
                return Some(t);
            }
        }
        None
    }

    pub fn scroll_by(&mut self, delta: isize, panel_w: u16, panel_h: usize, policy: &WidthPolicy) {
        let total_rows = self.build_visual_rows(panel_w, policy).len();
        let max_scroll = total_rows.saturating_sub(panel_h);
        if delta > 0 {
            self.scroll_row = self
                .scroll_row
                .saturating_add(delta as usize)
                .min(max_scroll);
        } else {
            self.scroll_row = self.scroll_row.saturating_sub((-delta) as usize);
        }
    }

    pub fn build_visual_rows(&self, panel_w: u16, policy: &WidthPolicy) -> Vec<TocVisualRow> {
        let mut rows = Vec::with_capacity(self.visible.len() * 2);
        let usable_w = panel_w.saturating_sub(2).max(6);

        for (vis_idx, &node_idx) in self.visible.iter().enumerate() {
            let node = &self.nodes[node_idx];
            let has_children = !node.children.is_empty();
            let indent = (node.depth as u16 * 2).min(usable_w.saturating_sub(8));
            let left_pad = 1 + indent;
            let marker_w = 2u16;
            let title_avail = panel_w.saturating_sub(indent + marker_w).max(4);

            let wrapped = wrap_max_two_lines(&node.title, title_avail, policy);
            let arrow_col = if has_children { Some(left_pad) } else { None };

            for (li, line_text) in wrapped.into_iter().enumerate() {
                rows.push(TocVisualRow {
                    visible_idx: vis_idx,
                    node_idx,
                    is_first_line: li == 0,
                    indent_cols: left_pad,
                    has_children,
                    expanded: node.expanded,
                    arrow_col: if li == 0 { arrow_col } else { None },
                    text: line_text,
                });
            }
        }
        rows
    }

    pub fn ensure_cursor_visible(
        &mut self,
        panel_w: u16,
        panel_h: usize,
        policy: &WidthPolicy,
        center: bool,
    ) {
        if panel_h == 0 {
            return;
        }
        let rows = self.build_visual_rows(panel_w, policy);
        let Some(first_row) = rows.iter().position(|r| r.visible_idx == self.cursor) else {
            self.scroll_row = 0;
            return;
        };
        let last_row = rows
            .iter()
            .rposition(|r| r.visible_idx == self.cursor)
            .unwrap_or(first_row);

        let max_scroll = rows.len().saturating_sub(panel_h);
        if center {
            self.scroll_row = first_row.saturating_sub(panel_h / 2).min(max_scroll);
        } else if first_row < self.scroll_row {
            self.scroll_row = first_row;
        } else if last_row >= self.scroll_row + panel_h {
            self.scroll_row = (last_row + 1).saturating_sub(panel_h).min(max_scroll);
        }
    }
}

fn flatten_item(item: &TocItem, depth: u8, parent: Option<usize>, out: &mut Vec<TocNode>) -> usize {
    let id = out.len();
    out.push(TocNode {
        title: item.title.clone(),
        chapter_idx: item.chapter_idx,
        anchor: item.anchor.clone(),
        depth,
        parent,
        children: Vec::new(),
        expanded: depth == 0 && !item.children.is_empty(),
    });
    let mut child_ids = Vec::with_capacity(item.children.len());
    for c in &item.children {
        let cid = flatten_item(c, depth.saturating_add(1), Some(id), out);
        child_ids.push(cid);
    }
    out[id].children = child_ids;
    id
}

pub fn wrap_max_two_lines(title: &str, max_cols: u16, policy: &WidthPolicy) -> Vec<String> {
    let max_cols = max_cols.max(2) as usize;
    let graphemes: Vec<(&str, usize)> = title
        .graphemes(true)
        .filter_map(|g| {
            let w = policy.grapheme_width(g) as usize;
            if w > 0 { Some((g, w)) } else { None }
        })
        .collect();

    if graphemes.is_empty() {
        return vec![String::new()];
    }

    let mut w1 = 0usize;
    let mut split = 0usize;
    let mut last_space: Option<usize> = None;
    while split < graphemes.len() {
        let (g, gw) = graphemes[split];
        if w1 + gw > max_cols {
            break;
        }
        if g == " " && split > 0 {
            last_space = Some(split);
        }
        w1 += gw;
        split += 1;
    }

    if split == graphemes.len() {
        return vec![title.to_owned()];
    }

    let mut line1_end = if let Some(sp) = last_space {
        let used: usize = graphemes[..sp].iter().map(|&(_, w)| w).sum();
        if used * 10 >= max_cols * 6 {
            sp
        } else {
            split.max(1)
        }
    } else {
        split.max(1)
    };

    while line1_end > 1 {
        let next_ch = graphemes[line1_end].0.chars().next().unwrap_or(' ');
        let prev_ch = graphemes[line1_end - 1].0.chars().next().unwrap_or(' ');
        if is_no_line_start(next_ch) || is_no_line_end(prev_ch) {
            line1_end -= 1;
        } else {
            break;
        }
    }

    let line1: String = graphemes[..line1_end].iter().map(|&(g, _)| g).collect();
    let mut rem_start = line1_end;
    while rem_start < graphemes.len() && graphemes[rem_start].0 == " " {
        rem_start += 1;
    }
    if rem_start >= graphemes.len() {
        return vec![line1];
    }

    let rem_w: usize = graphemes[rem_start..].iter().map(|&(_, w)| w).sum();
    if rem_w <= max_cols {
        let line2: String = graphemes[rem_start..].iter().map(|&(g, _)| g).collect();
        return vec![line1, line2];
    }

    let ell_w = policy.grapheme_width("…").max(1) as usize;
    let budget = max_cols.saturating_sub(ell_w);
    let mut w2 = 0usize;
    let mut line2 = String::new();
    for &(g, gw) in &graphemes[rem_start..] {
        if w2 + gw > budget {
            break;
        }
        line2.push_str(g);
        w2 += gw;
    }
    line2.push('…');
    vec![line1, line2]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toc_wraps_long_title_to_at_most_two_lines_and_handles_collapse_expand() {
        let policy = WidthPolicy::narrow();
        let long = "This is a very long table of contents title used to verify two-line wrapping and ellipsis truncation";
        let lines = wrap_max_two_lines(long, 14, &policy);
        assert_eq!(lines.len(), 2);
        assert!(policy.str_width(&lines[0]) <= 14);
        assert!(policy.str_width(&lines[1]) <= 14);
        assert!(lines[1].ends_with('\u{2026}'));

        let items = vec![
            TocItem {
                title: "Part One".into(),
                chapter_idx: Some(0),
                anchor: None,
                children: vec![
                    TocItem {
                        title: "Chapter 1".into(),
                        chapter_idx: Some(1),
                        anchor: None,
                        children: vec![],
                    },
                    TocItem {
                        title: "Chapter 2".into(),
                        chapter_idx: Some(2),
                        anchor: None,
                        children: vec![],
                    },
                ],
            },
            TocItem {
                title: "Part Two".into(),
                chapter_idx: Some(3),
                anchor: None,
                children: vec![],
            },
        ];

        let mut toc = TocState::from_items(&items);
        assert_eq!(toc.visible.len(), 4);

        toc.collapse_all(30, 20, &policy);
        assert_eq!(toc.visible.len(), 2);

        toc.open_at_chapter(2, 30, 20, &policy);
        assert_eq!(toc.visible.len(), 4);
        assert_eq!(toc.selected_target(), Some((2, None)));
    }

    #[test]
    fn collapse_all_and_expand_all_affect_all_branches_and_depths() {
        let policy = WidthPolicy::narrow();
        let items = vec![
            TocItem {
                title: "Book I Micro Mechanisms".into(),
                chapter_idx: Some(0),
                anchor: None,
                children: vec![TocItem {
                    title: "Chapter 1".into(),
                    chapter_idx: Some(1),
                    anchor: None,
                    children: vec![TocItem {
                        title: "Section 1".into(),
                        chapter_idx: Some(2),
                        anchor: None,
                        children: vec![],
                    }],
                }],
            },
            TocItem {
                title: "Book II Macro Phenomena".into(),
                chapter_idx: Some(3),
                anchor: None,
                children: vec![TocItem {
                    title: "Chapter 5".into(),
                    chapter_idx: Some(4),
                    anchor: None,
                    children: vec![TocItem {
                        title: "Section 1".into(),
                        chapter_idx: Some(5),
                        anchor: None,
                        children: vec![],
                    }],
                }],
            },
        ];

        let mut toc = TocState::from_items(&items);
        toc.expand_all(30, 20, &policy);
        assert_eq!(toc.visible.len(), 6);
        assert!(
            toc.nodes
                .iter()
                .filter(|n| !n.children.is_empty())
                .all(|n| n.expanded)
        );

        toc.cursor = 0;
        toc.collapse_all(30, 20, &policy);
        assert_eq!(toc.visible.len(), 2);
        assert!(toc.nodes.iter().all(|n| !n.expanded));

        toc.cursor = 1;
        toc.expand_all(30, 20, &policy);
        assert_eq!(toc.visible.len(), 6);
        assert!(
            toc.nodes
                .iter()
                .filter(|n| !n.children.is_empty())
                .all(|n| n.expanded)
        );
    }
}
