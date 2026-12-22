use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};
use std::collections::{HashMap, HashSet};

use html5ever::interface::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, QualName, parse_document};

use crate::doc::css::{CssSheet, CssStyle};
use crate::doc::{
    Block, BlockKind, ChapterDoc, DocLink, ImageRef, InlineRun, LinkTarget, StyleFlags,
};
use crate::epub::archive::{parent_dir, percent_decode, resolve_href, split_href};
use crate::images::{parse_pixel_dims, parse_svg_viewbox_dims};
use crate::layout::{is_cjk_char, sanitize_nfc, sanitize_nfc_cow};

/// Stands in for note markers that the book draws as an inline image.
const IMAGE_NOTE_LABEL: &str = "[注]";

pub(crate) struct DomNode {
    pub parent: Option<usize>,
    pub prev_sibling: Option<usize>,
    pub next_sibling: Option<usize>,
    pub first_child: Option<usize>,
    pub last_child: Option<usize>,
    pub data: DomData,
}

pub(crate) enum DomData {
    Document,
    Text(String),
    Element {
        name: QualName,
        attrs: Vec<Attribute>,
        template_contents: Option<usize>,
        mathml_annotation_xml_integration_point: bool,
    },
    Other,
}

impl DomNode {
    fn new(data: DomData) -> Self {
        Self {
            parent: None,
            prev_sibling: None,
            next_sibling: None,
            first_child: None,
            last_child: None,
            data,
        }
    }
}

pub(crate) struct ArenaDom {
    pub nodes: Vec<DomNode>,
    pub document: usize,
}

impl ArenaDom {
    pub fn parse(html: &str) -> Self {
        let fixed = fix_xhtml_for_html5(html);
        let sink = ArenaSink::with_capacity((html.len() / 24).clamp(64, 16384));
        parse_document(sink, Default::default())
            .from_utf8()
            .one(fixed.as_bytes())
    }

    pub fn stylesheet_hrefs(&self) -> Vec<String> {
        let mut hrefs = Vec::new();
        collect_stylesheets(self, self.document, &mut hrefs);
        hrefs
    }

    pub fn children(&self, id: usize) -> ChildIter<'_> {
        ChildIter {
            dom: self,
            cur: self.nodes[id].first_child,
        }
    }

    pub fn elem_tag(&self, id: usize) -> Option<&str> {
        match &self.nodes[id].data {
            DomData::Element { name, .. } => Some(&name.local),
            _ => None,
        }
    }

    pub fn elem_attr<'a>(&'a self, id: usize, attr_name: &str) -> Option<&'a str> {
        if let DomData::Element { attrs, .. } = &self.nodes[id].data {
            for a in attrs {
                let local: &str = &a.name.local;
                if local.eq_ignore_ascii_case(attr_name) {
                    return Some(&a.value);
                }
            }
        }
        None
    }

    pub fn collect_text(&self, id: usize, out: &mut String) {
        match &self.nodes[id].data {
            DomData::Text(t) => out.push_str(t),
            DomData::Element { .. } | DomData::Document => {
                for c in self.children(id) {
                    self.collect_text(c, out);
                }
            }
            DomData::Other => {}
        }
    }
}

pub(crate) struct ChildIter<'a> {
    dom: &'a ArenaDom,
    cur: Option<usize>,
}

impl Iterator for ChildIter<'_> {
    type Item = usize;
    fn next(&mut self) -> Option<usize> {
        let id = self.cur?;
        self.cur = self.dom.nodes[id].next_sibling;
        Some(id)
    }
}

struct ArenaSink {
    nodes: RefCell<Vec<DomNode>>,
    document: usize,
    quirks: Cell<QuirksMode>,
}

impl ArenaSink {
    fn with_capacity(cap: usize) -> Self {
        let mut nodes = Vec::with_capacity(cap);
        nodes.push(DomNode::new(DomData::Document));
        Self {
            nodes: RefCell::new(nodes),
            document: 0,
            quirks: Cell::new(QuirksMode::NoQuirks),
        }
    }

    fn alloc(&self, data: DomData) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        let id = nodes.len();
        nodes.push(DomNode::new(data));
        id
    }

    fn detach_locked(nodes: &mut [DomNode], id: usize) {
        let parent = nodes[id].parent.take();
        let prev = nodes[id].prev_sibling.take();
        let next = nodes[id].next_sibling.take();

        if let Some(n) = next {
            nodes[n].prev_sibling = prev;
        } else if let Some(p) = parent {
            nodes[p].last_child = prev;
        }
        if let Some(pr) = prev {
            nodes[pr].next_sibling = next;
        } else if let Some(p) = parent {
            nodes[p].first_child = next;
        }
    }

    fn append_node_locked(nodes: &mut [DomNode], parent: usize, child: usize) {
        Self::detach_locked(nodes, child);
        nodes[child].parent = Some(parent);
        if let Some(last) = nodes[parent].last_child {
            nodes[child].prev_sibling = Some(last);
            nodes[last].next_sibling = Some(child);
        } else {
            nodes[parent].first_child = Some(child);
        }
        nodes[parent].last_child = Some(child);
    }

    fn insert_before_locked(nodes: &mut [DomNode], sibling: usize, new_node: usize) {
        Self::detach_locked(nodes, new_node);
        let parent = nodes[sibling].parent;
        nodes[new_node].parent = parent;
        nodes[new_node].next_sibling = Some(sibling);
        if let Some(prev) = nodes[sibling].prev_sibling {
            nodes[new_node].prev_sibling = Some(prev);
            nodes[prev].next_sibling = Some(new_node);
        } else if let Some(p) = parent {
            nodes[p].first_child = Some(new_node);
        }
        nodes[sibling].prev_sibling = Some(new_node);
    }
}

