use std::collections::HashMap;

use crate::doc::html::{ArenaDom, DomData, decode_html_bytes};
use crate::epub::archive::{ArchiveSource, parent_dir, percent_decode, resolve_href, split_href};
use crate::epub::opf::{OpfPackage, parse_xml_allowing_dtd};
use crate::layout::sanitize_nfc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocItem {
    pub title: String,
    pub chapter_idx: Option<usize>,
    pub anchor: Option<String>,
    pub children: Vec<TocItem>,
}

pub fn parse_toc(archive: &mut ArchiveSource, pkg: &OpfPackage) -> (Vec<TocItem>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut spine_by_path: HashMap<String, usize> = HashMap::with_capacity(pkg.spine.len());
    let mut spine_by_lower: HashMap<String, usize> = HashMap::with_capacity(pkg.spine.len());
    for (idx, item) in pkg.spine.iter().enumerate() {
        spine_by_path.insert(item.path.clone(), idx);
        spine_by_lower.insert(item.path.to_ascii_lowercase(), idx);
    }

    if let Some(nav_path) = &pkg.nav_path {
        match archive.read_bytes(nav_path) {
            Ok(bytes) => {
                let items = parse_nav_xhtml(
                    &bytes,
                    parent_dir(nav_path),
                    &spine_by_path,
                    &spine_by_lower,
                );
                if !items.is_empty() {
                    return (items, warnings);
                }
                warnings.push(format!(
                    "EPUB3 nav ({nav_path}): parsed successfully but contained no TOC entries"
                ));
            }
            Err(e) => {
                warnings.push(format!("EPUB3 nav ({nav_path}): failed to read: {e}"));
            }
        }
    }

    if let Some(ncx_path) = &pkg.ncx_path {
        match archive.read_bytes(ncx_path) {
            Ok(bytes) => {
                match parse_ncx(
                    &bytes,
                    parent_dir(ncx_path),
                    &spine_by_path,
                    &spine_by_lower,
                ) {
                    Ok(items) if !items.is_empty() => return (items, warnings),
                    Ok(_) => {
                        warnings.push(format!(
                            "EPUB2 NCX ({ncx_path}): parsed successfully but navMap was empty"
                        ));
                    }
                    Err(err) => {
                        warnings.push(format!("EPUB2 NCX ({ncx_path}): {err}"));
                    }
                }
            }
            Err(e) => {
                warnings.push(format!("EPUB2 NCX ({ncx_path}): failed to read: {e}"));
            }
        }
    }

    warnings.push("TOC fell back to spine item list".to_owned());
    let items = pkg
        .spine
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let stem = s
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&s.path)
                .split('.')
                .next()
                .unwrap_or(&s.idref);
            TocItem {
                title: if stem.is_empty() {
                    format!("Chapter {}", i + 1)
                } else {
                    stem.to_owned()
                },
                chapter_idx: Some(i),
                anchor: None,
                children: Vec::new(),
            }
        })
        .collect();
    (items, warnings)
}

pub fn derive_spine_titles(toc: &[TocItem], spine_len: usize) -> Vec<String> {
    let mut titles = vec![String::new(); spine_len];
    fill_spine_titles(toc, &mut titles);
    titles
}

fn fill_spine_titles(items: &[TocItem], titles: &mut [String]) {
    for item in items {
        if let Some(idx) = item.chapter_idx
            && idx < titles.len()
            && titles[idx].is_empty()
        {
            titles[idx] = item.title.clone();
        }
        fill_spine_titles(&item.children, titles);
    }
}

fn resolve_target(
    base_dir: &str,
    href: &str,
    spine_by_path: &HashMap<String, usize>,
    spine_by_lower: &HashMap<String, usize>,
) -> (Option<usize>, Option<String>) {
    let (raw_path, frag) = split_href(href);
    let anchor = frag.map(percent_decode);
    if raw_path.is_empty() {
        return (None, anchor);
    }
    let resolved = resolve_href(base_dir, raw_path);
    let idx = spine_by_path
        .get(&resolved)
        .copied()
        .or_else(|| spine_by_lower.get(&resolved.to_ascii_lowercase()).copied());
    (idx, anchor)
}

fn parse_nav_xhtml(
    bytes: &[u8],
    nav_dir: &str,
    spine_by_path: &HashMap<String, usize>,
    spine_by_lower: &HashMap<String, usize>,
) -> Vec<TocItem> {
    let html = decode_html_bytes(bytes);
    let dom = ArenaDom::parse(&html);

    let ol_node = find_toc_nav(&dom, dom.document)
        .and_then(|nav| find_descendant_ol(&dom, nav))
        .or_else(|| find_any_nav(&dom, dom.document).and_then(|nav| find_descendant_ol(&dom, nav)))
        .or_else(|| find_descendant_ol(&dom, dom.document));

    match ol_node {
        Some(ol) => parse_nav_ol(&dom, ol, nav_dir, spine_by_path, spine_by_lower),
        None => Vec::new(),
    }
}

