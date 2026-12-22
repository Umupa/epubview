pub mod cache;
pub mod decode;
pub mod loader;

use std::io;
use std::sync::Arc;

use crate::doc::ImageRef;
use crate::epub::EpubBook;

pub use cache::{DEFAULT_IMAGE_CACHE_BYTES, ImageCache, ImageCacheStats};
pub use decode::{
    DecodedImage, decode_bytes, decode_data_uri, decode_from_archive, extract_svg_image_href,
    fit_dimensions, parse_pixel_dims, parse_svg_viewbox_dims, probe_archive_dimensions,
    probe_dimensions_from_bytes,
};
pub use loader::{ImageLoader, ImageStatus};

pub fn load(book: &mut EpubBook, image: &ImageRef) -> io::Result<Arc<DecodedImage>> {
    let cache = book.image_cache();
    if let Some(cached) = cache.get(&image.href) {
        return Ok(cached);
    }
    let decoded = Arc::new(decode_from_archive(book.archive_mut(), &image.href)?);
    cache.insert(image.href.clone(), Arc::clone(&decoded));
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Cursor, Write};
    use std::time::{Duration, Instant};

    use image::{ImageFormat, Rgba, RgbaImage};
    use tempfile::TempDir;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;
    use crate::doc::BlockKind;
    use crate::epub::EpubBook;

    fn encode_rgba_png(w: u32, h: u32, pixel: Rgba<u8>) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, pixel);
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        buf
    }

    fn encode_rgb_jpeg(w: u32, h: u32, pixel: Rgba<u8>) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, pixel);
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .to_rgb8()
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Jpeg)
            .unwrap();
        buf
    }

    fn encode_gif(w: u32, h: u32, pixel: Rgba<u8>) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, pixel);
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Gif)
            .unwrap();
        buf
    }

    fn encode_webp(w: u32, h: u32, pixel: Rgba<u8>) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, pixel);
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::WebP)
            .unwrap();
        buf
    }

    fn build_illustrated_epub(dir: &std::path::Path) -> std::path::PathBuf {
        let path = dir.join("illustrated.epub");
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
            <package version="2.0" xmlns="http://www.idpf.org/opf">
              <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                <dc:title>Illustrated Test Book</dc:title>
                <dc:creator>Test Author</dc:creator>
                <meta name="cover" content="cover-img"/>
              </metadata>
              <manifest>
                <item id="cover-page" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>
                <item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
                <item id="cover-img" href="Images/cover.jpg" media-type="image/jpeg"/>
                <item id="fig1" href="Images/fig1.png" media-type="image/png"/>
                <item id="fig2" href="Images/fig2.gif" media-type="image/gif"/>
                <item id="fig3" href="Images/fig3.webp" media-type="image/webp"/>
                <item id="wrap-svg" href="Images/wrapper.svg" media-type="image/svg+xml"/>
              </manifest>
              <spine>
                <itemref idref="cover-page"/>
                <itemref idref="ch1"/>
              </spine>
              <guide>
                <reference type="cover" title="Cover" href="Text/cover.xhtml"/>
              </guide>
            </package>"#
                .as_bytes(),
        )
        .unwrap();

        zip.start_file("OEBPS/Text/cover.xhtml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
            <html xmlns="http://www.w3.org/1999/xhtml">
            <body>
              <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"
                   width="100%" height="100%" viewBox="0 0 24 36">
                <image width="100%" height="100%" xlink:href="../Images/cover.jpg"/>
              </svg>
            </body></html>"#,
        )
        .unwrap();

        zip.start_file("OEBPS/Text/ch1.xhtml", opts).unwrap();
        zip.write_all(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <html xmlns="http://www.w3.org/1999/xhtml">
            <body>
              <h1>Chapter 1 Figures</h1>
              <p>Before figure.</p>
              <figure><img src="../Images/fig1.png" alt="Architecture diagram"/></figure>
              <p><img src="../Images/fig2.gif" width="10" height="8"/></p>
              <p><img src="../Images/fig3.webp" alt=""/></p>
              <p><img src="../Images/wrapper.svg" alt="SVG wrapper"/></p>
              <p>After figure.</p>
            </body></html>"#
                .as_bytes(),
        )
        .unwrap();

        zip.start_file("OEBPS/Images/cover.jpg", opts).unwrap();
        zip.write_all(&encode_rgb_jpeg(24, 36, Rgba([220, 40, 40, 255])))
            .unwrap();
        zip.start_file("OEBPS/Images/fig1.png", opts).unwrap();
        zip.write_all(&encode_rgba_png(16, 12, Rgba([20, 200, 60, 180])))
            .unwrap();
        zip.start_file("OEBPS/Images/fig2.gif", opts).unwrap();
        zip.write_all(&encode_gif(10, 8, Rgba([30, 80, 240, 255])))
            .unwrap();
        zip.start_file("OEBPS/Images/fig3.webp", opts).unwrap();
        zip.write_all(&encode_webp(14, 10, Rgba([240, 210, 30, 255])))
            .unwrap();
        zip.start_file("OEBPS/Images/wrapper.svg", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
            <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 16 12">
              <image width="16" height="12" xlink:href="fig1.png"/>
            </svg>"#,
        )
        .unwrap();

        zip.finish().unwrap();
        path
    }

    #[test]
    fn parses_image_refs_probes_headers_decodes_all_formats_and_hits_cache() {
        let tmp = TempDir::new().unwrap();
        let epub_path = build_illustrated_epub(tmp.path());
        let mut book = EpubBook::open(&epub_path).unwrap();

        assert_eq!(
            book.package.cover_image_path.as_deref(),
            Some("OEBPS/Images/cover.jpg")
        );
        assert_eq!(
            book.package.cover_page_path.as_deref(),
            Some("OEBPS/Text/cover.xhtml")
        );
        let opf_cover = book.cover_image().expect("cover_image expected");
        assert_eq!(opf_cover.href, "OEBPS/Images/cover.jpg");
        assert_eq!(opf_cover.intrinsic, Some((24, 36)));
        assert!(opf_cover.is_cover);

        let cover_doc = book.load_chapter(0).unwrap();
        assert!(cover_doc.is_cover_page());
        assert_eq!(cover_doc.blocks.len(), 1);
        let cover_ref = match &cover_doc.blocks[0].kind {
            BlockKind::Image(r) => r.clone(),
            other => panic!("expected cover Image block, got {other:?}"),
        };
        assert_eq!(cover_ref.href, "OEBPS/Images/cover.jpg");
        assert_eq!(cover_ref.intrinsic, Some((24, 36)));
        assert!(cover_ref.is_cover);
        assert_eq!(
            cover_doc.block_text(0),
            "Illustrated Test Book\n\nTest Author"
        );
        assert!(!cover_doc.block_text(0).contains("[Cover]"));

        let ch1 = book.load_chapter(1).unwrap();
        assert!(!ch1.is_cover_page());
        let img_blocks: Vec<(&ImageRef, &str)> = ch1
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| match &b.kind {
                BlockKind::Image(r) => Some((r, ch1.block_text(i))),
                _ => None,
            })
            .collect();
        assert_eq!(img_blocks.len(), 4);

        assert_eq!(img_blocks[0].0.href, "OEBPS/Images/fig1.png");
        assert_eq!(img_blocks[0].0.alt, "Architecture diagram");
        assert_eq!(img_blocks[0].0.intrinsic, Some((16, 12)));
        assert!(!img_blocks[0].0.is_cover);
        assert_eq!(img_blocks[0].1, "Architecture diagram");

        assert_eq!(img_blocks[1].0.href, "OEBPS/Images/fig2.gif");
        assert_eq!(img_blocks[1].0.intrinsic, Some((10, 8)));
        assert_eq!(img_blocks[1].1, "Image");

        assert_eq!(img_blocks[2].0.href, "OEBPS/Images/fig3.webp");
        assert_eq!(img_blocks[2].0.intrinsic, Some((14, 10)));
        assert_eq!(img_blocks[2].1, "Image");

        assert_eq!(img_blocks[3].0.href, "OEBPS/Images/wrapper.svg");
        assert_eq!(img_blocks[3].0.intrinsic, Some((16, 12)));
        assert_eq!(img_blocks[3].1, "SVG wrapper");

        let png_img = load(&mut book, img_blocks[0].0).unwrap();
        assert_eq!((png_img.width, png_img.height), (16, 12));
        assert_eq!(png_img.rgba.len(), 16 * 12 * 4);
        assert_eq!(&png_img.rgba[0..4], &[20, 200, 60, 180]);

        let stats1 = book.image_cache().stats();
        assert_eq!(stats1.misses, 1);
        assert_eq!(stats1.hits, 0);
        assert_eq!(stats1.entries, 1);

        let png_img_cached = load(&mut book, img_blocks[0].0).unwrap();
        assert!(Arc::ptr_eq(&png_img, &png_img_cached));
        let stats2 = book.image_cache().stats();
        assert_eq!(stats2.hits, 1);
        assert_eq!(stats2.misses, 1);

        let jpg_img = load(&mut book, &cover_ref).unwrap();
        assert_eq!((jpg_img.width, jpg_img.height), (24, 36));
        assert!(jpg_img.rgba[0] > 180 && jpg_img.rgba[1] < 80 && jpg_img.rgba[3] == 255);

        let gif_img = load(&mut book, img_blocks[1].0).unwrap();
        assert_eq!((gif_img.width, gif_img.height), (10, 8));
        assert_eq!(&gif_img.rgba[0..4], &[30, 80, 240, 255]);

        let webp_img = load(&mut book, img_blocks[2].0).unwrap();
        assert_eq!((webp_img.width, webp_img.height), (14, 10));
        assert_eq!(&webp_img.rgba[0..4], &[240, 210, 30, 255]);

        let svg_img = load(&mut book, img_blocks[3].0).unwrap();
        assert_eq!((svg_img.width, svg_img.height), (16, 12));
        assert_eq!(&svg_img.rgba[0..4], &[20, 200, 60, 180]);

        let resized_jpg = jpg_img.resize_to(12, 18).unwrap();
        assert_eq!((resized_jpg.width, resized_jpg.height), (12, 18));
        assert_eq!(resized_jpg.rgba.len(), 12 * 18 * 4);
        assert_eq!(resized_jpg.rgba[3], 255);

        let resized_png = png_img.resize_to(8, 6).unwrap();
        assert_eq!((resized_png.width, resized_png.height), (8, 6));
        assert_eq!(resized_png.rgba.len(), 8 * 6 * 4);
        let px = &resized_png.rgba[0..4];
        assert!(
            px[1].abs_diff(200) <= 3 && px[3].abs_diff(180) <= 2,
            "got {px:?}"
        );

        assert_eq!(jpg_img.fit_within(100, 100), (24, 36));
        assert_eq!(jpg_img.fit_within(12, 100), (12, 18));
        assert_eq!(jpg_img.fit_within_allow_upscale(48, 100), (48, 72));
    }

    #[test]
    fn byte_bounded_lru_cache_evicts_oldest_and_background_loader_decodes_async() {
        let cache = ImageCache::new(1000);
        let mk = |w: u32, h: u32| {
            Arc::new(DecodedImage {
                width: w,
                height: h,
                rgba: vec![255; (w * h * 4) as usize],
            })
        };
        cache.insert("a".into(), mk(10, 10));
        cache.insert("b".into(), mk(10, 10));
        assert_eq!(cache.stats().current_bytes, 800);
        assert!(cache.get("a").is_some());
        cache.insert("c".into(), mk(10, 10));
        assert_eq!(cache.stats().current_bytes, 800);
        assert!(cache.get("b").is_none(), "LRU entry `b` must be evicted");
        assert!(cache.get("a").is_some());
        assert!(cache.get("c").is_some());

        let tmp = TempDir::new().unwrap();
        let epub_path = build_illustrated_epub(tmp.path());
        let book = EpubBook::open(&epub_path).unwrap();
        let mut loader = book.spawn_image_loader().unwrap();

        let target = ImageRef {
            href: "OEBPS/Images/fig1.png".into(),
            alt: String::new(),
            intrinsic: None,
            is_cover: false,
        };
        let missing = ImageRef {
            href: "OEBPS/Images/nope.png".into(),
            alt: String::new(),
            intrinsic: None,
            is_cover: false,
        };

        assert!(matches!(loader.get(&target), ImageStatus::NotLoaded));
        assert!(matches!(
            loader.get_or_request(&target),
            ImageStatus::Pending
        ));
        loader.request(&missing);

        let deadline = Instant::now() + Duration::from_secs(3);
        while loader.has_pending() && Instant::now() < deadline {
            loader.poll_ready();
            std::thread::sleep(Duration::from_millis(5));
        }

        match loader.get(&target) {
            ImageStatus::Ready(img) => assert_eq!((img.width, img.height), (16, 12)),
            other => panic!("expected Ready from background loader, got {other:?}"),
        }
        assert!(matches!(loader.get(&missing), ImageStatus::Failed(_)));
        assert!(book.image_cache().peek(&target.href).is_some());
    }
}
