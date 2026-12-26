//! HTML tokenizer and a simplified tree builder.
//!
//! Not a full HTML5 spec implementation (no adoption agency algorithm, no
//! foster parenting), but it handles the common real-world cases: void
//! elements, raw-text elements, implied end tags, implicit html/head/body,
//! character references, comments and doctypes.

use crate::dom::{Dom, ElementData, NodeData, NodeId, DOCUMENT};

pub fn is_void(tag: &str) -> bool {
    matches!(
        tag,
        "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta"
            | "param" | "source" | "track" | "wbr"
    )
}

/// Style, layout and paint recurse over the tree, so a page must not choose how deep it goes.
/// Elements nested past this become siblings (Chrome uses the same limit).
pub(crate) const MAX_DEPTH: usize = 512;

fn is_raw_text(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "textarea" | "title" | "xmp" | "iframe" | "noscript")
}

fn is_head_only(tag: &str) -> bool {
    matches!(tag, "title" | "meta" | "link" | "style" | "script" | "base" | "noscript")
}

/// Elements whose start tag implicitly closes an open <p>.
fn closes_p(tag: &str) -> bool {
    matches!(
        tag,
        "address" | "article" | "aside" | "blockquote" | "details" | "div" | "dl" | "fieldset"
            | "figcaption" | "figure" | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5"
            | "h6" | "header" | "hgroup" | "hr" | "main" | "menu" | "nav" | "ol" | "p" | "pre"
            | "section" | "table" | "ul" | "li" | "dd" | "dt"
    )
}

#[derive(Debug)]
enum Token {
    Doctype,
    Start { tag: String, attrs: Vec<(String, String)>, self_closing: bool },
    End(String),
    Comment(String),
    Text(String),
}

fn decode_entity_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&", "lt" => "<", "gt" => ">", "quot" => "\"", "apos" => "'",
        "nbsp" => "\u{a0}", "copy" => "©", "reg" => "®", "trade" => "™",
        "mdash" => "—", "ndash" => "–", "hellip" => "…", "laquo" => "«", "raquo" => "»",
        "middot" => "·", "bull" => "•", "euro" => "€", "pound" => "£", "yen" => "¥",
        "cent" => "¢", "times" => "×", "divide" => "÷", "deg" => "°", "plusmn" => "±",
        "lsquo" => "‘", "rsquo" => "’", "ldquo" => "“", "rdquo" => "”", "larr" => "←",
        "rarr" => "→", "uarr" => "↑", "darr" => "↓", "check" => "✓", "hearts" => "♥",
        "sect" => "§", "para" => "¶", "micro" => "µ", "infin" => "∞", "ne" => "≠",
        "le" => "≤", "ge" => "≥",
        _ => return None,
    })
}

pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' {
            // find ';' within a short window
            let mut j = i + 1;
            while j < chars.len() && j - i < 12 && chars[j] != ';' && !chars[j].is_whitespace() && chars[j] != '&' {
                j += 1;
            }
            if j < chars.len() && chars[j] == ';' {
                let name: String = chars[i + 1..j].iter().collect();
                let decoded = if let Some(num) = name.strip_prefix('#') {
                    let code = if let Some(hex) = num.strip_prefix(['x', 'X']) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        num.parse::<u32>().ok()
                    };
                    code.and_then(char::from_u32).map(|c| c.to_string())
                } else {
                    decode_entity_name(&name).map(|s| s.to_string())
                };
                if let Some(d) = decoded {
                    out.push_str(&d);
                    i = j + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

struct Tokenizer<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Tokenizer<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn tokenize(mut self) -> Vec<Token> {
        let mut tokens = vec![];
        while self.pos < self.src.len() {
            let rest = self.rest();
            if let Some(lt) = rest.find('<') {
                if lt > 0 {
                    tokens.push(Token::Text(decode_entities(&rest[..lt])));
                    self.pos += lt;
                    continue;
                }
                // at '<'
                if rest.starts_with("<!--") {
                    let end = rest[4..].find("-->").map(|e| e + 4);
                    let (body, adv) = match end {
                        Some(e) => (&rest[4..e], e + 3),
                        None => (&rest[4..], rest.len()),
                    };
                    tokens.push(Token::Comment(body.to_string()));
                    self.pos += adv;
                } else if rest.starts_with("<!") || rest.starts_with("<?") {
                    let end = rest.find('>').map(|e| e + 1).unwrap_or(rest.len());
                    if rest[..end].to_ascii_lowercase().starts_with("<!doctype") {
                        tokens.push(Token::Doctype);
                    }
                    self.pos += end;
                } else if rest.starts_with("</") {
                    let end = rest.find('>').map(|e| e + 1).unwrap_or(rest.len());
                    let name = rest[2..end.saturating_sub(1).max(2)]
                        .trim()
                        .to_ascii_lowercase();
                    if name.chars().next().map_or(false, |c| c.is_ascii_alphabetic()) {
                        tokens.push(Token::End(name));
                    }
                    self.pos += end;
                } else if rest[1..].chars().next().map_or(false, |c| c.is_ascii_alphabetic()) {
                    self.pos += 1;
                    let tok = self.read_start_tag();
                    let raw = match &tok {
                        Token::Start { tag, self_closing: false, .. } if is_raw_text(tag) => {
                            Some(tag.clone())
                        }
                        _ => None,
                    };
                    tokens.push(tok);
                    if let Some(tag) = raw {
                        self.read_raw_text(&tag, &mut tokens);
                    }
                } else {
                    tokens.push(Token::Text("<".into()));
                    self.pos += 1;
                }
            } else {
                tokens.push(Token::Text(decode_entities(rest)));
                self.pos = self.src.len();
            }
        }
        tokens
    }

    fn read_raw_text(&mut self, tag: &str, tokens: &mut Vec<Token>) {
        let rest = self.rest();
        let lower = rest.to_ascii_lowercase();
        let close = format!("</{}", tag);
        let end = lower.find(&close).unwrap_or(rest.len());
        if end > 0 {
            let text = &rest[..end];
            let text = if matches!(tag, "textarea" | "title") { decode_entities(text) } else { text.to_string() };
            tokens.push(Token::Text(text));
        }
        self.pos += end;
    }

    fn read_start_tag(&mut self) -> Token {
        let bytes = self.src.as_bytes();
        let start = self.pos;
        while self.pos < bytes.len()
            && !bytes[self.pos].is_ascii_whitespace()
            && bytes[self.pos] != b'>'
            && bytes[self.pos] != b'/'
        {
            self.pos += 1;
        }
        let tag = self.src[start..self.pos].to_ascii_lowercase();
        let mut attrs: Vec<(String, String)> = vec![];
        let mut self_closing = false;
        loop {
            while self.pos < bytes.len() && bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.pos >= bytes.len() {
                break;
            }
            match bytes[self.pos] {
                b'>' => {
                    self.pos += 1;
                    break;
                }
                b'/' => {
                    self.pos += 1;
                    if self.pos < bytes.len() && bytes[self.pos] == b'>' {
                        self_closing = true;
                        self.pos += 1;
                        break;
                    }
                }
                _ => {
                    let ns = self.pos;
                    while self.pos < bytes.len()
                        && !bytes[self.pos].is_ascii_whitespace()
                        && !matches!(bytes[self.pos], b'=' | b'>' | b'/')
                    {
                        self.pos += 1;
                    }
                    if self.pos == ns {
                        self.pos += 1; // stray char, skip
                        continue;
                    }
                    let name = self.src[ns..self.pos].to_ascii_lowercase();
                    while self.pos < bytes.len() && bytes[self.pos].is_ascii_whitespace() {
                        self.pos += 1;
                    }
                    let mut value = String::new();
                    if self.pos < bytes.len() && bytes[self.pos] == b'=' {
                        self.pos += 1;
                        while self.pos < bytes.len() && bytes[self.pos].is_ascii_whitespace() {
                            self.pos += 1;
                        }
                        if self.pos < bytes.len() && (bytes[self.pos] == b'"' || bytes[self.pos] == b'\'') {
                            let q = bytes[self.pos];
                            self.pos += 1;
                            let vs = self.pos;
                            while self.pos < bytes.len() && bytes[self.pos] != q {
                                self.pos += 1;
                            }
                            value = decode_entities(&self.src[vs..self.pos]);
                            self.pos = (self.pos + 1).min(bytes.len());
                        } else {
                            let vs = self.pos;
                            while self.pos < bytes.len()
                                && !bytes[self.pos].is_ascii_whitespace()
                                && bytes[self.pos] != b'>'
                            {
                                self.pos += 1;
                            }
                            value = decode_entities(&self.src[vs..self.pos]);
                        }
                    }
                    if !attrs.iter().any(|(k, _)| *k == name) {
                        attrs.push((name, value));
                    }
                }
            }
        }
        Token::Start { tag, attrs, self_closing }
    }
}

struct TreeBuilder {
    dom: Dom,
    stack: Vec<NodeId>,
    html: Option<NodeId>,
    head: Option<NodeId>,
    body: Option<NodeId>,
}

impl TreeBuilder {
    fn current(&self) -> NodeId {
        *self.stack.last().unwrap_or(&DOCUMENT)
    }

    fn tag_of(&self, id: NodeId) -> &str {
        self.dom.tag(id).unwrap_or("")
    }

    fn ensure_html(&mut self) -> NodeId {
        if let Some(h) = self.html {
            return h;
        }
        let h = self.dom.create_element("html");
        self.dom.append(DOCUMENT, h);
        self.html = Some(h);
        self.stack = vec![h];
        h
    }

