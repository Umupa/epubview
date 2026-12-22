pub mod archive;
pub mod opf;
pub mod toc;

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;

use crate::doc::css::CssSheet;
use crate::doc::html::{
    ArenaDom, ChapterParseContext, decode_html_bytes, parse_chapter_dom_with_context,
};
use crate::doc::{ChapterDoc, ImageRef};
use crate::epub::archive::{ArchiveSource, parent_dir, resolve_href};
use crate::epub::opf::{OpfPackage, SpineItem, parse_package};
use crate::epub::toc::{TocItem, derive_spine_titles, parse_toc};
use crate::images::{ImageCache, ImageLoader, probe_archive_dimensions};

pub struct EpubBook {
    archive: ArchiveSource,
    pub package: OpfPackage,
    pub toc: Vec<TocItem>,
    pub spine_titles: Vec<String>,
    pub warnings: Vec<String>,
    byte_prefix: Vec<u64>,
    css_cache: HashMap<String, CssSheet>,
    image_cache: Arc<ImageCache>,
}

pub struct ChapterLoader {
    archive: ArchiveSource,
    book_title: String,
    book_author: String,
    cover_image_path: Option<String>,
    cover_page_path: Option<String>,
    spine: Vec<SpineItem>,
    spine_titles: Vec<String>,
    css_cache: HashMap<String, CssSheet>,
}

impl EpubBook {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut archive = ArchiveSource::open(path)?;
        let (package, mut warnings) = parse_package(&mut archive)?;
        let (toc, toc_warnings) = parse_toc(&mut archive, &package);
        warnings.extend(toc_warnings);
        let spine_titles = derive_spine_titles(&toc, package.spine.len());

        let mut byte_prefix = Vec::with_capacity(package.spine.len() + 1);
        let mut acc = 0u64;
        byte_prefix.push(0);
        for item in &package.spine {
            acc = acc.saturating_add(item.uncompressed_size);
            byte_prefix.push(acc);
        }

        Ok(Self {
            archive,
            package,
            toc,
            spine_titles,
            warnings,
            byte_prefix,
            css_cache: HashMap::new(),
            image_cache: Arc::new(ImageCache::default_64mb()),
        })
    }

    pub fn read_resource(&mut self, href: &str) -> io::Result<Vec<u8>> {
        self.archive.read_bytes(href)
    }

    pub fn read_resource_prefix(&mut self, href: &str, max_bytes: usize) -> io::Result<Vec<u8>> {
        self.archive.read_prefix(href, max_bytes)
    }

    pub fn image_cache(&self) -> Arc<ImageCache> {
        Arc::clone(&self.image_cache)
    }

    pub fn reopen_archive(&self) -> io::Result<ArchiveSource> {
        self.archive.reopen()
    }

    pub fn spawn_image_loader(&self) -> io::Result<ImageLoader> {
        ImageLoader::from_book(self)
    }

    pub fn cover_image(&mut self) -> Option<ImageRef> {
        let href = self.package.cover_image_path.clone()?;
        let intrinsic = probe_archive_dimensions(&mut self.archive, &href);
        Some(ImageRef {
            href,
            alt: String::new(),
            intrinsic,
            is_cover: true,
        })
    }

    pub(crate) fn archive_mut(&mut self) -> &mut ArchiveSource {
        &mut self.archive
    }

    pub fn chapter_count(&self) -> usize {
        self.package.spine.len()
    }

    pub fn title(&self) -> &str {
        &self.package.title
    }

    pub fn source_path(&self) -> &Path {
        self.archive.source_path()
    }

    pub fn chapter_title(&self, chapter_idx: usize) -> &str {
        self.spine_titles
            .get(chapter_idx)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn book_progress(&self, chapter_idx: usize, chapter_fraction: f64) -> f64 {
        let total = *self.byte_prefix.last().unwrap_or(&1).max(&1);
        if chapter_idx >= self.package.spine.len() {
            return 1.0;
        }
        let start = self.byte_prefix[chapter_idx];
        let size = self.package.spine[chapter_idx].uncompressed_size;
        let frac = chapter_fraction.clamp(0.0, 1.0);
        let current = start as f64 + size as f64 * frac;
        (current / total as f64).clamp(0.0, 1.0)
    }

    /// Inverse of [`Self::book_progress`]: the chapter and fraction at a position in the book.
    pub fn locate_progress(&self, fraction: f64) -> (usize, f64) {
        let total = *self.byte_prefix.last().unwrap_or(&1).max(&1);
        let target = fraction.clamp(0.0, 1.0) * total as f64;
        let last = self.package.spine.len().saturating_sub(1);
        let ch = (0..last)
            .find(|&i| target < self.byte_prefix[i + 1] as f64)
            .unwrap_or(last);
        let size = self.package.spine[ch].uncompressed_size.max(1) as f64;
        let frac = (target - self.byte_prefix[ch] as f64) / size;
        (ch, frac.clamp(0.0, 1.0))
    }

    pub fn chapter_for_path(&self, path: &str) -> Option<usize> {
        let spine = &self.package.spine;
        spine
            .iter()
            .position(|s| s.path == path)
            .or_else(|| spine.iter().position(|s| s.path.eq_ignore_ascii_case(path)))
    }

    pub fn load_chapter(&mut self, chapter_idx: usize) -> io::Result<ChapterDoc> {
        let spine_item = self.package.spine.get(chapter_idx).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("chapter index out of bounds: {chapter_idx}"),
            )
        })?;
        let path = spine_item.path.clone();
        let fallback_title = self
            .spine_titles
            .get(chapter_idx)
            .cloned()
            .unwrap_or_default();
        let book_title = self.package.title.clone();
        let book_author = self.package.author.clone();
        let cover_image_path = self.package.cover_image_path.clone();
        let cover_page_path = self.package.cover_page_path.clone();
        load_chapter_from(
            &mut self.archive,
            &mut self.css_cache,
            chapter_idx,
            &path,
            &fallback_title,
            &book_title,
            &book_author,
            cover_image_path.as_deref(),
            cover_page_path.as_deref(),
        )
    }

    pub fn spawn_loader(&self) -> io::Result<ChapterLoader> {
        Ok(ChapterLoader {
            archive: self.archive.reopen()?,
            book_title: self.package.title.clone(),
            book_author: self.package.author.clone(),
            cover_image_path: self.package.cover_image_path.clone(),
            cover_page_path: self.package.cover_page_path.clone(),
            spine: self.package.spine.clone(),
            spine_titles: self.spine_titles.clone(),
            css_cache: HashMap::new(),
        })
    }
}

