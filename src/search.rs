use std::io;

use crate::doc::{BlockKind, ChapterDoc};
use crate::epub::EpubBook;

const MAX_MATCHES: usize = 5000;
const SNIPPET_LEAD_CHARS: usize = 14;
const SNIPPET_TAIL_CHARS: usize = 90;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchMatch {
    pub chapter: usize,
    pub block: u32,
    pub start: u32,
    pub end: u32,
}

struct IndexedChapter {
    text: String,
    folded: String,
    blocks: Vec<(u32, u32, u32)>,
}

/// Whole-book text kept in memory so results can update on every keystroke.
pub struct SearchIndex {
    chapters: Vec<IndexedChapter>,
}

impl SearchIndex {
    pub fn build(book: &EpubBook) -> io::Result<Self> {
        let mut loader = book.spawn_loader()?;
        let mut chapters = Vec::with_capacity(book.chapter_count());
        for ch in 0..book.chapter_count() {
            // A broken chapter must not make the rest of the book unsearchable.
            chapters.push(match loader.load_chapter(ch) {
                Ok(doc) => IndexedChapter::from_doc(doc),
                Err(_) => IndexedChapter {
                    text: String::new(),
                    folded: String::new(),
                    blocks: Vec::new(),
                },
            });
        }
        Ok(Self { chapters })
    }

    pub fn find(&self, query: &str) -> Vec<SearchMatch> {
        let needle = fold(query.trim());
        let mut out = Vec::new();
        if needle.is_empty() {
            return out;
        }
        for (chapter, ch) in self.chapters.iter().enumerate() {
            for &(block, b_start, b_end) in &ch.blocks {
                let hay = &ch.folded[b_start as usize..b_end as usize];
                for (off, _) in hay.match_indices(&needle) {
                    if out.len() >= MAX_MATCHES {
                        return out;
                    }
                    let start = b_start + off as u32;
                    out.push(SearchMatch {
                        chapter,
                        block,
                        start,
                        end: start + needle.len() as u32,
                    });
                }
            }
        }
        out
    }

    /// One line of context and the byte range of the match inside it.
    pub fn snippet(&self, m: &SearchMatch) -> (String, std::ops::Range<usize>) {
        let ch = &self.chapters[m.chapter];
        let Some(&(_, b_start, b_end)) = ch.blocks.iter().find(|b| b.0 == m.block) else {
            return (String::new(), 0..0);
        };
        let before = &ch.text[b_start as usize..m.start as usize];
        let hit = &ch.text[m.start as usize..m.end as usize];
        let after = &ch.text[m.end as usize..b_end as usize];

        let mut out = String::new();
        let lead = before
            .char_indices()
            .rev()
            .nth(SNIPPET_LEAD_CHARS)
            .map(|(i, c)| i + c.len_utf8());
        if lead.is_some() {
            out.push('…');
        }
        push_single_line(&mut out, &before[lead.unwrap_or(0)..]);
        let start = out.len();
        push_single_line(&mut out, hit);
        let end = out.len();
        let tail: String = after.chars().take(SNIPPET_TAIL_CHARS).collect();
        push_single_line(&mut out, &tail);
        (out, start..end)
    }
}

impl IndexedChapter {
    fn from_doc(doc: ChapterDoc) -> Self {
        let blocks = doc
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                !matches!(
                    b.kind,
                    BlockKind::Image(_) | BlockKind::ImagePlaceholder | BlockKind::Rule
                )
            })
            .map(|(i, b)| (i as u32, b.text_range.start, b.text_range.end))
            .collect();
        Self {
            folded: fold(&doc.text),
            text: doc.text,
            blocks,
        }
    }
}

/// Case folding that keeps byte offsets identical to the source text.
fn fold(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn push_single_line(out: &mut String, s: &str) {
    out.extend(s.chars().map(|c| if c.is_control() { ' ' } else { c }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::css::CssSheet;
    use crate::doc::html::parse_chapter_html;

    fn index(html: &str) -> SearchIndex {
        let doc = parse_chapter_html(0, "t", "", html.as_bytes(), &CssSheet::new());
        SearchIndex {
            chapters: vec![IndexedChapter::from_doc(doc)],
        }
    }

    #[test]
    fn finds_case_insensitively_and_never_across_paragraphs() {
        let idx = index("<html><body><p>地方政府 GDP</p><p>增长，gdp 第二</p></body></html>");
        assert_eq!(idx.find("gdp").len(), 2);
        assert_eq!(idx.find("政府").len(), 1);
        assert!(idx.find("GDP增长").is_empty());
        assert!(idx.find("  ").is_empty());
    }

    #[test]
    fn snippet_marks_the_match_and_trims_long_context() {
        let long = "前".repeat(60);
        let idx = index(&format!(
            "<html><body><p>{long}目标{long}</p></body></html>"
        ));
        let m = idx.find("目标")[0];
        let (s, r) = idx.snippet(&m);
        assert_eq!(&s[r], "目标");
        assert!(s.starts_with('…'));
    }
}
