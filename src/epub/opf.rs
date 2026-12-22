use std::collections::HashMap;
use std::io;

use crate::doc::html::decode_html_bytes;
use crate::epub::archive::{ArchiveSource, parent_dir, resolve_href};
use crate::layout::sanitize_nfc;

#[derive(Debug, Clone)]
pub struct ManifestItem {
    pub id: String,
    pub path: String,
    pub media_type: String,
    pub properties: String,
}

#[derive(Debug, Clone)]
pub struct SpineItem {
    pub idref: String,
    pub path: String,
    pub uncompressed_size: u64,
    pub linear: bool,
}

#[derive(Debug, Clone)]
pub struct OpfPackage {
    pub opf_path: String,
    pub title: String,
    pub author: String,
    pub language: String,
    pub manifest: HashMap<String, ManifestItem>,
    pub spine: Vec<SpineItem>,
    pub nav_path: Option<String>,
    pub ncx_path: Option<String>,
    pub cover_image_path: Option<String>,
    pub cover_page_path: Option<String>,
}

pub(crate) fn parse_xml_allowing_dtd(
    text: &str,
) -> Result<roxmltree::Document<'_>, roxmltree::Error> {
    roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
}

pub fn parse_package(archive: &mut ArchiveSource) -> io::Result<(OpfPackage, Vec<String>)> {
    let mut warnings = Vec::new();
    let opf_path = find_opf_path(archive, &mut warnings)?;
    let opf_bytes = archive.read_bytes(&opf_path)?;
    let opf_text = decode_html_bytes(&opf_bytes);
    let doc = parse_xml_allowing_dtd(&opf_text).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid OPF XML ({opf_path}): {e}"),
        )
    })?;

    let opf_dir = parent_dir(&opf_path);
    let mut title = String::new();
    let mut author = String::new();
    let mut language = String::new();
    let mut manifest: HashMap<String, ManifestItem> = HashMap::new();
    let mut nav_path: Option<String> = None;
    let mut ncx_path: Option<String> = None;
    let mut cover_image_path: Option<String> = None;
    let mut cover_page_path: Option<String> = None;
    let mut meta_cover_content: Option<String> = None;
    let mut spine_toc_id: Option<String> = None;
    let mut spine_refs: Vec<(String, bool)> = Vec::new();

    for node in doc.root_element().children().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "metadata" => {
                for m in node.children().filter(|n| n.is_element()) {
                    match m.tag_name().name() {
                        "title" if title.is_empty() => {
                            if let Some(t) = m.text() {
                                title = clean_meta(t);
                            }
                        }
                        "creator" if author.is_empty() => {
                            if let Some(t) = m.text() {
                                author = clean_meta(t);
                            }
                        }
                        "language" if language.is_empty() => {
                            if let Some(t) = m.text() {
                                language = clean_meta(t);
                            }
                        }
                        "meta" if meta_cover_content.is_none() => {
                            if m.attribute("name")
                                .is_some_and(|n| n.eq_ignore_ascii_case("cover"))
                                && let Some(c) = m.attribute("content").map(str::trim)
                                && !c.is_empty()
                            {
                                meta_cover_content = Some(c.to_owned());
                            }
                        }
                        _ => {}
                    }
                }
            }
            "manifest" => {
                for item in node
                    .children()
                    .filter(|n| n.is_element() && n.tag_name().name() == "item")
                {
                    let Some(id) = item.attribute("id") else {
                        continue;
                    };
                    let Some(href) = item.attribute("href") else {
                        continue;
                    };
                    let media_type = item.attribute("media-type").unwrap_or("").to_owned();
                    let properties = item.attribute("properties").unwrap_or("").to_owned();
                    let resolved = resolve_href(opf_dir, href);

                    if properties.split_ascii_whitespace().any(|tok| tok == "nav")
                        && nav_path.is_none()
                    {
                        nav_path = Some(resolved.clone());
                    }
                    if properties
                        .split_ascii_whitespace()
                        .any(|tok| tok == "cover-image")
                        && cover_image_path.is_none()
                    {
                        cover_image_path = Some(resolved.clone());
                    }
                    if media_type.eq_ignore_ascii_case("application/x-dtbncx+xml")
                        && ncx_path.is_none()
                    {
                        ncx_path = Some(resolved.clone());
                    }

                    manifest.insert(
                        id.to_owned(),
                        ManifestItem {
                            id: id.to_owned(),
                            path: resolved,
                            media_type,
                            properties,
                        },
                    );
                }
            }
            "guide" => {
                for r in node
                    .children()
                    .filter(|n| n.is_element() && n.tag_name().name() == "reference")
                {
                    if cover_page_path.is_none()
                        && r.attribute("type")
                            .is_some_and(|t| t.eq_ignore_ascii_case("cover"))
                        && let Some(href) = r.attribute("href").map(str::trim)
                        && !href.is_empty()
                    {
                        cover_page_path = Some(resolve_href(opf_dir, href));
                    }
                }
            }
            "spine" => {
                if let Some(toc_id) = node.attribute("toc") {
                    spine_toc_id = Some(toc_id.to_owned());
                }
                for itemref in node
                    .children()
                    .filter(|n| n.is_element() && n.tag_name().name() == "itemref")
                {
                    let Some(idref) = itemref.attribute("idref") else {
                        continue;
                    };
                    let linear = itemref
                        .attribute("linear")
                        .map(|v| !v.eq_ignore_ascii_case("no"))
                        .unwrap_or(true);
                    spine_refs.push((idref.to_owned(), linear));
                }
            }
            _ => {}
        }
    }

    if cover_image_path.is_none()
        && let Some(cover_ref) = meta_cover_content
    {
        if let Some(item) = manifest.get(&cover_ref) {
            if item.media_type.to_ascii_lowercase().starts_with("image/")
                || !item.path.to_ascii_lowercase().ends_with("html")
            {
                cover_image_path = Some(item.path.clone());
            } else if cover_page_path.is_none() {
                cover_page_path = Some(item.path.clone());
            }
        } else {
            let direct = resolve_href(opf_dir, &cover_ref);
            if archive.entry_size(&direct).is_some() {
                cover_image_path = Some(direct);
            }
        }
    }

    if let Some(toc_id) = spine_toc_id
        && let Some(item) = manifest.get(&toc_id)
    {
        ncx_path = Some(item.path.clone());
    }

    let mut spine = Vec::with_capacity(spine_refs.len());
    for (idref, linear) in spine_refs {
        if let Some(m) = manifest.get(&idref) {
            let size = archive.entry_size(&m.path).unwrap_or(1024).max(1);
            spine.push(SpineItem {
                idref,
                path: m.path.clone(),
                uncompressed_size: size,
                linear,
            });
        }
    }

    if spine.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "EPUB spine contains no readable chapters",
        ));
    }

    Ok((
        OpfPackage {
            opf_path,
            title,
            author,
            language,
            manifest,
            spine,
            nav_path,
            ncx_path,
            cover_image_path,
            cover_page_path,
        },
        warnings,
    ))
}

