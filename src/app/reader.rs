//! Reader mode: heuristic main-content extraction.

use crate::dom::{Dom, NodeData, NodeId};

fn text_len(dom: &Dom, n: NodeId) -> usize {
    dom.text_content(n).split_whitespace().map(|w| w.len() + 1).sum()
}

fn is_noise(dom: &Dom, n: NodeId) -> bool {
    let Some(el) = dom.element(n) else { return false };
    if matches!(el.tag.as_str(), "nav" | "footer" | "aside" | "form" | "script" | "style" | "noscript" | "iframe" | "header" | "button" | "svg") {
        return true;
    }
    let sig = format!("{} {}", el.attr("class").unwrap_or(""), el.id().unwrap_or("")).to_ascii_lowercase();
    ["comment", "sidebar", "footer", "nav", "menu", "advert", "promo", "share", "social", "cookie", "popup", "related"].iter().any(|k| sig.contains(k))
}

fn score(dom: &Dom, n: NodeId) -> f32 {
    let mut s = 0.0;
    for &c in dom.children(n) {
        if dom.tag(c) == Some("p") {
            let t = dom.text_content(c);
            let len = t.trim().len();
            if len > 25 {
                s += 1.0 + (len as f32 / 100.0).min(3.0) + t.matches(',').count() as f32 * 0.3;
            }
        }
    }
    let total = text_len(dom, n).max(1) as f32;
    let link_text: usize = dom.descendants(n).iter().filter(|&&d| dom.tag(d) == Some("a")).map(|&a| text_len(dom, a)).sum();
    let density = link_text as f32 / total;
    s * (1.0 - density.min(0.9))
}

fn clean_serialize(dom: &Dom, n: NodeId, out: &mut String) {
    match &dom.nodes[n].data {
        NodeData::Text(t) => out.push_str(&t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")),
        NodeData::Element(e) => {
            if is_noise(dom, n) {
                return;
            }
            let keep_attr = |k: &str| match (e.tag.as_str(), k) {
                ("a", "href") | ("img", "src") | ("img", "alt") => true,
                _ => false,
            };
            out.push('<');
            out.push_str(&e.tag);
            for (k, v) in &e.attrs {
                if keep_attr(k) {
                    out.push_str(&format!(" {}=\"{}\"", k, v.replace('"', "&quot;")));
                }
            }
            out.push('>');
            if !crate::html::is_void(&e.tag) {
                for &c in dom.children(n) {
                    clean_serialize(dom, c, out);
                }
                out.push_str(&format!("</{}>", e.tag));
            }
        }
        _ => {}
    }
}

pub struct Article {
    pub title: String,
    pub html: String,
}

pub fn extract(dom: &Dom) -> Option<Article> {
    let title = dom
        .find_by_tag("h1")
        .map(|h| dom.text_content(h).trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(|| dom.find_by_tag("title").map(|t| dom.text_content(t).trim().to_string()))
        .unwrap_or_default();
    let mut best: Option<(f32, NodeId)> = None;
    for n in dom.descendants(0) {
        if dom.element(n).is_none() || is_noise(dom, n) {
            continue;
        }
        if matches!(dom.tag(n), Some("html" | "head" | "script" | "style")) {
            continue;
        }
        let mut sc = score(dom, n);
        if matches!(dom.tag(n), Some("article" | "main")) {
            sc *= 1.5;
        }
        if sc > best.map_or(0.0, |b| b.0) {
            best = Some((sc, n));
        }
    }
    let (_, node) = best?;
    let mut body = String::new();
    for &c in dom.children(node) {
        clean_serialize(dom, c, &mut body);
    }
    // drop a leading <h1> that repeats the title (the template adds its own)
    let esc_title = title.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let lead = format!("<h1>{}</h1>", esc_title);
    if let Some(rest) = body.trim_start().strip_prefix(&lead) {
        body = rest.to_string();
    }
    Some(Article { title, html: body })
}

pub const READER_CSS: &str = "body{background:#f6f1e7;color:#222;font-family:serif;margin:0}main{max-width:640px;margin:40px auto;padding:0 20px;font-size:19px;line-height:1.6}h1{font-size:34px;line-height:1.2}img{max-width:100%}a{color:#0b5cad}blockquote{border-left:3px solid #bbb;margin-left:0;padding-left:16px;color:#555}pre{background:#eee;padding:10px;white-space:pre-wrap}";

pub fn render_page(a: &Article) -> String {
    format!("<!doctype html><html><head><title>{t}</title><style>{css}</style></head><body><main><h1>{t}</h1>{b}</main></body></html>", t = a.title.replace('<', "&lt;"), css = READER_CSS, b = a.html)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_article_not_chrome() {
        let html = "<body><nav><a href=/>Home</a><a href=/x>Other</a></nav><div class=content><h1>Title</h1><p>This is the first long paragraph of the article, with commas, and plenty of words.</p><p>Second paragraph that is also quite long, so it should score well for sure.</p></div><div class=sidebar><p>Buy our stuff now and also this and that and the other thing please.</p></div></body>";
        let dom = crate::html::parse(html);
        let a = extract(&dom).unwrap();
        assert!(a.html.contains("first long paragraph"));
        assert!(!a.html.contains("Buy our stuff"));
        assert_eq!(a.title, "Title");
    }
}
