use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CssStyle {
    pub hidden: Option<bool>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub centered: Option<bool>,
    pub indent: Option<bool>,
}

impl CssStyle {
    pub fn merge_from(&mut self, other: CssStyle) {
        if other.hidden.is_some() {
            self.hidden = other.hidden;
        }
        if other.bold.is_some() {
            self.bold = other.bold;
        }
        if other.italic.is_some() {
            self.italic = other.italic;
        }
        if other.centered.is_some() {
            self.centered = other.centered;
        }
        if other.indent.is_some() {
            self.indent = other.indent;
        }
    }

    fn is_empty(self) -> bool {
        self.hidden.is_none()
            && self.bold.is_none()
            && self.italic.is_none()
            && self.centered.is_none()
            && self.indent.is_none()
    }
}

#[derive(Debug, Clone, Default)]
pub struct CssSheet {
    by_tag: HashMap<String, CssStyle>,
    by_class: HashMap<String, CssStyle>,
    by_tag_class: HashMap<String, HashMap<String, CssStyle>>,
    by_id: HashMap<String, CssStyle>,
}

impl CssSheet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.by_tag.is_empty()
            && self.by_class.is_empty()
            && self.by_tag_class.is_empty()
            && self.by_id.is_empty()
    }

    pub fn extend_from(&mut self, other: &Self) {
        for (k, &v) in &other.by_tag {
            self.by_tag.entry(k.clone()).or_default().merge_from(v);
        }
        for (k, &v) in &other.by_class {
            self.by_class.entry(k.clone()).or_default().merge_from(v);
        }
        for (tag, cls_map) in &other.by_tag_class {
            let dst_map = self.by_tag_class.entry(tag.clone()).or_default();
            for (cls, &v) in cls_map {
                dst_map.entry(cls.clone()).or_default().merge_from(v);
            }
        }
        for (k, &v) in &other.by_id {
            self.by_id.entry(k.clone()).or_default().merge_from(v);
        }
    }

    pub fn parse_and_merge(&mut self, css: &str) {
        let cleaned = strip_comments(css);
        let bytes = cleaned.as_bytes();
        let mut i = 0;

        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }

            if bytes[i] == b'@' {
                i = skip_at_rule(bytes, i);
                continue;
            }

            let sel_start = i;
            while i < bytes.len() && bytes[i] != b'{' && bytes[i] != b'}' {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b'}' {
                i += 1;
                continue;
            }
            let selector_list = cleaned[sel_start..i].trim();
            i += 1;

            let decl_start = i;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                match bytes[i] {
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
            let decl_end = i.saturating_sub(1).max(decl_start);
            let decls = &cleaned[decl_start..decl_end];

            let style = parse_declarations(decls);
            if style.is_empty() {
                continue;
            }

            for raw_sel in selector_list.split(',') {
                self.insert_selector(raw_sel.trim(), style);
            }
        }
    }

    fn insert_selector(&mut self, selector: &str, style: CssStyle) {
        if selector.is_empty() {
            return;
        }
        let rightmost = selector
            .split([' ', '\t', '\n', '\r', '>', '+', '~'])
            .rfind(|s| !s.is_empty())
            .unwrap_or("");
        if rightmost.is_empty() || rightmost.contains(':') || rightmost.contains('[') {
            return;
        }

        if let Some(id) = rightmost.strip_prefix('#') {
            if !id.is_empty() {
                self.by_id
                    .entry(id.to_owned())
                    .or_default()
                    .merge_from(style);
            }
            return;
        }

        if let Some((tag, class)) = rightmost.split_once('.') {
            let class = class.split('.').next().unwrap_or("");
            if class.is_empty() {
                return;
            }
            if tag.is_empty() || tag == "*" {
                self.by_class
                    .entry(class.to_owned())
                    .or_default()
                    .merge_from(style);
            } else {
                self.by_tag_class
                    .entry(tag.to_ascii_lowercase())
                    .or_default()
                    .entry(class.to_owned())
                    .or_default()
                    .merge_from(style);
            }
        } else if rightmost != "*" {
            self.by_tag
                .entry(rightmost.to_ascii_lowercase())
                .or_default()
                .merge_from(style);
        }
    }

    pub fn match_element(
        &self,
        tag_lower: &str,
        classes: &[&str],
        id: Option<&str>,
        inline_style: Option<&str>,
    ) -> CssStyle {
        let mut out = CssStyle::default();
        if !self.by_tag.is_empty()
            && let Some(&s) = self.by_tag.get(tag_lower)
        {
            out.merge_from(s);
        }
        if !classes.is_empty() {
            if !self.by_class.is_empty() {
                for &cls in classes {
                    if let Some(&s) = self.by_class.get(cls) {
                        out.merge_from(s);
                    }
                }
            }
            if !self.by_tag_class.is_empty()
                && let Some(tag_map) = self.by_tag_class.get(tag_lower)
            {
                for &cls in classes {
                    if let Some(&s) = tag_map.get(cls) {
                        out.merge_from(s);
                    }
                }
            }
        }
        if let Some(id_val) = id
            && !self.by_id.is_empty()
            && let Some(&s) = self.by_id.get(id_val)
        {
            out.merge_from(s);
        }
        if let Some(inline) = inline_style {
            out.merge_from(parse_declarations(inline));
        }
        out
    }

    #[inline]
    pub fn match_element_raw(
        &self,
        tag_lower: &str,
        class_attr: Option<&str>,
        id: Option<&str>,
        inline_style: Option<&str>,
    ) -> CssStyle {
        let mut out = CssStyle::default();
        if !self.by_tag.is_empty()
            && let Some(&s) = self.by_tag.get(tag_lower)
        {
            out.merge_from(s);
        }
        if let Some(raw_cls) = class_attr {
            if !self.by_class.is_empty() {
                for cls in raw_cls.split_ascii_whitespace() {
                    if let Some(&s) = self.by_class.get(cls) {
                        out.merge_from(s);
                    }
                }
            }
            if !self.by_tag_class.is_empty()
                && let Some(tag_map) = self.by_tag_class.get(tag_lower)
            {
                for cls in raw_cls.split_ascii_whitespace() {
                    if let Some(&s) = tag_map.get(cls) {
                        out.merge_from(s);
                    }
                }
            }
        }
        if let Some(id_val) = id
            && !self.by_id.is_empty()
            && let Some(&s) = self.by_id.get(id_val)
        {
            out.merge_from(s);
        }
        if let Some(inline) = inline_style {
            out.merge_from(parse_declarations(inline));
        }
        out
    }
}

