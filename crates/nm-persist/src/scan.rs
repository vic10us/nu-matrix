//! Tolerant tag scanner matching how VB-Audio Matrix reads its own files: elements are found by
//! name and attributes by `name='…'` or `name="…"`, without entity decoding (VB-Audio Matrix
//! writes values verbatim).

#[derive(Debug, Clone, PartialEq)]
pub struct Element<'a> {
    pub name: &'a str,
    attrs: &'a str,
    /// Text between the start and end tag (empty for self-closing elements).
    pub text: &'a str,
}

impl<'a> Element<'a> {
    pub fn attr(&self, key: &str) -> Option<&'a str> {
        let mut rest = self.attrs;
        while let Some(pos) = rest.find(key) {
            let before_ok = pos == 0 || rest.as_bytes()[pos - 1].is_ascii_whitespace();
            let after = &rest[pos + key.len()..];
            let after_trim = after.trim_start();
            if before_ok && after_trim.starts_with('=') {
                let v = after_trim[1..].trim_start();
                if let Some(q) = v.chars().next().filter(|c| *c == '\'' || *c == '"') {
                    let body = &v[1..];
                    return body.find(q).map(|end| &body[..end]);
                }
            }
            rest = &rest[pos + key.len()..];
        }
        None
    }
    pub fn int(&self, key: &str) -> Option<i32> {
        self.attr(key)?.trim().parse().ok()
    }
    pub fn float(&self, key: &str) -> Option<f32> {
        self.attr(key)?.trim().parse().ok()
    }
    pub fn hex(&self, key: &str) -> Option<u32> {
        u32::from_str_radix(self.attr(key)?.trim(), 16).ok()
    }
}

/// All elements named `name` inside `doc`, in document order.
pub fn elements<'a>(doc: &'a str, name: &str) -> Vec<Element<'a>> {
    let mut out = Vec::new();
    let open = format!("<{name}");
    let mut from = 0;
    while let Some(rel) = doc[from..].find(&open) {
        let start = from + rel;
        let after_name = start + open.len();
        let Some(c) = doc[after_name..].chars().next() else { break };
        if !(c.is_ascii_whitespace() || c == '>' || c == '/') {
            from = after_name;
            continue;
        }
        let Some(gt) = find_tag_end(&doc[after_name..]) else { break };
        let tag_end = after_name + gt;
        let self_closing = doc[..tag_end].ends_with('/');
        let attrs = doc[after_name..if self_closing { tag_end - 1 } else { tag_end }].trim();
        let mut text = "";
        let mut next = tag_end + 1;
        if !self_closing {
            let close = format!("</{name}>");
            if let Some(ce) = doc[tag_end + 1..].find(&close) {
                let inner = &doc[tag_end + 1..tag_end + 1 + ce];
                // Only treat it as text content when no child element of the same kind intervenes.
                if !inner.contains(&open) {
                    text = inner;
                    next = tag_end + 1 + ce + close.len();
                }
            }
        }
        out.push(Element { name: &doc[start + 1..after_name], attrs, text });
        from = next;
    }
    out
}

/// Section between `<name>` and `</name>` (first occurrence).
pub fn section<'a>(doc: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let s = doc.find(&open)? + open.len();
    let e = s + doc[s..].find(&close)?;
    Some(&doc[s..e])
}

/// Index of the closing `>` of a start tag, skipping quoted attribute values.
fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_and_text() {
        let doc = "<A x='1' name=\"a > b\" ODelayMs='0.50' >label</A>\n<A x='2'/>";
        let els = elements(doc, "A");
        assert_eq!(els.len(), 2);
        assert_eq!(els[0].int("x"), Some(1));
        assert_eq!(els[0].attr("name"), Some("a > b"));
        assert_eq!(els[0].float("ODelayMs"), Some(0.5));
        assert_eq!(els[0].text, "label");
        assert_eq!(els[1].int("x"), Some(2));
        assert_eq!(els[1].text, "");
        // `ODelayOn` must not match inside `xODelayOn`, nor `name` inside `username`.
        let e = &elements("<B username='u' name='n'/>", "B")[0];
        assert_eq!(e.attr("name"), Some("n"));
    }
}
