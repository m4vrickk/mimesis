//! Layout engine: block flow with margin collapsing, inline formatting with
//! line breaking, flexbox (row/column, wrap, grow/shrink), relative/absolute/fixed
//! positioning, replaced elements and list markers.
//!
//! All coordinates in the resulting tree are absolute page coordinates.

use std::sync::Arc;
use std::collections::HashMap;
use std::rc::Rc;

use crate::css::Color;
use crate::dom::{Dom, NodeData, NodeId, DOCUMENT};
use crate::font::{FontSystem, ShapedRun};
use crate::style::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

pub struct Image {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

#[derive(Default)]
pub struct Resources {
    pub node_images: HashMap<NodeId, Arc<Image>>,
    pub bg_images: HashMap<NodeId, Arc<Image>>,
}

pub struct TextFrag {
    pub x: f32,
    pub baseline: f32,
    pub width: f32,
    pub text: String,
    pub run: Arc<ShapedRun>,
    pub px: f32,
    pub style: Rc<ComputedStyle>,
    pub node: Option<NodeId>,
}

pub enum Frag {
    Text(TextFrag),
    Atomic(Box<LayoutBox>),
}

pub struct Line {
    pub y: f32,
    pub height: f32,
    pub baseline: f32,
    pub frags: Vec<Frag>,
}

pub struct Deco {
    pub rect: Rect,
    pub style: Rc<ComputedStyle>,
    pub left_edge: bool,
    pub right_edge: bool,
}

#[derive(Clone)]
pub struct Marker {
    pub style: ListStyle,
    pub number: u32,
    pub font_px: f32,
    pub color: Color,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Replaced {
    No,
    Image,
    /// canvas / video / iframe / svg / object … (not rendered yet)
    Placeholder,
}

pub struct LayoutBox {
    pub node: Option<NodeId>,
    pub style: Rc<ComputedStyle>,
    pub border_rect: Rect,
    pub padding: [f32; 4],
    pub border: [f32; 4],
    pub children: Vec<LayoutBox>,
    pub lines: Vec<Line>,
    pub decos: Vec<Deco>,
    pub abs_children: Vec<LayoutBox>,
    pub replaced: Replaced,
    pub image: Option<Arc<Image>>,
    pub bg_image: Option<Arc<Image>>,
    pub marker: Option<Marker>,
    pub last_baseline: Option<f32>,
    /// For anonymous boxes: the style of the element they were made for. Text laid out straight in
    /// the anonymous box still carries that style, whose opacity the real box already applies.
    pub host_style: Option<Rc<ComputedStyle>>,
}

impl LayoutBox {
    fn new(node: Option<NodeId>, style: Rc<ComputedStyle>) -> LayoutBox {
        LayoutBox {
            node,
            style,
            border_rect: Rect::default(),
            padding: [0.0; 4],
            border: [0.0; 4],
            children: vec![],
            lines: vec![],
            decos: vec![],
            abs_children: vec![],
            replaced: Replaced::No,
            image: None,
            bg_image: None,
            marker: None,
            last_baseline: None,
            host_style: None,
        }
    }

    pub fn content_rect(&self) -> Rect {
        Rect {
            x: self.border_rect.x + self.border[3] + self.padding[3],
            y: self.border_rect.y + self.border[0] + self.padding[0],
            w: (self.border_rect.w - self.border[1] - self.border[3] - self.padding[1] - self.padding[3]).max(0.0),
            h: (self.border_rect.h - self.border[0] - self.border[2] - self.padding[0] - self.padding[2]).max(0.0),
        }
    }

