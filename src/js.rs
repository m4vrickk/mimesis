//! JavaScript integration: a Boa context with a DOM bridge.
//!
//! Rust exposes a single native function (`__native`) that operates on the
//! document; `prelude.js` builds the DOM API (Element, Node, events, timers,
//! console, location, ...) on top of it.

use std::cell::RefCell;

use boa_engine::{js_string, Context, JsResult, JsString, JsValue, NativeFunction, Source};
use url::Url;

use crate::dom::{Dom, NodeData, NodeId, DOCUMENT};
use crate::{css, html, net};

struct Host {
    dom: Dom,
    log: Vec<String>,
    location: String,
    vw: f32,
    vh: f32,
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

fn native(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let op = arg_str(args, 0, ctx)?;
    match op.as_str() {
        "location" => return Ok(s(with_host(|h| h.location.clone()))),
        "ua" => return Ok(s(net::user_agent())),
        "vw" => return Ok(s(with_host(|h| h.vw.to_string()))),
        "vh" => return Ok(s(with_host(|h| h.vh.to_string()))),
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
        let url = match Url::parse(&base).and_then(|b| b.join(&a2s)) {
            Ok(u) => u,
            Err(e) => return Ok(s(format!("{{\"error\":{}}}", json_escape(&e.to_string())))),
        };
        let headers: Vec<(String, String)> = a3s.lines().filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).filter(|(k, _)| !k.is_empty()).collect();
        let out = match net::request(&a1s.to_ascii_uppercase(), &url, &headers, a4s.as_bytes()) {
            Ok(r) => {
                let hs: Vec<String> = r.headers.iter().map(|(k, v)| format!("{}:{}", json_escape(&k.to_ascii_lowercase()), json_escape(v))).collect();
                format!("{{\"status\":{},\"url\":{},\"headers\":{{{}}},\"body\":{}}}", r.status, json_escape(&r.url), hs.join(","), json_escape(&String::from_utf8_lossy(&r.body)))
            }
            Err(e) => format!("{{\"error\":{}}}", json_escape(&e)),
        };
        return Ok(s(out));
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
            "append" if valid(dom) => {
                let c = a2s.parse::<i64>().unwrap_or(-1);
                if c >= 0 && (c as usize) < dom.nodes.len() && c as usize != uid {
                    // refuse cycles
                    let mut p = Some(uid);
                    let mut cyc = false;
                    while let Some(x) = p {
                        if x == c as usize { cyc = true; break; }
                        p = dom.parent(x);
                    }
                    if !cyc {
                        dom.append(uid, c as usize);
                    }
                }
                JsValue::undefined()
            }
            "insertBefore" if valid(dom) => {
                let c = a2s.parse::<i64>().unwrap_or(-1);
                let r = a3s.parse::<i64>().unwrap_or(-1);
                if c >= 0 && (c as usize) < dom.nodes.len() {
                    dom.insert_before(uid, c as usize, if r >= 0 { Some(r as usize) } else { None });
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
                    dom.append(uid, n);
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
}

/// Run all `<script>` elements (inline and external, in document order) against `dom`.
pub fn run_scripts(dom: Dom, base: &Url, vp: (f32, f32)) -> ScriptResult {
    // gather scripts first
    let mut sources: Vec<(String, String)> = vec![];
    let mut log = vec![];
    for n in dom.descendants(0) {
        let Some(el) = dom.element(n) else { continue };
        if el.tag != "script" {
            continue;
        }
        if let Some(t) = el.attr("type") {
            let t = t.to_ascii_lowercase();
            if !(t.is_empty() || t.contains("javascript") || t == "text/babel" && false) {
                continue; // json, importmap, module (unsupported) …
            }
        }
        if let Some(src) = el.attr("src") {
            match base.join(src).map_err(|e| e.to_string()).and_then(|u| net::fetch_text(&u).map(|t| (u.to_string(), t))) {
                Ok((name, text)) => sources.push((name, text)),
                Err(e) => log.push(format!("script failed: {}", e)),
            }
        } else {
            sources.push((format!("inline-{}", n), dom.text_content(n)));
        }
    }
    if sources.is_empty() {
        return ScriptResult { dom, log };
    }
    HOST.with(|h| *h.borrow_mut() = Some(Host { dom, log, location: base.to_string(), vw: vp.0, vh: vp.1 }));

    let mut ctx = Context::default();
    let _ = ctx.register_global_callable(js_string!("__native"), 1, NativeFunction::from_fn_ptr(native));
    let mut eval = |ctx: &mut Context, name: &str, code: &str| {
        if let Err(e) = ctx.eval(Source::from_bytes(code)) {
            with_host(|h| h.log.push(format!("js error in {}: {}", name, e)));
        }
    };
    eval(&mut ctx, "prelude", include_str!("prelude.js"));
    for (name, code) in &sources {
        eval(&mut ctx, name, code);
        let _ = ctx.run_jobs();
    }
    eval(&mut ctx, "lifecycle", "__fire('DOMContentLoaded'); __fire('load');");
    let _ = ctx.run_jobs();
    eval(&mut ctx, "timers", "__runTimers(2000, 500);");
    let _ = ctx.run_jobs();
    drop(ctx);
    let host = HOST.with(|h| h.borrow_mut().take()).unwrap();
    ScriptResult { dom: host.dom, log: host.log }
}
