use std::fs::File;
use std::io::Write;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::process::Command;

use epubview::annotations::{
    AnnotationManager, AnnotationStore, HighlightColor, doc_span_to_text_positions, export,
};
use epubview::epub::EpubBook;
use epubview::layout::{VisualLineKind, WidthPolicy};
use epubview::term::grid::{CellStyle, FrameRenderer};
use epubview::term::palette::{Color, Palette};
use epubview::term::probe::{ProbeResult, Rgb};
use epubview::viewport::scroll::ScreenRow;
use epubview::viewport::{ReadingAnchor, ReadingMode, Viewport};
use tempfile::TempDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

fn create_epub_with_body(dir: &Path, filename: &str, ch1_body: &str, ch2_body: &str) -> PathBuf {
    let path = dir.join(filename);
    let file = File::create(&path).unwrap();
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default();

    zip.start_file("META-INF/container.xml", opts).unwrap();
    zip.write_all(
        br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
          <rootfiles>
            <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
          </rootfiles>
        </container>"#,
    )
    .unwrap();

    zip.start_file("OEBPS/content.opf", opts).unwrap();
    zip.write_all(
        r#"<package version="3.0" xmlns="http://www.idpf.org/2007/opf">
          <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
            <dc:title>Annotation Test Book</dc:title>
            <dc:creator>Test Author</dc:creator>
          </metadata>
          <manifest>
            <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
            <item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/>
            <item id="c2" href="c2.xhtml" media-type="application/xhtml+xml"/>
          </manifest>
          <spine>
            <itemref idref="c1"/>
            <itemref idref="c2"/>
          </spine>
        </package>"#
            .as_bytes(),
    )
    .unwrap();

    zip.start_file("OEBPS/nav.xhtml", opts).unwrap();
    zip.write_all(
        r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
        <body>
          <nav epub:type="toc"><ol>
            <li><a href="c1.xhtml">Chapter 1 Finance and Incentives</a></li>
            <li><a href="c2.xhtml">Chapter 2 Debt and Investment</a></li>
          </ol></nav>
        </body></html>"#
            .as_bytes(),
    )
    .unwrap();

    zip.start_file("OEBPS/c1.xhtml", opts).unwrap();
    zip.write_all(
        format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{ch1_body}</body></html>"#)
            .as_bytes(),
    )
    .unwrap();

    zip.start_file("OEBPS/c2.xhtml", opts).unwrap();
    zip.write_all(
        format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{ch2_body}</body></html>"#)
            .as_bytes(),
    )
    .unwrap();

    zip.finish().unwrap();
    path
}

fn paint_visible_highlights_to_vt(
    vp: &mut Viewport,
    mgr: &mut AnnotationManager,
    palette: &Palette,
    cols: u16,
    rows: u16,
) -> vt100::Parser {
    let visible = vp.visible_rows().unwrap();
    for &srow in &visible {
        if let ScreenRow::ChapterLine { chapter_idx, .. } = srow
            && let Some(doc) = vp.window.doc_ref(chapter_idx)
        {
            mgr.ensure_chapter_resolved(doc);
        }
    }

    let mut renderer = FrameRenderer::new(cols, rows);
    for (r_idx, &srow) in visible.iter().enumerate() {
        let y = 1 + r_idx as u16;
        if let ScreenRow::ChapterLine {
            chapter_idx,
            line_idx,
        } = srow
            && let (Some(doc), Some(laid)) = (
                vp.window.doc_ref(chapter_idx),
                vp.window.layout_ref(chapter_idx),
            )
            && laid.lines[line_idx].kind == VisualLineKind::Text
        {
            let hls = mgr.resolved_for_chapter(chapter_idx);
            for span in laid.line_cells(line_idx) {
                let mut style = CellStyle::default();
                for hl in hls {
                    if span.byte_start < hl.doc_end && span.byte_end() > hl.doc_start {
                        style.bg = palette.highlights[hl.color.index()].bg;
                        style.fg = Color::Default;
                    }
                }
                renderer.grid_mut().put_grapheme(
                    2 + span.col,
                    y,
                    span.text(doc),
                    span.width,
                    style,
                );
            }
        }
    }

    let (frame, _) = renderer.encode_frame();
    assert!(frame.starts_with(b"\x1b[?2026h"));
    assert!(frame.ends_with(b"\x1b[?2026l"));

    let mut vt = vt100::Parser::new(
        NonZeroU16::new(rows).unwrap(),
        NonZeroU16::new(cols).unwrap(),
        0,
    );
    vt.process(frame);
    vt
}