    pub fn padding_rect(&self) -> Rect {
        Rect {
            x: self.border_rect.x + self.border[3],
            y: self.border_rect.y + self.border[0],
            w: (self.border_rect.w - self.border[1] - self.border[3]).max(0.0),
            h: (self.border_rect.h - self.border[0] - self.border[2]).max(0.0),
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        self.border_rect.x += dx;
        self.border_rect.y += dy;
        for l in &mut self.lines {
            l.y += dy;
            l.baseline += dy;
            for f in &mut l.frags {
                match f {
                    Frag::Text(t) => {
                        t.x += dx;
                        t.baseline += dy;
                    }
                    Frag::Atomic(b) => b.translate(dx, dy),
                }
            }
        }
        for d in &mut self.decos {
            d.rect.x += dx;
            d.rect.y += dy;
        }
        for c in &mut self.children {
            c.translate(dx, dy);
        }
        for c in &mut self.abs_children {
            c.translate(dx, dy);
        }
        if let Some(b) = &mut self.last_baseline {
            *b += dy;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Class {
    None,
    Block,
    Inline,
    Atomic,
    Abs,
}

struct PendingAbs {
    node: NodeId,
    x: f32,
    y: f32,
}

enum InlineItem {
    Text { text: String, style: Rc<ComputedStyle>, node: Option<NodeId> },
    Open(Rc<ComputedStyle>),
    Close(Rc<ComputedStyle>),
    Br,
    Atomic { node: NodeId, style: Rc<ComputedStyle> },
}

enum Tok {
    Word { text: String, style: Rc<ComputedStyle>, brk: bool, node: Option<NodeId> },
    Space { style: Rc<ComputedStyle> },
    Newline,
    Atomic { node: NodeId, style: Rc<ComputedStyle> },
    Open(Rc<ComputedStyle>),
    Close(Rc<ComputedStyle>),
}

struct Flow {
    children: Vec<LayoutBox>,
    height: f32,
    max_right: f32,
}

pub struct Layouter<'a> {
    dom: &'a Dom,
    styles: Vec<Option<Rc<ComputedStyle>>>,
    fonts: &'a FontSystem,
    res: &'a Resources,
    vw: f32,
    vh: f32,
    mc_cache: HashMap<NodeId, f32>,
    abs_stack: Vec<Vec<PendingAbs>>,
    suppress_abs: u32,
    cb_h: Option<f32>,
    cur_cw: f32,
    default_style: Rc<ComputedStyle>,
}

pub fn collapse(a: f32, b: f32) -> f32 {
    if a >= 0.0 && b >= 0.0 {
        a.max(b)
    } else if a < 0.0 && b < 0.0 {
        a.min(b)
    } else {
        a + b
    }
}

fn is_replaced_tag(tag: &str) -> bool {
    matches!(tag, "img" | "svg" | "canvas" | "video" | "iframe" | "object" | "embed" | "audio")
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x3040..=0x30FF)
}

pub fn layout_document(dom: &Dom, styles: &Styles, fonts: &FontSystem, res: &Resources, vw: f32, vh: f32) -> Option<LayoutBox> {
    let html = dom.find_by_tag("html")?;
    let rc_styles: Vec<Option<Rc<ComputedStyle>>> = styles.by_node.iter().map(|s| s.clone().map(Rc::new)).collect();
    let default_style = Rc::new(ComputedStyle::default());
    let mut l = Layouter {
        dom,
        styles: rc_styles,
        fonts,
        res,
        vw,
        vh,
        mc_cache: HashMap::new(),
        abs_stack: vec![vec![]],
        suppress_abs: 0,
        cb_h: Some(vh),
        cur_cw: vw,
        default_style,
    };
    let hs = l.styles[html].clone()?;
    let mut root = l.layout_box(html, &hs, 0.0, 0.0, vw, None);
    // resolve viewport-level absolute boxes
    let pending = l.abs_stack.pop().unwrap_or_default();
    let cb = Rect { x: 0.0, y: 0.0, w: vw, h: vh };
    for p in pending {
        let b = l.layout_abs(p, cb);
        root.abs_children.push(b);
    }
    Some(root)
}

impl<'a> Layouter<'a> {
    fn style_of(&self, node: NodeId) -> Option<Rc<ComputedStyle>> {
        self.styles.get(node).and_then(|s| s.clone())
    }

    /// Style that applies to text inside `node`'s parent.
    fn parent_style_of(&self, node: NodeId) -> Rc<ComputedStyle> {
        let mut p = self.dom.parent(node);
        while let Some(pp) = p {
            if let Some(s) = self.style_of(pp) {
                return s;
            }
            p = self.dom.parent(pp);
        }
        self.default_style.clone()
    }

    fn classify(&self, node: NodeId) -> Class {
        match &self.dom.nodes[node].data {
            NodeData::Text(t) => {
                if t.is_empty() {
                    Class::None
                } else {
                    Class::Inline
                }
            }
            NodeData::Element(el) => {
                let Some(s) = self.style_of(node) else { return Class::None };
                if s.display == Display::None {
                    return Class::None;
                }
                if s.out_of_flow() {
                    return Class::Abs;
                }
                if s.floated && matches!(s.display, Display::Block | Display::Inline | Display::ListItem) {
                    return Class::Atomic;
                }
                match s.display {
                    Display::Block | Display::ListItem | Display::Flex => Class::Block,
                    Display::InlineBlock | Display::InlineFlex => Class::Atomic,
                    Display::Inline => {
                        if is_replaced_tag(&el.tag) {
                            Class::Atomic
                        } else {
                            Class::Inline
                        }
                    }
                    Display::None => Class::None,
                }
            }
            _ => Class::None,
        }
    }

    fn mpx(&self, s: &ComputedStyle, side: usize) -> f32 {
        s.margin[side].px_or(self.cur_cw, 0.0)
    }

    fn kids(&self, node: NodeId) -> Vec<NodeId> {
        self.dom.children(node).to_vec()
    }

    fn is_blank_text(&self, n: NodeId) -> bool {
        matches!(&self.dom.nodes[n].data, NodeData::Text(t) if t.chars().all(|c| c.is_whitespace()))
            && self.parent_style_of(n).white_space != WhiteSpace::Pre
    }

    fn inline_has_content(&self, node: NodeId) -> bool {
        match self.classify(node) {
            Class::None | Class::Abs => false,
            Class::Atomic | Class::Block => true,
            Class::Inline => match &self.dom.nodes[node].data {
                NodeData::Text(_) => !self.is_blank_text(node),
                NodeData::Element(el) => {
                    el.tag == "br" || self.dom.children(node).iter().any(|&c| self.inline_has_content(c))
                }
                _ => false,
            },
        }
    }

    // ------------------------------------------------------------------
    // Margin collapsing helpers
    // ------------------------------------------------------------------

    fn collapsible_top(&self, s: &ComputedStyle) -> bool {
        matches!(s.display, Display::Block | Display::ListItem)
            && !s.clip_overflow
            && !s.out_of_flow()
            && !s.floated
            && s.padding[0].px_or(self.cur_cw, 0.0) == 0.0
            && s.border_width[0] == 0.0
    }

    fn collapsible_bottom(&self, s: &ComputedStyle) -> bool {
        matches!(s.display, Display::Block | Display::ListItem)
            && !s.clip_overflow
            && !s.out_of_flow()
            && !s.floated
            && s.padding[2].px_or(self.cur_cw, 0.0) == 0.0
            && s.border_width[2] == 0.0
            && s.height.is_auto()
            && s.min_height.is_auto()
    }

    fn first_block_child(&self, node: NodeId) -> Option<NodeId> {
        for &k in self.dom.children(node) {
            match self.classify(k) {
                Class::None | Class::Abs => continue,
                Class::Block => return Some(k),
                _ => {
                    if self.inline_has_content(k) {
                        return None;
                    }
                }
            }
        }
        None
    }

    fn last_block_child(&self, node: NodeId) -> Option<NodeId> {
        for &k in self.dom.children(node).iter().rev() {
            match self.classify(k) {
                Class::None | Class::Abs => continue,
                Class::Block => return Some(k),
                _ => {
                    if self.inline_has_content(k) {
                        return None;
                    }
                }
            }
        }
        None
    }

    fn margin_top_eff(&self, node: NodeId) -> f32 {
        let Some(s) = self.style_of(node) else { return 0.0 };
        let mut m = self.mpx(&s, 0);
        if self.collapsible_top(&s) {
            if let Some(fc) = self.first_block_child(node) {
                m = collapse(m, self.margin_top_eff(fc));
            }
        }
        m
    }

    fn margin_bottom_eff(&self, node: NodeId) -> f32 {
        let Some(s) = self.style_of(node) else { return 0.0 };
        let mut m = self.mpx(&s, 2);
        if self.collapsible_bottom(&s) {
            if let Some(lc) = self.last_block_child(node) {
                m = collapse(m, self.margin_bottom_eff(lc));
            }
        }
        m
    }

    // ------------------------------------------------------------------
    // Sizing
    // ------------------------------------------------------------------

    fn pbm_h(&self, s: &ComputedStyle, basis: f32) -> f32 {
        s.padding_px(1, basis) + s.padding_px(3, basis) + s.border_width[1] + s.border_width[3]
    }

    fn pbm_v(&self, s: &ComputedStyle, basis: f32) -> f32 {
        s.padding_px(0, basis) + s.padding_px(2, basis) + s.border_width[0] + s.border_width[2]
    }

    fn replaced_content_size(&self, node: NodeId, s: &ComputedStyle, avail: f32) -> (f32, f32) {
        let el = self.dom.element(node).unwrap();
        let z = crate::style::zoom();
        let attr_px = |n: &str| el.attr(n).and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok()).map(|v| v * z);
        let is_canvas = el.tag == "canvas";
        // a canvas is as big as its bitmap attributes say (300x150 by default); CSS sizes keep that ratio
        let nat = if is_canvas {
            Some((attr_px("width").unwrap_or(300.0 * z), attr_px("height").unwrap_or(150.0 * z)))
        } else {
            self.res.node_images.get(&node).map(|i| (i.w as f32 * z, i.h as f32 * z))
        };
        let mut w = s.width.resolve(avail);
        let mut h = s.height.resolve(self.cb_h.unwrap_or(0.0));
        if s.height.resolve(0.0).is_none() && !matches!(s.height, Length::Auto) && self.cb_h.is_none() {
            h = None;
        }
        if w.is_none() && !is_canvas {
            w = attr_px("width");
        }
        if h.is_none() && !is_canvas {
            h = attr_px("height");
        }
        let ratio = match (nat, w, h) {
            (Some((nw, nh)), _, _) if nh > 0.0 => nw / nh,
            (_, Some(w), Some(h)) if h > 0.0 => w / h,
            _ => 2.0,
        };
        let (mut cw, mut ch) = match (w, h) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w / ratio),
            (None, Some(h)) => (h * ratio, h),
            (None, None) => match nat {
                Some((nw, nh)) => (nw, nh),
                None => match el.tag.as_str() {
                    "img" => (0.0, 0.0),
                    "audio" => (300.0 * z, 32.0 * z),
                    _ => (300.0 * z, 150.0 * z),
                },
            },
        };
        if let Some(max) = s.max_width.resolve(avail) {
            if cw > max {
                ch *= max / cw;
                cw = max;
            }
        }
        if let Some(min) = s.min_width.resolve(avail) {
            if cw < min {
                cw = min;
            }
        }
        (cw.max(0.0), ch.max(0.0))
    }

    /// Border-box width, left and right margin for a block-level box in a container of width `cw`.
    fn block_width(&mut self, node: NodeId, s: &ComputedStyle, cw: f32) -> (f32, f32, f32) {
        let pbm = self.pbm_h(s, cw);
        let mlp = s.margin[3].resolve(cw);
        let mrp = s.margin[1].resolve(cw);
        let is_replaced = self.dom.element(node).map_or(false, |e| is_replaced_tag(&e.tag));
        let mut explicit: Option<f32> = None; // border-box
        if is_replaced {
            let (w, _) = self.replaced_content_size(node, s, cw);
            explicit = Some(w + pbm);
        } else if let Some(w) = s.width.resolve(cw) {
            explicit = Some(if s.border_box { w } else { w + pbm });
        }
        let mut border_w = explicit.unwrap_or(cw - mlp.unwrap_or(0.0) - mrp.unwrap_or(0.0));
        let clamp_bw = |bw: f32| -> f32 {
            let mut bw = bw;
            if let Some(max) = s.max_width.resolve(cw) {
                let max_b = if s.border_box { max } else { max + pbm };
                bw = bw.min(max_b);
            }
            if let Some(min) = s.min_width.resolve(cw) {
                let min_b = if s.border_box { min } else { min + pbm };
                bw = bw.max(min_b);
            }
            bw
        };
        let clamped = clamp_bw(border_w);
        let was_clamped = (clamped - border_w).abs() > 0.01;
        border_w = clamped.max(pbm);
        let free = cw - border_w;
        let (ml, mr) = if explicit.is_some() || was_clamped {
            match (mlp, mrp) {
                (None, None) => (free.max(0.0) / 2.0, free.max(0.0) / 2.0),
                (None, Some(r)) => ((free - r).max(0.0), r),
                (Some(l), None) => (l, (free - l).max(0.0)),
                (Some(l), Some(r)) => (l, r),
            }
        } else {
            (mlp.unwrap_or(0.0), mrp.unwrap_or(0.0))
        };
        (border_w, ml, mr)
    }