    fn ensure_head_open(&mut self) -> NodeId {
        let html = self.ensure_html();
        if let Some(h) = self.head {
            if !self.stack.contains(&h) && self.body.is_none() {
                self.stack.push(h);
            }
            return h;
        }
        let h = self.dom.create_element("head");
        self.dom.append(html, h);
        self.head = Some(h);
        self.stack = vec![html, h];
        h
    }

    fn ensure_body(&mut self) -> NodeId {
        if let Some(b) = self.body {
            return b;
        }
        let html = self.ensure_html();
        if self.head.is_none() {
            let h = self.dom.create_element("head");
            self.dom.append(html, h);
            self.head = Some(h);
        }
        let b = self.dom.create_element("body");
        self.dom.append(html, b);
        self.body = Some(b);
        self.stack = vec![html, b];
        b
    }

    fn in_scope_boundary(tag: &str) -> bool {
        matches!(tag, "html" | "body" | "table" | "td" | "th" | "button" | "object" | "template" | "caption")
    }

    fn pop_until(&mut self, tag: &str, stop_at_boundary: bool) -> bool {
        // Is there a matching open element reachable?
        let mut idx = None;
        for i in (0..self.stack.len()).rev() {
            let t = self.tag_of(self.stack[i]);
            if t == tag {
                idx = Some(i);
                break;
            }
            if stop_at_boundary && Self::in_scope_boundary(t) {
                break;
            }
        }
        if let Some(i) = idx {
            self.stack.truncate(i);
            true
        } else {
            false
        }
    }

    fn start(&mut self, tag: String, attrs: Vec<(String, String)>, self_closing: bool) {
        match tag.as_str() {
            "html" => {
                let h = self.ensure_html();
                if let Some(e) = self.dom.element_mut(h) {
                    for (k, v) in attrs {
                        if e.attr(&k).is_none() {
                            e.attrs.push((k, v));
                        }
                    }
                }
                return;
            }
            "head" => {
                self.ensure_head_open();
                return;
            }
            "body" => {
                let existed = self.body.is_some();
                let b = self.ensure_body();
                if !existed {
                    if let Some(e) = self.dom.element_mut(b) {
                        e.attrs = attrs;
                    }
                }
                return;
            }
            _ => {}
        }

        let parent = if self.body.is_none() && is_head_only(&tag) {
            self.ensure_head_open();
            self.current()
        } else {
            if self.body.is_none() {
                self.ensure_body();
            }
            // implied end tags
            if closes_p(&tag) {
                self.pop_until("p", true);
            }
            match tag.as_str() {
                "li" => {
                    self.pop_until_in(&["li"], &["ul", "ol", "menu"]);
                }
                "dd" | "dt" => {
                    self.pop_until_in(&["dd", "dt"], &["dl"]);
                }
                "tr" => {
                    self.pop_until_in(&["tr"], &["table", "tbody", "thead", "tfoot"]);
                }
                "td" | "th" => {
                    self.pop_until_in(&["td", "th"], &["tr", "table"]);
                }
                "option" => {
                    self.pop_until_in(&["option"], &["select", "datalist"]);
                }
                _ => {}
            }
            self.current()
        };
        let parent = if self.stack.len() >= MAX_DEPTH && self.stack.last() == Some(&parent) {
            self.stack.pop();
            self.current()
        } else {
            parent
        };

        let el = self.dom.create(NodeData::Element(ElementData { tag: tag.clone(), attrs }));
        self.dom.append(parent, el);
        if !is_void(&tag) && !self_closing {
            self.stack.push(el);
        }
    }

    /// Pop the nearest open element in `targets` unless an element in `barriers` is hit first.
    fn pop_until_in(&mut self, targets: &[&str], barriers: &[&str]) {
        for i in (0..self.stack.len()).rev() {
            let t = self.tag_of(self.stack[i]).to_string();
            if targets.contains(&t.as_str()) {
                self.stack.truncate(i);
                return;
            }
            if barriers.contains(&t.as_str()) || Self::in_scope_boundary(&t) {
                return;
            }
        }
    }

    fn end(&mut self, tag: &str) {
        match tag {
            "html" | "body" => {} // closed implicitly at EOF
            "head" => {
                if let Some(h) = self.head {
                    if let Some(i) = self.stack.iter().position(|&n| n == h) {
                        self.stack.truncate(i);
                    }
                }
            }
            "br" => {
                self.start("br".into(), vec![], true);
            }
            "p" => {
                if !self.pop_until("p", true) {
                    self.start("p".into(), vec![], false);
                    self.stack.pop();
                }
            }
            _ => {
                self.pop_until(tag, false);
            }
        }
    }