fn count_highlighted_cells(vt: &vt100::Parser, rows: u16, cols: u16) -> usize {
    let mut n = 0;
    for r in 0..rows {
        for c in 0..cols {
            let cell = vt.screen().cell(r, c).unwrap();
            if cell.bgcolor() != vt100::Color::Default && !cell.contents().trim().is_empty() {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn pure_paint_highlights_work_across_lines_paragraphs_pages_and_both_modes() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path().join("state");
    let epub = create_epub_with_body(
        tmp.path(),
        "hl.epub",
        "<h1>Chapter One</h1>\
         <p>First paragraph wraps across narrow columns, spanning lines and paragraphs to verify that highlight rendering remains accurate across every boundary.</p>\
         <p>Second paragraph continues the body text so the same highlight range flows from the first paragraph deep into the second, across page breaks.</p>\
         <p>Third paragraph trailing text.</p>",
        "<p>Chapter two body text.</p>",
    );

    let book = EpubBook::open(&epub).unwrap();
    let policy = WidthPolicy::narrow();
    let mut vp = Viewport::new(
        book,
        24,
        4,
        policy.clone(),
        ReadingAnchor::default(),
        ReadingMode::Paged,
    )
    .unwrap();
    let _ = vp.take_perf_us();

    let store = AnnotationStore::load_from_state_dir(
        state_dir,
        &epub,
        "Annotation Test Book",
        "Test Author",
    );
    let mut mgr = AnnotationManager::from_store(store);

    let doc0 = vp.window.doc_ref(0).unwrap().clone();
    let s_byte = doc0.text.find("spanning lines").unwrap() as u32;
    let e_byte =
        doc0.text.find("across page breaks").unwrap() as u32 + "across page breaks".len() as u32;
    let (start_tp, end_tp, excerpt) = doc_span_to_text_positions(&doc0, s_byte, e_byte).unwrap();
    assert_eq!(start_tp.block, 1);
    assert_eq!(end_tp.block, 2);
    assert!(excerpt.contains("\n\n"));

    mgr.add_highlight(
        0,
        start_tp,
        end_tp,
        excerpt,
        HighlightColor::Yellow,
        "Cross-page note".into(),
    )
    .unwrap();

    let mut probe = ProbeResult::unavailable(40, 8);
    probe.fg = Some(Rgb {
        r: 220,
        g: 220,
        b: 220,
    });
    probe.bg = Some(Rgb {
        r: 20,
        g: 24,
        b: 30,
    });
    probe.osc4_highlights[0] = Some(Rgb {
        r: 235,
        g: 203,
        b: 139,
    });
    let osc_palette = Palette::from_probe(&probe);

    let mut pages_with_highlight = 0usize;
    let (_, total_pages) = vp.page_info();
    assert!(total_pages >= 3, "expected >=3 pages, got {total_pages}");
    for p in 0..total_pages {
        if p > 0 {
            vp.next_page().unwrap();
        }
        let vt = paint_visible_highlights_to_vt(&mut vp, &mut mgr, &osc_palette, 40, 8);
        if count_highlighted_cells(&vt, 8, 40) > 0 {
            pages_with_highlight += 1;
        }
    }
    assert!(
        pages_with_highlight >= 2,
        "cross-page highlight must paint on >=2 pages, saw {pages_with_highlight}"
    );
    let (_, layout_us) = vp.take_perf_us();
    assert_eq!(layout_us, 0);

    vp.jump_to_chapter(0, None).unwrap();
    vp.toggle_mode().unwrap();
    assert_eq!(vp.mode, ReadingMode::Scroll);
    vp.scroll_lines(3).unwrap();
    let fb_palette = Palette::fallback();
    let vt_scroll = paint_visible_highlights_to_vt(&mut vp, &mut mgr, &fb_palette, 40, 8);
    let mut saw_ansi_yellow_bg = false;
    for r in 0..8 {
        for c in 0..40 {
            if vt_scroll.screen().cell(r, c).unwrap().bgcolor() == vt100::Color::Idx(3) {
                saw_ansi_yellow_bg = true;
            }
        }
    }
    assert!(
        saw_ansi_yellow_bg,
        "fallback yellow highlight must emit ANSI index 3 (SGR 43)"
    );
}

#[test]
fn cli_export_and_replaced_book_relocation_work_with_epubview_state_dir() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path().join("state");
    let export_dir = tmp.path().join("downloads");
    let epub_path = create_epub_with_body(
        tmp.path(),
        "book.epub",
        "<p>First paragraph: fiscal revenue is a major funding source for local projects.</p><p>Second paragraph explanation.</p>",
        "<p>Chapter two discusses municipal bonds and infrastructure investment.</p>",
    );

    {
        let mut book = EpubBook::open(&epub_path).unwrap();
        let doc0 = book.load_chapter(0).unwrap();
        let s = doc0.text.find("fiscal revenue").unwrap() as u32;
        let e = doc0.text.find("local projects.").unwrap() as u32 + "local projects.".len() as u32;
        let (tp_s, tp_e, txt) = doc_span_to_text_positions(&doc0, s, e).unwrap();

        let store = AnnotationStore::load_from_state_dir(
            state_dir.clone(),
            &epub_path,
            book.title(),
            &book.package.author,
        );
        let mut mgr = AnnotationManager::from_store(store);
        mgr.add_highlight(
            0,
            tp_s,
            tp_e,
            txt,
            HighlightColor::Green,
            "Core thesis".into(),
        )
        .unwrap();

        let doc1 = book.load_chapter(1).unwrap();
        let s2 = doc1.text.find("municipal bonds").unwrap() as u32;
        let e2 = s2 + "municipal bonds and infrastructure".len() as u32;
        let (tp_s2, tp_e2, txt2) = doc_span_to_text_positions(&doc1, s2, e2).unwrap();
        mgr.add_highlight(1, tp_s2, tp_e2, txt2, HighlightColor::Blue, String::new())
            .unwrap();

        let (written, _) = export::export_to_dir(&book, mgr.annotations(), &export_dir).unwrap();
        assert_eq!(
            written.file_name().unwrap(),
            "Annotation Test Book - Annotations.md"
        );
        let md = std::fs::read_to_string(&written).unwrap();
        assert!(md.contains("# Annotation Test Book"));
        assert!(md.contains("Author: Test Author"));
        assert!(md.contains("## Chapter 1 Finance and Incentives"));
        assert!(md.contains("> fiscal revenue is a major funding source for local projects."));
        assert!(md.contains("Core thesis"));
        assert!(md.contains("## Chapter 2 Debt and Investment"));
        assert!(md.contains("> municipal bonds and infrastructure"));
    }

    create_epub_with_body(
        tmp.path(),
        "book.epub",
        "<p>New edition preface paragraph.</p><p>First paragraph: fiscal revenue is a major funding source for local projects.</p>",
        "<p>Chapter two has been completely rewritten.</p>",
    );

    let bin = env!("CARGO_BIN_EXE_epubview");
    let output = Command::new(bin)
        .arg("--export")
        .arg(&epub_path)
        .env("EPUBVIEW_STATE_DIR", &state_dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("> fiscal revenue is a major funding source for local projects."));
    assert!(stdout.contains("Core thesis"));
    assert!(stdout.contains("> municipal bonds and infrastructure"));
    assert!(stdout.contains("Location outdated"));

    let book_v2 = EpubBook::open(&epub_path).unwrap();
    let reloaded = AnnotationStore::load_from_state_dir(
        state_dir,
        &epub_path,
        book_v2.title(),
        &book_v2.package.author,
    );
    assert_eq!(reloaded.file.annotations.len(), 2);
    assert_eq!(reloaded.file.annotations[0].start.block, 1);
    assert!(!reloaded.file.annotations[0].stale);
    assert!(reloaded.file.annotations[1].stale);
}
