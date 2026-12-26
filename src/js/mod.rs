//! JavaScript integration: a Boa context with a DOM bridge.
//!
//! Rust exposes a single native function (`__native`) that operates on the
//! document; `prelude.js` builds the DOM API (Element, Node, events, timers,
//! console, location, ...) on top of it.

mod canvas;
mod wasm;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{channel, Sender};
use std::thread;
use std::time::{Duration, Instant};

use boa_engine::{js_string, Context, JsResult, JsString, JsValue, NativeFunction, Source};
use url::Url;
use crate::storage;

use crate::dom::{Dom, NodeData, NodeId, DOCUMENT};
use crate::anim::{self, SharedAnim, Val};
use crate::css::Stylesheet;
use crate::style::{ComputedStyle, Display, Length, Position, Styles};
use crate::{css, html, net};

struct Host {
    /// Set by any DOM mutation; an idle tick does not need a re-render.
    dirty: bool,
    dom: Dom,
    log: Vec<String>,
    location: String,
    vw: f32,
    vh: f32,
    /// `location.href = ...` / `location.assign(...)` from a script
    pending_nav: Option<String>,
    /// Animation state shared with the renderer.
    anim: SharedAnim,
    /// Page clock as last reported by the script runtime.
    clock: f64,
    /// Page time of the first DOM mutation since styles were last registered: when a transition starts.
    change_at: Option<f64>,
    /// Bumped by every DOM mutation; keys the style caches below (`gen` is reserved in 2024).
    rev: u64,
    sheet_sig: (u64, String),
    sheets: Rc<Vec<Stylesheet>>,
    ua: Option<Rc<Stylesheet>>,
    styles: Option<(u64, Rc<Styles>)>,
    layout: Option<(u64, Option<Rc<crate::layout::LayoutBox>>)>,
}

/// Which stylesheets does the page have right now? (inline text and link targets)
fn sheet_signature(dom: &Dom) -> String {
    let mut sig = String::new();
    for n in dom.descendants(0) {
        let Some(el) = dom.element(n) else { continue };
        match el.tag.as_str() {
            "style" => sig.push_str(&dom.text_content(n)),
            "link" if el.attr("rel").is_some_and(|r| r.eq_ignore_ascii_case("stylesheet")) => sig.push_str(el.attr("href").unwrap_or("")),
            _ => continue,
        }
        sig.push('\u{1}');
    }
    sig
}

/// Cascade for the script's DOM (cached until the DOM changes), registered with the animator at `now`.
fn script_styles(h: &mut Host, now: f64) -> (Rc<Styles>, Rc<Vec<Stylesheet>>) {
    if h.sheet_sig.0 != h.rev {
        let sig = sheet_signature(&h.dom);
        if sig != h.sheet_sig.1 {
            let base = Url::parse(&h.location).unwrap_or_else(|_| Url::parse("about:blank").unwrap());
            h.sheets = Rc::new(crate::page::collect_sheets(&h.dom, &base, (h.vw, h.vh), &mut vec![]));
            h.styles = None;
        }
        h.sheet_sig = (h.rev, sig);
    }
    if h.styles.as_ref().map(|s| s.0) != Some(h.rev) {
        let vp = (h.vw, h.vh);
        let ua = h.ua.get_or_insert_with(|| Rc::new(Stylesheet::parse(crate::style::UA_CSS, vp))).clone();
        let st = crate::style::compute_styles(&h.dom, &ua, &h.sheets, crate::style::StyleCtx { viewport_w: vp.0, viewport_h: vp.1 });
        h.styles = Some((h.rev, Rc::new(st)));
    }
    let styles = h.styles.as_ref().unwrap().1.clone();
    {
        let mut a = anim::lock(&h.anim);
        // register the change when it happened, then bring the animator up to `now`
        if let Some(t) = h.change_at.take() {
            a.flush(&h.dom, &styles, &h.sheets, t.min(now));
        }
        a.flush(&h.dom, &styles, &h.sheets, now);
    }
    (styles, h.sheets.clone())
}

thread_local! {
    /// Fonts for script-side layout, loaded the first time a script asks for geometry.
    static FONTS: RefCell<Option<Option<crate::font::FontSystem>>> = const { RefCell::new(None) };
}

/// Layout of the script's DOM (cached per revision) for geometry queries. Images are not loaded here,
/// so boxes that depend on an image's natural size are measured without it.
fn script_layout(h: &mut Host, now: f64) -> Option<Rc<crate::layout::LayoutBox>> {
    let (styles, _) = script_styles(h, now);
    if let Some((rev, l)) = &h.layout {
        if *rev == h.rev {
            return l.clone();
        }
    }
    let built = FONTS.with(|f| {
        let mut f = f.borrow_mut();
        let fonts = f.get_or_insert_with(|| crate::font::FontSystem::load_system().ok()).as_ref()?;
        crate::layout::layout_document(&h.dom, &styles, fonts, &crate::layout::Resources::default(), h.vw, h.vh)
    });
    let built = built.map(Rc::new);
    h.layout = Some((h.rev, built.clone()));
    built
}

fn is_descendant(dom: &Dom, mut n: usize, anc: usize) -> bool {
    loop {
        if n == anc {
            return true;
        }
        match dom.parent(n) {
            Some(p) => n = p,
            None => return false,
        }
    }
}

fn union(a: Option<crate::layout::Rect>, b: crate::layout::Rect) -> Option<crate::layout::Rect> {
    Some(match a {
        None => b,
        Some(a) => {
            let (x0, y0, x1, y1) = (a.x.min(b.x), a.y.min(b.y), (a.x + a.w).max(b.x + b.w), (a.y + a.h).max(b.y + b.h));
            crate::layout::Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
        }
    })
}

/// The element's own box if it has one.
fn find_box(b: &crate::layout::LayoutBox, id: usize) -> Option<&crate::layout::LayoutBox> {
    use crate::layout::Frag;
    if b.node == Some(id) {
        return Some(b);
    }
    for c in b.children.iter().chain(b.abs_children.iter()) {
        if let Some(f) = find_box(c, id) {
            return Some(f);
        }
    }
    for l in &b.lines {
        for f in &l.frags {
            if let Frag::Atomic(ab) = f {
                if let Some(x) = find_box(ab, id) {
                    return Some(x);
                }
            }
        }
    }
    None
}

/// Inline elements have no box: cover the line boxes of the text inside them.
fn inline_rect(b: &crate::layout::LayoutBox, dom: &Dom, id: usize, acc: &mut Option<crate::layout::Rect>) {
    use crate::layout::Frag;
    for l in &b.lines {
        for f in &l.frags {
            match f {
                Frag::Text(t) if t.node.is_some_and(|n| is_descendant(dom, n, id)) => {
                    *acc = union(*acc, crate::layout::Rect { x: t.x, y: l.y, w: t.width, h: l.height });
                }
                Frag::Atomic(ab) => inline_rect(ab, dom, id, acc),
                _ => {}
            }
        }
    }
    for c in b.children.iter().chain(b.abs_children.iter()) {
        inline_rect(c, dom, id, acc);
    }
}