fn find_opf_path(archive: &mut ArchiveSource, warnings: &mut Vec<String>) -> io::Result<String> {
    match archive.read_bytes("META-INF/container.xml") {
        Ok(bytes) => {
            let text = decode_html_bytes(&bytes);
            match parse_xml_allowing_dtd(&text) {
                Ok(doc) => {
                    for node in doc.descendants().filter(|n| n.is_element()) {
                        if node.tag_name().name() == "rootfile"
                            && let Some(fp) = node.attribute("full-path")
                            && !fp.trim().is_empty()
                        {
                            return Ok(fp.trim().to_owned());
                        }
                    }
                    warnings.push(
                        "META-INF/container.xml missing rootfile full-path; scanning archive for .opf"
                            .to_owned(),
                    );
                }
                Err(e) => {
                    warnings.push(format!(
                        "META-INF/container.xml XML parse error ({e}); scanning archive for .opf"
                    ));
                }
            }
        }
        Err(e) => {
            warnings.push(format!(
                "META-INF/container.xml unreadable ({e}); scanning archive for .opf"
            ));
        }
    }
    archive.find_first_opf().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "could not locate OPF package in EPUB",
        )
    })
}

fn clean_meta(raw: &str) -> String {
    sanitize_nfc(raw)
        .replace('\n', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