pub fn parse_declarations(decls: &str) -> CssStyle {
    let mut style = CssStyle::default();
    for decl in decls.split(';') {
        let Some((raw_prop, raw_val)) = decl.split_once(':') else {
            continue;
        };
        let prop = raw_prop.trim().to_ascii_lowercase();
        let val = raw_val
            .split("!important")
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if val.is_empty() {
            continue;
        }
        match prop.as_str() {
            "display" => {
                if val == "none" {
                    style.hidden = Some(true);
                } else {
                    style.hidden = Some(false);
                }
            }
            "font-weight" => {
                if val == "bold" || val == "bolder" {
                    style.bold = Some(true);
                } else if val == "normal" || val == "lighter" {
                    style.bold = Some(false);
                } else if let Ok(num) = val.parse::<u16>() {
                    style.bold = Some(num >= 600);
                }
            }
            "font-style" => {
                if val == "italic" || val == "oblique" {
                    style.italic = Some(true);
                } else if val == "normal" {
                    style.italic = Some(false);
                }
            }
            "text-align" => {
                if val == "center" {
                    style.centered = Some(true);
                } else if matches!(val.as_str(), "left" | "right" | "justify" | "start") {
                    style.centered = Some(false);
                }
            }
            "text-indent" => {
                if let Some(num) = parse_css_number(&val) {
                    style.indent = Some(num > 0.5);
                }
            }
            _ => {}
        }
    }
    style
}

fn parse_css_number(val: &str) -> Option<f32> {
    let end = val
        .bytes()
        .position(|b| !(b.is_ascii_digit() || b == b'.' || b == b'-' || b == b'+'))
        .unwrap_or(val.len());
    if end == 0 {
        return None;
    }
    val[..end].parse::<f32>().ok()
}

fn strip_comments(css: &str) -> String {
    if !css.contains("/*") {
        return css.to_owned();
    }
    let bytes = css.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn skip_at_rule(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b';' => return i + 1,
            b'{' => {
                let mut depth = 1usize;
                i += 1;
                while i < bytes.len() && depth > 0 {
                    match bytes[i] {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                }
                return i;
            }
            _ => i += 1,
        }
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_display_none_and_semantic_classes() {
        let mut sheet = CssSheet::new();
        sheet.parse_and_merge(
            r#"
            @charset "utf-8";
            @font-face { font-family: "x"; src: local("y"); }
            /* comment */
            h2 { display: none; }
            .h2 { font-weight: bold; text-align: center; text-indent: 0em; }
            p.body { text-indent: 2em; }
            .em { font-style: italic; }
            "#,
        );

        let h2 = sheet.match_element("h2", &[], None, None);
        assert_eq!(h2.hidden, Some(true));

        let div_h2 = sheet.match_element("div", &["h2"], None, None);
        assert_eq!(div_h2.hidden, None);
        assert_eq!(div_h2.bold, Some(true));
        assert_eq!(div_h2.centered, Some(true));
        assert_eq!(div_h2.indent, Some(false));

        let p_body = sheet.match_element("p", &["body"], None, Some("font-style: italic"));
        assert_eq!(p_body.indent, Some(true));
        assert_eq!(p_body.italic, Some(true));
    }
}