    /// Border-box width for shrink-to-fit boxes (inline-block, flex items without width, abs).
    fn shrink_width(&mut self, node: NodeId, s: &ComputedStyle, avail: f32) -> f32 {
        let pbm = self.pbm_h(s, avail);
        let is_replaced = self.dom.element(node).map_or(false, |e| is_replaced_tag(&e.tag));
        if is_replaced {
            let (w, _) = self.replaced_content_size(node, s, avail);
            return w + pbm;
        }
        let mut bw = if let Some(w) = s.width.resolve(avail) {
            if s.border_box { w } else { w + pbm }
        } else {
            self.max_content_w(node).min((avail - 0.0).max(pbm))
        };
        if let Some(max) = s.max_width.resolve(avail) {
            bw = bw.min(if s.border_box { max } else { max + pbm });
        }
        if let Some(min) = s.min_width.resolve(avail) {
            bw = bw.max(if s.border_box { min } else { min + pbm });
        }
        bw.max(pbm)
    }

    /// Max-content border-box width of `node` (no wrapping).
    fn max_content_w(&mut self, node: NodeId) -> f32 {
        if let Some(&v) = self.mc_cache.get(&node) {
            return v;
        }
        let Some(s) = self.style_of(node) else { return 0.0 };
        let pbm = self.pbm_h(&s, self.cur_cw);
        let is_replaced = self.dom.element(node).map_or(false, |e| is_replaced_tag(&e.tag));
        let v = if is_replaced {
            self.replaced_content_size(node, &s, self.vw).0 + pbm
        } else if let Some(w) = s.width.resolve(self.cur_cw).filter(|_| !matches!(s.width, Length::Percent(_))) {
            if s.border_box { w } else { w + pbm }
        } else {
            let inner = self.max_content_inner(node, &s);
            let mut bw = inner + pbm;
            if let Some(max) = s.max_width.resolve(self.cur_cw).filter(|_| !matches!(s.max_width, Length::Percent(_))) {
                bw = bw.min(if s.border_box { max } else { max + pbm });
            }
            if let Some(min) = s.min_width.resolve(self.cur_cw).filter(|_| !matches!(s.min_width, Length::Percent(_))) {
                bw = bw.max(if s.border_box { min } else { min + pbm });
            }
            bw
        };
        self.mc_cache.insert(node, v);
        v
    }

    fn outer_mc(&mut self, node: NodeId) -> f32 {
        let s = match self.style_of(node) {
            Some(s) => s,
            None => return 0.0,
        };
        let ml = s.margin[3].px_or(self.cur_cw, 0.0);
        let mr = s.margin[1].px_or(self.cur_cw, 0.0);
        self.max_content_w(node) + ml + mr
    }

    fn max_content_inner(&mut self, node: NodeId, s: &Rc<ComputedStyle>) -> f32 {
        let kids = self.kids(node);
        if matches!(s.display, Display::Flex | Display::InlineFlex) {
            let gap_row = s.column_gap.px_or(self.vw, 0.0);
            let is_row = matches!(s.flex_direction, FlexDirection::Row | FlexDirection::RowReverse);
            let mut sum = 0.0f32;
            let mut mx = 0.0f32;
            let mut n = 0;
            for k in kids {
                match self.classify(k) {
                    Class::None | Class::Abs => continue,
                    _ => {}
                }
                if self.is_blank_text(k) {
                    continue;
                }
                let w = match &self.dom.nodes[k].data {
                    NodeData::Text(_) => {
                        let items = vec![InlineItem::Text { text: self.dom.text_content(k), style: s.clone(), node: None }];
                        self.inline_max(&items, s)
                    }
                    _ => self.outer_mc(k),
                };
                sum += w;
                mx = mx.max(w);
                n += 1;
            }
            return if is_row { sum + gap_row * (n.max(1) - 1) as f32 } else { mx };
        }
        let mut best = 0.0f32;
        let mut run: Vec<NodeId> = vec![];
        let flush = |this: &mut Self, run: &mut Vec<NodeId>, best: &mut f32| {
            if run.iter().any(|&n| this.inline_has_content(n)) {
                let mut items = vec![];
                let mut dummy = vec![];
                this.collect_inline(run, &mut items, &mut dummy);
                let w = this.inline_max(&items, s);
                *best = best.max(w);
            }
            run.clear();
        };
        for k in kids {
            match self.classify(k) {
                Class::None | Class::Abs => {}
                Class::Block => {
                    flush(self, &mut run, &mut best);
                    let w = self.outer_mc(k);
                    best = best.max(w);
                }
                _ => run.push(k),
            }
        }
        flush(self, &mut run, &mut best);
        best
    }

    fn inline_max(&mut self, items: &[InlineItem], container: &Rc<ComputedStyle>) -> f32 {
        let toks = self.tokenize(items);
        let mut x = 0.0f32;
        let mut best = 0.0f32;
        for t in &toks {
            match t {
                Tok::Word { text, style, .. } => x += self.word_width(text, style),
                Tok::Space { style } => x += self.space_width(style),
                Tok::Newline => {
                    best = best.max(x);
                    x = 0.0;
                }
                Tok::Atomic { node, .. } => {
                    let w = self.outer_mc(*node);
                    x += w;
                }
                Tok::Open(s) => x += s.margin_px(3, 0.0) + s.padding_px(3, 0.0) + s.border_width[3],
                Tok::Close(s) => x += s.margin_px(1, 0.0) + s.padding_px(1, 0.0) + s.border_width[1],
            }
        }
        let _ = container;
        best.max(x)
    }

    fn font_for(&self, s: &ComputedStyle) -> usize {
        self.fonts.pick(&s.font_family, s.font_weight, s.italic)
    }

    fn word_width(&self, text: &str, s: &ComputedStyle) -> f32 {
        let f = self.font_for(s);
        self.fonts.shape(f, text, s.font_size, s.letter_spacing).width
    }

    fn space_width(&self, s: &ComputedStyle) -> f32 {
        self.word_width(" ", s)
    }

    // ------------------------------------------------------------------
    // Box layout
    // ------------------------------------------------------------------

