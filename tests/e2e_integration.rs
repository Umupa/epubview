use std::fs::File;
use std::io::Write;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

use epubview::doc::StyleFlags;
use epubview::epub::EpubBook;
use epubview::layout::{
    WidthPolicy, contains_cjk, is_no_line_end, is_no_line_start, layout_chapter,
};
use epubview::perf::{FrameMetrics, PerfLogger};
use epubview::selection::Selection;
use epubview::state::StateStore;
use epubview::term::grid::{CellAttrs, CellStyle, FrameRenderer};
use epubview::term::palette::Palette;
use epubview::toc_ui::TocState;
use epubview::viewport::{ChapterWindow, ReadingAnchor, ReadingMode, Viewport};
use tempfile::TempDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

fn create_sample_epub(dir: &Path) -> PathBuf {
    let path = dir.join("sample.epub");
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
            <dc:title>Integration Test Book</dc:title>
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
            <li><a href="c1.xhtml">Chapter 1 Minimal Reading and CJK Layout</a></li>
            <li><a href="c2.xhtml">Chapter 2 Cross Chapter Infinite Scroll With A Very Long Heading Title That Needs Two Line Wrapping</a></li>
          </ol></nav>
        </body></html>"#
            .as_bytes(),
    )
    .unwrap();

    zip.start_file("OEBPS/c1.xhtml", opts).unwrap();
    let c1_html = concat!(
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>\n",
        "  <h1>Chapter 1 Minimal Reading</h1>\n",
        "  <p>\u{8FD9}\u{662F}\u{4E00}\u{6BB5}\u{5F88}\u{957F}\u{7684}\u{4E2D}\u{6587}\u{6D4B}\u{8BD5}\u{6BB5}\u{843D}\u{2014}\u{2014}\u{7528}\u{6765}\u{9A8C}\u{8BC1}\u{884C}\u{9996}\u{907F}\u{5934}\u{6807}\u{70B9}\u{3001}\u{884C}\u{5C3E}\u{907F}\u{5C3E}\u{6807}\u{70B9}\u{3001}\u{4EE5}\u{53CA}\u{201C}\u{5F15}\u{53F7}\u{201D}\u{548C}\u{2026}\u{2026}\u{7701}\u{7565}\u{53F7}\u{5728}\u{4EFB}\u{610F}\u{5BBD}\u{5EA6}\u{4E0B}\u{90FD}\u{4E0D}\u{4F1A}\u{88AB}\u{9519}\u{8BEF}\u{62C6}\u{65AD}\u{3002}\u{540C}\u{65F6}\u{5305}\u{542B} <em>English italic</em>\u{3001}<em>\u{4E2D}\u{6587}\u{5F3A}\u{8C03}</em> \u{4EE5}\u{53CA} <i>o</i><i>f</i> \u{5408}\u{5E76}\u{6D4B}\u{8BD5}\u{3002}</p>\n",
        "  <blockquote><p>Blockquotes should not be rendered entirely in italics.</p></blockquote>\n",
        "  <p>\u{7B2C}\u{4E00}\u{6BB5}\u{6E90}\u{7801}\n",
        "  \u{6362}\u{884C}\u{4E4B}\u{95F4}\u{4E0D}\u{5E94}\u{51FA}\u{73B0}\u{591A}\u{4F59}\u{7A7A}\u{683C}\u{FF0C}\u{800C} English\n",
        "  words keep a single space.</p>\n",
        "</body></html>"
    );
    zip.write_all(c1_html.as_bytes()).unwrap();

    zip.start_file("OEBPS/c2.xhtml", opts).unwrap();
    zip.write_all(
        r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
          <h1>Chapter 2 Next</h1>
          <p>Cross chapter scroll crosses the divider to reach here.</p>
        </body></html>"#
            .as_bytes(),
    )
    .unwrap();

    zip.finish().unwrap();
    path
}