impl TreeSink for ArenaSink {
    type Handle = usize;
    type Output = ArenaDom;
    type ElemName<'a>
        = Ref<'a, QualName>
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        ArenaDom {
            nodes: self.nodes.into_inner(),
            document: self.document,
        }
    }

    fn parse_error(&self, _: Cow<'static, str>) {}

    fn get_document(&self) -> usize {
        self.document
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.quirks.set(mode);
    }

    fn same_node(&self, x: &usize, y: &usize) -> bool {
        x == y
    }

    fn elem_name(&self, target: &usize) -> Self::ElemName<'_> {
        let idx = *target;
        Ref::map(self.nodes.borrow(), |nodes| match &nodes[idx].data {
            DomData::Element { name, .. } => name,
            _ => unreachable!("elem_name called on non-element"),
        })
    }

    fn get_template_contents(&self, target: &usize) -> usize {
        let nodes = self.nodes.borrow();
        match &nodes[*target].data {
            DomData::Element {
                template_contents: Some(c),
                ..
            } => *c,
            _ => unreachable!("get_template_contents called on non-template"),
        }
    }

    fn is_mathml_annotation_xml_integration_point(&self, target: &usize) -> bool {
        let nodes = self.nodes.borrow();
        match &nodes[*target].data {
            DomData::Element {
                mathml_annotation_xml_integration_point,
                ..
            } => *mathml_annotation_xml_integration_point,
            _ => false,
        }
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> usize {
        let template_contents = if flags.template {
            Some(self.alloc(DomData::Document))
        } else {
            None
        };
        self.alloc(DomData::Element {
            name,
            attrs,
            template_contents,
            mathml_annotation_xml_integration_point: flags.mathml_annotation_xml_integration_point,
        })
    }

    fn create_comment(&self, _text: StrTendril) -> usize {
        self.alloc(DomData::Other)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> usize {
        self.alloc(DomData::Other)
    }

    fn append(&self, parent: &usize, child: NodeOrText<usize>) {
        match child {
            NodeOrText::AppendText(text) => {
                let mut nodes = self.nodes.borrow_mut();
                if let Some(last) = nodes[*parent].last_child
                    && let DomData::Text(existing) = &mut nodes[last].data
                {
                    existing.push_str(&text);
                    return;
                }
                let id = nodes.len();
                nodes.push(DomNode::new(DomData::Text(text.to_string())));
                Self::append_node_locked(&mut nodes, *parent, id);
            }
            NodeOrText::AppendNode(child_id) => {
                let mut nodes = self.nodes.borrow_mut();
                Self::append_node_locked(&mut nodes, *parent, child_id);
            }
        }
    }

    fn append_before_sibling(&self, sibling: &usize, child: NodeOrText<usize>) {
        match child {
            NodeOrText::AppendText(text) => {
                let mut nodes = self.nodes.borrow_mut();
                if let Some(prev) = nodes[*sibling].prev_sibling
                    && let DomData::Text(existing) = &mut nodes[prev].data
                {
                    existing.push_str(&text);
                    return;
                }
                let id = nodes.len();
                nodes.push(DomNode::new(DomData::Text(text.to_string())));
                Self::insert_before_locked(&mut nodes, *sibling, id);
            }
            NodeOrText::AppendNode(child_id) => {
                let mut nodes = self.nodes.borrow_mut();
                Self::insert_before_locked(&mut nodes, *sibling, child_id);
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &usize,
        prev_element: &usize,
        child: NodeOrText<usize>,
    ) {
        let has_parent = self.nodes.borrow()[*element].parent.is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }

    fn add_attrs_if_missing(&self, target: &usize, attrs: Vec<Attribute>) {
        let mut nodes = self.nodes.borrow_mut();
        if let DomData::Element {
            attrs: existing, ..
        } = &mut nodes[*target].data
        {
            let seen: HashSet<QualName> = existing.iter().map(|a| a.name.clone()).collect();
            for a in attrs {
                if !seen.contains(&a.name) {
                    existing.push(a);
                }
            }
        }
    }

    fn remove_from_parent(&self, target: &usize) {
        let mut nodes = self.nodes.borrow_mut();
        Self::detach_locked(&mut nodes, *target);
    }

    fn reparent_children(&self, node: &usize, new_parent: &usize) {
        let mut nodes = self.nodes.borrow_mut();
        let mut next = nodes[*node].first_child;
        while let Some(child) = next {
            next = nodes[child].next_sibling;
            Self::append_node_locked(&mut nodes, *new_parent, child);
        }
    }
}

pub fn decode_html_bytes(bytes: &[u8]) -> Cow<'_, str> {
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let (cow, _, _) = enc.decode(&bytes[bom_len..]);
        return cow;
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return Cow::Borrowed(s);
    }
    let head = &bytes[..bytes.len().min(1024)];
    let head_ascii = String::from_utf8_lossy(head).to_ascii_lowercase();
    for key in ["encoding=", "charset="] {
        if let Some(pos) = head_ascii.find(key) {
            let rest = &head_ascii[pos + key.len()..];
            let label = rest
                .trim_start_matches([' ', '"', '\''])
                .split(['"', '\'', ' ', ';', '>', '?', '/'])
                .next()
                .unwrap_or("");
            if let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes()) {
                let (cow, _, _) = enc.decode(bytes);
                return cow;
            }
        }
    }
    let (cow, _, _) = encoding_rs::GB18030.decode(bytes);
    cow
}

pub fn fix_xhtml_for_html5(html: &str) -> Cow<'_, str> {
    let bytes = html.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    let mut last_copy = 0;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            if i + 2 < bytes.len() && bytes[i + 1] == b'/' && bytes[i + 2].is_ascii_whitespace() {
                if out.is_empty() {
                    out.reserve(html.len() + 64);
                }
                out.push_str(&html[last_copy..i + 2]);
                let mut j = i + 2;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                i = j;
                last_copy = j;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphabetic() {
                let name_start = i + 1;
                let mut name_end = name_start;
                while name_end < bytes.len()
                    && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b':')
                {
                    name_end += 1;
                }
                let tag = &html[name_start..name_end];
                let mut j = name_end;
                let mut quote: Option<u8> = None;
                while j < bytes.len() {
                    let b = bytes[j];
                    if let Some(q) = quote {
                        if b == q {
                            quote = None;
                        }
                    } else if b == b'"' || b == b'\'' {
                        quote = Some(b);
                    } else if b == b'>' {
                        break;
                    }
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'>' && j > name_end {
                    let mut slash_pos = j - 1;
                    while slash_pos > name_end && bytes[slash_pos].is_ascii_whitespace() {
                        slash_pos -= 1;
                    }
                    if bytes[slash_pos] == b'/' && is_non_void_html_tag(tag) {
                        if out.is_empty() {
                            out.reserve(html.len() + 64);
                        }
                        out.push_str(&html[last_copy..slash_pos]);
                        out.push_str("></");
                        out.push_str(tag);
                        out.push('>');
                        i = j + 1;
                        last_copy = i;
                        continue;
                    }
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }

    if last_copy == 0 {
        Cow::Borrowed(html)
    } else {
        out.push_str(&html[last_copy..]);
        Cow::Owned(out)
    }
}

fn is_non_void_html_tag(tag: &str) -> bool {
    const NON_VOID: &[&str] = &[
        "title",
        "p",
        "div",
        "span",
        "a",
        "li",
        "ul",
        "ol",
        "blockquote",
        "pre",
        "code",
        "em",
        "i",
        "strong",
        "b",
        "table",
        "tr",
        "td",
        "th",
        "tbody",
        "thead",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "script",
        "style",
        "textarea",
        "iframe",
        "section",
        "article",
        "nav",
        "header",
        "footer",
        "aside",
        "figure",
        "figcaption",
        "ruby",
        "rt",
        "rp",
    ];
    NON_VOID.iter().any(|&t| tag.eq_ignore_ascii_case(t))
}

pub fn extract_stylesheet_hrefs(html: &str) -> Vec<String> {
    let dom = ArenaDom::parse(html);
    let mut hrefs = Vec::new();
    collect_stylesheets(&dom, dom.document, &mut hrefs);
    hrefs
}

fn collect_stylesheets(dom: &ArenaDom, id: usize, out: &mut Vec<String>) {
    if let DomData::Element { name, .. } = &dom.nodes[id].data {
        let local: &str = &name.local;
        if local.eq_ignore_ascii_case("link") {
            let rel = dom.elem_attr(id, "rel").unwrap_or("");
            if rel
                .split_ascii_whitespace()
                .any(|t| t.eq_ignore_ascii_case("stylesheet"))
                && let Some(href) = dom.elem_attr(id, "href")
                && !href.is_empty()
            {
                out.push(href.to_owned());
            }
        }
        if local.eq_ignore_ascii_case("body") {
            return;
        }
    }
    for c in dom.children(id) {
        collect_stylesheets(dom, c, out);
    }
}

pub type ImageDimProbe<'a> = &'a mut dyn FnMut(&str) -> Option<(u32, u32)>;

#[derive(Debug, Clone, Copy, Default)]
pub struct ChapterParseContext<'a> {
    pub chapter_path: &'a str,
    pub book_title: &'a str,
    pub book_author: &'a str,
    pub cover_image_path: Option<&'a str>,
    pub cover_page_path: Option<&'a str>,
}