    /// Lay out `node` as a box whose border-box has width `border_w` and top-left corner at (x, y).
    fn layout_box(&mut self, node: NodeId, s: &Rc<ComputedStyle>, x: f32, y: f32, border_w: f32, force_h: Option<f32>) -> LayoutBox {
        let basis = self.cur_cw;
        let pad = [s.padding_px(0, basis), s.padding_px(1, basis), s.padding_px(2, basis), s.padding_px(3, basis)];
        let bd = s.border_width;
        let mut b = LayoutBox::new(Some(node), s.clone());
        b.padding = pad;
        b.border = bd;
        b.bg_image = self.res.bg_images.get(&node).cloned();
        let content_x = x + bd[3] + pad[3];
        let content_y = y + bd[0] + pad[0];
        let content_w = (border_w - bd[1] - bd[3] - pad[1] - pad[3]).max(0.0);
        let vpad = pad[0] + pad[2] + bd[0] + bd[2];

        // replaced elements
        if let Some(el) = self.dom.element(node) {
            if is_replaced_tag(&el.tag) {
                let (_, ch) = self.replaced_content_size(node, s, self.cur_cw.max(border_w));
                let h = force_h.unwrap_or(ch + vpad);
                b.border_rect = Rect { x, y, w: border_w, h };
                b.replaced = if el.tag == "canvas" || (el.tag == "img" && self.res.node_images.contains_key(&node)) { Replaced::Image } else { Replaced::Placeholder };
                b.image = self.res.node_images.get(&node).cloned();
                if el.tag == "img" && b.image.is_none() {
                    b.replaced = Replaced::Placeholder;
                }
                return b;
            }
        }

        let positioned = s.is_positioned();
        if positioned {
            self.abs_stack.push(vec![]);
        }

        // declared height (for percent resolution in children)
        let declared_h = s.height.resolve(self.cb_h.unwrap_or(f32::NAN)).filter(|v| !v.is_nan()).map(|h| if s.border_box { (h - vpad).max(0.0) } else { h });
        let child_cb_h = match (force_h, declared_h) {
            (Some(fh), _) => Some((fh - vpad).max(0.0)),
            (None, d) => d,
        };
        let saved_cb_h = self.cb_h;
        let saved_cw = self.cur_cw;
        self.cb_h = child_cb_h;
        self.cur_cw = content_w;

        // The root element establishes a block formatting context: margins never collapse through it.
        let is_root = self.dom.tag(node) == Some("html");
        let collapse_top = self.collapsible_top(s) && !is_root;
        let collapse_bottom = self.collapsible_bottom(s) && !is_root;

        let content_h_natural;
        if matches!(s.display, Display::Flex | Display::InlineFlex) {
            let (children, h) = self.layout_flex_children(node, s, content_x, content_y, content_w, child_cb_h);
            b.children = children;
            content_h_natural = h;
        } else {
            let flow = self.layout_flow(node, s, content_x, content_y, content_w, collapse_top, collapse_bottom);
            let _ = flow.max_right;
            b.children = flow.children;
            content_h_natural = flow.height;
        }
        self.cb_h = saved_cb_h;
        self.cur_cw = saved_cw;

        // final height
        let mut content_h = match (force_h, declared_h) {
            (Some(fh), _) => (fh - vpad).max(0.0),
            (None, Some(d)) => d,
            (None, None) => content_h_natural,
        };
        if force_h.is_none() {
            let min_h = s.min_height.resolve(self.cb_h.unwrap_or(f32::NAN)).filter(|v| !v.is_nan());
            let max_h = s.max_height.resolve(self.cb_h.unwrap_or(f32::NAN)).filter(|v| !v.is_nan());
            if let Some(mx) = max_h {
                content_h = content_h.min(if s.border_box { (mx - vpad).max(0.0) } else { mx });
            }
            if let Some(mn) = min_h {
                content_h = content_h.max(if s.border_box { (mn - vpad).max(0.0) } else { mn });
            }
        }
        b.border_rect = Rect { x, y, w: border_w, h: content_h + vpad };

        // list marker
        if s.display == Display::ListItem && s.list_style != ListStyle::None {
            let number = self.list_number(node);
            b.marker = Some(Marker { style: s.list_style, number, font_px: s.font_size, color: s.color });
        }
        b.last_baseline = Self::compute_last_baseline(&b);

        // out-of-flow descendants whose containing block is this box
        if positioned {
            let pending = self.abs_stack.pop().unwrap_or_default();
            let cb = b.padding_rect();
            for p in pending {
                let ab = self.layout_abs(p, cb);
                b.abs_children.push(ab);
            }
            if s.position == Position::Relative {
                let dx = if let Some(l) = s.inset[3].resolve(border_w) {
                    l
                } else {
                    -s.inset[1].px_or(border_w, 0.0)
                };
                let dy = if let Some(t) = s.inset[0].resolve(self.cb_h.unwrap_or(0.0)) {
                    t
                } else {
                    -s.inset[2].px_or(self.cb_h.unwrap_or(0.0), 0.0)
                };
                b.translate(dx, dy);
            }
        }
        b
    }

    fn compute_last_baseline(b: &LayoutBox) -> Option<f32> {
        if let Some(l) = b.lines.last() {
            return Some(l.baseline);
        }
        for c in b.children.iter().rev() {
            if let Some(bl) = c.last_baseline {
                return Some(bl);
            }
        }
        None
    }

    fn list_number(&self, node: NodeId) -> u32 {
        let Some(p) = self.dom.parent(node) else { return 1 };
        let mut n = self
            .dom
            .element(p)
            .and_then(|e| e.attr("start"))
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(1);
        for &sib in self.dom.children(p) {
            if sib == node {
                break;
            }
            if self.style_of(sib).map_or(false, |s| s.display == Display::ListItem) {
                n += 1;
            }
        }
        n.max(0) as u32
    }

    fn layout_abs(&mut self, p: PendingAbs, cb: Rect) -> LayoutBox {
        let s = self.style_of(p.node).unwrap_or_else(|| self.default_style.clone());
        let saved_cw = self.cur_cw;
        self.cur_cw = cb.w;
        let pbm_h = self.pbm_h(&s, cb.w);
        let pbm_v = self.pbm_v(&s, cb.w);
        let ml = s.margin[3].px_or(cb.w, 0.0);
        let mr = s.margin[1].px_or(cb.w, 0.0);
        let mt = s.margin[0].px_or(cb.w, 0.0);
        let mb = s.margin[2].px_or(cb.w, 0.0);
        let left = s.inset[3].resolve(cb.w);
        let right = s.inset[1].resolve(cb.w);
        let top = s.inset[0].resolve(cb.h);
        let bottom = s.inset[2].resolve(cb.h);

        let border_w = if let Some(w) = s.width.resolve(cb.w) {
            if s.border_box { w } else { w + pbm_h }
        } else if let (Some(l), Some(r)) = (left, right) {
            (cb.w - l - r - ml - mr).max(pbm_h)
        } else {
            let avail = (cb.w - left.unwrap_or(0.0) - right.unwrap_or(0.0) - ml - mr).max(0.0);
            self.shrink_width(p.node, &s, avail.max(1.0))
        };
        let (border_w, _) = {
            let mut bw = border_w;
            if let Some(max) = s.max_width.resolve(cb.w) {
                bw = bw.min(if s.border_box { max } else { max + pbm_h });
            }
            if let Some(min) = s.min_width.resolve(cb.w) {
                bw = bw.max(if s.border_box { min } else { min + pbm_h });
            }
            (bw, 0)
        };
        let force_h = if let Some(h) = s.height.resolve(cb.h) {
            Some(if s.border_box { h } else { h + pbm_v })
        } else if let (Some(t), Some(bt)) = (top, bottom) {
            Some((cb.h - t - bt - mt - mb).max(pbm_v))
        } else {
            None
        };
        let x = match (left, right) {
            (Some(l), _) => cb.x + l + ml,
            (None, Some(r)) => cb.x + cb.w - r - mr - border_w,
            _ => p.x + ml,
        };
        let y0 = match top {
            Some(t) => cb.y + t + mt,
            None => p.y + mt,
        };
        let saved_cb_h = self.cb_h;
        let mut b = self.layout_box(p.node, &s, x, y0, border_w, force_h);
        self.cb_h = saved_cb_h;
        if top.is_none() {
            if let Some(bt) = bottom {
                let target_y = cb.y + cb.h - bt - mb - b.border_rect.h;
                b.translate(0.0, target_y - b.border_rect.y);
            }
        }
        self.cur_cw = saved_cw;
        b
    }

    // ------------------------------------------------------------------
    // Block flow
    // ------------------------------------------------------------------

    fn layout_flow(&mut self, node: NodeId, style: &Rc<ComputedStyle>, cx: f32, cy: f32, cw: f32, collapse_top: bool, collapse_bottom: bool) -> Flow {
        let kids = self.kids(node);
        let mut children: Vec<LayoutBox> = vec![];
        let mut cursor = cy;
        let mut pending_margin = 0.0f32;
        let mut first_in_flow = true;
        let mut run: Vec<NodeId> = vec![];
        let mut max_right = cx;

        macro_rules! flush_run {
            () => {
                if run.iter().any(|&n| self.inline_has_content(n)) {
                    let gap = pending_margin;
                    pending_margin = 0.0;
                    let top = cursor + gap;
                    let anon = self.layout_anonymous_inline(node, style, &run, cx, top, cw);
                    cursor = top + anon.border_rect.h;
                    max_right = max_right.max(anon.border_rect.right());
                    children.push(anon);
                    first_in_flow = false;
                }
                run.clear();
            };
        }

        for kid in kids {
            match self.classify(kid) {
                Class::None => {}
                Class::Abs => {
                    if self.suppress_abs == 0 {
                        let y = cursor + pending_margin;
                        let fixed = self.style_of(kid).map_or(false, |s| s.position == Position::Fixed);
                        let p = PendingAbs { node: kid, x: cx, y };
                        if fixed {
                            self.abs_stack[0].push(p);
                        } else if let Some(top) = self.abs_stack.last_mut() {
                            top.push(p);
                        }
                    }
                }
                Class::Inline | Class::Atomic => run.push(kid),
                Class::Block => {
                    flush_run!();
                    let Some(cs) = self.style_of(kid) else { continue };
                    let saved_cw = self.cur_cw;
                    self.cur_cw = cw;
                    let (bw, ml, _mr) = self.block_width(kid, &cs, cw);
                    let mt_eff = self.margin_top_eff(kid);
                    let gap = if first_in_flow && collapse_top { 0.0 } else { collapse(pending_margin, mt_eff) };
                    let top = cursor + gap;
                    let bb = self.margin_bottom_eff(kid);
                    let b = self.layout_box(kid, &cs, cx + ml, top, bw, None);
                    self.cur_cw = saved_cw;
                    cursor = top + b.border_rect.h;
                    pending_margin = bb;
                    max_right = max_right.max(b.border_rect.right());
                    children.push(b);
                    first_in_flow = false;
                }
            }
        }
        flush_run!();
        let _ = first_in_flow;
        let height = if collapse_bottom { cursor - cy } else { cursor + pending_margin - cy };
        Flow { children, height, max_right }
    }

