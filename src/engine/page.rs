//! Page pipeline: load -> parse -> styles -> layout -> paint.

use std::sync::Arc;
use std::collections::HashMap;
use std::rc::Rc;

use url::Url;

use crate::css::{self, Stylesheet};
use crate::dom::{Dom, NodeData, NodeId};
use crate::font::FontSystem;
use crate::layout::{self, Image, Resources};
use crate::paint::{self, Canvas};
use crate::style::{self, StyleCtx};
use crate::{html, net};

/// Screens of pixels kept around the scroll position of a windowed page.
pub const WINDOW_SCREENS: u32 = 3;
const MAX_WINDOWED_HEIGHT: u32 = 4_000_000;

impl Rendered {
    /// Make sure the rows `scroll..scroll + view` are in `canvas`.
    pub fn show(&mut self, fonts: &FontSystem, scroll: u32, view: u32) {
        let Some(list) = &self.list else { return };
        let end = (scroll + view).min(self.height);
        if scroll >= self.top && end <= self.top + self.canvas.h {
            return;
        }
        let rows = view.saturating_mul(WINDOW_SCREENS).min(self.height);
        self.top = scroll.saturating_sub(view).min(self.height - rows);
        self.canvas = list.paint(fonts, self.canvas.w, self.top, rows);
    }
}

#[derive(Clone, Copy)]
pub struct RenderOptions {
    pub width: u32,
    pub height: u32,
    pub full_page: bool,
    /// Paint only a band of the page and keep a display list for the rest.
    pub windowed: bool,
    pub dump_layout: bool,
    pub dump_dom: bool,
    /// Device pixels per CSS pixel (DPI scale); `width`/`height` are in device pixels.
    pub zoom: f32,
    /// The user's per-site zoom factor (already included in `zoom`); kept so a wide
    /// `<meta viewport>` can be fitted and still respond to pinch/menu zoom.
    pub site_zoom: f32,
    /// Where the page is scrolled (device px): a windowed page paints the band around it.
    pub scroll: u32,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions { width: 1024, height: 768, full_page: true, windowed: false, dump_layout: false, dump_dom: false, zoom: 1.0, site_zoom: 1.0, scroll: 0 }
    }
}

pub struct Rendered {
    /// Animation and transition state, shared with the page's script context.
    pub anim: crate::anim::SharedAnim,
    /// Something is still animating: render another frame soon.
    pub animating: bool,
    /// Script-free animated pages keep their DOM so frames can be re-rendered without reloading.
    pub frame_dom: Option<Arc<Dom>>,
    /// When the page's scripts next want to run.
    pub next_timer: Option<std::time::Instant>,
    /// The whole page, or for a windowed render the rows from `top`.
    pub canvas: Canvas,
    pub top: u32,
    /// Height of the whole page.
    pub height: u32,
    pub list: Option<paint::DisplayList>,
    pub title: String,
    pub log: Vec<String>,
    pub layout_dump: String,
    pub dom_html: String,
    pub links: Vec<LinkRect>,
    pub words: Vec<WordRect>,
    /// Element boxes in paint order (later = on top), for hit-testing clicks against the DOM.
    pub nodes: Vec<NodeRect>,
    /// Document URL, needed to resolve form actions after the page changes itself.
    pub base: String,
    /// Live script context, if the page has scripts.
    pub js: Option<crate::js::JsHandle>,
}

#[derive(Clone, Debug)]
pub struct NodeRect {
    pub node: NodeId,
    pub rect: layout::Rect,
    /// A text-like `<input>`: tapping it should open the keyboard.
    pub editable: bool,
    /// Current `value` of an editable input (empty otherwise).
    pub value: String,
}

impl Rendered {
    /// Deepest element under a document-space point.
    pub fn node_at(&self, x: f32, y: f32) -> Option<NodeRect> {
        self.nodes.iter().rev().find(|n| x >= n.rect.x && x < n.rect.x + n.rect.w && y >= n.rect.y && y < n.rect.y + n.rect.h).cloned()
    }
}

#[derive(Clone, Debug)]
pub struct LinkRect {
    pub rect: layout::Rect,
    pub href: String,
}

#[derive(Clone, Debug)]
pub struct WordRect {
    pub rect: layout::Rect,
    pub text: String,
}

fn link_for(dom: &Dom, node: NodeId, base: &Url) -> Option<String> {
    let mut cur = Some(node);
    while let Some(n) = cur {
        if let Some(el) = dom.element(n) {
            if el.tag == "a" {
                if let Some(h) = el.attr("href") {
                    let h = h.trim();
                    if h.is_empty() || h.to_ascii_lowercase().starts_with("javascript:") {
                        return None;
                    }
                    return base.join(h).ok().map(|u| u.to_string());
                }
            }
        }
        cur = dom.parent(n);
    }
    None
}

fn is_editable(dom: &Dom, n: NodeId) -> bool {
    match dom.element(n) {
        Some(el) if el.tag == "input" => matches!(el.attr("type").unwrap_or("text").to_ascii_lowercase().as_str(), "text" | "search" | "email" | "url" | "password" | "number" | "tel"),
        _ => false,
    }
}

fn field_value(dom: &Dom, n: NodeId) -> String {
    if is_editable(dom, n) { dom.element(n).and_then(|e| e.attr("value")).unwrap_or("").to_string() } else { String::new() }
}

fn collect_nodes(dom: &Dom, b: &layout::LayoutBox, out: &mut Vec<NodeRect>) {
    if let Some(n) = b.node {
        if dom.element(n).is_some() && b.border_rect.w > 0.0 && b.border_rect.h > 0.0 {
            out.push(NodeRect { node: n, rect: b.border_rect, editable: is_editable(dom, n), value: field_value(dom, n) });
        }
    }
    for l in &b.lines {
        for f in &l.frags {
            match f {
                layout::Frag::Text(t) => {
                    let el = t.node.and_then(|n| if dom.element(n).is_some() { Some(n) } else { dom.parent(n) });
                    if let Some(n) = el {
                        out.push(NodeRect { node: n, rect: layout::Rect { x: t.x, y: l.y, w: t.width, h: l.height }, editable: is_editable(dom, n), value: field_value(dom, n) });
                    }
                }
                layout::Frag::Atomic(ab) => collect_nodes(dom, ab, out),
            }
        }
    }
    for c in b.children.iter().chain(b.abs_children.iter()) {
        collect_nodes(dom, c, out);
    }
}

fn collect_hits(dom: &Dom, base: &Url, b: &layout::LayoutBox, links: &mut Vec<LinkRect>, words: &mut Vec<WordRect>) {
    // a link laid out as a box (a row, a tile) is clickable all over, not only on its text.
    // Pushed before the children, so anything more specific inside still wins.
    if let Some(n) = b.node.filter(|&n| dom.tag(n) == Some("a")) {
        if let Some(h) = link_for(dom, n, base) {
            links.push(LinkRect { rect: b.border_rect, href: h });
        }
    }
    if b.replaced != layout::Replaced::No {
        if let Some(h) = b.node.and_then(|n| link_for(dom, n, base)) {
            links.push(LinkRect { rect: b.border_rect, href: h });
        }
    }
    for l in &b.lines {
        for f in &l.frags {
            match f {
                layout::Frag::Text(t) => {
                    if t.text.trim().is_empty() {
                        continue;
                    }
                    let rect = layout::Rect { x: t.x, y: l.y, w: t.width, h: l.height };
                    words.push(WordRect { rect, text: t.text.clone() });
                    if let Some(h) = t.node.and_then(|n| link_for(dom, n, base)) {
                        links.push(LinkRect { rect, href: h });
                    }
                }
                layout::Frag::Atomic(ab) => collect_hits(dom, base, ab, links, words),
            }
        }
    }
    for c in b.children.iter().chain(b.abs_children.iter()) {
        collect_hits(dom, base, c, links, words);
    }
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    let t = String::from_utf8_lossy(head);
    let t = t.trim_start_matches('\u{feff}').trim_start();
    t.starts_with("<svg") || ((t.starts_with("<?xml") || t.starts_with("<!--") || t.starts_with("<!DOCTYPE svg")) && t.contains("<svg"))
}

