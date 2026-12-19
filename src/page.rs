//! Page pipeline: load -> parse -> styles -> layout -> paint.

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

#[derive(Clone, Copy)]
pub struct RenderOptions {
    pub width: u32,
    pub height: u32,
    pub full_page: bool,
    pub dump_layout: bool,
    pub dump_dom: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions { width: 1024, height: 768, full_page: true, dump_layout: false, dump_dom: false }
    }
}

pub struct Rendered {
    pub canvas: Canvas,
    pub title: String,
    pub log: Vec<String>,
    pub layout_dump: String,
    pub dom_html: String,
}

fn decode_image(bytes: &[u8]) -> Option<Rc<Image>> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    Some(Rc::new(Image { w: img.width(), h: img.height(), rgba: img.into_raw() }))
}

fn collect_sheets(dom: &Dom, base: &Url, vp: (f32, f32), log: &mut Vec<String>) -> Vec<Stylesheet> {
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
                    match base.join(href).map_err(|e| e.to_string()).and_then(|u| net::fetch_text(&u).map(|t| (u, t))) {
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
            match base.join(imp).map_err(|e| e.to_string()).and_then(|u| net::fetch_text(&u).map(|t| (u, t))) {
                Ok((u, t)) => load_sheet(&t, &u, vp, depth + 1, out, log),
                Err(e) => log.push(format!("@import failed: {}", e)),
            }
        }
    }
    out.push(sheet);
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

pub fn render_html(html_src: &str, base: &Url, opts: RenderOptions, fonts: &FontSystem) -> Rendered {
    let mut log = vec![];
    let dom0 = html::parse(html_src);
    let vp = (opts.width as f32, opts.height as f32);
    let res = crate::js::run_scripts(dom0, base, vp);
    log.extend(res.log);
    let dom0 = res.dom;
    let title = dom0.find_by_tag("title").map(|t| dom0.text_content(t).trim().to_string()).unwrap_or_default();
    render_dom(dom0, base, opts, fonts, title, log)
}

pub fn render_dom(mut dom: Dom, base: &Url, opts: RenderOptions, fonts: &FontSystem, title: String, mut log: Vec<String>) -> Rendered {
    let dom_html = if opts.dump_dom { dom.serialize(0, true) } else { String::new() };
    let vp = (opts.width as f32, opts.height as f32);
    let author = collect_sheets(&dom, base, vp, &mut log);
    prepare_for_layout(&mut dom);
    let ua = Stylesheet::parse(style::UA_CSS, vp);
    let styles = style::compute_styles(&dom, &ua, &author, StyleCtx { viewport_w: vp.0, viewport_h: vp.1 });

    // images
    let mut res = Resources::default();
    let mut cache: HashMap<String, Option<Rc<Image>>> = HashMap::new();
    let mut fetched = 0;
    let mut get = |src: &str, log: &mut Vec<String>| -> Option<Rc<Image>> {
        let u = base.join(src).ok()?;
        if let Some(c) = cache.get(u.as_str()) {
            return c.clone();
        }
        if fetched >= 60 {
            return None;
        }
        fetched += 1;
        let img = match net::fetch(&u) {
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
            }
        }
        let _ = matches!(dom.nodes[n].data, NodeData::Text(_));
    }

    let bg = layout::canvas_background(&dom, &styles);
    let root = layout::layout_document(&dom, &styles, fonts, &res, vp.0, vp.1);
    let (w, h) = match &root {
        Some(r) => {
            let dh = paint::document_height(r).ceil().max(1.0);
            (opts.width, if opts.full_page { (dh as u32).max(opts.height).min(16384) } else { opts.height })
        }
        None => (opts.width, opts.height),
    };
    let layout_dump = match (&root, opts.dump_layout) {
        (Some(r), true) => crate::inspect::dump_layout(&dom, r),
        _ => String::new(),
    };
    let canvas = match &root {
        Some(r) => paint::paint(r, fonts, bg, w, h),
        None => Canvas::new(w, h, bg),
    };
    Rendered { canvas, title, log, layout_dump, dom_html }
}