    fn layout_anonymous_inline(&mut self, parent: NodeId, parent_style: &Rc<ComputedStyle>, run: &[NodeId], x: f32, y: f32, w: f32) -> LayoutBox {
        let _ = parent;
        let mut anon_style = (**parent_style).clone();
        anon_style.display = Display::Block;
        anon_style.margin = [Length::Px(0.0); 4];
        anon_style.padding = [Length::Px(0.0); 4];
        anon_style.border_width = [0.0; 4];
        anon_style.background_color = Color::TRANSPARENT;
        anon_style.background_image = None;
        anon_style.width = Length::Auto;
        anon_style.height = Length::Auto;
        anon_style.position = Position::Static;
        anon_style.opacity = 1.0;
        anon_style.clip_overflow = false;
        let anon_style = Rc::new(anon_style);
        let mut b = LayoutBox::new(None, anon_style.clone());
        b.host_style = Some(parent_style.clone());
        let mut items = vec![];
        let mut abs_nodes = vec![];
        self.collect_inline(run, &mut items, &mut abs_nodes);
        for n in abs_nodes {
            if self.suppress_abs == 0 {
                let fixed = self.style_of(n).map_or(false, |s| s.position == Position::Fixed);
                let p = PendingAbs { node: n, x, y };
                if fixed {
                    self.abs_stack[0].push(p);
                } else if let Some(top) = self.abs_stack.last_mut() {
                    top.push(p);
                }
            }
        }
        let (lines, decos, h) = self.layout_lines(&items, &anon_style, x, y, w);
        b.lines = lines;
        b.decos = decos;
        b.border_rect = Rect { x, y, w, h };
        b.last_baseline = Self::compute_last_baseline(&b);
        b
    }

    // ------------------------------------------------------------------
    // Inline layout
    // ------------------------------------------------------------------

    fn collect_inline(&mut self, nodes: &[NodeId], out: &mut Vec<InlineItem>, abs: &mut Vec<NodeId>) {
        for &n in nodes {
            match &self.dom.nodes[n].data {
                NodeData::Text(t) => {
                    let style = self.parent_style_of(n);
                    out.push(InlineItem::Text { text: t.clone(), style, node: Some(n) });
                }
                NodeData::Element(el) => match self.classify(n) {
                    Class::None => {}
                    Class::Abs => abs.push(n),
                    Class::Atomic | Class::Block => {
                        let style = self.style_of(n).unwrap();
                        out.push(InlineItem::Atomic { node: n, style });
                    }
                    Class::Inline => {
                        let style = self.style_of(n).unwrap();
                        if el.tag == "br" {
                            out.push(InlineItem::Br);
                        } else {
                            out.push(InlineItem::Open(style.clone()));
                            let kids = self.kids(n);
                            self.collect_inline(&kids, out, abs);
                            out.push(InlineItem::Close(style));
                        }
                    }
                },
                _ => {}
            }
        }
    }

    fn transform_text(&self, text: &str, s: &ComputedStyle) -> String {
        match s.text_transform {
            TextTransform::None => text.to_string(),
            TextTransform::Upper => text.to_uppercase(),
            TextTransform::Lower => text.to_lowercase(),
            TextTransform::Capitalize => {
                let mut out = String::with_capacity(text.len());
                let mut start = true;
                for c in text.chars() {
                    if start && c.is_alphabetic() {
                        out.extend(c.to_uppercase());
                        start = false;
                    } else {
                        out.push(c);
                        if c.is_whitespace() {
                            start = true;
                        } else if c.is_alphabetic() {
                            start = false;
                        }
                    }
                }
                out
            }
        }
    }

    fn tokenize(&self, items: &[InlineItem]) -> Vec<Tok> {
        let mut toks = vec![];
        let mut prev_space = true;
        for item in items {
            match item {
                InlineItem::Text { text, style, node } => {
                    let text = self.transform_text(text, style);
                    let ws = style.white_space;
                    let preserve = matches!(ws, WhiteSpace::Pre | WhiteSpace::PreWrap);
                    let mut word = String::new();
                    macro_rules! flush_word {
                        () => {
                            if !word.is_empty() {
                                toks.push(Tok::Word { text: std::mem::take(&mut word), style: style.clone(), brk: prev_space, node: *node });
                                prev_space = false;
                            }
                        };
                    }
                    for c in text.chars() {
                        if c == '\n' && (preserve || ws == WhiteSpace::PreLine) {
                            flush_word!();
                            toks.push(Tok::Newline);
                            prev_space = true;
                        } else if c == '\t' && preserve {
                            flush_word!();
                            for _ in 0..4 {
                                toks.push(Tok::Space { style: style.clone() });
                            }
                        } else if c.is_whitespace() && c != '\u{a0}' {
                            flush_word!();
                            if preserve {
                                toks.push(Tok::Space { style: style.clone() });
                            } else if !prev_space {
                                toks.push(Tok::Space { style: style.clone() });
                                prev_space = true;
                            }
                        } else if is_cjk(c) {
                            flush_word!();
                            word.push(c);
                            flush_word!();
                            prev_space = true; // allow a break before the next glyph
                        } else if c == '\u{a0}' {
                            word.push(' ');
                        } else if c.is_control() {
                            // drop
                        } else {
                            word.push(c);
                        }
                    }
                    flush_word!();
                }
                InlineItem::Open(s) => toks.push(Tok::Open(s.clone())),
                InlineItem::Close(s) => toks.push(Tok::Close(s.clone())),
                InlineItem::Br => {
                    toks.push(Tok::Newline);
                    prev_space = true;
                }
                InlineItem::Atomic { node, style } => {
                    toks.push(Tok::Atomic { node: *node, style: style.clone() });
                    prev_space = false;
                }
            }
        }
        toks
    }

    fn line_metrics(&self, s: &ComputedStyle) -> (f32, f32) {
        let f = self.font_for(s);
        let (asc, desc, gap) = self.fonts.metrics(f, s.font_size);
        let lh = match s.line_height {
            LineHeight::Normal => asc + desc + gap,
            LineHeight::Mult(m) => m * s.font_size,
            LineHeight::Px(p) => p,
        };
        let hl = (lh - (asc + desc)) / 2.0;
        (asc + hl, desc + hl)
    }