#[test]
fn end_to_end_pipeline_cjk_framing_resize_and_state() {
    let tmp = TempDir::new().unwrap();
    let epub_path = create_sample_epub(tmp.path());

    let mut book = EpubBook::open(&epub_path).unwrap();
    assert_eq!(book.chapter_count(), 2);
    let toc = TocState::from_items(&book.toc);
    assert_eq!(toc.visible.len(), 2);

    let ch0 = book.load_chapter(0).unwrap();
    assert!(ch0.block_text(1).contains(" of "));
    assert!(!ch0.block_text(1).contains(" o f "));
    assert!(
        ch0.block_text(3)
            .contains("\u{6E90}\u{7801}\u{6362}\u{884C}")
    );
    assert!(ch0.block_text(3).contains("English words"));

    let policy = WidthPolicy::narrow();
    for width in [22u16, 36, 72] {
        let laid = layout_chapter(&ch0, width, &policy);
        for i in 0..laid.lines.len() {
            let t = laid.line_text(&ch0, i);
            if let Some(first) = t.chars().next() {
                assert!(!is_no_line_start(first), "line-start violation: {t}");
            }
            if let Some(last) = t.chars().next_back() {
                assert!(!is_no_line_end(last), "line-end violation: {t}");
            }
        }
    }

    let laid = layout_chapter(&ch0, 72, &policy);
    let palette = Palette::fallback();
    let mut saw_en_italic = false;
    let mut saw_cjk_italic_suppressed = false;
    for span in &laid.cells {
        if span.style.contains(StyleFlags::ITALIC) {
            let g = span.text(&ch0);
            if contains_cjk(g) {
                saw_cjk_italic_suppressed = true;
            } else if g.chars().all(|c| c.is_ascii_alphabetic()) {
                saw_en_italic = true;
            }
        }
    }
    assert!(saw_en_italic);
    assert!(saw_cjk_italic_suppressed);
    assert!(palette.muted_dim);

    let mut renderer = FrameRenderer::new(60, 12);
    renderer.grid_mut().put_str(
        4,
        1,
        50,
        "Chapter 1 Minimal Reading",
        &policy,
        CellStyle {
            attrs: CellAttrs::BOLD,
            ..Default::default()
        },
    );
    let mut vt = vt100::Parser::new(
        NonZeroU16::new(12).unwrap(),
        NonZeroU16::new(60).unwrap(),
        0,
    );
    let (f1, full1) = renderer.encode_frame();
    assert!(full1);
    assert!(f1.starts_with(b"\x1b[?2026h"));
    assert!(f1.ends_with(b"\x1b[?2026l"));
    vt.process(f1);

    vt.screen_mut()
        .set_size(NonZeroU16::new(12).unwrap(), NonZeroU16::new(120).unwrap());
    renderer.resize(120, 12);
    renderer.grid_mut().put_str(
        24,
        1,
        72,
        "\u{91CD}\u{6392} Reflowed",
        &policy,
        CellStyle::default(),
    );
    let (f2, full2) = renderer.encode_frame();
    assert!(full2);
    assert!(f2.starts_with(b"\x1b[?2026h"));
    assert!(f2.ends_with(b"\x1b[?2026l"));
    assert!(f2.windows(4).any(|w| w == b"\x1b[2J"));
    assert_eq!(f2.windows(3).filter(|&w| w == b"\x1b[K").count(), 12);
    vt.process(f2);
    assert_eq!(vt.screen().cell(1, 24).unwrap().contents(), "\u{91CD}");
    assert!(vt.screen().cell(1, 4).unwrap().contents().trim().is_empty());
    assert_eq!(vt.screen().cell(1, 50).unwrap().contents(), "");

    let book2 = EpubBook::open(&epub_path).unwrap();
    let mut vp = Viewport::new(
        book2,
        40,
        6,
        policy.clone(),
        ReadingAnchor::default(),
        ReadingMode::Paged,
    )
    .unwrap();
    vp.next_page().unwrap();
    let saved_anchor = vp.anchor();
    vp.toggle_mode().unwrap();
    assert_eq!(vp.anchor(), saved_anchor);

    let state_dir = tmp.path().join("state");
    let mut store = StateStore::load_from_dir(state_dir.clone());
    store
        .update_and_save(&epub_path, saved_anchor, vp.mode)
        .unwrap();
    let reloaded = StateStore::load_from_dir(state_dir);
    assert_eq!(
        reloaded.get_progress(&epub_path).unwrap().anchor(),
        saved_anchor
    );

    let mut win = ChapterWindow::new(EpubBook::open(&epub_path).unwrap());
    let (doc0, _) = win.get_doc(0).unwrap();
    let r = doc0.blocks[1].text_range.clone();
    let sel = Selection::from_range(0, r.start, r.end);
    let extracted = sel.extract_text(&mut win);
    assert_eq!(extracted, doc0.block_text(1));
    assert!(!extracted.contains('\n'));

    let perf_path = tmp.path().join("perf.log");
    let mut perf = PerfLogger::open(&perf_path);
    perf.log_startup(100, 200, 300, 400, 1024);
    perf.log_frame(FrameMetrics {
        event: "next_page",
        parse_us: 0,
        layout_us: 0,
        paint_us: 120,
        write_us: 40,
        write_bytes: 512,
        full_redraw: false,
        cols: 120,
        rows: 40,
        ..Default::default()
    });
    let log_str = std::fs::read_to_string(&perf_path).unwrap();
    assert!(log_str.contains("kind=startup"));
    assert!(log_str.contains("event=next_page"));
}

#[test]
fn cli_no_history_hint_and_concise_help() {
    use std::process::Command;

    for (name, bin) in [
        ("epv", env!("CARGO_BIN_EXE_epv")),
        ("epubview", env!("CARGO_BIN_EXE_epubview")),
    ] {
        let tmp = TempDir::new().unwrap();

        let out_empty = Command::new(bin)
            .env("EPUBVIEW_STATE_DIR", tmp.path())
            .output()
            .unwrap();
        assert!(!out_empty.status.success());
        let err_txt = String::from_utf8_lossy(&out_empty.stderr);
        let err_lines: Vec<&str> = err_txt.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(err_lines.len(), 1, "expected single-line hint: {err_txt:?}");
        assert!(err_lines[0].contains(&format!("{name} <file.epub>")));

        let out_help = Command::new(bin).arg("--help").output().unwrap();
        assert!(out_help.status.success());
        let help_txt = String::from_utf8_lossy(&out_help.stdout);
        let help_lines: Vec<&str> = help_txt.lines().filter(|l| !l.trim().is_empty()).collect();
        assert!(
            help_lines.len() <= 5 && help_lines.len() >= 3,
            "expected concise help output: {help_txt:?}"
        );
        assert!(help_txt.contains(&format!("{name} <file.epub>")));
        assert!(help_txt.contains("--export"));
        assert!(help_txt.contains("--probe"));
    }
}