/// Rasterise an SVG at its intrinsic size (icons, logos). Text inside SVGs is not supported.
fn decode_svg(bytes: &[u8]) -> Option<Arc<Image>> {
    use resvg::{tiny_skia, usvg};
    // usvg reads `<image href="/path">` from disk by default; an SVG from the web must not.
    let mut resolvers = usvg::Resolvers::default();
    resolvers.image_href.resolve_string = Box::new(|_, _, _| None);
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default(), &resolvers).ok()?;
    let size = tree.size();
    let (w, h) = (size.width().ceil().max(1.0) as u32, size.height().ceil().max(1.0) as u32);
    if w > 4096 || h > 4096 {
        return None;
    }
    let mut pm = tiny_skia::Pixmap::new(w, h)?;
    resvg::render(&tree, tiny_skia::Transform::default(), &mut pm.as_mut());
    let mut rgba = pm.take();
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32; // tiny-skia is premultiplied; the canvas wants straight alpha
        if a > 0 && a < 255 {
            for c in px.iter_mut().take(3) {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Some(Arc::new(Image { w, h, rgba }))
}

/// A CSS mask is an alpha stencil: keep the colour, take the alpha from the image.
fn tint(img: &Image, c: crate::css::Color) -> Arc<Image> {
    let mut rgba = img.rgba.clone();
    for px in rgba.chunks_exact_mut(4) {
        px[3] = ((px[3] as u32 * c.a as u32) / 255) as u8;
        px[0] = c.r;
        px[1] = c.g;
        px[2] = c.b;
    }
    Arc::new(Image { w: img.w, h: img.h, rgba })
}

pub(crate) fn decode_image(bytes: &[u8]) -> Option<Arc<Image>> {
    if looks_like_svg(bytes) {
        return decode_svg(bytes);
    }
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    Some(Arc::new(Image { w: img.width(), h: img.height(), rgba: img.into_raw() }))
}

pub(crate) fn collect_sheets(dom: &Dom, base: &Url, vp: (f32, f32), log: &mut Vec<String>) -> Vec<Stylesheet> {
    let mut sheets = vec![];
    for n in dom.descendants(0) {
        let Some(el) = dom.element(n) else { continue };
        if let Some(m) = el.attr("media") {
            if !css::media_matches(m, vp) {
                continue;
            }
        }
        match el.tag.as_str() {
            "style" => {
                let text = dom.text_content(n);
                load_sheet(&text, base, vp, 0, &mut sheets, log);
            }
            "link" if el.attr("rel").map_or(false, |r| r.to_ascii_lowercase().split_whitespace().any(|x| x == "stylesheet")) => {
                if let Some(href) = el.attr("href") {
                    match base.join(href).map_err(|e| e.to_string()).and_then(|u| net::fetch_text_for(base, &u).map(|t| (u, t))) {
                        Ok((u, text)) => load_sheet(&text, &u, vp, 0, &mut sheets, log),
                        Err(e) => log.push(format!("stylesheet failed: {}", e)),
                    }
                }
            }
            _ => {}
        }
    }
    sheets
}

fn load_sheet(text: &str, base: &Url, vp: (f32, f32), depth: u32, out: &mut Vec<Stylesheet>, log: &mut Vec<String>) {
    let sheet = Stylesheet::parse(text, vp);
    if depth < 3 {
        for imp in &sheet.imports {
            match base.join(imp).map_err(|e| e.to_string()).and_then(|u| net::fetch_text_for(base, &u).map(|t| (u, t))) {
                Ok((u, t)) => load_sheet(&t, &u, vp, depth + 1, out, log),
                Err(e) => log.push(format!("@import failed: {}", e)),
            }
        }
    }
    out.push(sheet);
}

/// Decode a CSS `content:` value into text. `None` means "no generated box".
fn pseudo_content(v: &str, dom: &Dom, n: NodeId) -> Option<String> {
    let t = v.trim();
    let tl = t.to_ascii_lowercase();
    if tl == "none" || tl == "normal" || t.is_empty() {
        return None;
    }
    let mut out = String::new();
    let cs: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '"' || c == '\'' {
            let q = c;
            i += 1;
            while i < cs.len() && cs[i] != q {
                if cs[i] == '\\' && i + 1 < cs.len() {
                    i += 1;
                    if cs[i].is_ascii_hexdigit() {
                        let mut hex = String::new();
                        while i < cs.len() && cs[i].is_ascii_hexdigit() && hex.len() < 6 {
                            hex.push(cs[i]);
                            i += 1;
                        }
                        if i < cs.len() && cs[i] == ' ' {
                            i += 1;
                        }
                        if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                            out.push(if ch == '\n' { ' ' } else { ch });
                        }
                        continue;
                    }
                    out.push(cs[i]);
                } else {
                    out.push(cs[i]);
                }
                i += 1;
            }
            i += 1;
        } else if tl[..].get(char_pos(&cs, i)..).map_or(false, |r| r.starts_with("attr(")) {
            let rest: String = cs[i + 5..].iter().collect();
            if let Some(end) = rest.find(')') {
                let name = rest[..end].trim();
                if let Some(v) = dom.element(n).and_then(|e| e.attr(name)) {
                    out.push_str(v);
                }
                i += 5 + end + 1;
            } else {
                break;
            }
        } else if tl[..].get(char_pos(&cs, i)..).map_or(false, |r| r.starts_with("open-quote")) {
            out.push('\u{201c}');
            i += 10;
        } else if tl[..].get(char_pos(&cs, i)..).map_or(false, |r| r.starts_with("close-quote")) {
            out.push('\u{201d}');
            i += 11;
        } else {
            i += 1;
        }
    }
    Some(out)
}

fn char_pos(cs: &[char], i: usize) -> usize {
    cs[..i].iter().map(|c| c.len_utf8()).sum()
}