    fn layout_lines(&mut self, items: &[InlineItem], container: &Rc<ComputedStyle>, x: f32, y: f32, width: f32) -> (Vec<Line>, Vec<Deco>, f32) {
        struct PFrag {
            x: f32,
            kind: PKind,
        }
        enum PKind {
            Text { text: String, run: Arc<ShapedRun>, px: f32, style: Rc<ComputedStyle>, width: f32, space: bool, above: f32, below: f32, node: Option<NodeId> },
            Atomic { b: Box<LayoutBox>, w: f32, above: f32, below: f32, ml: f32, mt: f32 },
            Spacer(f32),
        }
        struct Span {
            style: Rc<ComputedStyle>,
            x0: f32,
            left_edge: bool,
            has: bool,
        }
        struct Pending {
            x0: f32,
            x1: f32,
            style: Rc<ComputedStyle>,
            left: bool,
            right: bool,
        }

        let toks = self.tokenize(items);
        let mut lines: Vec<Line> = vec![];
        let mut decos: Vec<Deco> = vec![];
        let mut cur: Vec<PFrag> = vec![];
        let mut cur_x = 0.0f32;
        let mut has_content = false;
        let mut spans: Vec<Span> = vec![];
        let mut line_decos: Vec<Pending> = vec![];
        let mut y_cur = y;
        let (strut_above, strut_below) = self.line_metrics(container);
        let strut_font = self.font_for(container);

        // finishing a line
        macro_rules! finish_line {
            () => {{
                // trim trailing spaces
                while let Some(last) = cur.last() {
                    if let PKind::Text { space: true, width, .. } = &last.kind {
                        cur_x -= *width;
                        cur.pop();
                    } else {
                        break;
                    }
                }
                // close open spans for this line
                for sp in spans.iter_mut() {
                    if sp.has {
                        line_decos.push(Pending { x0: sp.x0, x1: cur_x, style: sp.style.clone(), left: sp.left_edge, right: false });
                    }
                    sp.x0 = 0.0;
                    sp.left_edge = false;
                    sp.has = false;
                }
                let mut above = strut_above;
                let mut below = strut_below;
                for f in &cur {
                    match &f.kind {
                        PKind::Text { above: a, below: b, .. } => {
                            above = above.max(*a);
                            below = below.max(*b);
                        }
                        PKind::Atomic { above: a, below: b, .. } => {
                            above = above.max(*a);
                            below = below.max(*b);
                        }
                        PKind::Spacer(_) => {}
                    }
                }
                let height = above + below;
                let baseline = y_cur + above;
                let free = (width - cur_x).max(0.0);
                let off = match container.text_align {
                    TextAlign::Center => free / 2.0,
                    TextAlign::Right => free,
                    _ => 0.0,
                };
                let mut frags = vec![];
                for f in cur.drain(..) {
                    let fx = x + off + f.x;
                    match f.kind {
                        PKind::Text { text, run, px, style, width, space: _, node, .. } => {
                            frags.push(Frag::Text(TextFrag { x: fx, baseline, width, text, run, px, style, node }));
                        }
                        PKind::Atomic { mut b, ml, mt, above: a, .. } => {
                            b.translate(fx + ml, baseline - a + mt);
                            frags.push(Frag::Atomic(b));
                        }
                        PKind::Spacer(_) => {}
                    }
                }
                for d in line_decos.drain(..) {
                    let (asc, desc, _) = self.fonts.metrics(self.fonts.pick(&d.style.font_family, d.style.font_weight, d.style.italic), d.style.font_size);
                    let pt = d.style.padding_px(0, 0.0) + d.style.border_width[0];
                    let pb = d.style.padding_px(2, 0.0) + d.style.border_width[2];
                    decos.push(Deco {
                        rect: Rect { x: x + off + d.x0, y: baseline - asc - pt, w: (d.x1 - d.x0).max(0.0), h: asc + desc + pt + pb },
                        style: d.style,
                        left_edge: d.left,
                        right_edge: d.right,
                    });
                }
                lines.push(Line { y: y_cur, height, baseline, frags });
                y_cur += height;
                cur_x = 0.0;
                has_content = false;
            }};
        }

        let _ = strut_font;
        for tok in &toks {
            match tok {
                Tok::Newline => {
                    finish_line!();
                }
                Tok::Space { style } => {
                    if !has_content && !matches!(style.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap) {
                        continue;
                    }
                    let f = self.font_for(style);
                    let run = self.fonts.shape(f, " ", style.font_size, style.letter_spacing);
                    let (a, b) = self.line_metrics(style);
                    cur.push(PFrag { x: cur_x, kind: PKind::Text { text: " ".into(), run: run.clone(), px: style.font_size, style: style.clone(), width: run.width, space: true, above: a, below: b, node: None } });
                    cur_x += run.width;
                }
                Tok::Word { text, style, brk, node } => {
                    let f = self.font_for(style);
                    let run = self.fonts.shape(f, text, style.font_size, style.letter_spacing);
                    let w = run.width;
                    let can_wrap = !matches!(style.white_space, WhiteSpace::NoWrap | WhiteSpace::Pre);
                    if can_wrap && *brk && has_content && cur_x + w > width + 0.01 {
                        finish_line!();
                    }
                    let (a, b) = self.line_metrics(style);
                    cur.push(PFrag { x: cur_x, kind: PKind::Text { text: text.clone(), run, px: style.font_size, style: style.clone(), width: w, space: false, above: a, below: b, node: *node } });
                    cur_x += w;
                    has_content = true;
                    for sp in spans.iter_mut() {
                        sp.has = true;
                    }
                }
                Tok::Open(s) => {
                    let sp = s.margin_px(3, width) + s.padding_px(3, width) + s.border_width[3];
                    if sp != 0.0 {
                        cur.push(PFrag { x: cur_x, kind: PKind::Spacer(sp) });
                    }
                    spans.push(Span { style: s.clone(), x0: cur_x + s.margin_px(3, width), left_edge: true, has: false });
                    cur_x += sp;
                }
                Tok::Close(s) => {
                    let sp = s.margin_px(1, width) + s.padding_px(1, width) + s.border_width[1];
                    cur_x += sp;
                    if let Some(pos) = spans.iter().rposition(|sp| Rc::ptr_eq(&sp.style, s)) {
                        let span = spans.remove(pos);
                        let x1 = cur_x - s.margin_px(1, width);
                        let has_bg = span.style.background_color.a > 0 || span.style.border_width.iter().any(|&b| b > 0.0);
                        if has_bg && span.has {
                            line_decos.push(Pending { x0: span.x0, x1, style: span.style.clone(), left: span.left_edge, right: true });
                        }
                    }
                    if sp != 0.0 {
                        cur.push(PFrag { x: cur_x - sp, kind: PKind::Spacer(sp) });
                    }
                }
                Tok::Atomic { node, style } => {
                    let saved_cw = self.cur_cw;
                    let is_block_like = matches!(self.classify(*node), Class::Block);
                    let bw = if is_block_like { width.max(1.0) } else { self.shrink_width(*node, style, width.max(1.0)) };
                    let ml = style.margin[3].px_or(width, 0.0);
                    let mr = style.margin[1].px_or(width, 0.0);
                    let mt = style.margin[0].px_or(width, 0.0);
                    let mb = style.margin[2].px_or(width, 0.0);
                    self.cur_cw = width;
                    let b = self.layout_box(*node, style, 0.0, 0.0, bw, None);
                    self.cur_cw = saved_cw;
                    let outer_w = bw + ml + mr;
                    if has_content && cur_x + outer_w > width + 0.01 && !matches!(style.white_space, WhiteSpace::NoWrap) {
                        finish_line!();
                    }
                    let bh = b.border_rect.h;
                    let above = match b.last_baseline {
                        Some(bl) if b.replaced == Replaced::No && !b.lines.is_empty() || b.last_baseline.is_some() && b.replaced == Replaced::No => mt + bl,
                        _ => mt + bh,
                    };
                    let below = mt + bh + mb - above;
                    cur.push(PFrag { x: cur_x, kind: PKind::Atomic { b: Box::new(b), w: bw, above, below, ml, mt } });
                    cur_x += outer_w;
                    has_content = true;
                    for sp in spans.iter_mut() {
                        sp.has = true;
                    }
                }
            }
        }
        if has_content || !cur.is_empty() || !line_decos.is_empty() {
            finish_line!();
        }
        let h = y_cur - y;
        (lines, decos, h)
    }

    // ------------------------------------------------------------------
    // Flexbox
    // ------------------------------------------------------------------

