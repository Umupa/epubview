use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::annotations::model::{Annotation, format_display_time};
use crate::epub::EpubBook;

pub fn render_markdown<F>(
    book_title: &str,
    book_author: &str,
    chapter_title_for: F,
    annotations: &[Annotation],
) -> String
where
    F: Fn(usize) -> String,
{
    let title = if book_title.trim().is_empty() {
        "Untitled Book"
    } else {
        book_title.trim()
    };

    let mut out = String::new();
    out.push_str("# ");
    out.push_str(title);
    out.push('\n');

    if !book_author.trim().is_empty() {
        out.push_str("\nAuthor: ");
        out.push_str(book_author.trim());
        out.push('\n');
    }

    if annotations.is_empty() {
        out.push_str("\nNo annotations\n");
        return out;
    }

    let mut sorted: Vec<&Annotation> = annotations.iter().collect();
    sorted.sort_by(|a, b| a.cmp_book_order(b));

    let mut current_chapter: Option<usize> = None;
    for ann in sorted {
        if current_chapter != Some(ann.chapter) {
            current_chapter = Some(ann.chapter);
            let ch_title = chapter_title_for(ann.chapter);
            let ch_heading = if ch_title.trim().is_empty() {
                format!("Chapter {}", ann.chapter + 1)
            } else {
                ch_title.trim().to_owned()
            };
            out.push_str("\n## ");
            out.push_str(&ch_heading);
            out.push('\n');
        } else {
            out.push_str("\n---\n");
        }

        out.push('\n');
        for line in ann.text.lines() {
            if line.is_empty() {
                out.push_str(">\n");
            } else {
                out.push_str("> ");
                out.push_str(line);
                out.push('\n');
            }
        }

        let note = ann.note.trim();
        if !note.is_empty() {
            out.push('\n');
            out.push_str(note);
            out.push('\n');
        }

        let time_str = format_display_time(&ann.created);
        out.push('\n');
        if ann.stale {
            if time_str.is_empty() {
                out.push_str("*Location outdated*\n");
            } else {
                out.push_str(&format!("*{time_str} · Location outdated*\n"));
            }
        } else if !time_str.is_empty() {
            out.push_str(&format!("*{time_str}*\n"));
        }
    }

    out
}

pub fn render_book_markdown(book: &EpubBook, annotations: &[Annotation]) -> String {
    let title = resolved_book_title(book);
    render_markdown(
        &title,
        &book.package.author,
        |ch| book.chapter_title(ch).to_owned(),
        annotations,
    )
}

pub fn resolve_export_dir() -> io::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("EPUBVIEW_EXPORT_DIR")
        && !dir.is_empty()
    {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "HOME environment variable unset")
        })?;
    Ok(PathBuf::from(home).join("Downloads"))
}

pub fn export_to_downloads(
    book: &EpubBook,
    annotations: &[Annotation],
) -> io::Result<(PathBuf, String)> {
    let dir = resolve_export_dir()?;
    export_to_dir(book, annotations, &dir)
}

pub fn export_to_dir(
    book: &EpubBook,
    annotations: &[Annotation],
    dir: &Path,
) -> io::Result<(PathBuf, String)> {
    fs::create_dir_all(dir)?;
    let title = sanitize_filename(&resolved_book_title(book));
    let filename = format!("{title} - Annotations.md");
    let full_path = dir.join(&filename);
    let markdown = render_book_markdown(book, annotations);

    let tmp_path = dir.join(format!(".{filename}.tmp.{}", std::process::id()));
    fs::write(&tmp_path, markdown.as_bytes())?;
    fs::rename(&tmp_path, &full_path)?;

    let display = shorten_home(&full_path);
    Ok((full_path, display))
}

pub fn sanitize_filename(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for c in raw.chars() {
        if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
            cleaned.push('_');
        } else {
            cleaned.push(c);
        }
    }
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "Untitled".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn resolved_book_title(book: &EpubBook) -> String {
    let t = book.title().trim();
    if !t.is_empty() {
        return t.to_owned();
    }
    book.source_path()
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Untitled".to_owned())
}

fn shorten_home(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty())
        && let Ok(rel) = path.strip_prefix(Path::new(&home))
    {
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::model::{HighlightColor, TextPos};

    #[test]
    fn markdown_export_snapshot_grouped_ordered_with_notes_multiline_and_stale() {
        let anns = vec![
            Annotation {
                id: "b".into(),
                chapter: 2,
                start: TextPos { block: 1, byte: 0 },
                end: TextPos { block: 2, byte: 10 },
                text: "First excerpt.\n\nSecond excerpt.".into(),
                color: HighlightColor::Blue,
                style: Default::default(),
                note: "Cross-paragraph thought".into(),
                created: "2026-12-21T07:10:00Z".into(),
                updated: "2026-12-21T07:10:00Z".into(),
                stale: true,
            },
            Annotation {
                id: "a2".into(),
                chapter: 0,
                start: TextPos { block: 5, byte: 0 },
                end: TextPos { block: 5, byte: 12 },
                text: "Governance determines incentives.".into(),
                color: HighlightColor::Green,
                style: Default::default(),
                note: String::new(),
                created: "2026-12-21T06:45:00Z".into(),
                updated: "2026-12-21T06:45:00Z".into(),
                stale: false,
            },
            Annotation {
                id: "a1".into(),
                chapter: 0,
                start: TextPos { block: 2, byte: 0 },
                end: TextPos { block: 2, byte: 30 },
                text: "Land finance is a major local revenue source.".into(),
                color: HighlightColor::Yellow,
                style: Default::default(),
                note: "Core thesis linking later debt discussion".into(),
                created: "2026-12-21T06:40:00Z".into(),
                updated: "2026-12-21T06:40:00Z".into(),
                stale: false,
            },
        ];

        let md = render_markdown(
            "Sample Economics",
            "Jane Doe",
            |ch| match ch {
                0 => "Chapter 1 Power and Incentives".into(),
                2 => "Chapter 3 Investment and Debt".into(),
                _ => String::new(),
            },
            &anns,
        );

        let expected = "\
# Sample Economics

Author: Jane Doe

## Chapter 1 Power and Incentives

> Land finance is a major local revenue source.

Core thesis linking later debt discussion

*2026-12-21 06:40 UTC*

---

> Governance determines incentives.

*2026-12-21 06:45 UTC*

## Chapter 3 Investment and Debt

> First excerpt.
>
> Second excerpt.

Cross-paragraph thought

*2026-12-21 07:10 UTC · Location outdated*
";
        assert_eq!(md, expected);
    }

    #[test]
    fn sanitize_filename_strips_unsafe_characters() {
        assert_eq!(
            sanitize_filename("How to Read/A Book: Revised?"),
            "How to Read_A Book_ Revised_"
        );
        assert_eq!(sanitize_filename("..."), "Untitled");
    }
}