/// `::before` / `::after` become real inline boxes so they lay out and paint like any content.
fn inject_pseudo_elements(dom: &mut Dom, sheets: &[Stylesheet]) {
    let mut rules: Vec<(&str, &css::Selector, &Vec<css::Declaration>)> = vec![];
    for sh in sheets {
        for r in &sh.rules {
            for sel in &r.selectors {
                if let Some(pe) = &sel.pseudo_element {
                    if pe == "before" || pe == "after" {
                        rules.push((pe.as_str(), sel, &r.declarations));
                    }
                }
            }
        }
    }
    if rules.is_empty() {
        return;
    }
    for n in dom.descendants(0) {
        if dom.element(n).is_none() || matches!(dom.tag(n), Some("script" | "style" | "head" | "html" | "title" | "meta" | "link" | "br" | "img" | "input")) {
            continue;
        }
        for kind in ["before", "after"] {
            let mut decls: Vec<(String, String)> = vec![];
            let mut content: Option<String> = None;
            for (pe, sel, ds) in &rules {
                if *pe == kind && css::matches_selector(dom, n, sel) {
                    for d in ds.iter() {
                        if d.name == "content" {
                            content = Some(d.value.clone());
                        } else {
                            decls.retain(|x| x.0 != d.name);
                            decls.push((d.name.clone(), d.value.clone()));
                        }
                    }
                }
            }
            let Some(text) = content.and_then(|c| pseudo_content(&c, dom, n)) else { continue };
            let span = dom.create_element("span");
            let style = decls.iter().map(|(k, v)| format!("{}:{}", k, v)).collect::<Vec<_>>().join(";");
            if let Some(el) = dom.element_mut(span) {
                el.set_attr("style", &style);
                el.set_attr("data-mimi-pseudo", kind);
            }
            if !text.is_empty() {
                let t = dom.create_text(&text);
                dom.append(span, t);
            }
            if kind == "before" {
                let first = dom.children(n).first().copied();
                dom.insert_before(n, span, first);
            } else {
                dom.append(n, span);
            }
        }
    }
}

/// Add synthetic text children for form controls so they render their value.
fn prepare_for_layout(dom: &mut Dom) {
    let ids: Vec<NodeId> = dom.descendants(0);
    for n in ids {
        let Some(el) = dom.element(n) else { continue };
        if el.tag != "input" {
            continue;
        }
        let ty = el.attr("type").unwrap_or("text").to_ascii_lowercase();
        let text = match ty.as_str() {
            "submit" | "button" | "reset" => el.attr("value").unwrap_or(if ty == "submit" { "Submit" } else { "" }).to_string(),
            "checkbox" | "radio" | "hidden" | "image" | "file" => continue,
            "password" => "•".repeat(el.attr("value").map_or(0, |v| v.chars().count())),
            _ => el.attr("value").filter(|v| !v.is_empty()).or(el.attr("placeholder")).unwrap_or("").to_string(),
        };
        let t = dom.create_text(&text);
        dom.append(n, t);
        if matches!(ty.as_str(), "text" | "search" | "email" | "url" | "password" | "number" | "tel") {
            let el = dom.element_mut(n).unwrap();
            if el.attr("style").is_none() {
                el.set_attr("style", "width:170px;text-align:left");
            }
        }
    }
}

/// Pages that ask for a fixed wide layout (`<meta name=viewport content="width=1000">`) are laid
/// out at that width and scaled down to fit the screen, like mobile browsers do.
fn fit_viewport_meta(dom: &Dom, opts: &mut RenderOptions) {
    for n in dom.find_all_by_tag("meta") {
        let Some(el) = dom.element(n) else { continue };
        if !el.attr("name").map_or(false, |v| v.eq_ignore_ascii_case("viewport")) {
            continue;
        }
        let content = el.attr("content").unwrap_or("").to_ascii_lowercase();
        for part in content.split(|c| c == ',' || c == ';') {
            if let Some(v) = part.trim().strip_prefix("width") {
                let v = v.trim().trim_start_matches('=').trim();
                if let Ok(w) = v.parse::<f32>() {
                    let css_w = opts.width as f32 / opts.zoom;
                    if w >= 320.0 && w > css_w * 1.05 {
                        opts.zoom = opts.width as f32 / w * opts.site_zoom;
                    }
                }
            }
        }
        break;
    }
}

pub fn render_html(html_src: &str, base: &Url, opts: RenderOptions, fonts: &FontSystem) -> Rendered {
    let mut opts = opts;
    let mut log = vec![];
    let dom0 = html::parse(html_src);
    fit_viewport_meta(&dom0, &mut opts);
    style::set_zoom(opts.zoom);
    let z = style::zoom();
    let vp = (opts.width as f32 / z, opts.height as f32 / z);
    let anim = crate::anim::shared();
    let (res, js) = crate::js::start_session(dom0, base, vp, anim.clone());
    log.extend(res.log);
    let dom0 = res.dom;
    let title = dom0.find_by_tag("title").map(|t| dom0.text_content(t).trim().to_string()).unwrap_or_default();
    let spare = js.is_none().then(|| Arc::new(dom0.clone()));
    let key = layout_key(&anim, spare.as_ref().map_or(res.rev, |d| Arc::as_ptr(d) as usize as u64));
    let mut r = render_dom(dom0, base, opts, fonts, title, log, &anim, Some(key), &res.canvases);
    r.js = js;
    r.next_timer = res.next_timer;
    r.schedule_frames(spare);
    r
}

impl Rendered {
    /// While something animates the page wants a frame every ~16 ms (the app caps the rate).
    fn schedule_frames(&mut self, spare: Option<Arc<Dom>>) {
        if !self.animating {
            return;
        }
        if self.js.is_none() {
            self.frame_dom = spare;
        }
        let next = std::time::Instant::now() + std::time::Duration::from_millis(16);
        self.next_timer = Some(self.next_timer.map_or(next, |t| t.min(next)));
    }
}

/// Re-render a script-free page at the next animation frame.
/// Re-render a script-free page at the next animation frame, at wall-clock page time.
pub fn render_frame(dom: &Arc<Dom>, base: &str, prev_log: Vec<String>, opts: RenderOptions, fonts: &FontSystem, anim: crate::anim::SharedAnim) -> Rendered {
    let now = crate::anim::lock(&anim).wall_ms();
    render_frame_at(dom, base, prev_log, opts, fonts, anim, now)
}

/// As `render_frame`, with the page time given by the caller (tests use this to be deterministic).
pub fn render_frame_at(dom: &Arc<Dom>, base: &str, prev_log: Vec<String>, opts: RenderOptions, fonts: &FontSystem, anim: crate::anim::SharedAnim, now_ms: f64) -> Rendered {
    let base = Url::parse(base).unwrap_or_else(|_| Url::parse("about:blank").unwrap());
    crate::anim::lock(&anim).advance(now_ms);
    let title = dom.find_by_tag("title").map(|t| dom.text_content(t).trim().to_string()).unwrap_or_default();
    let key = layout_key(&anim, Arc::as_ptr(dom) as usize as u64);
    let mut r = render_dom((**dom).clone(), &base, opts, fonts, title, prev_log, &anim, Some(key), &HashMap::new());
    r.schedule_frames(Some(dom.clone()));
    r
}

