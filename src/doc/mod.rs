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

#[derive(Debug, Clone)]
pub struct ChapterDoc {
    pub chapter_idx: usize,
    pub title: String,
    pub text: String,
    pub blocks: Vec<Block>,
    pub runs: Vec<InlineRun>,
    pub anchors: HashMap<String, (u32, u32)>,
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

    pub fn is_cover_page(&self) -> bool {
        !self.blocks.is_empty()
            && self
                .blocks
                .iter()
                .all(|b| matches!(&b.kind, BlockKind::Image(img) if img.is_cover))
    }
}