impl ChapterLoader {
    pub fn load_chapter(&mut self, chapter_idx: usize) -> io::Result<ChapterDoc> {
        let spine_item = self.spine.get(chapter_idx).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("chapter index out of bounds: {chapter_idx}"),
            )
        })?;
        let path = spine_item.path.clone();
        let fallback_title = self
            .spine_titles
            .get(chapter_idx)
            .cloned()
            .unwrap_or_default();
        load_chapter_from(
            &mut self.archive,
            &mut self.css_cache,
            chapter_idx,
            &path,
            &fallback_title,
            &self.book_title,
            &self.book_author,
            self.cover_image_path.as_deref(),
            self.cover_page_path.as_deref(),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn load_chapter_from(
    archive: &mut ArchiveSource,
    css_cache: &mut HashMap<String, CssSheet>,
    chapter_idx: usize,
    chapter_path: &str,
    fallback_title: &str,
    book_title: &str,
    book_author: &str,
    cover_image_path: Option<&str>,
    cover_page_path: Option<&str>,
) -> io::Result<ChapterDoc> {
    let html_bytes = archive.read_bytes(chapter_path)?;
    let html_str = decode_html_bytes(&html_bytes);
    let chapter_dir = parent_dir(chapter_path);

    let dom = ArenaDom::parse(&html_str);
    let hrefs = dom.stylesheet_hrefs();
    let empty_css = CssSheet::new();
    let mut owned_css: Option<CssSheet> = None;
    let mut single_cached_key: Option<String> = None;

    if hrefs.len() == 1 {
        let css_path = resolve_href(chapter_dir, &hrefs[0]);
        if !css_cache.contains_key(&css_path)
            && let Ok(css_bytes) = archive.read_bytes(&css_path)
        {
            let css_text = decode_html_bytes(&css_bytes);
            let mut sheet = CssSheet::new();
            sheet.parse_and_merge(&css_text);
            css_cache.insert(css_path.clone(), sheet);
        }
        if css_cache.contains_key(&css_path) {
            single_cached_key = Some(css_path);
        }
    } else if !hrefs.is_empty() {
        let mut combined_css = CssSheet::new();
        for href in hrefs {
            let css_path = resolve_href(chapter_dir, &href);
            if let Some(cached) = css_cache.get(&css_path) {
                merge_sheets(&mut combined_css, cached);
            } else if let Ok(css_bytes) = archive.read_bytes(&css_path) {
                let css_text = decode_html_bytes(&css_bytes);
                let mut sheet = CssSheet::new();
                sheet.parse_and_merge(&css_text);
                merge_sheets(&mut combined_css, &sheet);
                css_cache.insert(css_path, sheet);
            }
        }
        owned_css = Some(combined_css);
    }

    let css_ref: &CssSheet = if let Some(ref k) = single_cached_key {
        css_cache.get(k).unwrap_or(&empty_css)
    } else if let Some(ref owned) = owned_css {
        owned
    } else {
        &empty_css
    };

    let parse_ctx = ChapterParseContext {
        chapter_path,
        book_title,
        book_author,
        cover_image_path,
        cover_page_path,
    };
    let mut probe = |href: &str| probe_archive_dimensions(archive, href);
    Ok(parse_chapter_dom_with_context(
        chapter_idx,
        fallback_title,
        &parse_ctx,
        &dom,
        css_ref,
        Some(&mut probe),
    ))
}

fn merge_sheets(dst: &mut CssSheet, src: &CssSheet) {
    dst.extend_from(src);
}

#[cfg(test)]
pub mod test_support {
    use std::fs::File;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    pub fn write_epub2_ncx(dir: &Path, filename: &str) -> PathBuf {
        let path = dir.join(filename);
        let file = File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        zip.start_file("mimetype", opts).unwrap();
        zip.write_all(b"application/epub+zip").unwrap();

        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
            <container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
              <rootfiles>
                <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
              </rootfiles>
            </container>"#,
        )
        .unwrap();

        zip.start_file("OEBPS/content.opf", opts).unwrap();
        zip.write_all(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <package version="2.0" xmlns="http://www.idpf.org/2007/opf">
              <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                <dc:title>Test Sample Book</dc:title>
                <dc:creator>Author One</dc:creator>
                <dc:language>zh-CN</dc:language>
              </metadata>
              <manifest>
                <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
                <item id="css" href="Styles/main.css" media-type="text/css"/>
                <item id="ch1" href="Text/ch%201%20%E5%89%AF%E6%9C%AC.xhtml" media-type="application/xhtml+xml"/>
                <item id="ch2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/>
              </manifest>
              <spine toc="ncx">
                <itemref idref="ch1"/>
                <itemref idref="ch2"/>
              </spine>
            </package>"#
                .as_bytes(),
        )
        .unwrap();

        zip.start_file("OEBPS/toc.ncx", opts).unwrap();
        zip.write_all(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
              <navMap>
                <navPoint id="np1" playOrder="1">
                  <navLabel><text>Part One Overview</text></navLabel>
                  <content src="Text/ch%201%20%E5%89%AF%E6%9C%AC.xhtml"/>
                  <navPoint id="np1_1" playOrder="2">
                    <navLabel><text>Section One Opening</text></navLabel>
                    <content src="Text/ch%201%20%E5%89%AF%E6%9C%AC.xhtml#sec1"/>
                  </navPoint>
                </navPoint>
                <navPoint id="np2" playOrder="3">
                  <navLabel><text>Chapter Two Deep Dive</text></navLabel>
                  <content src="Text/ch2.xhtml"/>
                </navPoint>
              </navMap>
            </ncx>"#
                .as_bytes(),
        )
        .unwrap();

        zip.start_file("OEBPS/Styles/main.css", opts).unwrap();
        zip.write_all(
            b"h2 { display: none; } .vis_h2 { font-weight: bold; } p.body { text-indent: 2em; }",
        )
        .unwrap();

        zip.start_file("OEBPS/Text/ch 1 \u{526F}\u{672C}.xhtml", opts)
            .unwrap();
        zip.write_all(
            concat!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
                "<html xmlns=\"http://www.w3.org/1999/xhtml\">",
                "<head><link rel=\"stylesheet\" href=\"../Styles/main.css\"/></head>",
                "<body>",
                "<h2 id=\"sec1\">Hidden Heading</h2>",
                "<div class=\"vis_h2\">Part One Overview</div>",
                "<p class=\"body\">\u{4E2D}\u{6587}\u{6E90}\u{7801}\n",
                "              \u{6362}\u{884C}\u{4E0D}\u{80FD}\u{53D8}\u{7A7A}\u{683C}\u{FF0C}\u{4E14} <i>o</i><i>f</i> \u{4E0D}\u{80FD}\u{62C6}\u{5F00}\u{3002}</p>",
                "<blockquote><p>Blockquote is not italic.</p></blockquote>",
                "</body></html>"
            )
            .as_bytes(),
        )
        .unwrap();

        zip.start_file("OEBPS/Text/ch2.xhtml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
            <html xmlns="http://www.w3.org/1999/xhtml">
            <body><h1>Chapter Two Deep Dive</h1><p>Chapter two body content.</p></body></html>"#,
        )
        .unwrap();

        zip.finish().unwrap();
        path
    }

    pub fn write_epub3_nav(dir: &Path, filename: &str) -> PathBuf {
        let path = dir.join(filename);
        let file = File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
            <container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
              <rootfiles>
                <rootfile full-path="EPUB/package.opf" media-type="application/oebps-package+xml"/>
              </rootfiles>
            </container>"#,
        )
        .unwrap();

        zip.start_file("EPUB/package.opf", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
            <package version="3.0" xmlns="http://www.idpf.org/2007/opf">
              <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                <dc:title>EPUB3 Sample</dc:title>
                <dc:creator>Author</dc:creator>
                <dc:language>en</dc:language>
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
            </package>"#,
        )
        .unwrap();

        zip.start_file("EPUB/nav.xhtml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
            <html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
            <body>
              <nav epub:type="toc">
                <ol>
                  <li>
                    <a href="c1.xhtml">Part One</a>
                    <ol>
                      <li><a href="c1.xhtml#sub">Sub Section</a></li>
                    </ol>
                  </li>
                  <li><a href="c2.xhtml">Part Two</a></li>
                </ol>
              </nav>
            </body></html>"#,
        )
        .unwrap();

        zip.start_file("EPUB/c1.xhtml", opts).unwrap();
        zip.write_all(
            br#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
              <h1>Part One</h1>
              <p id="sub">Hello <em>world</em> and <i>o</i><i>f</i>.</p>
            </body></html>"#,
        )
        .unwrap();

        zip.start_file("EPUB/c2.xhtml", opts).unwrap();
        zip.write_all(
            br#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
              <h1>Part Two</h1>
              <p>Second chapter text.</p>
            </body></html>"#,
        )
        .unwrap();

        zip.finish().unwrap();
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{BlockKind, StyleFlags};
    use tempfile::TempDir;

    #[test]
    fn parses_epub2_ncx_and_lazy_loads_chapter() {
        let tmp = TempDir::new().unwrap();
        let path = test_support::write_epub2_ncx(tmp.path(), "book2.epub");
        let mut book = EpubBook::open(&path).unwrap();

        assert_eq!(book.title(), "Test Sample Book");
        assert_eq!(book.chapter_count(), 2);
        assert_eq!(book.toc.len(), 2);
        assert_eq!(book.toc[0].title, "Part One Overview");
        assert_eq!(book.toc[0].chapter_idx, Some(0));
        assert_eq!(book.toc[0].children.len(), 1);
        assert_eq!(book.toc[0].children[0].anchor.as_deref(), Some("sec1"));

        let ch0 = book.load_chapter(0).unwrap();
        assert_eq!(ch0.blocks.len(), 3);
        assert_eq!(ch0.block_text(0), "Part One Overview");
        assert_eq!(
            ch0.block_text(1),
            "\u{4E2D}\u{6587}\u{6E90}\u{7801}\u{6362}\u{884C}\u{4E0D}\u{80FD}\u{53D8}\u{7A7A}\u{683C}\u{FF0C}\u{4E14} of \u{4E0D}\u{80FD}\u{62C6}\u{5F00}\u{3002}"
        );
        assert!(ch0.blocks[1].indent);
        assert_eq!(ch0.blocks[2].kind, BlockKind::Quote);
        assert!(ch0.anchors.contains_key("sec1"));

        let italic_runs: Vec<&str> = ch0
            .block_runs(1)
            .iter()
            .filter(|r| r.style.contains(StyleFlags::ITALIC))
            .map(|r| &ch0.text[r.text_range.start as usize..r.text_range.end as usize])
            .collect();
        assert_eq!(italic_runs, vec!["of"]);
    }

    #[test]
    fn parses_epub3_nav_and_unpacked_directory() {
        let tmp = TempDir::new().unwrap();
        let path = test_support::write_epub3_nav(tmp.path(), "book3.epub");
        let mut book = EpubBook::open(&path).unwrap();

        assert_eq!(book.title(), "EPUB3 Sample");
        assert_eq!(book.chapter_count(), 2);
        assert_eq!(book.toc.len(), 2);
        assert_eq!(book.toc[0].title, "Part One");
        assert_eq!(book.toc[0].children[0].title, "Sub Section");
        assert_eq!(book.toc[0].children[0].anchor.as_deref(), Some("sub"));
        assert_eq!(book.toc[1].title, "Part Two");
        assert_eq!(book.toc[1].chapter_idx, Some(1));

        let ch0 = book.load_chapter(0).unwrap();
        assert_eq!(ch0.block_text(1), "Hello world and of.");
        assert!(ch0.anchors.contains_key("sub"));

        let dir_epub = tmp.path().join("unpacked.epub");
        std::fs::create_dir_all(dir_epub.join("META-INF")).unwrap();
        std::fs::create_dir_all(dir_epub.join("OEBPS")).unwrap();
        std::fs::write(
            dir_epub.join("META-INF/container.xml"),
            r#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        )
        .unwrap();
        std::fs::write(
            dir_epub.join("OEBPS/content.opf"),
            r#"<package version="3.0" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Dir Book</dc:title></metadata><manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
        )
        .unwrap();
        std::fs::write(
            dir_epub.join("OEBPS/c1.xhtml"),
            r#"<html><body><p>Unpacked works!</p></body></html>"#,
        )
        .unwrap();

        let mut dir_book = EpubBook::open(&dir_epub).unwrap();
        assert_eq!(dir_book.title(), "Dir Book");
        assert_eq!(
            dir_book.load_chapter(0).unwrap().block_text(0),
            "Unpacked works!"
        );
    }

    #[test]
    fn parses_ncx_with_doctype_and_table_image_cover_placeholder() {
        use std::fs::File;
        use std::io::Write;
        use zip::ZipWriter;
        use zip::write::SimpleFileOptions;

        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("doctype_ncx.epub");
        let file = File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
            <!DOCTYPE container>
            <container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
              <rootfiles>
                <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
              </rootfiles>
            </container>"#,
        )
        .unwrap();

        zip.start_file("OEBPS/content.opf", opts).unwrap();
        zip.write_all(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <!DOCTYPE package PUBLIC "+//ISBN 0-9673008-1-9//DTD OEB 1.2 Package//EN" "http://openebook.org/dtds/oeb-1.2/oebpkg12.dtd">
            <package version="2.0" xmlns="http://www.idpf.org/2007/opf">
              <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                <dc:title>How to Read a Book</dc:title>
              </metadata>
              <manifest>
                <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
                <item id="cover" href="Text/cover.html" media-type="application/xhtml+xml"/>
                <item id="ch1" href="Text/chapter001.html" media-type="application/xhtml+xml"/>
              </manifest>
              <spine toc="ncx">
                <itemref idref="cover"/>
                <itemref idref="ch1"/>
              </spine>
            </package>"#
                .as_bytes(),
        )
        .unwrap();

        zip.start_file("OEBPS/toc.ncx", opts).unwrap();
        zip.write_all(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="no" ?>
            <!DOCTYPE ncx PUBLIC "-//NISO//DTD ncx 2005-1//EN"
             "http://www.daisy.org/z3986/2005/ncx-2005-1.dtd">
            <ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
              <navMap>
                <navPoint id="np1" playOrder="1">
                  <navLabel><text>Cover</text></navLabel>
                  <content src="Text/cover.html"/>
                </navPoint>
                <navPoint id="np2" playOrder="2">
                  <navLabel><text>Part One Dimensions</text></navLabel>
                  <content src="Text/chapter001.html"/>
                  <navPoint id="np2_1" playOrder="3">
                    <navLabel><text>Chapter 1 The Activity of Reading</text></navLabel>
                    <content src="Text/chapter001.html#c1"/>
                  </navPoint>
                </navPoint>
              </navMap>
            </ncx>"#
                .as_bytes(),
        )
        .unwrap();

        zip.start_file("OEBPS/Text/cover.html", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
            <!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd">
            <html xmlns="http://www.w3.org/1999/xhtml">
            <head><title>Cover</title></head>
            <body>
              <table><tr><td><img alt="" src="../Images/cover.jpg"/></td></tr></table>
            </body></html>"#,
        )
        .unwrap();

        zip.start_file("OEBPS/Text/chapter001.html", opts).unwrap();
        zip.write_all(
            br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1 id="c1">Chapter 1</h1><p>Body text.</p></body></html>"#,
        )
        .unwrap();
        zip.finish().unwrap();

        let mut book = EpubBook::open(&path).unwrap();
        assert!(
            book.warnings.is_empty(),
            "expected no warnings on DOCTYPE NCX/OPF: {:?}",
            book.warnings
        );
        assert_eq!(book.toc.len(), 2);
        assert_eq!(book.toc[0].title, "Cover");
        assert_eq!(book.toc[1].title, "Part One Dimensions");
        assert_eq!(book.toc[1].children.len(), 1);
        assert_eq!(
            book.toc[1].children[0].title,
            "Chapter 1 The Activity of Reading"
        );

        let cover = book.load_chapter(0).unwrap();
        assert_eq!(cover.blocks.len(), 1);
        assert!(cover.is_cover_page());
        match &cover.blocks[0].kind {
            BlockKind::Image(img) => {
                assert_eq!(img.href, "OEBPS/Images/cover.jpg");
                assert!(img.is_cover);
            }
            other => panic!("expected BlockKind::Image, got {other:?}"),
        }
        assert!(cover.blocks[0].centered);
        assert_eq!(cover.block_text(0), "How to Read a Book");
        assert!(!cover.block_text(0).contains("[Cover]"));
    }

    #[test]
    fn malformed_ncx_records_warning_instead_of_silent_fallback() {
        use std::fs::File;
        use std::io::Write;
        use zip::ZipWriter;
        use zip::write::SimpleFileOptions;

        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("broken_ncx.epub");
        let file = File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(
            br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        )
        .unwrap();
        zip.start_file("content.opf", opts).unwrap();
        zip.write_all(
            br#"<package version="2.0" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Broken</dc:title></metadata><manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest><spine toc="ncx"><itemref idref="c1"/></spine></package>"#,
        )
        .unwrap();
        zip.start_file("toc.ncx", opts).unwrap();
        zip.write_all(b"<ncx><unclosed></ncx>").unwrap();
        zip.start_file("c1.xhtml", opts).unwrap();
        zip.write_all(b"<html><body><p>Body</p></body></html>")
            .unwrap();
        zip.finish().unwrap();

        let book = EpubBook::open(&path).unwrap();
        assert_eq!(book.toc.len(), 1);
        assert_eq!(book.toc[0].title, "c1");
        assert!(
            book.warnings
                .iter()
                .any(|w| w.contains("EPUB2 NCX") && w.contains("XML parse failed")),
            "missing parse error warning: {:?}",
            book.warnings
        );
    }

    #[test]
    fn rejects_plain_directory_and_does_not_recurse_into_nested_epub() {
        let tmp = TempDir::new().unwrap();

        let empty_dir = tmp.path().join("empty_dir");
        std::fs::create_dir_all(&empty_dir).unwrap();
        let err_empty = EpubBook::open(&empty_dir)
            .err()
            .expect("empty dir must fail");
        assert!(
            err_empty.to_string().contains("META-INF/container.xml"),
            "unexpected error for plain dir: {err_empty}"
        );

        let parent_dir = tmp.path().join("books_folder");
        let nested_epub = parent_dir.join("nested.epub");
        std::fs::create_dir_all(nested_epub.join("META-INF")).unwrap();
        std::fs::create_dir_all(nested_epub.join("OEBPS")).unwrap();
        std::fs::write(
            nested_epub.join("META-INF/container.xml"),
            r#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        )
        .unwrap();
        std::fs::write(
            nested_epub.join("OEBPS/content.opf"),
            r#"<package version="3.0" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Nested Book</dc:title></metadata><manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
        )
        .unwrap();
        std::fs::write(
            nested_epub.join("OEBPS/c1.xhtml"),
            r#"<html><body><p>Hello nested</p></body></html>"#,
        )
        .unwrap();

        let err_parent = EpubBook::open(&parent_dir)
            .err()
            .expect("parent dir containing nested epub must fail");
        assert!(
            err_parent.to_string().contains("META-INF/container.xml"),
            "unexpected error for parent dir: {err_parent}"
        );

        let ok_nested = EpubBook::open(&nested_epub).unwrap();
        assert_eq!(ok_nested.title(), "Nested Book");
    }
}