fn computed_value(s: &ComputedStyle, prop: &str) -> Option<String> {
    let len = |l: Length| match l {
        Length::Px(p) => anim::format_val(Val::Px(p)),
        _ => "auto".to_string(),
    };
    Some(match prop {
        "display" => match s.display {
            Display::None => "none",
            Display::Block => "block",
            Display::Inline => "inline",
            Display::InlineBlock => "inline-block",
            Display::Flex => "flex",
            Display::InlineFlex => "inline-flex",
            Display::ListItem => "list-item",
        }
        .into(),
        "position" => match s.position {
            Position::Static => "static",
            Position::Relative => "relative",
            Position::Absolute => "absolute",
            Position::Fixed => "fixed",
        }
        .into(),
        "visibility" => if s.visible { "visible" } else { "hidden" }.into(),
        "opacity" => anim::format_val(Val::Num(s.opacity)),
        "color" => anim::format_val(Val::Color(s.color)),
        "background-color" => anim::format_val(Val::Color(s.background_color)),
        "width" => len(s.width),
        "height" => len(s.height),
        "transform" => anim::format_val(Val::Transform(s.transform.unwrap_or(anim::Transform::IDENTITY))),
        "font-size" => anim::format_val(Val::Px(s.font_size)),
        "font-weight" => s.font_weight.to_string(),
        _ => return None,
    })
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

fn with_host<R>(f: impl FnOnce(&mut Host) -> R) -> R {
    HOST.with(|h| f(h.borrow_mut().as_mut().expect("js host not installed")))
}

fn arg_str(args: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<String> {
    match args.get(i) {
        Some(v) if !v.is_undefined() => Ok(v.to_string(ctx)?.to_std_string_escaped()),
        _ => Ok(String::new()),
    }
}

fn arg_id(args: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<i64> {
    match args.get(i) {
        Some(v) => Ok(v.to_number(ctx)? as i64),
        None => Ok(-1),
    }
}

fn s(v: impl AsRef<str>) -> JsValue {
    JsValue::from(JsString::from(v.as_ref()))
}

fn json_ids(ids: &[NodeId]) -> JsValue {
    s(format!("[{}]", ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")))
}

fn json_escape(x: &str) -> String {
    let mut o = String::from("\"");
    for c in x.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn copy_node(dom: &mut Dom, id: NodeId, deep: bool) -> NodeId {
    let n = dom.create(dom.nodes[id].data.clone());
    if deep {
        for c in dom.children(id).to_vec() {
            let cc = copy_node(dom, c, true);
            dom.append(n, cc);
        }
    }
    n
}

/// `document.createDocumentFragment()` makes an element with this reserved tag; inserting it moves its children.
fn is_fragment(dom: &Dom, id: usize) -> bool {
    dom.tag(id) == Some("#document-fragment")
}

/// May `child` move under `parent`? Refuses cycles, and trees deeper than the renderer can walk.
fn can_adopt(dom: &Dom, parent: usize, child: usize) -> bool {
    let (mut depth, mut node) = (0, Some(parent));
    while let Some(n) = node {
        if n == child {
            return false;
        }
        depth += 1;
        node = dom.parent(n);
    }
    let mut below = vec![(child, depth)];
    while let Some((n, d)) = below.pop() {
        if d > html::MAX_DEPTH {
            return false;
        }
        below.extend(dom.children(n).iter().map(|&c| (c, d + 1)));
    }
    true
}

fn native(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let op = arg_str(args, 0, ctx)?;
    if matches!(op.as_str(), "setText" | "setInner" | "append" | "remove" | "insertBefore" | "setAttr" | "removeAttr") {
        with_host(|h| {
            h.dirty = true;
            h.rev += 1;
            h.change_at.get_or_insert(h.clock);
        });
    }
    match op.as_str() {
        "clock" => {
            let now: f64 = arg_str(args, 1, ctx)?.parse().unwrap_or(0.0);
            with_host(|h| h.clock = now);
            return Ok(JsValue::undefined());
        }
        "flush" => {
            // a style read: start transitions from the values on screen right now
            let now: f64 = arg_str(args, 1, ctx)?.parse().unwrap_or(0.0);
            with_host(|h| script_styles(h, now));
            return Ok(JsValue::undefined());
        }
        "rect" => {
            // [x, y, w, h, border-top, border-right, border-bottom, border-left] in CSS px, or null
            let id = arg_id(args, 1, ctx)? as usize;
            let now: f64 = arg_str(args, 2, ctx)?.parse().unwrap_or(0.0);
            return Ok(with_host(|h| {
                if id >= h.dom.nodes.len() || h.dom.element(id).is_none() {
                    return JsValue::null();
                }
                let Some(root) = script_layout(h, now) else { return JsValue::null() };
                let (r, border) = match find_box(&root, id) {
                    Some(b) if b.style.display != Display::None => (b.border_rect, b.border),
                    _ => {
                        let mut acc = None;
                        inline_rect(&root, &h.dom, id, &mut acc);
                        match acc {
                            Some(r) => (r, [0.0; 4]),
                            None => return JsValue::null(),
                        }
                    }
                };
                s(format!("[{},{},{},{},{},{},{},{}]", r.x, r.y, r.w, r.h, border[0], border[1], border[2], border[3]))
            }));
        }
        "computed" => {
            let id = arg_id(args, 1, ctx)? as usize;
            let prop = arg_str(args, 2, ctx)?;
            let now: f64 = arg_str(args, 3, ctx)?.parse().unwrap_or(0.0);
            return Ok(with_host(|h| {
                if id >= h.dom.nodes.len() || h.dom.element(id).is_none() {
                    return JsValue::null();
                }
                let (styles, sheets) = script_styles(h, now);
                let Some(style) = styles.get(id) else { return JsValue::null() };
                let eff = anim::lock(&h.anim).effective(id, style, &sheets);
                computed_value(&eff, &prop).map_or(JsValue::null(), s)
            }));
        }
        "location" => return Ok(s(with_host(|h| h.location.clone()))),
        "ua" => return Ok(s(net::user_agent())),
        "vw" => return Ok(s(with_host(|h| h.vw.to_string()))),
        "vh" => return Ok(s(with_host(|h| h.vh.to_string()))),
        "navigate" => {
            let u = arg_str(args, 1, ctx)?;
            with_host(|h| h.pending_nav = Some(u));
            return Ok(JsValue::undefined());
        }
        "log" => {
            let lvl = arg_str(args, 1, ctx)?;
            let msg = arg_str(args, 2, ctx)?;
            with_host(|h| h.log.push(format!("console.{}: {}", lvl, msg)));
            return Ok(JsValue::undefined());
        }
        _ => {}
    }
    // string-argument ops
    let a1s = arg_str(args, 1, ctx)?;
    let a2s = arg_str(args, 2, ctx)?;
    let a3s = arg_str(args, 3, ctx)?;
    let a4s = arg_str(args, 4, ctx)?;
    if op == "fetch" {
        // args: method, url, "k:v\nk:v" headers, body
        let base = with_host(|h| h.location.clone());
        let page = match Url::parse(&base) {
            Ok(u) => u,
            Err(e) => return Ok(s(format!("{{\"error\":{}}}", json_escape(&e.to_string())))),
        };
        let url = match page.join(&a2s) {
            Ok(u) => u,
            Err(e) => return Ok(s(format!("{{\"error\":{}}}", json_escape(&e.to_string())))),
        };
        let headers: Vec<(String, String)> = a3s.lines().filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).filter(|(k, _)| !k.is_empty()).collect();
        let out = match net::request(&a1s.to_ascii_uppercase(), &url, &headers, a4s.as_bytes(), &page) {
            Ok(r) => {
                let hs: Vec<String> = r.headers.iter().map(|(k, v)| format!("{}:{}", json_escape(&k.to_ascii_lowercase()), json_escape(v))).collect();
                format!("{{\"status\":{},\"url\":{},\"headers\":{{{}}},\"body\":{}}}", r.status, json_escape(&r.url), hs.join(","), json_escape(&String::from_utf8_lossy(&r.body)))
            }
            Err(e) => format!("{{\"error\":{}}}", json_escape(&e)),
        };
        return Ok(s(out));
    }
    if op == "cookie" || op == "storage" {
        // The URL comes from the host, never from the script.
        let Ok(page) = Url::parse(&with_host(|h| h.location.clone())) else { return Ok(JsValue::null()) };
        if op == "cookie" {
            if a1s == "set" {
                storage::set_cookie(&page, &a2s, true);
            }
            return Ok(s(storage::cookie_header(&page, true)));
        }
        // args: "local" or "session", action, key, value
        let session = a1s == "session";
        return Ok(match a2s.as_str() {
            "get" => storage::get_item(&page, session, &a3s).map_or(JsValue::null(), s),
            "set" => JsValue::from(storage::set_item(&page, session, &a3s, &a4s)),
            "remove" => {
                storage::remove_item(&page, session, &a3s);
                JsValue::undefined()
            }
            "clear" => {
                storage::clear_area(&page, session);
                JsValue::undefined()
            }
            _ => s(format!("[{}]", storage::keys(&page, session).iter().map(|k| json_escape(k)).collect::<Vec<_>>().join(","))),
        });
    }
    let id = a1s.parse::<i64>().unwrap_or(-1);
    let valid = |dom: &Dom| id >= 0 && (id as usize) < dom.nodes.len();
    let uid = id.max(0) as usize;

    Ok(with_host(|h| {
        let dom = &mut h.dom;
        match op.as_str() {
            "root" => match dom.find_by_tag(&a1s) {
                Some(n) => s(n.to_string()),
                None => s("-1"),
            },
            "byId" => s(dom.find_by_id(&a1s).map_or(-1, |n| n as i64).to_string()),
            "createEl" => s(dom.create_element(&a1s).to_string()),
            "createText" => s(dom.create_text(&a1s).to_string()),
            "nodeType" if valid(dom) => s(match dom.nodes[uid].data {
                NodeData::Element(_) if is_fragment(dom, uid) => "11",
                NodeData::Element(_) => "1",
                NodeData::Text(_) => "3",
                NodeData::Comment(_) => "8",
                NodeData::Document => "9",
            }),
            "tag" if valid(dom) => s(dom.tag(uid).unwrap_or("")),
            "parent" if valid(dom) => s(dom.parent(uid).filter(|&p| p != DOCUMENT).map_or(-1, |p| p as i64).to_string()),
            "children" if valid(dom) => json_ids(dom.children(uid)),
            "sibling" if valid(dom) => {
                let r = if a2s == "1" { dom.next_sibling(uid) } else { dom.prev_sibling(uid) };
                s(r.map_or(-1, |n| n as i64).to_string())
            }
            "append" | "insertBefore" if valid(dom) => {
                let c = a2s.parse::<i64>().unwrap_or(-1);
                let r = a3s.parse::<i64>().unwrap_or(-1);
                if c >= 0 && (c as usize) < dom.nodes.len() && can_adopt(dom, uid, c as usize) {
                    let c = c as usize;
                    let before = (op == "insertBefore" && r >= 0).then_some(r as usize);
                    // a fragment gives up its children and stays empty
                    let moved = if is_fragment(dom, c) { dom.children(c).to_vec() } else { vec![c] };
                    for n in moved {
                        dom.insert_before(uid, n, before);
                    }
                }
                JsValue::undefined()
            }
            "remove" if valid(dom) => {
                dom.detach(uid);
                JsValue::undefined()
            }
            "clone" if valid(dom) => s(copy_node(dom, uid, a2s == "1").to_string()),
            "text" if valid(dom) => s(dom.text_content(uid)),
            "setText" if valid(dom) => {
                if let NodeData::Text(t) = &mut dom.nodes[uid].data {
                    *t = a2s;
                } else {
                    for c in dom.children(uid).to_vec() {
                        dom.detach(c);
                    }
                    if !a2s.is_empty() {
                        let t = dom.create_text(&a2s);
                        dom.append(uid, t);
                    }
                }
                JsValue::undefined()
            }
            "innerHTML" if valid(dom) => s(dom.serialize(uid, false)),
            "outerHTML" if valid(dom) => s(dom.serialize(uid, true)),
            "setInner" if valid(dom) => {
                for c in dom.children(uid).to_vec() {
                    dom.detach(c);
                }
                for n in html::parse_fragment(dom, &a2s) {
                    if can_adopt(dom, uid, n) {
                        dom.append(uid, n);
                    }
                }
                JsValue::undefined()
            }
            "getAttr" if valid(dom) => match dom.element(uid).and_then(|e| e.attr(&a2s.to_ascii_lowercase())) {
                Some(v) => s(v),
                None => JsValue::null(),
            },
            "setAttr" if valid(dom) => {
                if let Some(e) = dom.element_mut(uid) {
                    e.set_attr(&a2s.to_ascii_lowercase(), &a3s);
                }
                JsValue::undefined()
            }
            "removeAttr" if valid(dom) => {
                if let Some(e) = dom.element_mut(uid) {
                    e.remove_attr(&a2s.to_ascii_lowercase());
                }
                JsValue::undefined()
            }
            "attrs" if valid(dom) => {
                let items: Vec<String> = dom.element(uid).map(|e| e.attrs.iter().map(|(k, v)| format!("{{\"name\":{},\"value\":{}}}", json_escape(k), json_escape(v))).collect()).unwrap_or_default();
                s(format!("[{}]", items.join(",")))
            }
            "matches" if valid(dom) => s(if css::matches_any(dom, uid, &a2s) { "1" } else { "0" }),
            "query" | "queryAll" if valid(dom) => {
                let sels = css::parse_selector_list(&a2s);
                let found: Vec<NodeId> = dom
                    .descendants(uid)
                    .into_iter()
                    .skip(1)
                    .filter(|&n| dom.element(n).is_some() && sels.iter().any(|sel| sel.pseudo_element.is_none() && css::matches_selector(dom, n, sel)))
                    .collect();
                if op == "query" {
                    s(found.first().map_or(-1, |&n| n as i64).to_string())
                } else {
                    json_ids(&found)
                }
            }
            "queryAll" | "query" => if op == "query" { s("-1") } else { s("[]") },
            _ => JsValue::undefined(),
        }
    }))
}

pub struct ScriptResult {
    pub dom: Dom,
    pub log: Vec<String>,
    /// When the page next wants to run a timer or animation frame.
    pub next_timer: Option<Instant>,
    /// DOM revision: the same revision means an identical tree.
    pub rev: u64,
    /// Bitmaps drawn on `<canvas>` elements, by node.
    pub canvases: std::collections::HashMap<usize, std::sync::Arc<crate::layout::Image>>,
}

/// What a page script did in response to an input event.
pub struct EventReply {
    pub dom: Dom,
    pub log: Vec<String>,
    /// A listener called `preventDefault()`.
    pub prevented: bool,
    /// A form submission asked to navigate here (GET forms only).
    pub nav: Option<String>,
    /// The DOM was mutated while handling this command.
    pub changed: bool,
    pub next_timer: Option<Instant>,
    pub rev: u64,
    pub canvases: std::collections::HashMap<usize, std::sync::Arc<crate::layout::Image>>,
}

pub enum JsCmd {
    /// Dispatch a bubbling DOM event at `node` (-1 = document). `detail` is a JSON object of extra fields.
    Event { node: i64, ty: String, detail: String, reply: Sender<EventReply> },
    /// Edit a form control: `op` is "insert", "backspace" or "set".
    Input { node: i64, op: String, text: String, reply: Sender<EventReply> },
    /// Submit the form containing `node`.
    Submit { node: i64, reply: Sender<EventReply> },
    /// Advance timers and promises (animations, debounced searches, ...).
    Tick { reply: Sender<EventReply> },
}

/// A live script context kept after load so the page can react to clicks and typing.
#[derive(Clone)]
pub struct JsHandle(Sender<JsCmd>);

impl JsHandle {
    fn ask(&self, wait: Duration, mk: impl FnOnce(Sender<EventReply>) -> JsCmd) -> Option<EventReply> {
        let (tx, rx) = channel();
        self.0.send(mk(tx)).ok()?;
        rx.recv_timeout(wait).ok()
    }
    /// A slow page script must never make a tap feel dead: after `wait` the caller carries on
    /// as if no handler had cancelled the click.
    pub fn event(&self, node: i64, ty: &str, detail: &str, wait: Duration) -> Option<EventReply> {
        self.ask(wait, |reply| JsCmd::Event { node, ty: ty.into(), detail: detail.into(), reply })
    }
    pub fn input(&self, node: i64, op: &str, text: &str) -> Option<EventReply> {
        self.ask(Duration::from_secs(3), |reply| JsCmd::Input { node, op: op.into(), text: text.into(), reply })
    }
    pub fn submit(&self, node: i64) -> Option<EventReply> {
        self.ask(Duration::from_secs(2), |reply| JsCmd::Submit { node, reply })
    }
    pub fn tick(&self) -> Option<EventReply> {
        self.ask(Duration::from_secs(2), |reply| JsCmd::Tick { reply })
    }
}

fn gather_sources(dom: &Dom, base: &Url, log: &mut Vec<String>) -> Vec<(String, String)> {
    let mut sources: Vec<(String, String)> = vec![];
    for n in dom.descendants(0) {
        let Some(el) = dom.element(n) else { continue };
        if el.tag != "script" {
            continue;
        }
        if let Some(t) = el.attr("type") {
            let t = t.to_ascii_lowercase();
            if !(t.is_empty() || t.contains("javascript")) {
                continue; // json, importmap, module (unsupported) ...
            }
        }
        if let Some(src) = el.attr("src") {
            match base.join(src).map_err(|e| e.to_string()).and_then(|u| net::fetch_text_for(base, &u).map(|t| (u.to_string(), t))) {
                Ok((name, text)) => sources.push((name, text)),
                Err(e) => log.push(format!("script failed: {}", e)),
            }
        } else {
            sources.push((format!("inline-{}", n), dom.text_content(n)));
        }
    }
    sources
}

fn eval(ctx: &mut Context, name: &str, code: &str) -> Option<String> {
    match ctx.eval(Source::from_bytes(code)) {
        Ok(v) => v.to_string(ctx).ok().map(|s| s.to_std_string_escaped()),
        Err(e) => {
            with_host(|h| h.log.push(format!("js error in {}: {}", name, e)));
            None
        }
    }
}

/// Install the host for this thread, run every script and fire the load events.
/// Returns `None` when the page has no scripts (nothing is installed then).
fn boot(dom: &mut Option<Dom>, base: &Url, vp: (f32, f32), log0: Vec<String>, sources: &[(String, String)], anim: SharedAnim) -> Option<Context> {
    if sources.is_empty() {
        return None;
    }
    let dom = dom.take()?;
    HOST.with(|h| *h.borrow_mut() = Some(Host { clock: 0.0, change_at: None, rev: 0, sheet_sig: (u64::MAX, String::new()), sheets: Rc::new(vec![]), ua: None, styles: None, layout: None, anim: anim.clone(), dirty: false, dom, log: log0, location: base.to_string(), vw: vp.0, vh: vp.1, pending_nav: None }));
    let mut ctx = Context::default();
    let _ = ctx.register_global_callable(js_string!("__native"), 1, NativeFunction::from_fn_ptr(native));
    let _ = ctx.register_global_callable(js_string!("__wasm"), 1, NativeFunction::from_fn_ptr(wasm::native));
    let _ = ctx.register_global_callable(js_string!("__canvas"), 1, NativeFunction::from_fn_ptr(canvas::native));
    canvas::reset();
    eval(&mut ctx, "prelude", include_str!("prelude.js"));
    eval(&mut ctx, "prelude2", include_str!("prelude2.js"));
    eval(&mut ctx, "prelude_wasm", include_str!("prelude_wasm.js"));
    eval(&mut ctx, "prelude_canvas", include_str!("prelude_canvas.js"));
    for (name, code) in sources {
        eval(&mut ctx, name, code);
        let _ = ctx.run_jobs();
    }
    eval(&mut ctx, "lifecycle", "__fire('DOMContentLoaded'); __fire('load');");
    let _ = ctx.run_jobs();
    run_timers(&mut ctx, 2000.0, false, 500);
    let now = number(&mut ctx, "__now()");
    anim::lock(&anim).advance(now);
    Some(ctx)
}

/// Run due timers one task at a time, with a microtask checkpoint after each.
fn run_timers(ctx: &mut Context, limit: f64, live: bool, max: usize) {
    // In live mode, timers scheduled during this turn wait for the next one.
    let before = if live { eval(ctx, "timers", "__seq()").unwrap_or_default() } else { "Infinity".into() };
    let code = format!("__runOne({limit}, {live}, {before})");
    for _ in 0..max {
        let ran = eval(ctx, "timers", &code).is_some_and(|r| r == "true");
        let _ = ctx.run_jobs();
        if !ran {
            break;
        }
    }
}

fn number(ctx: &mut Context, code: &str) -> f64 {
    eval(ctx, "clock", code).and_then(|v| v.parse().ok()).unwrap_or(-1.0)
}

fn next_timer(ctx: &mut Context) -> Option<Instant> {
    let ms = number(ctx, "__nextDelay()");
    // An hour is far enough; the cap also keeps huge delays from overflowing.
    (ms >= 0.0).then(|| Instant::now() + Duration::from_millis(ms.min(3_600_000.0) as u64))
}

fn snapshot() -> (Dom, Vec<String>) {
    with_host(|h| (h.dom.clone(), std::mem::take(&mut h.log)))
}

/// Run all `<script>` elements once and drop the context (CLI and tests).
pub fn run_scripts(dom: Dom, base: &Url, vp: (f32, f32)) -> ScriptResult {
    let anim = anim::shared();
    let mut log = vec![];
    let sources = gather_sources(&dom, base, &mut log);
    let mut slot = Some(dom);
    match boot(&mut slot, base, vp, log, &sources, anim) {
        Some(mut ctx) => {
            let next_timer = next_timer(&mut ctx);
            drop(ctx);
            let host = HOST.with(|h| h.borrow_mut().take()).unwrap();
            ScriptResult { dom: host.dom, log: host.log, next_timer, rev: host.rev, canvases: canvas::images() }
        }
        None => ScriptResult { dom: slot.unwrap_or_else(Dom::new), log: vec![], next_timer: None, rev: 0, canvases: Default::default() },
    }
}

/// Like `run_scripts`, but keeps the context alive on its own thread so input events can be
/// delivered later. Pages without scripts get no session.
pub fn start_session(dom: Dom, base: &Url, vp: (f32, f32), anim: SharedAnim) -> (ScriptResult, Option<JsHandle>) {
    let mut log = vec![];
    let sources = gather_sources(&dom, base, &mut log);
    if sources.is_empty() {
        return (ScriptResult { dom, log, next_timer: None, rev: 0, canvases: Default::default() }, None);
    }
    let fallback = dom.clone();
    let (init_tx, init_rx) = channel::<ScriptResult>();
    let (tx, rx) = channel::<JsCmd>();
    let base = base.clone();
    let spawned = thread::Builder::new().name("mimesis-js".into()).stack_size(32 << 20).spawn(move || {
        let mut slot = Some(dom);
        let Some(mut ctx) = boot(&mut slot, &base, vp, log, &sources, anim.clone()) else { return };
        let (dom, log) = snapshot();
        if init_tx.send(ScriptResult { dom, log, next_timer: next_timer(&mut ctx), rev: with_host(|h| h.rev), canvases: canvas::images() }).is_err() {
            return;
        }
        // Page time continues from where the load fast-forward stopped, at real speed.
        let (origin, offset) = (Instant::now(), number(&mut ctx, "__now()"));
        while let Ok(cmd) = rx.recv() {
            let clock = offset + origin.elapsed().as_secs_f64() * 1000.0;
            eval(&mut ctx, "clock", &format!("__setClock({clock})"));
            anim::lock(&anim).advance(clock);
            with_host(|h| h.dirty = false);
            let (reply, code) = match cmd {
                JsCmd::Event { node, ty, detail, reply } => (reply, format!("__dispatch({}, {}, {})", node, json_escape(&ty), json_escape(&detail))),
                JsCmd::Input { node, op, text, reply } => (reply, format!("__input({}, {}, {})", node, json_escape(&op), json_escape(&text))),
                JsCmd::Submit { node, reply } => (reply, format!("__submit({})", node)),
                JsCmd::Tick { reply } => (reply, "__tick()".to_string()),
            };
            let out = eval(&mut ctx, "event", &code).unwrap_or_default();
            let _ = ctx.run_jobs();
            run_timers(&mut ctx, clock, true, 200);
            let (dom, log) = snapshot();
            let (flag, nav) = out.split_once('|').unwrap_or(("0", ""));
            let prevented = flag == "1";
            let nav = Some(nav.to_string()).filter(|n| !n.is_empty()).or_else(|| with_host(|h| h.pending_nav.take()));
            storage::flush();
            let changed = with_host(|h| std::mem::take(&mut h.dirty));
            let next_timer = next_timer(&mut ctx);
            let _ = reply.send(EventReply { dom, log, prevented, nav, changed, next_timer, rev: with_host(|h| h.rev), canvases: canvas::images() });
        }
    });
    if spawned.is_err() {
        return (ScriptResult { dom: fallback, log: vec!["js thread failed".into()], next_timer: None, rev: 0, canvases: Default::default() }, None);
    }
    match init_rx.recv() {
        Ok(r) => (r, Some(JsHandle(tx))),
        Err(_) => (ScriptResult { dom: fallback, log: vec!["js session crashed during load".into()], next_timer: None, rev: 0, canvases: Default::default() }, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(body: &str) -> String {
        let html = format!("<html><body><p id=o></p><script>{}</script></body></html>", body);
        let dom = crate::html::parse(&html);
        let base = Url::parse("https://example.com/a/b?x=1").unwrap();
        let r = run_scripts(dom, &base, (800.0, 600.0));
        let o = r.dom.find_by_id("o").expect("#o");
        let t = r.dom.text_content(o);
        if t.is_empty() { format!("EMPTY log={:?}", r.log) } else { t }
    }

    #[test]
    fn cookie_and_storage_survive_reloads() {
        run("document.cookie='a=1'; localStorage.setItem('n','2'); sessionStorage.x='3';");
        let t = run("document.getElementById('o').textContent=[document.cookie,localStorage.n,localStorage.length,sessionStorage.getItem('x'),localStorage.getItem('x')].join('|');");
        assert!(t.starts_with("a=1|2|"), "{t}");
        assert!(t.ends_with("|3|"), "{t}");
    }

    #[test]
    fn url_and_params() {
        let t = run("var u=new URL('../c/d?q=a+b&z=1#h','https://example.com/a/b/e');document.getElementById('o').textContent=[u.href,u.searchParams.get('q'),u.hash,new URLSearchParams({a:'1',b:'x y'}).toString()].join('|');");
        assert_eq!(t, "https://example.com/a/c/d?q=a+b&z=1#h|a b|#h|a=1&b=x+y");
    }

    #[test]
    fn base64_and_storage_and_dataset() {
        let t = run("localStorage.setItem('k','v');var d=document.createElement('div');d.setAttribute('data-foo-bar','7');document.getElementById('o').textContent=[btoa('hello'),atob('aGVsbG8='),localStorage.getItem('k'),d.dataset.fooBar,matchMedia('(max-width: 900px)').matches].join('|');");
        assert_eq!(t, "aGVsbG8=|hello|v|7|true");
    }

    #[test]
    fn events_and_history() {
        let t = run("var n=0;document.addEventListener('click',function(){n++});document.body.dispatchEvent(new MouseEvent('click',{bubbles:true}));history.pushState({a:1},'','/x/y');document.getElementById('o').textContent=[n,location.pathname,history.state.a,typeof KeyboardEvent,Intl.NumberFormat('en').format(1234.5)].join('|');");
        assert_eq!(t, "1|/x/y|1|function|1,234.5");
    }

    #[test]
    fn location_assign_requests_navigation() {
        // handled by the session loop; here we only check the call does not throw
        let t = run("location.assign('/next');document.getElementById('o').textContent='ok';");
        assert_eq!(t, "ok");
    }

    #[test]
    fn promises_resume_between_timers() {
        let t = run("var w=ms=>new Promise(r=>setTimeout(r,ms));(async()=>{await w(10);await w(10);await w(10);document.getElementById('o').textContent='done'})();");
        assert_eq!(t, "done");
    }

    #[test]
    fn animation_frames_share_a_timestamp_and_cancel() {
        let t = run("var s=[],x=0;requestAnimationFrame(a=>{s.push(a);cancelAnimationFrame(c)});requestAnimationFrame(b=>{s.push(b);document.getElementById('o').textContent=[s[0]===s[1],x].join('|')});var c=requestAnimationFrame(()=>x++);");
        assert_eq!(t, "true|0");
    }

    #[test]
    fn capture_once_and_window_load() {
        let t = run("var s=[],p=document.getElementById('o');document.addEventListener('k',()=>s.push('bubble'));document.addEventListener('k',()=>s.push('capture'),true);p.addEventListener('k',()=>s.push('once'),{once:true});p.dispatchEvent(new Event('k',{bubbles:true}));p.dispatchEvent(new Event('k',{bubbles:true}));var n=0;addEventListener('load',()=>n++);window.onload=()=>{n+=10};setTimeout(()=>p.textContent=s.join(',')+'|'+n,0);");
        assert_eq!(t, "capture,once,bubble,capture,bubble|11");
    }

    #[test]
    fn live_timers_follow_the_real_clock() {
        let html = "<p id=o>0</p><script>var o=document.getElementById('o');o.addEventListener('click',()=>setTimeout(()=>o.textContent='fired',2500));</script>";
        let base = Url::parse("https://example.com/").unwrap();
        let (r, js) = start_session(crate::html::parse(html), &base, (800.0, 600.0), anim::shared());
        let js = js.unwrap();
        let p = r.dom.find_by_id("o").unwrap();
        let click = js.event(p as i64, "click", "{}", Duration::from_secs(5)).unwrap();
        assert!(click.next_timer.is_some() && !click.changed);
        assert_eq!(click.dom.text_content(p), "0", "a delayed timer must not run early");
        std::thread::sleep(Duration::from_millis(2600));
        let tick = js.tick().unwrap();
        assert!(tick.changed && tick.next_timer.is_none());
        assert_eq!(tick.dom.text_content(p), "fired");
    }

    fn probe(js: &str) -> String {
        run(&format!("var o=document.getElementById('o');try{{o.textContent=JSON.stringify((()=>{{{js}}})())}}catch(e){{o.textContent='ERR '+e}}"))
    }

    #[test]
    fn document_fragments_move_their_children() {
        let r = probe("const h=document.createElement('div'),f=document.createDocumentFragment();f.appendChild(document.createElement('b'));f.appendChild(document.createElement('u'));h.appendChild(f);const g=document.createDocumentFragment();g.append(document.createElement('i'));h.insertBefore(g,h.firstChild);return [h.innerHTML,f.nodeType,f.childNodes.length,f.nodeName]");
        assert_eq!(r, r##"["<i></i><b></b><u></u>",11,0,"#document-fragment"]"##);
    }

    #[test]
    fn template_content_holds_parsed_children() {
        let r = probe("const t=document.createElement('template');t.innerHTML='<p>x</p><p>y</p>';const c=t.content.cloneNode(true);return [t.content.nodeType,c.childNodes.length,t.childNodes.length,t.innerHTML]");
        assert_eq!(r, r#"[11,2,0,"<p>x</p><p>y</p>"]"#);
    }

    #[test]
    fn character_data_and_outer_html() {
        let r = probe("const d=document.createElement('div');d.textContent='hello';const t=d.firstChild,tail=t.splitText(2);t.appendData('!');const p=document.createElement('div');p.innerHTML='<i>old</i>';p.firstChild.outerHTML='<b>new</b><u>x</u>';return [d.childNodes.length,t.data,tail.data,tail.length,p.innerHTML]");
        assert_eq!(r, r#"[2,"he!","llo",3,"<b>new</b><u>x</u>"]"#);
    }

    #[test]
    fn focus_tracks_the_active_element_and_fires_events() {
        let r = probe("const e=document.createElement('input'),d=document.createElement('div');document.body.append(e,d);const ev=[];e.addEventListener('focus',()=>ev.push('focus'));e.addEventListener('blur',()=>ev.push('blur'));document.addEventListener('focusin',()=>ev.push('in'));e.focus();d.focus();const a=document.activeElement===e;e.blur();const b=document.activeElement===document.body;e.focus();e.remove();return [a,b,document.activeElement===document.body,ev]");
        assert_eq!(r, r#"[true,true,true,["focus","in","blur","focus","in"]]"#);
    }

    #[test]
    fn reflected_properties_write_attributes_and_form_data_reads_them() {
        let r = probe("const f=document.createElement('form'),i=document.createElement('input');i.name='q';i.value='mimesis';i.disabled=false;f.appendChild(i);i.disabled=true;const hasAttr=i.hasAttribute('disabled');i.disabled=false;return [i.getAttribute('name'),hasAttr,i.hasAttribute('disabled'),new FormData(f).get('q')]");
        assert_eq!(r, r#"["q",true,false,"mimesis"]"#);
    }

    #[test]
    fn range_clones_extracts_and_surrounds_across_nodes() {
        let r = probe("const d=document.createElement('div');d.innerHTML='<p>Hello <b>big</b> world</p><p>second</p>';const r=document.createRange();r.setStart(d.firstChild.firstChild,2);r.setEnd(d.lastChild.firstChild,3);const cl=[...r.cloneContents().childNodes].map(n=>n.outerHTML).join('');const s=r.toString();const before=d.innerHTML;const x=r.extractContents();return [cl,s,before===d.innerHTML,d.innerHTML,x.childNodes.length,r.collapsed]");
        assert_eq!(r, r#"["<p>llo <b>big</b> world</p><p>sec</p>","llo big worldsec",false,"<p>He</p><p>ond</p>",2,true]"#);
        let r = probe("const d=document.createElement('div');d.innerHTML='<i>a</i><i>b</i>';const r=document.createRange();r.selectNodeContents(d);const w=document.createElement('u');r.surroundContents(w);const q=document.createRange();q.setStart(d,1);q.setEnd(d,0);return [d.innerHTML,q.collapsed,r.commonAncestorContainer===d,r.compareBoundaryPoints(0,q)]");
        assert_eq!(r, r#"["<u><i>a</i><i>b</i></u>",true,true,0]"#);
    }

    #[test]
    fn geometry_comes_from_a_real_layout() {
        let r = run("document.body.style.margin='0';\
document.body.insertAdjacentHTML('beforeend','<div id=w style=\"position:absolute;left:0;top:0;width:300px\"><div id=box style=\"margin:10px 0 0 20px;padding:5px;border:2px solid #000;width:100px;height:30px\"></div><div id=hid style=\"display:none;width:50px\"></div><p id=txt style=\"margin:0\">hello <span id=sp>inline words</span> end</p></div>');\
var q=id=>document.getElementById(id),b=q('box').getBoundingClientRect(),ab=document.createElement('div');ab.style.cssText='position:absolute;left:7px;top:9px;width:40px;height:20px';document.body.appendChild(ab);\
var a=ab.getBoundingClientRect(),sp=q('sp').getBoundingClientRect(),det=document.createElement('div').getBoundingClientRect();\
q('o').textContent=JSON.stringify([[b.x,b.y,b.width,b.height],[q('box').offsetWidth,q('box').offsetHeight,q('box').clientWidth,q('box').clientHeight,q('box').clientLeft],[a.x,a.y,a.width,a.height],q('hid').getBoundingClientRect().width,q('hid').offsetHeight,sp.width>40&&sp.height>8&&sp.x>20,det.width,document.documentElement.clientWidth]);");
        assert_eq!(r, "[[20,10,114,44],[114,44,110,40,2],[7,9,40,20],0,0,true,0,800]");
    }

    /// JS source for a `Uint8Array` holding the assembled module.
    fn wasm(wat_src: &str) -> String {
        let b = wat::parse_str(wat_src).expect("valid wat");
        format!("new Uint8Array([{}])", b.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","))
    }

    #[test]
    fn webassembly_calls_exports_with_every_numeric_type() {
        let m = wasm(r#"(module
            (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add)
            (func (export "mul") (param i64 i64) (result i64) local.get 0 local.get 1 i64.mul)
            (func (export "sqrt") (param f64) (result f64) local.get 0 f64.sqrt)
            (func (export "swap") (param i32 i32) (result i32 i32) local.get 1 local.get 0)
            (func (export "nop")))"#);
        let r = probe(&format!("const i=new WebAssembly.Instance(new WebAssembly.Module({m})),e=i.exports;return [e.add(2,3),e.add(2147483647,1),String(e.mul(3n,4n)),e.sqrt(2).toFixed(4),e.swap(1,2),e.nop(),e.add.length,typeof WebAssembly.Module.exports(new WebAssembly.Module({m}))[0].name]"));
        assert_eq!(r, r#"[5,-2147483648,"12","1.4142",[2,1],null,2,"string"]"#.replace("null", "null"));
    }

    #[test]
    fn imports_call_js_and_see_memory() {
        let m = wasm(r#"(module (import "env" "log" (func $log (param i32 i32) (result i32)))
            (memory (export "mem") 1) (data (i32.const 16) "hi there")
            (func (export "run") (result i32) (call $log (i32.const 16) (i32.const 8))))"#);
        let r = probe(&format!("let seen='',inst;const mod=new WebAssembly.Module({m});inst=new WebAssembly.Instance(mod,{{env:{{log:(p,l)=>{{seen=String.fromCharCode(...new Uint8Array(inst.exports.mem.buffer,p,l));return 42}}}}}});return [inst.exports.run(),seen]"));
        assert_eq!(r, r#"[42,"hi there"]"#);
    }

    #[test]
    fn js_and_wasm_see_each_others_memory_writes() {
        let m = wasm(r#"(module (memory (export "mem") 1)
            (func (export "sum") (param i32 i32) (result i32) (local $s i32)
              (block $done (loop $l (br_if $done (i32.eqz (local.get 1)))
                (local.set $s (i32.add (local.get $s) (i32.load8_u (local.get 0))))
                (local.set 0 (i32.add (local.get 0) (i32.const 1))) (local.set 1 (i32.sub (local.get 1) (i32.const 1))) (br $l))) (local.get $s))
            (func (export "fill") (param i32 i32 i32) (loop $l (if (local.get 1) (then
                (i32.store8 (local.get 0) (local.get 2)) (local.set 0 (i32.add (local.get 0) (i32.const 1))) (local.set 1 (i32.sub (local.get 1) (i32.const 1))) (br $l))))))"#);
        let r = probe(&format!("const e=new WebAssembly.Instance(new WebAssembly.Module({m})).exports,b=new Uint8Array(e.mem.buffer);b.set([1,2,3,4],100);const s=e.sum(100,4);e.fill(200,3,9);return [s,Array.from(new Uint8Array(e.mem.buffer,198,6)),e.mem.buffer===e.mem.buffer]"));
        assert_eq!(r, "[10,[0,0,9,9,9,0],true]");
    }

    #[test]
    fn memory_growth_detaches_old_buffers() {
        let m = wasm(r#"(module (memory (export "mem") 1 4) (func (export "grow") (result i32) (memory.grow (i32.const 1))))"#);
        let r = probe(&format!("const e=new WebAssembly.Instance(new WebAssembly.Module({m})).exports;const a=e.mem.buffer;const old=e.grow();const b=e.mem.buffer;const old2=e.mem.grow(1);let err='';try{{e.mem.grow(9)}}catch(x){{err=x.name}}return [old,a.byteLength,b.byteLength,e.mem.buffer.byteLength,old2,err]"));
        // `b` was the buffer after the wasm-side grow; `mem.grow(1)` then detached it
        assert_eq!(r, r#"[1,0,0,196608,2,"RangeError"]"#);
    }

    #[test]
    fn traps_limits_and_bad_modules_raise_the_right_errors() {
        let m = wasm(r#"(module (func (export "boom") unreachable) (func (export "spin") (loop $l (br $l))) (func (export "div") (param i32) (result i32) (i32.div_u (i32.const 1) (local.get 0))))"#);
        let r = probe(&format!("const e=new WebAssembly.Instance(new WebAssembly.Module({m})).exports,n=f=>{{try{{f();return 'none'}}catch(x){{return x.name+':'+(x instanceof WebAssembly.RuntimeError)}}}};let spin='';try{{e.spin()}}catch(x){{spin=/limit/.test(x.message)}}let bad='';try{{new WebAssembly.Module(new Uint8Array([1,2,3]))}}catch(x){{bad=x.name+(x instanceof WebAssembly.CompileError)}}return [n(()=>e.boom()),n(()=>e.div(0)),spin,bad,WebAssembly.validate(new Uint8Array([0,97,115,109,1,0,0,0])),WebAssembly.validate(new Uint8Array([1,2,3])),WebAssembly.validate('(module)'.length?new Uint8Array(0):0),e.div(1)]"));
        assert_eq!(r, r#"["RuntimeError:true","RuntimeError:true",true,"CompileErrortrue",true,false,false,1]"#);
    }

    #[test]
    fn link_errors_and_js_exceptions_in_imports() {
        let m = wasm(r#"(module (import "env" "f" (func $f)) (func (export "go") (call $f)))"#);
        let r = probe(&format!("const mod=new WebAssembly.Module({m});const kind=f=>{{try{{f();return 'none'}}catch(x){{return x.name}}}};const a=kind(()=>new WebAssembly.Instance(mod));const b=kind(()=>new WebAssembly.Instance(mod,{{}}));const c=kind(()=>new WebAssembly.Instance(mod,{{env:{{f:1}}}}));let msg='';const i=new WebAssembly.Instance(mod,{{env:{{f(){{throw new Error('boom')}}}}}});try{{i.exports.go()}}catch(x){{msg=x.message+':'+x.constructor.name}}return [a,b,c,msg,JSON.stringify(WebAssembly.Module.imports(mod))]"));
        assert_eq!(r, r#"["TypeError","TypeError","LinkError","boom:Error","[{\"module\":\"env\",\"name\":\"f\",\"kind\":\"function\"}]"]"#);
    }

    #[test]
    fn globals_and_shared_memory_work_across_instances() {
        let a = wasm(r#"(module (memory (export "mem") 1) (global (export "counter") (mut i32) (i32.const 7)) (global (export "k") i32 (i32.const 3))
            (func (export "bump") (global.set 0 (i32.add (global.get 0) (i32.const 1)))))"#);
        let b = wasm(r#"(module (import "x" "mem" (memory 1)) (import "x" "g" (global (mut i32))) (import "x" "c" (global i32))
            (func (export "peek") (result i32) (i32.load (i32.const 0))) (func (export "g") (result i32) (global.get 0)) (func (export "c") (result i32) (global.get 1)))"#);
        let r = probe(&format!("const A=new WebAssembly.Instance(new WebAssembly.Module({a})).exports;A.bump();const before=A.counter.value;A.counter.value=40;new Uint32Array(A.mem.buffer)[0]=123456;const B=new WebAssembly.Instance(new WebAssembly.Module({b}),{{x:{{mem:A.mem,g:A.counter,c:77}}}}).exports;let imm='';try{{A.k.value=1}}catch(x){{imm=x.name}}const own=new WebAssembly.Global({{value:'i64',mutable:true}},5n);own.value=9n;return [before,A.k.value,B.peek(),B.g(),B.c(),imm,String(own.value),A.mem===A.mem]"));
        assert_eq!(r, r#"[8,3,123456,40,77,"TypeError","9",true]"#);
    }

    #[test]
    fn web_canvases_cannot_read_local_images() {
        let path = std::env::temp_dir().join(format!("mimesis-canvas-{}.png", std::process::id()));
        image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255])).save(&path).unwrap();
        let html = format!("<body><img id=i src='{}'><p id=o></p><script>var c=document.createElement('canvas'),x=c.getContext('2d');\
try{{x.drawImage(document.getElementById('i'),0,0)}}catch(e){{}}\
document.getElementById('o').textContent=x.getImageData(1,1,1,1).data[0]</script>", Url::from_file_path(&path).unwrap());
        let red = |base: &Url| {
            let r = run_scripts(html::parse(&html), base, (800.0, 600.0));
            r.dom.text_content(r.dom.find_by_id("o").unwrap())
        };
        assert_eq!(red(&Url::from_file_path(path.with_extension("html")).unwrap()), "255");
        assert_eq!(red(&Url::parse("https://site.test/").unwrap()), "0");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn scripts_cannot_build_cycles_or_bottomless_trees() {
        let dom = html::parse("<body><div id=a><div id=b></div></div><p id=o></p><script>\
var a=document.getElementById('a'),b=document.getElementById('b');b.insertBefore(a,null);b.appendChild(a);\
var p=document.body;for(var i=0;i<3000;i++){var d=document.createElement('i');p.appendChild(d);p=d}\
document.getElementById('o').textContent=[a.parentNode===document.body,b.parentNode===a,document.getElementsByTagName('i').length<600].join()</script>");
        let r = run_scripts(dom, &Url::parse("https://site.test/").unwrap(), (800.0, 600.0));
        assert_eq!(r.dom.text_content(r.dom.find_by_id("o").unwrap()), "true,true,true", "{:?}", r.log);
    }

    #[test]
    fn promise_api_instantiates_and_rejects() {
        let m = wasm(r#"(module (func (export "two") (result i32) (i32.const 2)))"#);
        let r = run(&format!("var out=[];WebAssembly.instantiate({m}).then(r=>{{out.push(r.instance.exports.two(),r.module instanceof WebAssembly.Module);return WebAssembly.instantiate(r.module)}}).then(i=>{{out.push(i instanceof WebAssembly.Instance);return WebAssembly.compile(new Uint8Array([9]))}}).catch(e=>out.push(e.name)).then(()=>document.getElementById('o').textContent=JSON.stringify(out));"));
        assert_eq!(r, r#"[2,true,true,"CompileError"]"#);
    }

    const CV: &str = "const c=document.createElement('canvas');c.width=100;c.height=60;const x=c.getContext('2d');const px=(a,b)=>Array.from(x.getImageData(a,b,1,1).data);";

    #[test]
    fn canvas_fills_strokes_and_clears_pixels() {
        let r = probe(&format!("{CV}x.fillStyle='#ff0000';x.fillRect(10,10,20,20);const inside=px(15,15),outside=px(40,40);x.clearRect(12,12,5,5);const cleared=px(14,14);x.strokeStyle='rgb(0,0,255)';x.lineWidth=4;x.beginPath();x.moveTo(50,30);x.lineTo(90,30);x.stroke();return [inside,outside,cleared,px(70,30),px(70,20),x.fillStyle,c.width,c.height]"));
        assert_eq!(r, r##"[[255,0,0,255],[0,0,0,0],[0,0,0,0],[0,0,255,255],[0,0,0,0],"#ff0000",100,60]"##);
    }

    #[test]
    fn canvas_arcs_curves_and_fill_rules() {
        let r = probe(&format!("{CV}x.fillStyle='#00ff00';x.beginPath();x.arc(30,30,20,0,Math.PI*2);x.fill();const a=px(30,30),corner=px(12,12);x.fillStyle='#000';x.beginPath();x.rect(60,10,30,30);x.rect(65,15,20,20);x.fill('evenodd');const hole=px(75,25),ring=px(62,25);x.beginPath();x.moveTo(5,55);x.quadraticCurveTo(50,40,95,55);x.lineTo(95,58);x.lineTo(5,58);x.closePath();x.fill();return [a,corner,hole,ring,x.isPointInPath(50,56),x.isPointInPath(5,5)]"));
        assert_eq!(r, "[[0,255,0,255],[0,0,0,0],[0,0,0,0],[0,0,0,255],true,false]");
    }

    #[test]
    fn canvas_gradients_and_patterns() {
        let r = probe(&format!("{CV}const g=x.createLinearGradient(0,0,100,0);g.addColorStop(0,'#000');g.addColorStop(1,'#fff');x.fillStyle=g;x.fillRect(0,0,100,30);const l=px(1,5)[0],m=px(50,5)[0],h=px(98,5)[0];const rg=x.createRadialGradient(50,45,0,50,45,10);rg.addColorStop(0,'#f00');rg.addColorStop(1,'#00f');x.fillStyle=rg;x.fillRect(30,31,40,29);const centre=px(50,45);let bad='';try{{g.addColorStop(2,'#fff')}}catch(e){{bad=e.name}}const tile=document.createElement('canvas');tile.width=2;tile.height=2;const t=tile.getContext('2d');t.fillStyle='#f00';t.fillRect(0,0,1,1);t.fillStyle='#00f';t.fillRect(1,1,1,1);x.clearRect(0,0,100,60);x.fillStyle=x.createPattern(tile,'repeat');x.fillRect(0,0,10,10);return [l<10,m>115&&m<140,h>245,centre[0]>220&&centre[2]<40,bad,px(0,0),px(2,2),px(1,0)]"));
        assert_eq!(r, r#"[true,true,true,true,"IndexSizeError",[255,0,0,255],[255,0,0,255],[0,0,0,0]]"#);
    }

    #[test]
    fn canvas_transforms_clip_and_state_stack() {
        let r = probe(&format!("{CV}x.save();x.translate(40,10);x.scale(2,2);x.fillStyle='#f00';x.fillRect(0,0,10,10);x.restore();const moved=[px(45,15)[3],px(41,11)[3],px(65,35)[3],px(5,5)[3]];x.save();x.beginPath();x.rect(0,40,20,20);x.clip();x.fillStyle='#00f';x.fillRect(0,30,100,30);const clipped=[px(10,45)[3],px(30,45)[3]];x.restore();x.fillStyle='#0f0';x.fillRect(80,0,10,10);const t=x.getTransform();x.fillStyle='not a colour';x.lineWidth=-3;x.globalAlpha=0.5;x.fillRect(80,20,10,10);return [moved,clipped,px(85,5),t.a,t.e,x.fillStyle,x.lineWidth,x.globalAlpha,px(85,25)[3]]"));
        assert_eq!(r, r##"[[255,255,0,0],[255,0],[0,255,0,255],1,0,"#00ff00",1,0.5,128]"##);
    }

    #[test]
    fn canvas_blend_modes_alpha_and_image_data() {
        let r = probe(&format!("{CV}x.fillStyle='#fff';x.fillRect(0,0,50,50);x.globalCompositeOperation='destination-out';x.fillStyle='#000';x.fillRect(10,10,10,10);const out=px(15,15)[3],kept=px(30,30)[3];x.globalCompositeOperation='source-over';const id=x.createImageData(2,2);id.data.set([10,20,30,255, 40,50,60,255, 70,80,90,128, 0,0,0,0]);x.putImageData(id,60,40);const back=x.getImageData(60,40,2,2).data;const o=document.createElement('canvas');o.width=20;o.height=20;o.getContext('2d').drawImage(c,0,0,50,50,0,0,20,20);return [out,kept,Array.from(back),Array.from(o.getContext('2d').getImageData(15,15,1,1).data),id.width]"));
        assert_eq!(r, "[0,255,[10,20,30,255,40,50,60,255,70,80,90,128,0,0,0,0],[255,255,255,255],2]");
    }

    #[test]
    fn canvas_text_measures_and_draws() {
        let r = probe(&format!("{CV}x.font='bold 30px sans-serif';const w1=x.measureText('Hi').width,w2=x.measureText('Hi there').width;x.fillStyle='#000';x.fillText('Hi',5,40);const d=x.getImageData(0,0,100,60).data;let ink=0,minx=100,maxy=0;for(let i=0;i<d.length;i+=4)if(d[i+3]>128){{ink++;minx=Math.min(minx,(i/4)%100);maxy=Math.max(maxy,Math.floor(i/400))}}const before=x.font;x.font='nonsense';return [w2>w1&&w1>10,ink>100,minx>=3&&minx<15,maxy<=41,before===x.font,x.font]"));
        assert_eq!(r, r#"[true,true,true,true,true,"bold 30px sans-serif"]"#);
    }

    #[test]
    fn canvas_exports_png_and_resizes() {
        let r = probe(&format!("{CV}x.fillStyle='#123456';x.fillRect(0,0,100,60);const u=c.toDataURL(),j=c.toDataURL('image/jpeg',0.8),w=c.toDataURL('image/webp');c.width=40;const reset=Array.from(x.getImageData(0,0,1,1).data);return [u.slice(0,30),u.length>100,j.slice(0,25),w.slice(0,15),reset,c.width,document.createElement('canvas').getContext('webgl')]"));
        assert_eq!(r, r#"["data:image/png;base64,iVBORw0K",true,"data:image/jpeg;base64,/9","data:image/png;",[0,0,0,0],40,null]"#);
    }

    #[test]
    fn path2d_replays_into_the_context() {
        let r = probe(&format!("{CV}const p=new Path2D('M10 10 H50 V50 H10 Z');x.fillStyle='#f00';x.fill(p);const q=new Path2D();q.rect(60,10,20,20);x.strokeStyle='#00f';x.lineWidth=2;x.stroke(q);return [px(30,30),px(60,20)[2],px(70,20)[3],x.isPointInPath(p,30,30),x.isPointInPath(p,70,70)]"));
        assert_eq!(r, "[[255,0,0,255],255,0,true,false]");
    }
}