/// Identifies one version of a page's DOM for layout reuse: the animation state of the page plus a
/// revision counter (scripted pages) or the address of the immutable DOM (script-free pages).
pub fn layout_key(anim: &crate::anim::SharedAnim, rev: u64) -> u64 {
    (Arc::as_ptr(anim) as usize as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ rev
}

type LayoutSig = (u32, u32, u32, bool, bool, u32, u32);

/// The last layout of a few pages, so frames that only change opacity or transform skip layout.
struct CachedLayout {
    key: u64,
    sig: LayoutSig,
    root: layout::LayoutBox,
    touched: Vec<NodeId>,
}

/// What an animating page last painted (display list, bitmap, top row), keyed by its animation state,
/// so the next frame can repaint only the rows whose items changed, whether or not layout was reused.
struct PaintedFrame {
    page: u64,
    list: paint::DisplayList,
    canvas: Canvas,
    top: u32,
}

#[cfg(test)]
thread_local! {
    static REUSES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static BAND_REPAINTS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

thread_local! {
    static PAINTS: std::cell::RefCell<Vec<PaintedFrame>> = const { std::cell::RefCell::new(Vec::new()) };
    static LAYOUTS: std::cell::RefCell<Vec<CachedLayout>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Give boxes (and text sharing their style) the freshly animated styles. False when some node has no
/// box of its own (an inline element), in which case the layout cannot be patched.
fn patch_styles(b: &mut layout::LayoutBox, map: &HashMap<NodeId, Rc<style::ComputedStyle>>, found: &mut usize) {
    if let Some(new) = b.node.and_then(|n| map.get(&n)) {
        *found += 1;
        let old = b.style.clone();
        for l in &mut b.lines {
            for f in &mut l.frags {
                if let layout::Frag::Text(t) = f {
                    if Rc::ptr_eq(&t.style, &old) {
                        t.style = new.clone();
                    }
                }
            }
        }
        for c in &mut b.children {
            if c.host_style.as_ref().is_some_and(|h| Rc::ptr_eq(h, &old)) {
                c.host_style = Some(new.clone());
            }
        }
        if b.host_style.as_ref().is_some_and(|h| Rc::ptr_eq(h, &old)) {
            b.host_style = Some(new.clone());
        }
        b.style = new.clone();
    }
    for c in b.children.iter_mut().chain(b.abs_children.iter_mut()) {
        patch_styles(c, map, found);
    }
    for l in &mut b.lines {
        for f in &mut l.frags {
            if let layout::Frag::Atomic(ab) = f {
                patch_styles(ab, map, found);
            }
        }
    }
}

pub fn render_dom(mut dom: Dom, base: &Url, opts: RenderOptions, fonts: &FontSystem, title: String, mut log: Vec<String>, anim: &crate::anim::SharedAnim, key: Option<u64>, canvases: &HashMap<NodeId, Arc<Image>>) -> Rendered {
    let mut opts = opts;
    let t0 = std::time::Instant::now();
    let mut last = t0;
    let mut lap = |n: &str| { if std::env::var_os("MIMESIS_TRACE").is_some() { eprintln!("  {:>10} {:>6.1}ms", n, last.elapsed().as_secs_f64()*1e3); } last = std::time::Instant::now(); };
    fit_viewport_meta(&dom, &mut opts);
    let dom_html = if opts.dump_dom { dom.serialize(0, true) } else { String::new() };
    style::set_zoom(opts.zoom);
    let z = style::zoom();
    let css_vp = (opts.width as f32 / z, opts.height as f32 / z);
    let vp = (opts.width as f32, opts.height as f32);
    lap("sheets");
    let author = collect_sheets(&dom, base, css_vp, &mut log);
    lap("pseudo");
    inject_pseudo_elements(&mut dom, &author);
    prepare_for_layout(&mut dom);
    lap("prepare");
    let ua = Stylesheet::parse(style::UA_CSS, css_vp);
    lap("ua");
    let mut styles = style::compute_styles(&dom, &ua, &author, StyleCtx { viewport_w: vp.0, viewport_h: vp.1 });
    let (animating, applied) = {
        let mut a = crate::anim::lock(anim);
        let now = a.now;
        a.flush(&dom, &styles, &author, now);
        let applied = a.apply(&dom, &mut styles, &author);
        (a.active, applied)
    };

    lap("style+anim");
    let sig: LayoutSig = (opts.width, opts.height, opts.zoom.to_bits(), opts.windowed, opts.full_page, vp.0.to_bits(), vp.1.to_bits());
    // Frames that only animate opacity/transform/colours keep the previous layout and swap in styles.
    let mut reused: Option<layout::LayoutBox> = None;
    if let (Some(k), false) = (key, applied.layout) {
        let hit = LAYOUTS.with(|c| {
            let mut c = c.borrow_mut();
            c.iter().position(|e| e.key == k && e.sig == sig).map(|i| c.remove(i))
        });
        if let Some(mut e) = hit {
            let map: HashMap<NodeId, Rc<style::ComputedStyle>> = e.touched.iter().chain(applied.nodes.iter()).filter_map(|&n| styles.get(n).map(|s| (n, Rc::new(s.clone())))).collect();
            let mut found = 0;
            patch_styles(&mut e.root, &map, &mut found);
            if found == map.len() {
                reused = Some(e.root);
            }
        }
    }
    #[cfg(test)]
    if reused.is_some() {
        REUSES.with(|r| r.set(r.get() + 1));
    }
    let was_reused = reused.is_some();
    let root = if let Some(r) = reused {
        Some(r)
    } else {
    // images
    let mut res = Resources::default();
    // bitmaps scripts have drawn on <canvas> elements
    res.node_images.extend(canvases.iter().map(|(n, i)| (*n, i.clone())));
    let mut cache: HashMap<String, Option<Arc<Image>>> = HashMap::new();
    let mut fetched = 0;
    let mut get = |src: &str, log: &mut Vec<String>| -> Option<Arc<Image>> {
        let u = base.join(src).ok()?;
        if let Some(c) = cache.get(u.as_str()) {
            return c.clone();
        }
        if fetched >= 60 {
            return None;
        }
        fetched += 1;
        let img = match net::fetch_for(base, &u) {
            Ok(r) => decode_image(&r.bytes),
            Err(e) => {
                log.push(format!("image failed: {}", e));
                None
            }
        };
        cache.insert(u.to_string(), img.clone());
        img
    };
    for n in dom.descendants(0) {
        if let Some(el) = dom.element(n) {
            if el.tag == "img" {
                if let Some(src) = el.attr("src") {
                    if let Some(i) = get(src, &mut log) {
                        res.node_images.insert(n, i);
                    }
                }
            }
            if let Some(s) = styles.get(n) {
                if let Some(bg) = &s.background_image {
                    if let Some(i) = get(bg, &mut log) {
                        res.bg_images.insert(n, i);
                    }
                }
                if let Some(m) = &s.mask_image {
                    // icon fonts of modern sites: a coloured box with a mask cut-out
                    let colour = if s.background_color.a > 0 { s.background_color } else { s.color };
                    if let Some(i) = get(m, &mut log) {
                        res.bg_images.insert(n, tint(&i, colour));
                    }
                }
            }
        }
        let _ = matches!(dom.nodes[n].data, NodeData::Text(_));
    }

    lap("images");
    layout::layout_document(&dom, &styles, fonts, &res, vp.0, vp.1)
    };
    let _ = was_reused;
    let bg = layout::canvas_background(&dom, &styles);
    let (w, h) = match &root {
        Some(r) => {
            let dh = paint::document_height(r).ceil().max(1.0);
            // A windowed page has no bitmap limit; a single full bitmap stops at 16384 rows.
            let cap = if opts.windowed { MAX_WINDOWED_HEIGHT } else { 16384 };
            (opts.width, if opts.full_page { (dh as u32).max(opts.height).min(cap) } else { opts.height })
        }
        None => (opts.width, opts.height),
    };
    let layout_dump = match (&root, opts.dump_layout) {
        (Some(r), true) => crate::inspect::dump_layout(&dom, r),
        _ => String::new(),
    };
    lap("layout");
    let list = root.as_ref().map(|r| paint::DisplayList::new(r, fonts, bg));
    let first = if opts.windowed { h.min(opts.height.saturating_mul(WINDOW_SCREENS)) } else { h };
    // a windowed page paints the band around the scroll position, as `show` would
    let top = if opts.windowed { opts.scroll.saturating_sub(opts.height).min(h.saturating_sub(first)) } else { 0 };
    let page_id = Arc::as_ptr(anim) as usize as u64;
    let prev_paint = PAINTS.with(|p| {
        let mut p = p.borrow_mut();
        p.iter().position(|e| e.page == page_id).map(|i| p.remove(i))
    });
    let canvas = match &list {
        Some(l) => match prev_paint {
            // same window as the last frame: only the rows whose items changed need painting
            Some(PaintedFrame { list: old, canvas: mut c, top: t, .. }) if t == top && c.w == w && c.h == first && l.dirty_bands(&old).is_some() => {
                #[cfg(test)]
                BAND_REPAINTS.with(|r| r.set(r.get() + 1));
                for (y0, y1) in l.dirty_bands(&old).unwrap_or_default() {
                    l.repaint_band(fonts, &mut c, top, y0, y1);
                }
                c
            }
            other => {
                if std::env::var_os("MIMESIS_TRACE").is_some() {
                    match &other {
                        None => eprintln!("  full paint: no previous paint (reused layout: {was_reused})"),
                        Some(PaintedFrame { list: old, canvas: c, top: t, .. }) => eprintln!("  full paint: window {t}/{top} size {}x{} vs {w}x{first}, items {} vs {} bg_eq {}", c.w, c.h, old.len(), l.len(), old.bg == l.bg),
                    }
                }
                l.paint(fonts, w, top, first)
            }
        },
        None => Canvas::new(w, first, bg),
    };
    if animating && opts.windowed {
        if let Some(l) = &list {
            PAINTS.with(|p| {
                let mut p = p.borrow_mut();
                p.push(PaintedFrame { page: page_id, list: l.clone(), canvas: canvas.clone(), top });
                if p.len() > 4 {
                    p.remove(0);
                }
            });
        }
    }
    lap("paint");
    let (mut links, mut words, mut nodes) = (vec![], vec![], vec![]);
    if let Some(r) = &root {
        collect_hits(&dom, base, r, &mut links, &mut words);
        collect_nodes(&dom, r, &mut nodes);
    }
    if let (Some(k), Some(root)) = (key, root) {
        LAYOUTS.with(|c| {
            let mut c = c.borrow_mut();
            c.push(CachedLayout { key: k, sig, root, touched: applied.nodes.clone() });
            if c.len() > 4 {
                c.remove(0);
            }
        });
    }
    Rendered { canvas, top, height: h, list: list.filter(|_| opts.windowed), title, log, layout_dump, dom_html, links, words, nodes, base: base.to_string(), js: None, next_timer: None, anim: anim.clone(), animating, frame_dom: None }
}

// ---------------------------------------------------------------------------
// Target loading (shared by the CLI and the browser app)
// ---------------------------------------------------------------------------

pub struct Loaded {
    /// The URL as it should appear in the address bar.
    pub url: String,
    pub rendered: Rendered,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn message_page(title: &str, body: &str) -> String {
    format!("<!doctype html><html><head><title>{t}</title><style>body{{font-family:sans-serif;margin:0;background:#181819;color:#f0f0ec}}main{{max-width:640px;margin:80px auto;padding:0 24px}}h1{{font-size:26px}}a{{color:#e0b27c}}.box{{background:#242425;border:1px solid #48484a;border-radius:8px;padding:14px 18px}}</style></head><body><main><h1>{t}</h1><div class=box>{b}</div></main></body></html>", t = esc(title), b = body)
}

/// Resolve an address-bar string (URL, about:, view-source:, file path, calculation, search) and render it.
/// Errors become a rendered error page rather than a failure, so the app always has something to show.
pub fn load_target(target: &str, fonts: &FontSystem, opts: RenderOptions, reader_mode: bool) -> Loaded {
    use crate::omnibox::{self, Resolved};
    let target = target.trim();
    let blank = Url::parse("about:blank").unwrap();

    let (html, base, shown): (String, Url, String) = if crate::about::is_about(target) {
        match crate::about::page(target, Some(fonts)) {
            Some(p) => (p, blank, target.to_ascii_lowercase()),
            None => (message_page("Unknown page", &format!("{} is not an internal page.", esc(target))), blank, target.to_string()),
        }
    } else if let Some(rest) = target.strip_prefix("view-source:") {
        match Url::parse(rest).map_err(|e| e.to_string()).and_then(|u| net::fetch_text(&u).map(|t| (u, t))) {
            Ok((u, src)) => (format!("<!doctype html><html><head><title>view-source:{}</title></head><body style='margin:12px'><pre style='font-size:12px;white-space:pre-wrap'>{}</pre></body></html>", esc(u.as_str()), esc(&src)), u, target.to_string()),
            Err(e) => (message_page("This page can't be reached", &esc(&e)), blank, target.to_string()),
        }
    } else {
        match omnibox::resolve(target) {
            Resolved::Calc(v) => (message_page("Calculator", &format!("<b>{} = {}</b>", esc(target), esc(&v))), blank, target.to_string()),
            Resolved::Convert(v) => (message_page("Conversion", &format!("<b>{}</b>", esc(&v))), blank, target.to_string()),
            Resolved::Url(u) | Resolved::Search { url: u, .. } => {
                if crate::about::is_about(&u) || u.starts_with("view-source:") {
                    return load_target(&u, fonts, opts, reader_mode);
                }
                let cleaned = omnibox::clean_url(&u);
                match Url::parse(&cleaned).map_err(|e| e.to_string()).and_then(|url| net::fetch_document(&url)) {
                    Ok((url, text)) => (text, url.clone(), url.to_string()),
                    Err(e) => (message_page("This page can't be reached", &format!("{}<br><br>Check the address or your connection.", esc(&e))), blank, cleaned),
                }
            }
        }
    };
    let html = if reader_mode {
        let dom = html::parse(&html);
        match crate::reader::extract(&dom) {
            Some(a) => crate::reader::render_page(&a),
            None => html,
        }
    } else {
        html
    };
    let rendered = render_html(&html, &base, opts, fonts);
    Loaded { url: shown, rendered }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(html: &str, w: u32, zoom: f32) -> Rendered {
        let fonts = FontSystem::load_system().expect("fonts");
        let opts = RenderOptions { width: w, height: 600, zoom, ..RenderOptions::default() };
        render_html(html, &Url::parse("https://site.test/dir/page.html").unwrap(), opts, &fonts)
    }

    /// The page time the test set with `advance`: frames must not depend on how fast the test runs.
    fn page_now(r: &Rendered) -> f64 {
        crate::anim::lock(&r.anim).now
    }

    fn dark_at(r: &Rendered, x: u32, y: u32) -> u8 {
        255 - r.canvas.data[((y * r.canvas.w + x) * 4) as usize]
    }

    const FADE: &str = "<style>@keyframes f{from{opacity:0}to{opacity:1}} #b{width:100px;height:100px;background:#000;animation:f 1s linear infinite alternate}</style><div id=b></div>";

    #[test]
    fn script_free_animation_repaints_each_frame_without_reloading() {
        let fonts = FontSystem::load_system().expect("fonts");
        let base = Url::parse("https://site.test/").unwrap();
        let opts = RenderOptions { width: 300, height: 200, full_page: false, ..RenderOptions::default() };
        let r = render_html(FADE, &base, opts, &fonts);
        assert!(r.animating && r.js.is_none());
        assert!(r.next_timer.is_some(), "an animated page must ask for the next frame");
        let dom = r.frame_dom.clone().expect("frame dom kept for re-rendering");
        let at = |ms: f64| {
            crate::anim::lock(&r.anim).advance(ms);
            let f = render_frame_at(&dom, "https://site.test/", vec![], opts, &fonts, r.anim.clone(), page_now(&r));
            dark_at(&f, 50, 50)
        };
        let (a, b, c) = (at(100.0), at(500.0), at(900.0));
        assert!(a < b && b < c, "opacity should rise over the first half-cycle: {a} {b} {c}");
        assert!((b as i32 - 128).abs() < 10, "{b}");
    }

    #[test]
    fn finished_animation_stops_requesting_frames() {
        let fonts = FontSystem::load_system().expect("fonts");
        let html = FADE.replace("infinite alternate", "forwards");
        let opts = RenderOptions { width: 300, height: 200, full_page: false, ..RenderOptions::default() };
        let r = render_html(&html, &Url::parse("https://site.test/").unwrap(), opts, &fonts);
        let dom = r.frame_dom.clone().unwrap();
        crate::anim::lock(&r.anim).advance(2000.0);
        let f = render_frame_at(&dom, "https://site.test/", vec![], opts, &fonts, r.anim.clone(), page_now(&r));
        assert!(!f.animating && f.next_timer.is_none() && f.frame_dom.is_none());
        assert_eq!(dark_at(&f, 50, 50), 255);
    }

    #[test]
    fn scripts_read_animated_and_transitioning_values() {
        let html = "<style>@keyframes f{from{opacity:0}to{opacity:1}} #a{animation:f 1s linear forwards} #t{opacity:0;transition:opacity 400ms linear} #t.on{opacity:1}</style>\
<div id=a></div><div id=t></div><p id=o></p><script>\
var w=ms=>new Promise(r=>setTimeout(r,ms));var a=document.getElementById('a'),t=document.getElementById('t');\
(async()=>{var s=[];t.getBoundingClientRect();s.push(getComputedStyle(a).opacity);t.className='on';await w(200);\
s.push(getComputedStyle(a).opacity,getComputedStyle(t).opacity,getComputedStyle(t).getPropertyValue('opacity'));await w(800);\
s.push(getComputedStyle(a).opacity,getComputedStyle(t).opacity,getComputedStyle(t).display);document.getElementById('o').textContent=s.join('|')})();</script>";
        let text = render(html, 400, 1.0).dom_html;
        let r = render_dom_text(html);
        assert_eq!(r, "0|0.2|0.5|0.5|1|1|block", "{text}");
    }

    #[test]
    fn text_in_a_translucent_box_is_faded_once() {
        let r = render("<body style=margin:0><div style='opacity:.5;font-size:60px;font-weight:bold;color:#000'>HHHH</div></body>", 400, 1.0);
        let darkest = (0..60).flat_map(|y| (0..300).map(move |x| (x, y))).map(|(x, y)| dark_at(&r, x, y)).max().unwrap();
        assert!((120..136).contains(&darkest), "black text at 50% over white is ~128, got {darkest}");
    }

    #[test]
    fn svg_images_cannot_read_files() {
        let path = std::env::temp_dir().join(format!("mimesis-svg-{}.svg", std::process::id()));
        std::fs::write(&path, "<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'><rect width='10' height='10'/></svg>").unwrap();
        let svg = format!("<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'><image href='{}' width='10' height='10'/></svg>", path.display());
        let img = decode_svg(svg.as_bytes()).expect("svg");
        assert!(img.rgba.iter().all(|&b| b == 0), "the file was drawn");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn transforms_translate_and_scale_about_the_centre() {
        let page = |tf: &str| format!("<body style=margin:0><div style='width:50px;height:50px;background:#000;transform:{tf}'></div></body>");
        let plain = render(&page("none"), 400, 1.0);
        assert_eq!((dark_at(&plain, 25, 25), dark_at(&plain, 125, 25), dark_at(&plain, 70, 25)), (255, 0, 0));
        let moved = render(&page("translate(100px, 0)"), 400, 1.0);
        assert_eq!((dark_at(&moved, 25, 25), dark_at(&moved, 125, 25)), (0, 255));
        let doubled = render(&page("scale(2)"), 400, 1.0); // 100px wide, centred on (25,25): -25..75
        assert_eq!((dark_at(&doubled, 70, 25), dark_at(&doubled, 80, 25)), (255, 0));
        let both = render(&page("translateX(10px) scale(.5)"), 400, 1.0); // 25px wide centred on (35,25)
        assert_eq!((dark_at(&both, 25, 25), dark_at(&both, 5, 25), dark_at(&both, 55, 25)), (255, 0, 0));
        let pct = render(&page("translate(100%, 0)"), 400, 1.0);
        assert_eq!((dark_at(&pct, 25, 25), dark_at(&pct, 75, 25)), (0, 255));
    }

    #[test]
    fn animated_transform_moves_between_frames() {
        let fonts = FontSystem::load_system().expect("fonts");
        let html = "<style>@keyframes s{from{transform:translateX(0)}to{transform:translateX(100px)}} body{margin:0} #b{width:20px;height:20px;background:#000;animation:s 1s linear forwards}</style><div id=b></div>";
        let opts = RenderOptions { width: 300, height: 100, full_page: false, ..RenderOptions::default() };
        let r = render_html(html, &Url::parse("https://site.test/").unwrap(), opts, &fonts);
        let dom = r.frame_dom.clone().unwrap();
        let at = |ms: f64, x: u32| {
            crate::anim::lock(&r.anim).advance(ms);
            dark_at(&render_frame_at(&dom, "https://site.test/", vec![], opts, &fonts, r.anim.clone(), page_now(&r)), x, 10)
        };
        assert_eq!((at(0.0, 10), at(0.0, 60)), (255, 0));
        assert_eq!((at(500.0, 10), at(500.0, 60)), (0, 255)); // box now spans 50..70
        assert_eq!((at(1000.0, 110), at(1000.0, 60)), (255, 0));
    }

    /// Frames that reuse the previous layout must paint exactly what a fresh layout would.
    #[test]
    fn reused_layout_matches_a_full_relayout() {
        let fonts = FontSystem::load_system().expect("fonts");
        let html = "<style>@keyframes p{from{opacity:.2;transform:scale(1)}to{opacity:1;transform:translateX(40px) scale(1.2)}} @keyframes q{to{opacity:.3}}\
 body{margin:8px;font:20px sans-serif} #a{width:120px;padding:10px;background:#246;color:#fff;animation:p 1s linear infinite alternate} em{animation:q 1s linear infinite alternate}</style>\
<div id=a>Hello <b>bold</b> text</div><p>A <em>faded inline</em> run.</p>";
        let opts = RenderOptions { width: 300, height: 200, full_page: false, ..RenderOptions::default() };
        let r = render_html(html, &Url::parse("https://site.test/").unwrap(), opts, &fonts);
        let dom = r.frame_dom.clone().unwrap();
        let frame = |ms: f64| {
            crate::anim::lock(&r.anim).advance(ms);
            render_frame_at(&dom, "https://site.test/", vec![], opts, &fonts, r.anim.clone(), page_now(&r)).canvas.data
        };
        let fresh = |ms: f64| {
            LAYOUTS.with(|c| c.borrow_mut().clear());
            frame(ms)
        };
        for ms in [100.0, 350.0, 700.0] {
            let cached = frame(ms);
            let full = fresh(ms);
            if cached != full {
                let diffs: Vec<usize> = (0..cached.len() / 4).filter(|i| cached[i * 4..i * 4 + 4] != full[i * 4..i * 4 + 4]).collect();
                let w = 300usize;
                let (minx, maxx) = (diffs.iter().map(|i| i % w).min().unwrap(), diffs.iter().map(|i| i % w).max().unwrap());
                let (miny, maxy) = (diffs.iter().map(|i| i / w).min().unwrap(), diffs.iter().map(|i| i / w).max().unwrap());
                panic!("frame at {ms}ms differs between reused and fresh layout: {} px in x {minx}..{maxx}, y {miny}..{maxy}; first {:?} vs {:?}", diffs.len(), &cached[diffs[0] * 4..diffs[0] * 4 + 4], &full[diffs[0] * 4..diffs[0] * 4 + 4]);
            }
        }
    }

    /// A windowed, scrolled page repaints only the changed rows and still matches a full repaint.
    #[test]
    fn windowed_frames_repaint_only_dirty_bands_and_match_full_paint() {
        let fonts = FontSystem::load_system().expect("fonts");
        let filler: String = (0..120).map(|i| format!("<p>Paragraph number {i} with some filler text.</p>")).collect();
        let html = format!("<style>@keyframes f{{from{{opacity:.1}}to{{opacity:1}}}} body{{margin:0}} .a{{height:40px;background:#c33;animation:f 1s linear infinite alternate}}</style><div class=a></div>{filler}<div class=a></div>{filler}");
        for scroll in [0u32, 1500] {
            let opts = RenderOptions { width: 300, height: 200, full_page: true, windowed: true, scroll, ..RenderOptions::default() };
            let r = render_html(&html, &Url::parse("https://site.test/").unwrap(), opts, &fonts);
            let dom = r.frame_dom.clone().unwrap();
            let before = BAND_REPAINTS.with(|c| c.get());
            let frame = |ms: f64| {
                crate::anim::lock(&r.anim).advance(ms);
                let f = render_frame_at(&dom, "https://site.test/", vec![], opts, &fonts, r.anim.clone(), page_now(&r));
                (f.top, f.canvas.data)
            };
            let fresh = |ms: f64| {
                LAYOUTS.with(|c| c.borrow_mut().clear());
                frame(ms)
            };
            for ms in [200.0, 400.0, 650.0] {
                let inc = frame(ms);
                assert!(inc == fresh(ms), "scroll {scroll}: frame at {ms}ms differs from a full paint");
                // `fresh` replaced the cache entry without a previous paint, so rebuild the baseline
                frame(ms + 1.0);
            }
            assert!(BAND_REPAINTS.with(|c| c.get()) > before, "scroll {scroll}: expected incremental repaints");
        }
    }

    #[test]
    fn opacity_and_transform_frames_skip_layout() {
        let fonts = FontSystem::load_system().expect("fonts");
        let opts = RenderOptions { width: 300, height: 200, full_page: false, ..RenderOptions::default() };
        let run = |html: &str| {
            let r = render_html(html, &Url::parse("https://site.test/").unwrap(), opts, &fonts);
            let dom = r.frame_dom.clone().unwrap();
            let before = REUSES.with(|c| c.get());
            for ms in [50.0, 100.0, 150.0] {
                crate::anim::lock(&r.anim).advance(ms);
                render_frame_at(&dom, "https://site.test/", vec![], opts, &fonts, r.anim.clone(), page_now(&r));
            }
            REUSES.with(|c| c.get()) - before
        };
        assert_eq!(run(FADE), 3, "opacity-only animation reuses the layout every frame");
        let width = FADE.replace("opacity:0", "width:10px").replace("opacity:1", "width:90px");
        assert_eq!(run(&width), 0, "animating width must relayout");
    }

    #[test]
    fn canvas_drawing_is_painted_into_the_page() {
        let html = "<body style=margin:0><canvas id=c width=100 height=50></canvas><canvas width=40 height=20 style='display:block'></canvas><script>\
const x=document.getElementById('c').getContext('2d');x.fillStyle='#000';x.fillRect(0,0,50,50);x.fillStyle='#f00';x.fillRect(50,0,50,25);</script></body>";
        let r = render(html, 400, 1.0);
        // left half black, upper right red, lower right transparent (page white)
        assert_eq!((dark_at(&r, 10, 10), dark_at(&r, 70, 40)), (255, 0));
        let px = |x: u32, y: u32| -> [u8; 3] { let i = ((y * r.canvas.w + x) * 4) as usize; [r.canvas.data[i], r.canvas.data[i + 1], r.canvas.data[i + 2]] };
        assert_eq!(px(70, 10), [255, 0, 0]);
        // the inline canvas is 100 wide x 50 tall, so the second canvas starts on the next line
        assert_eq!(px(70, 40), [255, 255, 255]);
    }

    #[test]
    fn canvas_default_size_and_css_scaling_keep_the_aspect_ratio() {
        let html = "<body style=margin:0><canvas id=a style='display:block'></canvas><canvas id=b width=200 height=100 style='display:block;width:100px'></canvas>\
<script>const g=id=>document.getElementById(id).getContext('2d');g('a').fillStyle='#000';g('a').fillRect(0,0,300,150);g('b').fillStyle='#000';g('b').fillRect(0,0,200,100);</script></body>";
        let r = render(html, 400, 1.0);
        // a: 300x150 default; b: scaled to 100px wide, so 50 tall, directly below
        assert_eq!((dark_at(&r, 299, 149), dark_at(&r, 301, 10)), (255, 0));
        assert_eq!((dark_at(&r, 99, 150 + 49), dark_at(&r, 101, 160), dark_at(&r, 50, 150 + 51)), (255, 0, 0));
    }

    fn render_dom_text(html: &str) -> String {
        let dom = crate::html::parse(html);
        let res = crate::js::run_scripts(dom, &Url::parse("https://site.test/").unwrap(), (800.0, 600.0));
        let o = res.dom.find_by_id("o").unwrap();
        res.dom.text_content(o)
    }

    #[test]
    fn finds_links_and_resolves_urls() {
        let r = render("<p>Go <a href='/next?x=1'>to next</a> or <a href='other.html'><img width=20 height=20></a></p>", 600, 1.0);
        let hrefs: Vec<&str> = r.links.iter().map(|l| l.href.as_str()).collect();
        assert!(hrefs.contains(&"https://site.test/next?x=1"), "{:?}", hrefs);
        assert!(r.words.iter().any(|w| w.text == "Go"));
    }

    #[test]
    fn root_margins_do_not_collapse_away() {
        // body margin 8 collapses with p margin 16 -> content starts at y=16, not 0.
        let r = render("<p><a href='x'>link</a></p>", 600, 1.0);
        assert!((r.links[0].rect.y - 16.0).abs() < 0.6, "{}", r.links[0].rect.y);
    }

    #[test]
    fn zoom_scales_layout() {
        let a = render("<div style='width:100px;height:40px;background:#000'>x</div>", 400, 1.0);
        let b = render("<div style='width:100px;height:40px;background:#000'>x</div>", 800, 2.0);
        // At zoom 2 the same CSS box occupies twice the device pixels.
        let first = |r: &Rendered| {
            let w = r.canvas.w as usize;
            let row = &r.canvas.data[(20 * 2 * if r.canvas.w == 800 { 1 } else { 0 } + 20) * w * 4..][..w * 4];
            row.chunks(4).filter(|p| p[0] == 0 && p[1] == 0 && p[2] == 0).count()
        };
        let (n1, n2) = (first(&a), first(&b));
        assert!(n1 >= 95 && n1 <= 101, "{}", n1);
        assert!(n2 >= 190 && n2 <= 202, "{}", n2);
    }

    fn word_x(r: &Rendered, w: &str) -> f32 {
        r.words.iter().find(|x| x.text == w).unwrap_or_else(|| panic!("word {} not found", w)).rect.x
    }
    fn word_y(r: &Rendered, w: &str) -> f32 {
        r.words.iter().find(|x| x.text == w).unwrap_or_else(|| panic!("word {} not found", w)).rect.y
    }

    #[test]
    fn grid_lays_out_columns_and_wraps() {
        let r = render("<div style='display:grid;grid-template-columns:repeat(3,1fr);gap:10px'><span>aa</span><span>bb</span><span>cc</span><span>dd</span></div>", 600, 1.0);
        assert!(word_x(&r, "aa") < word_x(&r, "bb") && word_x(&r, "bb") < word_x(&r, "cc"));
        assert!((word_y(&r, "aa") - word_y(&r, "cc")).abs() < 2.0, "first three share a row");
        assert!(word_y(&r, "dd") > word_y(&r, "aa") + 5.0, "fourth wraps to a new row");
        assert!(word_x(&r, "dd") <= word_x(&r, "aa") + 1.0, "and starts at column one");
    }

    #[test]
    fn modern_selectors_and_at_rules() {
        let css = ".a:is(.x,.a){color:#0f0} .b:not(.q,.r){color:#00f} @supports not (display:grid){.c{color:#f00}} @supports (display:grid){.c{color:#0f0}} .d{& span{color:#0f0}}";
        let html = format!("<style>{}</style><p class=a>aa</p><p class=b>bb</p><p class=c>cc</p><div class=d><span>dd</span></div>", css);
        let r = render(&html, 400, 1.0);
        let at = |w: &str| {
            let wr = r.words.iter().find(|x| x.text == w).unwrap();
            let (x, y) = ((wr.rect.x + wr.rect.w / 2.0) as usize, (wr.rect.y + wr.rect.h / 2.0) as usize);
            // scan the word's rows for any strongly coloured pixel
            let mut best = (0u8, 0u8, 0u8);
            for yy in y.saturating_sub(6)..y + 6 {
                for xx in (wr.rect.x as usize)..(wr.rect.x + wr.rect.w) as usize {
                    let o = (yy * r.canvas.w as usize + xx) * 4;
                    let p = (r.canvas.data[o], r.canvas.data[o + 1], r.canvas.data[o + 2]);
                    if (p.0 as u32 + p.1 as u32 + p.2 as u32) < (best.0 as u32 + best.1 as u32 + best.2 as u32) || best == (0, 0, 0) && p != (0, 0, 0) {
                        best = p;
                    }
                }
            }
            let _ = x;
            best
        };
        assert!(at("aa").1 > 150 && at("aa").0 < 100, ":is list matches second alternative {:?}", at("aa"));
        assert!(at("bb").2 > 150 && at("bb").0 < 100, ":not list {:?}", at("bb"));
        assert!(at("cc").1 > 150 && at("cc").0 < 100, "@supports picks the supported branch {:?}", at("cc"));
        assert!(at("dd").1 > 150 && at("dd").0 < 100, "css nesting {:?}", at("dd"));
    }

    #[test]
    fn pseudo_elements_generate_text() {
        let r = render("<style>p::before{content:'>> '} p::after{content:' <<'}</style><p>mid</p>", 400, 1.0);
        let all: String = r.words.iter().map(|w| w.text.clone()).collect::<Vec<_>>().join(" ");
        assert!(all.contains(">>") && all.contains("mid") && all.contains("<<"), "{}", all);
    }

    #[test]
    fn wide_viewport_meta_is_fitted_to_the_screen() {
        // a 900px-wide box on a page that asks for width=1000 must fit a 1080px-wide phone screen
        let html = "<meta name=viewport content='width=1000'><body style='margin:0'><div style='width:900px;height:40px;background:#f00'></div>";
        let r = render(html, 1080, 2.75);
        let row = &r.canvas.data[(10 * r.canvas.w as usize) * 4..][..r.canvas.w as usize * 4];
        let red = row.chunks(4).filter(|p| p[0] > 240 && p[1] < 20 && p[2] < 20).count();
        assert!((red as f32 - 972.0).abs() < 6.0, "expected ~972 red px, got {}", red);
        // and without the meta it keeps normal mobile scaling (900 css px * 2.75 overflows the screen)
        let r2 = render("<body style='margin:0'><div style='width:900px;height:40px;background:#f00'></div>", 1080, 2.75);
        let row2 = &r2.canvas.data[(10 * r2.canvas.w as usize) * 4..][..r2.canvas.w as usize * 4];
        assert!(row2.chunks(4).filter(|p| p[0] > 240 && p[1] < 20).count() >= 1075);
    }

    #[test]
    fn height_100_percent_pages_still_scroll() {
        let r = render("<style>html,body{height:100%;margin:0}</style><div style='height:3000px;background:#cde'>tall</div>", 400, 1.0);
        assert!(r.canvas.h >= 3000, "document height {}", r.canvas.h);
    }

    #[test]
    fn svg_images_and_masks_paint() {
        let r = render("<img src='data:image/svg+xml;utf8,<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"40\"><rect width=\"40\" height=\"40\" fill=\"%23ff0000\"/></svg>'>", 200, 1.0);
        let reds = r.canvas.data.chunks(4).filter(|p| p[0] > 240 && p[1] < 20 && p[2] < 20).count();
        assert!(reds > 1000, "svg rect should paint ~1600 red pixels, got {}", reds);
    }
}

/// Render generated HTML (internal pages built from browser state) as if it were loaded from `shown_url`.
pub fn load_html(html: &str, shown_url: &str, fonts: &FontSystem, opts: RenderOptions) -> Loaded {
    let rendered = render_html(html, &Url::parse("about:blank").unwrap(), opts, fonts);
    Loaded { url: shown_url.to_string(), rendered }
}

/// Re-render after a script session changed the DOM (click, typing, timers). Keeps the session alive.
pub fn render_update(reply: crate::js::EventReply, base: &str, prev_log: Vec<String>, js: crate::js::JsHandle, opts: RenderOptions, fonts: &FontSystem, anim: crate::anim::SharedAnim) -> Rendered {
    let base = Url::parse(base).unwrap_or_else(|_| Url::parse("about:blank").unwrap());
    let title = reply.dom.find_by_tag("title").map(|t| reply.dom.text_content(t).trim().to_string()).unwrap_or_default();
    let mut log = prev_log;
    log.extend(reply.log);
    if log.len() > 200 {
        log.drain(..log.len() - 200);
    }
    let key = layout_key(&anim, reply.rev);
    let mut r = render_dom(reply.dom, &base, opts, fonts, title, log, &anim, Some(key), &reply.canvases);
    r.js = Some(js);
    r.next_timer = reply.next_timer;
    r.schedule_frames(None);
    r
}