fn find_toc_nav(dom: &ArenaDom, id: usize) -> Option<usize> {
    if dom
        .elem_tag(id)
        .is_some_and(|t| t.eq_ignore_ascii_case("nav"))
        && let DomData::Element { attrs, .. } = &dom.nodes[id].data
    {
        let is_toc = attrs.iter().any(|a| {
            let local: &str = &a.name.local;
            (local.eq_ignore_ascii_case("type") || local.eq_ignore_ascii_case("epub:type"))
                && a.value
                    .split_ascii_whitespace()
                    .any(|t| t.eq_ignore_ascii_case("toc"))
        });
        if is_toc {
            return Some(id);
        }
    }
    for c in dom.children(id) {
        if let Some(found) = find_toc_nav(dom, c) {
            return Some(found);
        }
    }
    None
}

fn find_any_nav(dom: &ArenaDom, id: usize) -> Option<usize> {
    if dom
        .elem_tag(id)
        .is_some_and(|t| t.eq_ignore_ascii_case("nav"))
    {
        return Some(id);
    }
    for c in dom.children(id) {
        if let Some(found) = find_any_nav(dom, c) {
            return Some(found);
        }
    }
    None
}

fn find_descendant_ol(dom: &ArenaDom, id: usize) -> Option<usize> {
    for c in dom.children(id) {
        if dom
            .elem_tag(c)
            .is_some_and(|t| t.eq_ignore_ascii_case("ol"))
        {
            return Some(c);
        }
        if let Some(found) = find_descendant_ol(dom, c) {
            return Some(found);
        }
    }
    None
}

fn parse_nav_ol(
    dom: &ArenaDom,
    ol_id: usize,
    nav_dir: &str,
    spine_by_path: &HashMap<String, usize>,
    spine_by_lower: &HashMap<String, usize>,
) -> Vec<TocItem> {
    let mut items = Vec::new();
    for c in dom.children(ol_id) {
        let is_li = dom
            .elem_tag(c)
            .is_some_and(|t| t.eq_ignore_ascii_case("li"));
        if !is_li {
            continue;
        }
        let mut title = String::new();
        let mut chapter_idx = None;
        let mut anchor = None;
        let mut children = Vec::new();

        for lc in dom.children(c) {
            match &dom.nodes[lc].data {
                DomData::Element { name, .. } => {
                    let tag: &str = &name.local;
                    if tag.eq_ignore_ascii_case("a") && title.is_empty() {
                        let mut buf = String::new();
                        dom.collect_text(lc, &mut buf);
                        title = clean_toc_label(&buf);
                        if let Some(href) = dom.elem_attr(lc, "href") {
                            let (ch, anc) =
                                resolve_target(nav_dir, href, spine_by_path, spine_by_lower);
                            chapter_idx = ch;
                            anchor = anc;
                        }
                    } else if tag.eq_ignore_ascii_case("span") && title.is_empty() {
                        let mut buf = String::new();
                        dom.collect_text(lc, &mut buf);
                        title = clean_toc_label(&buf);
                    } else if tag.eq_ignore_ascii_case("ol") {
                        children.extend(parse_nav_ol(
                            dom,
                            lc,
                            nav_dir,
                            spine_by_path,
                            spine_by_lower,
                        ));
                    }
                }
                DomData::Text(t) if title.is_empty() => {
                    let clean = clean_toc_label(t);
                    if !clean.is_empty() {
                        title = clean;
                    }
                }
                _ => {}
            }
        }

        if !title.is_empty() || !children.is_empty() {
            items.push(TocItem {
                title,
                chapter_idx,
                anchor,
                children,
            });
        }
    }
    items
}

fn parse_ncx(
    bytes: &[u8],
    ncx_dir: &str,
    spine_by_path: &HashMap<String, usize>,
    spine_by_lower: &HashMap<String, usize>,
) -> Result<Vec<TocItem>, String> {
    let text = decode_html_bytes(bytes);
    let doc = parse_xml_allowing_dtd(&text).map_err(|e| format!("XML parse failed: {e}"))?;
    let Some(nav_map) = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "navMap")
    else {
        return Err("missing <navMap> element".to_owned());
    };

    Ok(nav_map
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "navPoint")
        .filter_map(|np| parse_nav_point(np, ncx_dir, spine_by_path, spine_by_lower))
        .collect())
}

fn parse_nav_point(
    node: roxmltree::Node<'_, '_>,
    ncx_dir: &str,
    spine_by_path: &HashMap<String, usize>,
    spine_by_lower: &HashMap<String, usize>,
) -> Option<TocItem> {
    let mut title = String::new();
    let mut chapter_idx = None;
    let mut anchor = None;
    let mut children = Vec::new();

    for child in node.children().filter(|n| n.is_element()) {
        match child.tag_name().name() {
            "navLabel" => {
                if let Some(t_node) = child
                    .children()
                    .find(|n| n.is_element() && n.tag_name().name() == "text")
                {
                    let raw = t_node.text().unwrap_or("");
                    title = clean_toc_label(raw);
                }
            }
            "content" => {
                if let Some(src) = child.attribute("src") {
                    let (ch, anc) = resolve_target(ncx_dir, src, spine_by_path, spine_by_lower);
                    chapter_idx = ch;
                    anchor = anc;
                }
            }
            "navPoint" => {
                if let Some(sub) = parse_nav_point(child, ncx_dir, spine_by_path, spine_by_lower) {
                    children.push(sub);
                }
            }
            _ => {}
        }
    }

    if title.is_empty() && children.is_empty() {
        return None;
    }
    Some(TocItem {
        title,
        chapter_idx,
        anchor,
        children,
    })
}

fn clean_toc_label(raw: &str) -> String {
    sanitize_nfc(raw)
        .replace('\n', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