pub fn parse_chapter_html(
    chapter_idx: usize,
    fallback_title: &str,
    book_title: &str,
    html_bytes: &[u8],
    external_css: &CssSheet,
) -> ChapterDoc {
    let ctx = ChapterParseContext {
        book_title,
        ..Default::default()
    };
    parse_chapter_html_with_context(
        chapter_idx,
        fallback_title,
        &ctx,
        html_bytes,
        external_css,
        None,
    )
}

pub fn parse_chapter_html_with_context(
    chapter_idx: usize,
    fallback_title: &str,
    parse_ctx: &ChapterParseContext<'_>,
    html_bytes: &[u8],
    external_css: &CssSheet,
    dim_probe: Option<ImageDimProbe<'_>>,
) -> ChapterDoc {
    let html_str = decode_html_bytes(html_bytes);
    let dom = ArenaDom::parse(&html_str);
    parse_chapter_dom_with_context(
        chapter_idx,
        fallback_title,
        parse_ctx,
        &dom,
        external_css,
        dim_probe,
    )
}

pub(crate) fn parse_chapter_dom_with_context(
    chapter_idx: usize,
    fallback_title: &str,
    parse_ctx: &ChapterParseContext<'_>,
    dom: &ArenaDom,
    external_css: &CssSheet,
    dim_probe: Option<ImageDimProbe<'_>>,
) -> ChapterDoc {
    let mut inline_css: Option<CssSheet> = None;
    let mut doc_title = String::new();
    collect_head_meta(dom, dom.document, &mut doc_title, &mut inline_css);
    let merged_css: Cow<'_, CssSheet> = match inline_css {
        Some(mut extra) => {
            if !external_css.is_empty() {
                let mut combined = external_css.clone();
                combined.extend_from(&extra);
                Cow::Owned(combined)
            } else {
                extra.extend_from(&CssSheet::new());
                Cow::Owned(extra)
            }
        }
        None => Cow::Borrowed(external_css),
    };

    let chapter_dir = parent_dir(parse_ctx.chapter_path);
    let mut builder = DocBuilder::new(
        chapter_idx,
        dom,
        &merged_css,
        chapter_dir,
        parse_ctx.cover_image_path,
        dim_probe,
    );
    let root = find_body(dom, dom.document).unwrap_or(dom.document);
    builder.walk(root, WalkCtx::default());
    builder.flush_open_block();

    let is_declared_cover_page = parse_ctx.cover_page_path.is_some_and(|cp| {
        !parse_ctx.chapter_path.is_empty() && cp.eq_ignore_ascii_case(parse_ctx.chapter_path)
    });
    let has_any_image_block = builder
        .blocks
        .iter()
        .any(|b| matches!(b.kind, BlockKind::Image(_)));
    let only_images_and_blanks = has_any_image_block
        && builder.blocks.iter().all(|b| {
            matches!(b.kind, BlockKind::Image(_))
                || builder.text[b.text_range.start as usize..b.text_range.end as usize]
                    .chars()
                    .all(|c| c.is_whitespace() || c == '\u{00A0}' || c == '\u{3000}')
        });
    let has_cover_image = builder
        .blocks
        .iter()
        .any(|b| matches!(&b.kind, BlockKind::Image(img) if img.is_cover));

    if only_images_and_blanks && (chapter_idx == 0 || is_declared_cover_page || has_cover_image) {
        builder
            .blocks
            .retain(|b| matches!(b.kind, BlockKind::Image(_)));
        for blk in &mut builder.blocks {
            if let BlockKind::Image(img) = &mut blk.kind {
                img.is_cover = true;
            }
        }
        builder
            .rewrite_first_block_as_cover_typography(parse_ctx.book_title, parse_ctx.book_author);
    } else if builder.blocks.is_empty() && (builder.saw_image || builder.subtree_has_image(root)) {
        let ctx = WalkCtx {
            centered: true,
            ..Default::default()
        };
        builder.start_block(BlockKind::ImagePlaceholder, ctx);
        if chapter_idx == 0 || is_declared_cover_page {
            builder.push_cover_typography(parse_ctx.book_title, parse_ctx.book_author, ctx);
        } else {
            builder.push_text("Image", ctx);
        }
        builder.flush_open_block();
    }

    let title = if !fallback_title.trim().is_empty() {
        fallback_title.trim().to_owned()
    } else if !builder.first_heading.is_empty() {
        builder.first_heading
    } else if !doc_title.trim().is_empty() {
        doc_title.trim().to_owned()
    } else {
        format!("Chapter {}", chapter_idx + 1)
    };

    ChapterDoc {
        chapter_idx,
        title,
        text: builder.text,
        blocks: builder.blocks,
        runs: builder.runs,
        anchors: builder.anchors,
        links: builder.links,
    }
}

fn collect_head_meta(
    dom: &ArenaDom,
    id: usize,
    title: &mut String,
    inline_css: &mut Option<CssSheet>,
) {
    if let DomData::Element { name, .. } = &dom.nodes[id].data {
        let local: &str = &name.local;
        if local.eq_ignore_ascii_case("title") && title.is_empty() {
            let mut buf = String::new();
            dom.collect_text(id, &mut buf);
            let clean = sanitize_nfc(buf.trim());
            if !clean.is_empty() {
                *title = clean;
            }
            return;
        }
        if local.eq_ignore_ascii_case("style") {
            let mut buf = String::new();
            dom.collect_text(id, &mut buf);
            inline_css
                .get_or_insert_with(CssSheet::new)
                .parse_and_merge(&buf);
            return;
        }
        if local.eq_ignore_ascii_case("body") {
            return;
        }
    }
    for c in dom.children(id) {
        collect_head_meta(dom, c, title, inline_css);
    }
}