    fn layout_flex_children(&mut self, node: NodeId, style: &Rc<ComputedStyle>, cx: f32, cy: f32, cw: f32, cont_h: Option<f32>) -> (Vec<LayoutBox>, f32) {
        struct Item {
            node: Option<NodeId>,
            run: Vec<NodeId>,
            style: Rc<ComputedStyle>,
            margin: [f32; 4],
            auto_margin: [bool; 4],
            pbm_main: f32,
            base: f32, // border-box main size
            grow: f32,
            shrink: f32,
            main: f32,
            order: i32,
            b: Option<LayoutBox>,
        }
        let is_row = matches!(style.flex_direction, FlexDirection::Row | FlexDirection::RowReverse);
        let reverse = matches!(style.flex_direction, FlexDirection::RowReverse | FlexDirection::ColumnReverse);
        let main_gap = if is_row { style.column_gap.px_or(cw, 0.0) } else { style.row_gap.px_or(cont_h.unwrap_or(0.0), 0.0) };
        let cross_gap = if is_row { style.row_gap.px_or(cw, 0.0) } else { style.column_gap.px_or(cw, 0.0) };

        // CSS grid is approximated as a wrapping flex row whose items get their track widths
        let grid_tracks: Option<Vec<f32>> = if style.is_grid {
            let gap = style.column_gap.px_or(cw, 0.0);
            let mut tracks = style.grid_cols.clone();
            if let Some(min) = style.grid_auto_min {
                let n = (((cw + gap) / (min.max(1.0) + gap)).floor() as usize).clamp(1, 64);
                tracks = vec![GridTrack::Fr(1.0); n];
            }
            if tracks.is_empty() {
                tracks = vec![GridTrack::Fr(1.0)];
            }
            let n = tracks.len();
            let fixed: f32 = tracks.iter().map(|t| match t { GridTrack::Px(p) => *p, GridTrack::Pct(p) => p * cw / 100.0, _ => 0.0 }).sum();
            let frs: f32 = tracks.iter().map(|t| match t { GridTrack::Fr(f) => *f, GridTrack::Auto => 1.0, _ => 0.0 }).sum::<f32>().max(0.0001);
            let free = (cw - gap * (n as f32 - 1.0) - fixed).max(0.0);
            Some(tracks.iter().map(|t| match t { GridTrack::Px(p) => *p, GridTrack::Pct(p) => p * cw / 100.0, GridTrack::Fr(f) => free * f / frs, GridTrack::Auto => free / frs }).collect())
        } else {
            None
        };
        let grid_gap = style.column_gap.px_or(cw, 0.0);
        let mut grid_col = 0usize;
        let mut items: Vec<Item> = vec![];
        for kid in self.kids(node) {
            let class = self.classify(kid);
            match class {
                Class::None => continue,
                Class::Abs => {
                    if self.suppress_abs == 0 {
                        let fixed = self.style_of(kid).map_or(false, |s| s.position == Position::Fixed);
                        let p = PendingAbs { node: kid, x: cx, y: cy };
                        if fixed {
                            self.abs_stack[0].push(p);
                        } else if let Some(top) = self.abs_stack.last_mut() {
                            top.push(p);
                        }
                    }
                    continue;
                }
                _ => {}
            }
            let is_text = matches!(self.dom.nodes[kid].data, NodeData::Text(_));
            if is_text && self.is_blank_text(kid) {
                continue;
            }
            let mut st: ComputedStyle = if is_text {
                let mut s = (**style).clone();
                s.margin = [Length::Px(0.0); 4];
                s.padding = [Length::Px(0.0); 4];
                s.border_width = [0.0; 4];
                s.background_color = Color::TRANSPARENT;
                s.width = Length::Auto;
                s.height = Length::Auto;
                s.flex_grow = 0.0;
                s.flex_shrink = 1.0;
                s.flex_basis = Length::Auto;
                s.order = 0;
                s.opacity = 1.0;
                s
            } else {
                (*self.style_of(kid).unwrap()).clone()
            };
            if matches!(st.display, Display::Inline | Display::InlineBlock) {
                st.display = Display::Block;
            }
            if matches!(st.display, Display::InlineFlex) {
                st.display = Display::Flex;
            }
            st.floated = false;
            if let Some(tr) = &grid_tracks {
                let n = tr.len();
                let span = st.grid_span.clamp(1, n);
                if grid_col + span > n {
                    grid_col = 0;
                }
                let w: f32 = tr[grid_col..grid_col + span].iter().sum::<f32>() + grid_gap * (span as f32 - 1.0);
                grid_col += span;
                if grid_col >= n {
                    grid_col = 0;
                }
                let ml = st.margin[3].px_or(cw, 0.0);
                let mr = st.margin[1].px_or(cw, 0.0);
                st.border_box = true;
                st.width = Length::Px((w - ml - mr - 0.01).max(0.0));
                st.flex_grow = 0.0;
                st.flex_shrink = 0.0;
                st.flex_basis = Length::Auto;
            }
            let st = Rc::new(st);
            items.push(Item {
                node: if is_text { None } else { Some(kid) },
                run: if is_text { vec![kid] } else { vec![] },
                margin: [0.0; 4],
                auto_margin: [false; 4],
                pbm_main: 0.0,
                base: 0.0,
                grow: st.flex_grow,
                shrink: st.flex_shrink,
                main: 0.0,
                order: st.order,
                style: st,
                b: None,
            });
        }
        items.sort_by_key(|i| i.order);
        if reverse {
            items.reverse();
        }

        // Measure bases
        let main_avail = if is_row { cw } else { cont_h.unwrap_or(f32::INFINITY) };
        let saved_cw = self.cur_cw;
        self.cur_cw = cw;
        for it in items.iter_mut() {
            let s = it.style.clone();
            for side in 0..4 {
                it.auto_margin[side] = s.margin[side].is_auto();
                it.margin[side] = s.margin[side].px_or(cw, 0.0);
            }
            let pbm_h = self.pbm_h(&s, cw);
            let pbm_v = self.pbm_v(&s, cw);
            it.pbm_main = if is_row { pbm_h } else { pbm_v };
            // node for measuring: anonymous text items measure through their own run
            it.base = if is_row {
                let basis = match s.flex_basis {
                    Length::Auto => s.width,
                    other => other,
                };
                match basis.resolve(cw) {
                    Some(v) => {
                        if s.border_box { v } else { v + pbm_h }
                    }
                    None => match it.node {
                        Some(n) => {
                            // content size
                            let is_replaced = self.dom.element(n).map_or(false, |e| is_replaced_tag(&e.tag));
                            if is_replaced {
                                self.replaced_content_size(n, &s, cw).0 + pbm_h
                            } else {
                                let inner = self.max_content_inner(n, &s);
                                inner + pbm_h
                            }
                        }
                        None => {
                            let mut items_in = vec![];
                            let mut dummy = vec![];
                            self.collect_inline(&it.run.clone(), &mut items_in, &mut dummy);
                            self.inline_max(&items_in, &s) + pbm_h
                        }
                    },
                }
            } else {
                let basis = match s.flex_basis {
                    Length::Auto => s.height,
                    other => other,
                };
                match basis.resolve(cont_h.unwrap_or(f32::NAN)).filter(|v| !v.is_nan()) {
                    Some(v) => {
                        if s.border_box { v } else { v + pbm_v }
                    }
                    None => {
                        // natural height via a trial layout at the container width
                        let bw = (cw - it.margin[1] - it.margin[3]).max(0.0);
                        self.suppress_abs += 1;
                        let tb = self.layout_flex_item(it.node, &it.run, &s, 0.0, 0.0, bw, None);
                        self.suppress_abs -= 1;
                        tb.border_rect.h
                    }
                }
            };
            it.base = it.base.max(it.pbm_main);
        }

        // Break into lines
        let mut lines: Vec<Vec<usize>> = vec![];
        {
            let mut cur: Vec<usize> = vec![];
            let mut used = 0.0f32;
            for (i, it) in items.iter().enumerate() {
                let outer = it.base + if is_row { it.margin[1] + it.margin[3] } else { it.margin[0] + it.margin[2] };
                let add = if cur.is_empty() { outer } else { outer + main_gap };
                if style.flex_wrap && !cur.is_empty() && used + add > main_avail + 0.01 {
                    lines.push(std::mem::take(&mut cur));
                    used = 0.0;
                }
                used += if cur.is_empty() { outer } else { outer + main_gap };
                cur.push(i);
            }
            if !cur.is_empty() {
                lines.push(cur);
            }
        }

        let single_line = lines.len() <= 1;
        let cross_avail: Option<f32> = if is_row { cont_h } else { Some(cw) };
        let mut out_children: Vec<LayoutBox> = vec![];
        let mut cross_cursor = if is_row { cy } else { cx };
        let mut total_main_extent = 0.0f32;

        for (li, line) in lines.iter().enumerate() {
            // Resolve flexible lengths
            let n = line.len();
            let outer_margin = |it: &Item| if is_row { it.margin[1] + it.margin[3] } else { it.margin[0] + it.margin[2] };
            let sum_base: f32 = line.iter().map(|&i| items[i].base + outer_margin(&items[i])).sum::<f32>() + main_gap * (n.saturating_sub(1)) as f32;
            let free = if main_avail.is_finite() { main_avail - sum_base } else { 0.0 };
            let total_grow: f32 = line.iter().map(|&i| items[i].grow).sum();
            for &i in line {
                items[i].main = items[i].base;
            }
            let mut remaining = free;
            if free > 0.0 && total_grow > 0.0 {
                for &i in line {
                    let g = items[i].grow;
                    items[i].main = items[i].base + free * g / total_grow;
                }
                remaining = 0.0;
            } else if free < 0.0 {
                let total_scaled: f32 = line.iter().map(|&i| items[i].shrink * items[i].base).sum();
                if total_scaled > 0.0 {
                    for &i in line {
                        let sc = items[i].shrink * items[i].base;
                        let v = items[i].base + free * sc / total_scaled;
                        items[i].main = v.max(items[i].pbm_main);
                    }
                    remaining = 0.0;
                }
            }
            // clamp by min/max (row only)
            if is_row {
                for &i in line {
                    let s = items[i].style.clone();
                    let pbm = items[i].pbm_main;
                    if let Some(mx) = s.max_width.resolve(cw) {
                        let m = if s.border_box { mx } else { mx + pbm };
                        items[i].main = items[i].main.min(m);
                    }
                    if let Some(mn) = s.min_width.resolve(cw) {
                        let m = if s.border_box { mn } else { mn + pbm };
                        items[i].main = items[i].main.max(m);
                    }
                }
            }
            // auto margins on the main axis absorb remaining space
            let auto_count: usize = line
                .iter()
                .map(|&i| {
                    let it = &items[i];
                    if is_row { it.auto_margin[1] as usize + it.auto_margin[3] as usize } else { it.auto_margin[0] as usize + it.auto_margin[2] as usize }
                })
                .sum();
            let mut auto_share = 0.0;
            if remaining > 0.0 && auto_count > 0 {
                auto_share = remaining / auto_count as f32;
                remaining = 0.0;
            }
            // Justify
            let (mut start_off, between) = {
                let j = match (style.justify_content, reverse) {
                    (Justify::Start, true) => Justify::End,
                    (Justify::End, true) => Justify::Start,
                    (j, _) => j,
                };
                let r = remaining.max(0.0);
                match j {
                    Justify::Start => (0.0, 0.0),
                    Justify::End => (r, 0.0),
                    Justify::Center => (r / 2.0, 0.0),
                    Justify::SpaceBetween => (0.0, if n > 1 { r / (n - 1) as f32 } else { 0.0 }),
                    Justify::SpaceAround => (r / n as f32 / 2.0, r / n as f32),
                    Justify::SpaceEvenly => (r / (n + 1) as f32, r / (n + 1) as f32),
                }
            };
            if reverse && style.justify_content == Justify::Start && remaining > 0.0 {
                start_off = remaining;
            }

            // Lay out items on this line (first pass: natural cross sizes)
            let mut line_cross = 0.0f32;
            for &i in line {
                let it = &mut items[i];
                let s = it.style.clone();
                let (mt, mb, ml, mr) = (it.margin[0], it.margin[2], it.margin[3], it.margin[1]);
                let b = if is_row {
                    let bw = it.main;
                    self.layout_flex_item(it.node, &it.run, &s, 0.0, 0.0, bw, None)
                } else {
                    let cross_w = if s.width.resolve(cw).is_some() {
                        let w = s.width.resolve(cw).unwrap();
                        if s.border_box { w } else { w + self.pbm_h(&s, cw) }
                    } else if (s.align_self.unwrap_or(style.align_items)) == Align::Stretch && !it.auto_margin[1] && !it.auto_margin[3] {
                        (cw - ml - mr).max(0.0)
                    } else {
                        let mc = match it.node {
                            Some(nn) => self.max_content_w(nn),
                            None => cw,
                        };
                        mc.min(cw - ml - mr).max(0.0)
                    };
                    let natural_h = it.base;
                    let force = if (it.main - natural_h).abs() > 0.5 { Some(it.main) } else { None };
                    self.layout_flex_item(it.node, &it.run, &s, 0.0, 0.0, cross_w, force)
                };
                let outer_cross = if is_row { b.border_rect.h + mt + mb } else { b.border_rect.w + ml + mr };
                line_cross = line_cross.max(outer_cross);
                it.b = Some(b);
            }
            if single_line {
                if let Some(ca) = cross_avail {
                    if is_row || true {
                        line_cross = line_cross.max(ca);
                        if !is_row {
                            line_cross = ca;
                        } else {
                            line_cross = ca;
                        }
                    }
                }
            }

            // second pass: alignment + positioning
            let mut main_pos = if is_row { cx } else { cy } + start_off;
            for (k, &i) in line.iter().enumerate() {
                let it = &mut items[i];
                let s = it.style.clone();
                let align = s.align_self.unwrap_or(style.align_items);
                let (mt, mr, mb, ml) = (it.margin[0], it.margin[1], it.margin[2], it.margin[3]);
                let mut b = it.b.take().unwrap();
                let (am_t, am_r, am_b, am_l) = (it.auto_margin[0], it.auto_margin[1], it.auto_margin[2], it.auto_margin[3]);
                let (mut ml, mut mr, mut mt, mut mb) = (ml, mr, mt, mb);
                if is_row {
                    if am_l {
                        ml += auto_share;
                    }
                    if am_r {
                        mr += auto_share;
                    }
                    // cross axis (vertical)
                    let outer_h = b.border_rect.h + mt + mb;
                    let free_cross = line_cross - outer_h;
                    let mut stretch_h = None;
                    let mut offset = 0.0;
                    if am_t || am_b {
                        let cnt = am_t as u32 + am_b as u32;
                        let share = free_cross.max(0.0) / cnt as f32;
                        if am_t {
                            mt += share;
                        }
                        if am_b {
                            mb += share;
                        }
                    } else {
                        match align {
                            Align::Stretch => {
                                if s.height.is_auto() && free_cross > 0.5 {
                                    stretch_h = Some(line_cross - mt - mb);
                                }
                            }
                            Align::Start | Align::Baseline => {}
                            Align::Center => offset = free_cross / 2.0,
                            Align::End => offset = free_cross,
                        }
                    }
                    if let Some(h) = stretch_h {
                        let bw = b.border_rect.w;
                        b = self.layout_flex_item(it.node, &it.run, &s, 0.0, 0.0, bw, Some(h));
                    }
                    let x = main_pos + ml;
                    let y = cross_cursor + mt + offset.max(0.0);
                    b.translate(x, y);
                    main_pos += ml + b.border_rect.w + mr + between + main_gap;
                } else {
                    if am_t {
                        mt += auto_share;
                    }
                    if am_b {
                        mb += auto_share;
                    }
                    let outer_w = b.border_rect.w + ml + mr;
                    let free_cross = line_cross - outer_w;
                    let mut offset = 0.0;
                    if am_l || am_r {
                        let cnt = am_l as u32 + am_r as u32;
                        let share = free_cross.max(0.0) / cnt as f32;
                        if am_l {
                            ml += share;
                        }
                        if am_r {
                            mr += share;
                        }
                    } else {
                        match align {
                            Align::Center => offset = free_cross / 2.0,
                            Align::End => offset = free_cross,
                            _ => {}
                        }
                    }
                    let x = cross_cursor + ml + offset.max(0.0);
                    let y = main_pos + mt;
                    b.translate(x, y);
                    main_pos += mt + b.border_rect.h + mb + between + main_gap;
                }
                let _ = (k, mr);
                out_children.push(b);
            }
            let line_main_extent = if is_row { main_pos - main_gap - between - cx } else { main_pos - main_gap - between - cy };
            total_main_extent = total_main_extent.max(line_main_extent);
            cross_cursor += line_cross + if li + 1 < lines.len() { cross_gap } else { 0.0 };
        }
        self.cur_cw = saved_cw;

        let content_h = if is_row { (cross_cursor - cy).max(0.0) } else { total_main_extent.max(0.0) };
        (out_children, content_h)
    }

    fn layout_flex_item(&mut self, node: Option<NodeId>, run: &[NodeId], s: &Rc<ComputedStyle>, x: f32, y: f32, border_w: f32, force_h: Option<f32>) -> LayoutBox {
        match node {
            Some(n) => {
                let saved = self.cb_h;
                let b = self.layout_box(n, s, x, y, border_w, force_h);
                self.cb_h = saved;
                b
            }
            None => {
                let mut b = self.layout_anonymous_inline(0, s, run, x, y, border_w);
                if let Some(h) = force_h {
                    b.border_rect.h = h;
                }
                b
            }
        }
    }
}

/// Background propagated to the canvas: html's, falling back to body's.
pub fn canvas_background(dom: &Dom, styles: &Styles) -> Color {
    if let Some(html) = dom.find_by_tag("html") {
        if let Some(s) = styles.get(html) {
            if s.background_color.a > 0 {
                return s.background_color;
            }
        }
    }
    if let Some(body) = dom.find_by_tag("body") {
        if let Some(s) = styles.get(body) {
            if s.background_color.a > 0 {
                return s.background_color;
            }
        }
    }
    let _ = DOCUMENT;
    Color::WHITE
}
