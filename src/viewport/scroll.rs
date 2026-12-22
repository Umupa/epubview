pub const CHAPTER_DIVIDER_ROWS: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenRow {
    ChapterLine { chapter_idx: usize, line_idx: usize },
    ChapterDivider { chapter_idx: usize, divider_row: u8 },
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollPos {
    Line { chapter: usize, line: usize },
    Divider { chapter: usize, row: u8 },
}

impl ScrollPos {
    pub fn chapter(self) -> usize {
        match self {
            Self::Line { chapter, .. } | Self::Divider { chapter, .. } => chapter,
        }
    }
}