fn find_body(dom: &ArenaDom, id: usize) -> Option<usize> {
    if dom
        .elem_tag(id)
        .is_some_and(|t| t.eq_ignore_ascii_case("body"))
    {
        return Some(id);
    }
    for c in dom.children(id) {
        if let Some(b) = find_body(dom, c) {
            return Some(b);
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingSpace {
    None,
    Horizontal,
    LineBreak,
}

#[derive(Debug, Clone, Copy, Default)]
struct WalkCtx {
    style: StyleFlags,
    in_quote: bool,
    in_pre: bool,
    centered: bool,
    indent: Option<bool>,
    list_depth: u8,
}

struct OpenBlock {
    kind: BlockKind,
    text_start: u32,
    runs_start: u32,
    centered: bool,
    indent: Option<bool>,
    pending_space: PendingSpace,
    pending_space_style: StyleFlags,
    last_char: Option<char>,
    is_pre: bool,
}

struct DocBuilder<'a, 'p> {
    #[allow(dead_code)]
    chapter_idx: usize,
    dom: &'a ArenaDom,
    sheet: &'a CssSheet,
    chapter_dir: &'a str,
    cover_image_path: Option<&'a str>,
    dim_probe: Option<ImageDimProbe<'p>>,
    text: String,
    blocks: Vec<Block>,
    runs: Vec<InlineRun>,
    anchors: HashMap<String, (u32, u32)>,
    pending_anchors: Vec<String>,
    links: Vec<DocLink>,
    open: Option<OpenBlock>,
    first_heading: String,
    saw_image: bool,
    chunk_scratch: String,
}

impl<'a, 'p> DocBuilder<'a, 'p> {
    fn new(
        chapter_idx: usize,
        dom: &'a ArenaDom,
        sheet: &'a CssSheet,
        chapter_dir: &'a str,
        cover_image_path: Option<&'a str>,
        dim_probe: Option<ImageDimProbe<'p>>,
    ) -> Self {
        Self {
            chapter_idx,
            dom,
            sheet,
            chapter_dir,
            cover_image_path,
            dim_probe,
            text: String::with_capacity(8192),
            blocks: Vec::with_capacity(128),
            runs: Vec::with_capacity(256),
            anchors: HashMap::new(),
            pending_anchors: Vec::new(),
            links: Vec::new(),
            open: None,
            first_heading: String::new(),
            saw_image: false,
            chunk_scratch: String::with_capacity(512),
        }
    }

    fn push_cover_typography(&mut self, book_title: &str, book_author: &str, ctx: WalkCtx) {
        let title = sanitize_nfc(book_title.trim());
        let author = sanitize_nfc(book_author.trim());
        if !title.is_empty() {
            let bold_ctx = WalkCtx {
                style: ctx.style.union(StyleFlags::BOLD),
                ..ctx
            };
            self.push_text(&title, bold_ctx);
            if !author.is_empty() {
                self.push_styled_str("\n\n", StyleFlags::NONE);
                if let Some(open) = &mut self.open {
                    open.pending_space = PendingSpace::None;
                    open.last_char = None;
                }
                self.push_text(&author, ctx);
            }
        } else if !author.is_empty() {
            self.push_text(&author, ctx);
        } else {
            self.push_text("Cover", ctx);
        }
    }

    fn rewrite_first_block_as_cover_typography(&mut self, book_title: &str, book_author: &str) {
        let Some(first) = self.blocks.first().cloned() else {
            return;
        };
        let single = self.blocks.len() == 1;
        if single {
            self.text.clear();
            self.runs.clear();
            self.links.clear();
        }
        let text_start = self.text.len() as u32;
        let runs_start = self.runs.len() as u32;

        let title = sanitize_nfc(book_title.trim());
        let author = sanitize_nfc(book_author.trim());
        if !title.is_empty() {
            self.push_styled_str(&title, StyleFlags::BOLD);
            if !author.is_empty() {
                self.push_styled_str("\n\n", StyleFlags::NONE);
                self.push_styled_str(&author, StyleFlags::NONE);
            }
        } else if !author.is_empty() {
            self.push_styled_str(&author, StyleFlags::NONE);
        } else {
            self.push_styled_str("Cover", StyleFlags::NONE);
        }

        let text_end = self.text.len() as u32;
        let runs_end = self.runs.len() as u32;
        self.blocks[0] = Block {
            kind: first.kind,
            text_range: text_start..text_end,
            runs: runs_start..runs_end,
            centered: true,
            indent: false,
            explicit_no_indent: false,
        };
    }

    fn emit_image_node(&mut self, node_id: usize, svg_fallback_dims: Option<(u32, u32)>) {
        self.saw_image = true;
        let raw_src = self
            .dom
            .elem_attr(node_id, "src")
            .or_else(|| self.dom.elem_attr(node_id, "href"))
            .or_else(|| self.dom.elem_attr(node_id, "xlink:href"))
            .map(str::trim)
            .unwrap_or("");
        let alt = self
            .dom
            .elem_attr(node_id, "alt")
            .map(|s| sanitize_nfc(s.trim()))
            .unwrap_or_default();

        if let Some(id_val) = self.dom.elem_attr(node_id, "id") {
            self.pending_anchors.push(id_val.to_owned());
        }

        let img_ctx = WalkCtx {
            centered: true,
            indent: Some(false),
            ..Default::default()
        };

        if raw_src.is_empty() {
            if !alt.is_empty() {
                self.start_block(BlockKind::ImagePlaceholder, img_ctx);
                self.push_text(&alt, img_ctx);
                self.flush_open_block();
            }
            return;
        }

        let href = if raw_src.starts_with("data:")
            || raw_src.starts_with("http://")
            || raw_src.starts_with("https://")
        {
            raw_src.to_owned()
        } else {
            resolve_href(self.chapter_dir, raw_src)
        };

        let attr_dims = parse_pixel_dims(
            self.dom.elem_attr(node_id, "width"),
            self.dom.elem_attr(node_id, "height"),
        );
        let intrinsic = attr_dims
            .or_else(|| self.dim_probe.as_deref_mut().and_then(|probe| probe(&href)))
            .or(svg_fallback_dims);

        let is_cover = self
            .cover_image_path
            .is_some_and(|cp| !cp.is_empty() && cp.eq_ignore_ascii_case(&href));

        let fallback_label = if !alt.is_empty() {
            alt.clone()
        } else if is_cover {
            "Cover".to_owned()
        } else {
            "Image".to_owned()
        };

        let image_ref = ImageRef {
            href,
            alt,
            intrinsic,
            is_cover,
        };
        self.start_block(BlockKind::Image(image_ref), img_ctx);
        self.push_text(&fallback_label, img_ctx);
        self.flush_open_block();
    }

    fn walk_svg(&mut self, node_id: usize, svg_fallback_dims: Option<(u32, u32)>) {
        if self
            .dom
            .elem_tag(node_id)
            .is_some_and(|t| t.eq_ignore_ascii_case("image") || t.eq_ignore_ascii_case("img"))
        {
            self.emit_image_node(node_id, svg_fallback_dims);
            return;
        }
        for c in self.dom.children(node_id) {
            self.walk_svg(c, svg_fallback_dims);
        }
    }

    fn register_anchor(&mut self, id: &str) {
        if id.is_empty() || self.anchors.contains_key(id) {
            return;
        }
        if let Some(_open) = &self.open {
            let blk = self.blocks.len() as u32;
            let off = self.text.len() as u32;
            self.anchors.insert(id.to_owned(), (blk, off));
        } else {
            self.pending_anchors.push(id.to_owned());
        }
    }

    fn bind_pending_anchors(&mut self, block_idx: u32, byte_offset: u32) {
        for id in self.pending_anchors.drain(..) {
            self.anchors.entry(id).or_insert((block_idx, byte_offset));
        }
    }

    fn start_block(&mut self, kind: BlockKind, ctx: WalkCtx) {
        self.flush_open_block();
        let is_pre = matches!(kind, BlockKind::CodeBlock);
        let blk_idx = self.blocks.len() as u32;
        let text_start = self.text.len() as u32;
        self.bind_pending_anchors(blk_idx, text_start);
        self.open = Some(OpenBlock {
            kind,
            text_start,
            runs_start: self.runs.len() as u32,
            centered: ctx.centered,
            indent: ctx.indent,
            pending_space: PendingSpace::None,
            pending_space_style: StyleFlags::NONE,
            last_char: None,
            is_pre,
        });
    }

    fn ensure_open_block(&mut self, ctx: WalkCtx) {
        if self.open.is_none() {
            let kind = if ctx.in_pre {
                BlockKind::CodeBlock
            } else if ctx.in_quote {
                BlockKind::Quote
            } else {
                BlockKind::Paragraph
            };
            self.start_block(kind, ctx);
        }
    }

    fn flush_open_block(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };

        if !open.is_pre {
            while self.text.len() > open.text_start as usize {
                let last_ch = self.text[open.text_start as usize..].chars().next_back();
                match last_ch {
                    Some(' ' | '\t' | '\n') => {
                        let ch_len = last_ch.unwrap().len_utf8();
                        self.text.truncate(self.text.len() - ch_len);
                    }
                    _ => break,
                }
            }
            let new_end = self.text.len() as u32;
            while self.runs.len() > open.runs_start as usize {
                let last_run = self.runs.last_mut().unwrap();
                if last_run.text_range.start >= new_end {
                    self.runs.pop();
                } else {
                    if last_run.text_range.end > new_end {
                        last_run.text_range.end = new_end;
                    }
                    break;
                }
            }
        }

        let text_end = self.text.len() as u32;
        if text_end == open.text_start && !matches!(open.kind, BlockKind::Rule) {
            let failed_idx = self.blocks.len() as u32;
            let mut moved = Vec::new();
            for (k, &(b, _)) in &self.anchors {
                if b == failed_idx {
                    moved.push(k.clone());
                }
            }
            for k in moved {
                self.anchors.remove(&k);
                self.pending_anchors.push(k);
            }
            self.runs.truncate(open.runs_start as usize);
            return;
        }

        let mut text_start = open.text_start;
        let mut has_leading_fullwidth_indent = false;
        if matches!(open.kind, BlockKind::Paragraph) {
            while self.text[text_start as usize..text_end as usize].starts_with('\u{3000}') {
                has_leading_fullwidth_indent = true;
                text_start += '\u{3000}'.len_utf8() as u32;
            }
            if has_leading_fullwidth_indent {
                let mut dst = open.runs_start as usize;
                for idx in open.runs_start as usize..self.runs.len() {
                    let mut r = self.runs[idx].clone();
                    if r.text_range.end <= text_start {
                        continue;
                    }
                    if r.text_range.start < text_start {
                        r.text_range.start = text_start;
                    }
                    self.runs[dst] = r;
                    dst += 1;
                }
                self.runs.truncate(dst);
                if text_start >= text_end {
                    self.runs.truncate(open.runs_start as usize);
                    return;
                }
            }
        }

        let indent = match open.kind {
            BlockKind::Paragraph => {
                if open.centered {
                    false
                } else if has_leading_fullwidth_indent {
                    true
                } else {
                    open.indent.unwrap_or(false)
                }
            }
            _ => false,
        };

        let explicit_no_indent = matches!(open.kind, BlockKind::Paragraph)
            && !has_leading_fullwidth_indent
            && open.indent == Some(false);

        if matches!(open.kind, BlockKind::Heading(_)) && self.first_heading.is_empty() {
            let h = self.text[text_start as usize..text_end as usize].trim();
            if !h.is_empty() && h.len() < 120 {
                self.first_heading = h.to_owned();
            }
        }

        self.blocks.push(Block {
            kind: open.kind,
            text_range: text_start..text_end,
            runs: open.runs_start..self.runs.len() as u32,
            centered: open.centered,
            indent,
            explicit_no_indent,
        });
    }

    fn push_styled_str(&mut self, s: &str, style: StyleFlags) {
        if s.is_empty() {
            return;
        }
        let start = self.text.len() as u32;
        self.text.push_str(s);
        let end = self.text.len() as u32;

        let runs_start = self
            .open
            .as_ref()
            .map(|o| o.runs_start as usize)
            .unwrap_or(0);
        if self.runs.len() > runs_start
            && let Some(last) = self.runs.last_mut()
            && last.style == style
            && last.text_range.end == start
        {
            last.text_range.end = end;
            return;
        }
        self.runs.push(InlineRun {
            text_range: start..end,
            style,
        });
    }

    fn push_text(&mut self, raw: &str, ctx: WalkCtx) {
        let clean = sanitize_nfc_cow(raw);
        if clean.is_empty() {
            return;
        }

        if ctx.in_pre {
            self.ensure_open_block(ctx);
            if clean.contains('\t') {
                let mut expanded = String::with_capacity(clean.len() + 16);
                for ch in clean.chars() {
                    if ch == '\t' {
                        expanded.push_str("    ");
                    } else {
                        expanded.push(ch);
                    }
                }
                self.push_styled_str(&expanded, ctx.style.union(StyleFlags::CODE));
                if let Some(open) = &mut self.open {
                    open.last_char = expanded.chars().next_back();
                }
            } else {
                self.push_styled_str(&clean, ctx.style.union(StyleFlags::CODE));
                if let Some(open) = &mut self.open {
                    open.last_char = clean.chars().next_back();
                }
            }
            return;
        }

        if self.open.is_none() && clean.bytes().all(|b| b.is_ascii_whitespace()) {
            return;
        }
        self.ensure_open_block(ctx);

        let mut chunk = std::mem::take(&mut self.chunk_scratch);
        chunk.clear();
        let mut lead_space_style: Option<StyleFlags> = None;

        {
            let open = self.open.as_mut().unwrap();

            for ch in clean.chars() {
                if ch == '\n' {
                    if open.last_char.is_some() {
                        if open.pending_space == PendingSpace::None {
                            open.pending_space_style = ctx.style;
                        }
                        open.pending_space = PendingSpace::LineBreak;
                    }
                } else if ch == ' ' || ch == '\t' {
                    if open.last_char.is_some() && open.pending_space == PendingSpace::None {
                        open.pending_space = PendingSpace::Horizontal;
                        open.pending_space_style = ctx.style;
                    }
                } else {
                    let emit_space = match open.pending_space {
                        PendingSpace::None => false,
                        PendingSpace::Horizontal => true,
                        PendingSpace::LineBreak => {
                            let prev_is_cjk = open.last_char.is_some_and(is_cjk_char);
                            let next_is_cjk = is_cjk_char(ch);
                            !(prev_is_cjk && next_is_cjk)
                        }
                    };
                    if emit_space {
                        let space_style = open.pending_space_style.intersection(ctx.style);
                        if chunk.is_empty() && space_style != ctx.style {
                            lead_space_style = Some(space_style);
                        } else {
                            chunk.push(' ');
                        }
                    }
                    open.pending_space = PendingSpace::None;
                    chunk.push(ch);
                    open.last_char = Some(ch);
                }
            }
        }

        if let Some(sp_style) = lead_space_style {
            self.push_styled_str(" ", sp_style);
        }
        if !chunk.is_empty() {
            self.push_styled_str(&chunk, ctx.style);
        }
        self.chunk_scratch = chunk;
    }

    fn push_hard_break(&mut self, ctx: WalkCtx) {
        if let Some(open) = &mut self.open
            && open.last_char.is_some()
        {
            open.pending_space = PendingSpace::None;
            open.last_char = None;
            self.push_styled_str("\n", ctx.style);
        }
    }

    fn walk(&mut self, node_id: usize, parent_ctx: WalkCtx) {
        match &self.dom.nodes[node_id].data {
            DomData::Document => {
                for c in self.dom.children(node_id) {
                    self.walk(c, parent_ctx);
                }
            }
            DomData::Text(t) => {
                self.push_text(t, parent_ctx);
            }
            DomData::Other => {}
            DomData::Element { name, .. } => {
                let local: &str = &name.local;
                let tag: Cow<'_, str> = if local.bytes().any(|b| b.is_ascii_uppercase()) {
                    Cow::Owned(local.to_ascii_lowercase())
                } else {
                    Cow::Borrowed(local)
                };
                if matches!(
                    tag.as_ref(),
                    "head" | "script" | "style" | "noscript" | "rp"
                ) {
                    return;
                }
                if tag == "svg" {
                    let svg_dims = parse_svg_viewbox_dims(self.dom.elem_attr(node_id, "viewBox"))
                        .or_else(|| {
                            parse_pixel_dims(
                                self.dom.elem_attr(node_id, "width"),
                                self.dom.elem_attr(node_id, "height"),
                            )
                        });
                    if self.subtree_has_image(node_id) {
                        self.saw_image = true;
                        self.walk_svg(node_id, svg_dims);
                    }
                    return;
                }

                let id_attr = self.dom.elem_attr(node_id, "id").or_else(|| {
                    if tag == "a" {
                        self.dom.elem_attr(node_id, "name")
                    } else {
                        None
                    }
                });
                let class_attr = self.dom.elem_attr(node_id, "class");
                let inline_style = self.dom.elem_attr(node_id, "style");

                let css: CssStyle =
                    self.sheet
                        .match_element_raw(&tag, class_attr, id_attr, inline_style);

                if css.hidden == Some(true) {
                    if let Some(id_val) = id_attr {
                        self.register_anchor(id_val);
                    }
                    return;
                }

                let mut ctx = parent_ctx;
                if let Some(true) = css.bold {
                    ctx.style = ctx.style.union(StyleFlags::BOLD);
                } else if let Some(false) = css.bold {
                    ctx.style = ctx.style.without(StyleFlags::BOLD);
                }
                if let Some(true) = css.italic {
                    ctx.style = ctx.style.union(StyleFlags::ITALIC);
                } else if let Some(false) = css.italic {
                    ctx.style = ctx.style.without(StyleFlags::ITALIC);
                }
                if let Some(c) = css.centered {
                    ctx.centered = c;
                }
                if let Some(ind) = css.indent {
                    ctx.indent = Some(ind);
                }

                let is_block = is_block_tag(&tag);
                if !is_block && let Some(id_val) = id_attr {
                    self.register_anchor(id_val);
                }

                match tag.as_ref() {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        let level = tag.as_bytes()[1] - b'0';
                        if let Some(id_val) = id_attr {
                            self.pending_anchors.push(id_val.to_owned());
                        }
                        ctx.style = ctx.style.union(StyleFlags::BOLD);
                        ctx.indent = Some(false);
                        self.start_block(BlockKind::Heading(level), ctx);
                        for c in self.dom.children(node_id) {
                            self.walk(c, ctx);
                        }
                        self.flush_open_block();
                    }
                    "p" | "dt" | "dd" | "figcaption" => {
                        if let Some(id_val) = id_attr {
                            self.pending_anchors.push(id_val.to_owned());
                        }
                        let kind = if ctx.in_quote {
                            BlockKind::Quote
                        } else {
                            BlockKind::Paragraph
                        };
                        self.start_block(kind, ctx);
                        for c in self.dom.children(node_id) {
                            self.walk(c, ctx);
                        }
                        self.flush_open_block();
                    }
                    "blockquote" => {
                        if let Some(id_val) = id_attr {
                            self.pending_anchors.push(id_val.to_owned());
                        }
                        self.flush_open_block();
                        ctx.in_quote = true;
                        ctx.indent = Some(false);
                        for c in self.dom.children(node_id) {
                            self.walk(c, ctx);
                        }
                        self.flush_open_block();
                    }
                    "pre" => {
                        if let Some(id_val) = id_attr {
                            self.pending_anchors.push(id_val.to_owned());
                        }
                        ctx.in_pre = true;
                        ctx.indent = Some(false);
                        self.start_block(BlockKind::CodeBlock, ctx);
                        for c in self.dom.children(node_id) {
                            self.walk(c, ctx);
                        }
                        self.flush_open_block();
                    }
                    "ul" | "ol" => {
                        if let Some(id_val) = id_attr {
                            self.pending_anchors.push(id_val.to_owned());
                        }
                        self.flush_open_block();
                        let ordered = tag == "ol";
                        let depth = ctx.list_depth.saturating_add(1);
                        let mut item_ctx = ctx;
                        item_ctx.list_depth = depth;
                        item_ctx.indent = Some(false);
                        let mut index = 1usize;
                        for c in self.dom.children(node_id) {
                            let is_li = self
                                .dom
                                .elem_tag(c)
                                .is_some_and(|t| t.eq_ignore_ascii_case("li"));
                            if is_li {
                                if let Some(li_id) = self.dom.elem_attr(c, "id") {
                                    self.pending_anchors.push(li_id.to_owned());
                                }
                                let marker = if ordered {
                                    let m = format!("{index}. ");
                                    index += 1;
                                    m
                                } else {
                                    "• ".to_owned()
                                };
                                self.start_block(
                                    BlockKind::ListItem {
                                        marker,
                                        depth: depth.saturating_sub(1),
                                    },
                                    item_ctx,
                                );
                                for lc in self.dom.children(c) {
                                    self.walk(lc, item_ctx);
                                }
                                self.flush_open_block();
                            } else {
                                self.walk(c, item_ctx);
                            }
                        }
                    }
                    "table" => {
                        if let Some(id_val) = id_attr {
                            self.pending_anchors.push(id_val.to_owned());
                        }
                        self.flush_open_block();
                        self.walk_table(node_id, ctx);
                        self.flush_open_block();
                    }
                    "hr" => {
                        self.flush_open_block();
                        let blk_idx = self.blocks.len() as u32;
                        let off = self.text.len() as u32;
                        self.bind_pending_anchors(blk_idx, off);
                        self.blocks.push(Block {
                            kind: BlockKind::Rule,
                            text_range: off..off,
                            runs: self.runs.len() as u32..self.runs.len() as u32,
                            centered: false,
                            indent: false,
                            explicit_no_indent: false,
                        });
                    }
                    "br" => {
                        self.push_hard_break(ctx);
                    }
                    "img" | "image" => {
                        let note = self
                            .dom
                            .elem_attr(node_id, "alt")
                            .map(str::trim)
                            .filter(|a| !a.is_empty())
                            .filter(|_| class_attr.is_some_and(|c| c.contains("footnote")));
                        if let Some(note) = note {
                            let start = self.text.len();
                            self.push_text(
                                IMAGE_NOTE_LABEL,
                                WalkCtx {
                                    style: ctx.style.union(StyleFlags::LINK),
                                    ..ctx
                                },
                            );
                            self.links.push(DocLink {
                                range: start as u32..self.text.len() as u32,
                                target: LinkTarget::Note(note.to_owned()),
                            });
                            return;
                        }
                        self.emit_image_node(node_id, None);
                    }
                    "b" | "strong" => {
                        ctx.style = ctx.style.union(StyleFlags::BOLD);
                        for c in self.dom.children(node_id) {
                            self.walk(c, ctx);
                        }
                    }
                    "i" | "em" | "cite" | "dfn" | "var" => {
                        ctx.style = ctx.style.union(StyleFlags::ITALIC);
                        for c in self.dom.children(node_id) {
                            self.walk(c, ctx);
                        }
                    }
                    "code" | "tt" | "kbd" | "samp" => {
                        ctx.style = ctx.style.union(StyleFlags::CODE);
                        for c in self.dom.children(node_id) {
                            self.walk(c, ctx);
                        }
                    }
                    "a" => {
                        let href = self.dom.elem_attr(node_id, "href");
                        if href.is_some() {
                            ctx.style = ctx.style.union(StyleFlags::LINK);
                        }
                        let start = self.text.len();
                        // Mid-sentence only: a linked image standing alone is a figure.
                        let mid_text = self.open.as_ref().is_some_and(|o| o.last_char.is_some());
                        if mid_text
                            && href.is_some_and(|h| h.contains('#'))
                            && self.is_image_only(node_id)
                        {
                            self.push_text(IMAGE_NOTE_LABEL, ctx);
                        } else {
                            for c in self.dom.children(node_id) {
                                self.walk(c, ctx);
                            }
                        }
                        if let Some(href) = href {
                            self.push_link(start, href);
                        }
                    }
                    "rt" => {
                        let mut rt_text = String::new();
                        self.dom.collect_text(node_id, &mut rt_text);
                        let trimmed = sanitize_nfc(rt_text.trim());
                        if !trimmed.is_empty() {
                            self.push_text(&format!("({trimmed})"), ctx);
                        }
                    }
                    "div" | "section" | "article" | "header" | "footer" | "aside" | "main"
                    | "figure" | "dl" | "body" => {
                        if let Some(id_val) = id_attr {
                            self.pending_anchors.push(id_val.to_owned());
                        }
                        let div_is_heading = tag == "div"
                            && css.bold == Some(true)
                            && class_attr.is_some_and(|ca| {
                                ca.split_ascii_whitespace().any(|c| {
                                    c.eq_ignore_ascii_case("h1")
                                        || c.eq_ignore_ascii_case("h2")
                                        || c.eq_ignore_ascii_case("h3")
                                        || c.eq_ignore_ascii_case("title")
                                        || c.eq_ignore_ascii_case("chapter-title")
                                })
                            });
                        self.flush_open_block();
                        if div_is_heading {
                            self.start_block(BlockKind::Heading(2), ctx);
                        }
                        for c in self.dom.children(node_id) {
                            self.walk(c, ctx);
                        }
                        self.flush_open_block();
                    }
                    _ => {
                        for c in self.dom.children(node_id) {
                            self.walk(c, ctx);
                        }
                    }
                }
            }
        }
    }

    fn is_image_only(&self, node_id: usize) -> bool {
        let mut text = String::new();
        self.dom.collect_text(node_id, &mut text);
        text.trim().is_empty() && self.subtree_has_image(node_id)
    }

    fn push_link(&mut self, start: usize, href: &str) {
        let Some(label) = self.text.get(start..) else {
            return;
        };
        let lead = label.len() - label.trim_start().len();
        let start = start + lead;
        let end = start + label.trim().len();
        let href = href.trim();
        if start >= end || href.is_empty() {
            return;
        }
        let scheme = href.split(':').next().unwrap_or("").to_ascii_lowercase();
        let target = if matches!(scheme.as_str(), "http" | "https" | "mailto") {
            LinkTarget::External(href.to_owned())
        } else {
            let (raw_path, fragment) = split_href(href);
            LinkTarget::Internal {
                path: if raw_path.is_empty() {
                    String::new()
                } else {
                    resolve_href(self.chapter_dir, raw_path)
                },
                fragment: fragment.map(percent_decode),
            }
        };
        self.links.push(DocLink {
            range: start as u32..end as u32,
            target,
        });
    }

    fn subtree_has_image(&self, node_id: usize) -> bool {
        if self
            .dom
            .elem_tag(node_id)
            .is_some_and(|t| t.eq_ignore_ascii_case("image") || t.eq_ignore_ascii_case("img"))
        {
            return true;
        }
        for c in self.dom.children(node_id) {
            if self.subtree_has_image(c) {
                return true;
            }
        }
        false
    }

    fn walk_table(&mut self, node_id: usize, ctx: WalkCtx) {
        if self
            .dom
            .elem_tag(node_id)
            .is_some_and(|t| t.eq_ignore_ascii_case("tr"))
        {
            let mut cells = Vec::new();
            let mut image_nodes = Vec::new();
            for c in self.dom.children(node_id) {
                if self
                    .dom
                    .elem_tag(c)
                    .is_some_and(|t| t.eq_ignore_ascii_case("td") || t.eq_ignore_ascii_case("th"))
                {
                    let mut buf = String::new();
                    self.dom.collect_text(c, &mut buf);
                    let clean = sanitize_nfc(buf.trim())
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    cells.push(clean);
                    self.collect_table_images(c, &mut image_nodes);
                }
            }
            let joined = cells
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("  |  ");
            if !joined.is_empty() {
                let mut row_ctx = ctx;
                row_ctx.indent = Some(false);
                self.start_block(BlockKind::Paragraph, row_ctx);
                self.push_text(&joined, row_ctx);
                self.flush_open_block();
            }
            for (img_id, svg_dims) in image_nodes {
                self.emit_image_node(img_id, svg_dims);
            }
            return;
        }
        for c in self.dom.children(node_id) {
            self.walk_table(c, ctx);
        }
    }

    fn collect_table_images(&self, node_id: usize, out: &mut Vec<(usize, Option<(u32, u32)>)>) {
        if let Some(tag) = self.dom.elem_tag(node_id) {
            if tag.eq_ignore_ascii_case("img") || tag.eq_ignore_ascii_case("image") {
                out.push((node_id, None));
                return;
            }
            if tag.eq_ignore_ascii_case("svg") {
                let svg_dims = parse_svg_viewbox_dims(self.dom.elem_attr(node_id, "viewBox"))
                    .or_else(|| {
                        parse_pixel_dims(
                            self.dom.elem_attr(node_id, "width"),
                            self.dom.elem_attr(node_id, "height"),
                        )
                    });
                self.collect_svg_images_into(node_id, svg_dims, out);
                return;
            }
        }
        for c in self.dom.children(node_id) {
            self.collect_table_images(c, out);
        }
    }

    fn collect_svg_images_into(
        &self,
        node_id: usize,
        svg_dims: Option<(u32, u32)>,
        out: &mut Vec<(usize, Option<(u32, u32)>)>,
    ) {
        if self
            .dom
            .elem_tag(node_id)
            .is_some_and(|t| t.eq_ignore_ascii_case("image") || t.eq_ignore_ascii_case("img"))
        {
            out.push((node_id, svg_dims));
            return;
        }
        for c in self.dom.children(node_id) {
            self.collect_svg_images_into(c, svg_dims, out);
        }
    }
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "h1" | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "p"
            | "div"
            | "blockquote"
            | "pre"
            | "ul"
            | "ol"
            | "li"
            | "table"
            | "hr"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "aside"
            | "main"
            | "figure"
            | "figcaption"
            | "dl"
            | "dt"
            | "dd"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_source_newline_does_not_become_space_and_adjacent_inline_tags_merge() {
        let html = concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>Test</title></head><body>",
            "<p>\u{7B2C}\u{4E00}\u{884C}\u{4E2D}\u{6587}\n",
            "            \u{7B2C}\u{4E8C}\u{884C}\u{4E2D}\u{6587}\u{FF0C}\u{542B} <i>o</i><i>f</i> \u{4E0E} <span>O</span><span>f</span> \u{4EE5}\u{53CA} hello\n",
            "            world\u{3002}</p>",
            "<blockquote><p>\u{8FD9}\u{662F}\u{4E00}\u{6BB5}\u{5F15}\u{7528}\u{3002}</p></blockquote>",
            "<p><ruby>\u{6F22}\u{5B57}<rp>(</rp><rt>\u{304B}\u{3093}\u{3058}</rt><rp>)</rp></ruby></p>",
            "</body></html>"
        )
        .as_bytes();

        let doc = parse_chapter_html(0, "", "", html, &CssSheet::new());
        assert_eq!(doc.blocks.len(), 3);
        assert_eq!(
            doc.block_text(0),
            "\u{7B2C}\u{4E00}\u{884C}\u{4E2D}\u{6587}\u{7B2C}\u{4E8C}\u{884C}\u{4E2D}\u{6587}\u{FF0C}\u{542B} of \u{4E0E} Of \u{4EE5}\u{53CA} hello world\u{3002}"
        );
        let italic_runs: Vec<&str> = doc
            .block_runs(0)
            .iter()
            .filter(|r| r.style.contains(StyleFlags::ITALIC))
            .map(|r| &doc.text[r.text_range.start as usize..r.text_range.end as usize])
            .collect();
        assert_eq!(italic_runs, vec!["of"]);

        assert_eq!(doc.blocks[1].kind, BlockKind::Quote);
        assert!(
            doc.block_runs(1)
                .iter()
                .all(|r| !r.style.contains(StyleFlags::ITALIC))
        );

        assert_eq!(
            doc.block_text(2),
            "\u{6F22}\u{5B57}(\u{304B}\u{3093}\u{3058})"
        );
    }

    #[test]
    fn links_and_image_note_markers_are_recorded_inline() {
        let html = concat!(
            "<html><body><p>正文<a href=\"#n1\">(1)</a>继续",
            "<a href=\"#n2\"><img src=\"note.png\"/></a>，",
            "<img class=\"qqreader-footnote\" alt=\"内嵌注释\" src=\"n.png\"/>",
            "<a href=\"https://example.com\">外链</a></p><p id=\"n1\">注释</p></body></html>"
        );
        let doc = parse_chapter_html(0, "", "", html.as_bytes(), &CssSheet::new());
        assert_eq!(doc.block_text(0), "正文(1)继续[注]，[注]外链");
        let labels: Vec<&str> = doc
            .links
            .iter()
            .map(|l| &doc.text[l.range.start as usize..l.range.end as usize])
            .collect();
        assert_eq!(labels, ["(1)", "[注]", "[注]", "外链"]);
        assert!(doc.links[..3].iter().all(|l| doc.is_note_ref(l)));
        assert!(!doc.is_note_ref(&doc.links[3]));
        assert_eq!(doc.links[2].target, LinkTarget::Note("内嵌注释".into()));
    }

    #[test]
    fn xhtml_self_closing_and_css_display_none() {
        let mut css = CssSheet::new();
        css.parse_and_merge("h2 { display: none; } .h2 { font-weight: bold; }");
        let html = br#"<html><body>
            <h2 id="sec1">Part One Levels</h2>
            <div class="h2">Part One<br/>Levels</div>
            <p/>
            <p>Body<span/></p>
        </body></html>"#;

        let doc = parse_chapter_html(0, "", "", html, &css);
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(doc.blocks[0].kind, BlockKind::Heading(2));
        assert_eq!(doc.block_text(0), "Part One\nLevels");
        assert_eq!(doc.block_text(1), "Body");
        assert_eq!(doc.anchors.get("sec1"), Some(&(0, 0)));
    }

    #[test]
    fn english_inline_style_boundaries_preserve_spaces_and_never_split_words() {
        let html = concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>",
            "<p>\u{300A}History\u{300B}\u{FF08}<i>The Decline</i> <i>and</i> <em>Fall</em> <i>o</i><i>f</i> <span>the</span> <strong>Roman </strong>Empire\u{FF09}</p>",
            "<p>\u{300A}Play\u{300B}\u{FF08}<i>As</i> <em>You</em> <i>Like</i> It\u{FF09} and \u{300A}Novel\u{300B}\u{FF08}<i>The Grapes</i> <i>o</i><i>f</i> <em>Wrath</em>\u{FF09}</p>",
            "<p><strong class=\"bold\">Chanaka Fernando </strong>is a solution architect; <a href=\"c1.xhtml\"><em>Chapter 1</em></a>, <em>Sense of Antiquity</em>.</p>",
            "<p><i>WordOne</i>\n            <i>WordTwo</i></p>",
            "</body></html>"
        )
        .as_bytes();

        let doc = parse_chapter_html(0, "", "", html, &CssSheet::new());
        assert_eq!(
            doc.block_text(0),
            "\u{300A}History\u{300B}\u{FF08}The Decline and Fall of the Roman Empire\u{FF09}"
        );
        assert_eq!(
            doc.block_text(1),
            "\u{300A}Play\u{300B}\u{FF08}As You Like It\u{FF09} and \u{300A}Novel\u{300B}\u{FF08}The Grapes of Wrath\u{FF09}"
        );
        assert_eq!(
            doc.block_text(2),
            "Chanaka Fernando is a solution architect; Chapter 1, Sense of Antiquity."
        );
        assert_eq!(doc.block_text(3), "WordOne WordTwo");

        for run in doc.block_runs(2) {
            let s = &doc.text[run.text_range.start as usize..run.text_range.end as usize];
            if s == " " {
                assert_eq!(run.style, StyleFlags::NONE);
            }
        }
    }
}
