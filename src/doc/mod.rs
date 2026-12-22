pub mod css;
pub mod html;

use std::collections::HashMap;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StyleFlags(u8);

impl StyleFlags {
    pub const NONE: Self = Self(0);
    pub const BOLD: Self = Self(1 << 0);
    pub const ITALIC: Self = Self(1 << 1);
    pub const CODE: Self = Self(1 << 2);
    pub const LINK: Self = Self(1 << 3);

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    #[inline]
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageRef {
    pub href: String,
    pub alt: String,
    pub intrinsic: Option<(u32, u32)>,
    pub is_cover: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    Heading(u8),
    Paragraph,
    Quote,
    ListItem { marker: String, depth: u8 },
    CodeBlock,
    Rule,
    Image(ImageRef),
    ImagePlaceholder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    pub text_range: Range<u32>,
    pub runs: Range<u32>,
    pub centered: bool,
    pub indent: bool,
    pub explicit_no_indent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineRun {
    pub text_range: Range<u32>,
    pub style: StyleFlags,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    External(String),
    /// `path` is the archive path of the target chapter; empty means the current chapter.
    Internal {
        path: String,
        fragment: Option<String>,
    },
    /// Note text carried by the marker itself.
    Note(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocLink {
    pub range: Range<u32>,
    pub target: LinkTarget,
}

#[derive(Debug, Clone)]
pub struct ChapterDoc {
    pub chapter_idx: usize,
    pub title: String,
    pub text: String,
    pub blocks: Vec<Block>,
    pub runs: Vec<InlineRun>,
    pub anchors: HashMap<String, (u32, u32)>,
    pub links: Vec<DocLink>,
}

impl ChapterDoc {
    #[inline]
    pub fn block_text(&self, block_idx: usize) -> &str {
        let r = &self.blocks[block_idx].text_range;
        &self.text[r.start as usize..r.end as usize]
    }

    #[inline]
    pub fn block_runs(&self, block_idx: usize) -> &[InlineRun] {
        let r = &self.blocks[block_idx].runs;
        &self.runs[r.start as usize..r.end as usize]
    }

    pub fn link_at(&self, byte: u32) -> Option<&DocLink> {
        self.links.iter().find(|l| l.range.contains(&byte))
    }

    /// A link whose label is just a marker such as `(1)`, `[3]`, `①` or `*`.
    pub fn is_note_ref(&self, link: &DocLink) -> bool {
        let label = self.text[link.range.start as usize..link.range.end as usize].trim();
        let is_mark = |c: char| {
            c.is_ascii_digit()
                || matches!(
                    c,
                    '(' | ')'
                        | '['
                        | ']'
                        | '（'
                        | '）'
                        | '〔'
                        | '〕'
                        | '【'
                        | '】'
                        | '*'
                        | '†'
                        | '‡'
                        | '注'
                )
                || ('①'..='⓿').contains(&c)
        };
        matches!(
            link.target,
            LinkTarget::Note(_)
                | LinkTarget::Internal {
                    fragment: Some(_),
                    ..
                }
        ) && !label.is_empty()
            && label.chars().count() <= 6
            && label.chars().all(is_mark)
    }

    pub fn starts_with_heading(&self) -> bool {
        self.blocks
            .iter()
            .find(|b| b.text_range.start < b.text_range.end)
            .is_some_and(|b| matches!(b.kind, BlockKind::Heading(_)))
    }

    pub fn block_at(&self, byte: u32) -> usize {
        self.blocks
            .partition_point(|b| b.text_range.end <= byte)
            .min(self.blocks.len().saturating_sub(1))
    }

    pub fn is_cover_page(&self) -> bool {
        !self.blocks.is_empty()
            && self
                .blocks
                .iter()
                .all(|b| matches!(&b.kind, BlockKind::Image(img) if img.is_cover))
    }
}