    fn text(&mut self, text: String) {
        if self.body.is_none() {
            // whitespace in head/before body is ignored; real text starts the body
            let in_raw_head = {
                let c = self.current();
                matches!(self.tag_of(c), "title" | "style" | "script" | "noscript" | "textarea")
            };
            if !in_raw_head {
                if text.trim().is_empty() {
                    return;
                }
                self.ensure_body();
            }
        }
        let parent = self.current();
        // merge with previous text node
        if let Some(&last) = self.dom.children(parent).last() {
            if let NodeData::Text(t) = &mut self.dom.nodes[last].data {
                t.push_str(&text);
                return;
            }
        }
        let t = self.dom.create(NodeData::Text(text));
        self.dom.append(parent, t);
    }
}

pub fn parse(html: &str) -> Dom {
    let tokens = Tokenizer { src: html, pos: 0 }.tokenize();
    let mut tb = TreeBuilder { dom: Dom::new(), stack: vec![], html: None, head: None, body: None };
    for tok in tokens {
        match tok {
            Token::Doctype => {}
            Token::Comment(c) => {
                let parent = tb.current();
                let n = tb.dom.create(NodeData::Comment(c));
                tb.dom.append(parent, n);
            }
            Token::Start { tag, attrs, self_closing } => tb.start(tag, attrs, self_closing),
            Token::End(tag) => tb.end(&tag),
            Token::Text(t) => tb.text(t),
        }
    }
    tb.ensure_body();
    tb.dom
}

/// Parse an HTML fragment (for innerHTML) and return the nodes as children of a
/// temporary container inside `dom`. Returns the ids of the top-level nodes.
pub fn parse_fragment(dom: &mut Dom, html: &str) -> Vec<NodeId> {
    let parsed = parse(html);
    let body = match parsed.find_by_tag("body") {
        Some(b) => b,
        None => return vec![],
    };
    // head-only elements (e.g. <style>) land in <head>; include them too.
    let mut sources = vec![];
    if let Some(head) = parsed.find_by_tag("head") {
        sources.extend(parsed.children(head).iter().copied());
    }
    sources.extend(parsed.children(body).iter().copied());
    let mut out = vec![];
    for s in sources {
        out.push(copy_subtree(&parsed, s, dom));
    }
    out
}

fn copy_subtree(src: &Dom, id: NodeId, dst: &mut Dom) -> NodeId {
    let new = dst.create(src.nodes[id].data.clone());
    for &c in src.children(id) {
        let nc = copy_subtree(src, c, dst);
        dst.append(new, nc);
    }
    new
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_implicit_structure() {
        let dom = parse("<title>T</title><p>Hi <b>there</b>");
        assert!(dom.find_by_tag("html").is_some());
        assert!(dom.find_by_tag("head").is_some());
        let body = dom.find_by_tag("body").unwrap();
        assert_eq!(dom.text_content(body), "Hi there");
        assert_eq!(dom.text_content(dom.find_by_tag("title").unwrap()), "T");
    }

    #[test]
    fn implied_end_tags() {
        let dom = parse("<ul><li>a<li>b</ul><p>x<p>y");
        assert_eq!(dom.find_all_by_tag("li").len(), 2);
        assert_eq!(dom.find_all_by_tag("p").len(), 2);
        let ul = dom.find_by_tag("ul").unwrap();
        assert_eq!(dom.children(ul).len(), 2);
    }

    #[test]
    fn entities_and_attrs() {
        let dom = parse("<a href='/x?a=1&amp;b=2' data-k=v disabled>&lt;&#65;&copy;</a>");
        let a = dom.find_by_tag("a").unwrap();
        let e = dom.element(a).unwrap();
        assert_eq!(e.attr("href"), Some("/x?a=1&b=2"));
        assert_eq!(e.attr("data-k"), Some("v"));
        assert_eq!(e.attr("disabled"), Some(""));
        assert_eq!(dom.text_content(a), "<A©");
    }

    #[test]
    fn nesting_depth_is_limited() {
        let dom = parse(&format!("{}deep", "<div>".repeat(50_000)));
        let depth = |mut n: NodeId| std::iter::from_fn(|| dom.parent(n).inspect(|&p| n = p)).count();
        assert_eq!(dom.find_all_by_tag("div").len(), 50_000);
        assert!(dom.descendants(DOCUMENT).into_iter().all(|n| depth(n) <= MAX_DEPTH + 1));
        assert!(dom.text_content(DOCUMENT).contains("deep"));
    }

    #[test]
    fn script_is_raw_text() {
        let dom = parse("<script>if (a < b && c > d) {}</script><p>ok");
        let s = dom.find_by_tag("script").unwrap();
        assert_eq!(dom.text_content(s), "if (a < b && c > d) {}");
        assert_eq!(dom.find_all_by_tag("p").len(), 1);
    }
}
