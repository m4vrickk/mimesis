//! Cascade: matches rules to elements and produces computed styles.

use std::collections::HashMap;
use std::rc::Rc;

use crate::css::{self, Color, Declaration, Stylesheet};
use crate::dom::{Dom, NodeData, NodeId, DOCUMENT};

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    /// CSS angle in degrees (0 = to top, 90 = to right) or a corner direction
    pub angle: GradDir,
    pub stops: Vec<(Color, Option<f32>)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradDir {
    Angle(f32),
    /// (x_sign, y_sign): `to bottom right` = (1, 1)
    Corner(i8, i8),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub dx: f32,
    pub dy: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GridTrack {
    Px(f32),
    Pct(f32),
    Fr(f32),
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    Auto,
    Px(f32),
    Percent(f32),
    /// `calc()` reduced to `percent% + px`.
    Calc(f32, f32),
    /// `clamp(lo, v, hi)`, each as `(percent, px)`
    Clamp((f32, f32), (f32, f32), (f32, f32)),
    /// `min(a, b)` / `max(a, b)` (bool: is max)
    MinMax((f32, f32), (f32, f32), bool),
}

impl Length {
    pub fn resolve(self, basis: f32) -> Option<f32> {
        match self {
            Length::Auto => None,
            Length::Px(p) => Some(p),
            Length::Percent(p) => Some(p * basis / 100.0),
            Length::Calc(p, px) => Some(p * basis / 100.0 + px),
            Length::Clamp(lo, v, hi) => {
                let f = |t: (f32, f32)| t.0 * basis / 100.0 + t.1;
                Some(f(v).max(f(lo)).min(f(hi).max(f(lo))))
            }
            Length::MinMax(a, b, is_max) => {
                let f = |t: (f32, f32)| t.0 * basis / 100.0 + t.1;
                Some(if is_max { f(a).max(f(b)) } else { f(a).min(f(b)) })
            }
        }
    }
    pub fn px_or(self, basis: f32, default: f32) -> f32 {
        self.resolve(basis).unwrap_or(default)
    }
    pub fn is_auto(self) -> bool {
        matches!(self, Length::Auto)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Display {
    None,
    Block,
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    ListItem,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TextAlign {
    Left,
    Right,
    Center,
    Justify,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WhiteSpace {
    Normal,
    Pre,
    NoWrap,
    PreWrap,
    PreLine,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TextTransform {
    None,
    Upper,
    Lower,
    Capitalize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    Normal,
    Mult(f32),
    Px(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Justify {
    Start,
    End,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Align {
    Stretch,
    Start,
    End,
    Center,
    Baseline,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ListStyle {
    None,
    Disc,
    Circle,
    Square,
    Decimal,
}

#[derive(Debug, Clone)]
pub struct ComputedStyle {
    pub display: Display,
    pub position: Position,
    pub visible: bool,
    pub clip_overflow: bool,
    pub z_index: Option<i32>,
    pub floated: bool,
    pub opacity: f32,

    pub color: Color,
    pub background_color: Color,
    pub background_image: Option<String>,
    /// `mask-image: url(..)`; painted as a tinted, centred, contained image (see paint.rs)
    pub mask_image: Option<String>,
    pub gradient: Option<Rc<Gradient>>,
    pub box_shadow: Option<Shadow>,

    pub font_size: f32,
    pub font_weight: u16,
    pub italic: bool,
    pub font_family: String,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    pub underline: bool,
    pub line_through: bool,
    pub white_space: WhiteSpace,
    pub text_transform: TextTransform,
    pub letter_spacing: f32,
    pub list_style: ListStyle,

    pub margin: [Length; 4], // top right bottom left
    pub padding: [Length; 4],
    pub border_width: [f32; 4],
    pub border_visible: [bool; 4],
    pub border_color: [Color; 4],
    border_color_set: [Option<Color>; 4],
    pub border_radius: Length,

    pub width: Length,
    pub height: Length,
    pub min_width: Length,
    pub max_width: Length,
    pub min_height: Length,
    pub max_height: Length,
    pub border_box: bool,
    pub inset: [Length; 4], // top right bottom left

    pub flex_direction: FlexDirection,
    pub flex_wrap: bool,
    /// `display: grid` is laid out as a wrapping flex row with computed track widths
    pub is_grid: bool,
    pub grid_cols: Vec<GridTrack>,
    /// `repeat(auto-fill|auto-fit, minmax(MIN, 1fr))`: the minimum track width
    pub grid_auto_min: Option<f32>,
    /// `grid-column: span N` (usize::MAX = whole row)
    pub grid_span: usize,
    pub justify_content: Justify,
    pub align_items: Align,
    pub align_self: Option<Align>,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Length,
    pub row_gap: Length,
    pub column_gap: Length,
    pub order: i32,

    pub custom: Rc<HashMap<String, String>>,
    /// `animation-*` and `transition-*` declarations (see anim.rs)
    pub motion: crate::anim::Motion,
    pub transform: Option<crate::anim::Transform>,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        ComputedStyle {
            display: Display::Inline,
            position: Position::Static,
            visible: true,
            clip_overflow: false,
            z_index: None,
            floated: false,
            opacity: 1.0,
            color: Color::BLACK,
            background_color: Color::TRANSPARENT,
            background_image: None,
            mask_image: None,
            gradient: None,
            box_shadow: None,
            font_size: 16.0,
            font_weight: 400,
            italic: false,
            font_family: "sans-serif".into(),
            line_height: LineHeight::Normal,
            text_align: TextAlign::Left,
            underline: false,
            line_through: false,
            white_space: WhiteSpace::Normal,
            text_transform: TextTransform::None,
            letter_spacing: 0.0,
            list_style: ListStyle::Disc,
            margin: [Length::Px(0.0); 4],
            padding: [Length::Px(0.0); 4],
            border_width: [0.0; 4],
            border_visible: [false; 4],
            border_color: [Color::BLACK; 4],
            border_color_set: [None; 4],
            border_radius: Length::Px(0.0),
            width: Length::Auto,
            height: Length::Auto,
            min_width: Length::Auto,
            max_width: Length::Auto,
            min_height: Length::Auto,
            max_height: Length::Auto,
            border_box: false,
            inset: [Length::Auto; 4],
            flex_direction: FlexDirection::Row,
            flex_wrap: false,
            is_grid: false,
            grid_cols: vec![],
            grid_auto_min: None,
            grid_span: 1,
            justify_content: Justify::Start,
            align_items: Align::Stretch,
            align_self: None,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Length::Auto,
            row_gap: Length::Px(0.0),
            column_gap: Length::Px(0.0),
            order: 0,
            custom: Rc::new(HashMap::new()),
            motion: Default::default(),
            transform: None,
        }
    }
}

impl ComputedStyle {
    /// Start from the parent's inherited properties.
    fn inherit_from(parent: &ComputedStyle) -> ComputedStyle {
        ComputedStyle {
            color: parent.color,
            font_size: parent.font_size,
            font_weight: parent.font_weight,
            italic: parent.italic,
            font_family: parent.font_family.clone(),
            line_height: parent.line_height,
            text_align: parent.text_align,
            underline: parent.underline,
            line_through: parent.line_through,
            white_space: parent.white_space,
            text_transform: parent.text_transform,
            letter_spacing: parent.letter_spacing,
            list_style: parent.list_style,
            visible: parent.visible,
            custom: parent.custom.clone(),
            ..ComputedStyle::default()
        }
    }

    pub fn margin_px(&self, side: usize, basis: f32) -> f32 {
        self.margin[side].px_or(basis, 0.0)
    }
    pub fn padding_px(&self, side: usize, basis: f32) -> f32 {
        self.padding[side].px_or(basis, 0.0).max(0.0)
    }
    pub fn is_positioned(&self) -> bool {
        self.position != Position::Static
    }
    pub fn out_of_flow(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }
}

thread_local! {
    static ZOOM: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
}

/// Device scale: CSS px -> device px. Set before computing styles.
pub fn set_zoom(z: f32) {
    ZOOM.with(|c| c.set(z.clamp(0.25, 8.0)));
}
pub fn zoom() -> f32 {
    ZOOM.with(|c| c.get())
}

#[derive(Clone, Copy)]
pub struct StyleCtx {
    pub viewport_w: f32,
    pub viewport_h: f32,
}

// ---------------------------------------------------------------------------
// Value parsing
// ---------------------------------------------------------------------------

struct LenCtx {
    font_size: f32,
    root_font_size: f32,
    vw: f32,
    vh: f32,
}

fn parse_number_unit(s: &str) -> Option<(f32, &str)> {
    let end = s
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || ((c == '-' || c == '+') && i == 0) || ((c == 'e' || c == 'E') && false)))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    let n: f32 = s[..end].parse().ok()?;
    Some((n, &s[end..]))
}

fn parse_length(value: &str, lc: &LenCtx) -> Option<Length> {
    let v = value.trim().to_ascii_lowercase();
    if v == "auto" || v == "none" || v == "normal" {
        return Some(Length::Auto);
    }
    if let Some(inner) = v.strip_prefix("calc(").and_then(|s| s.strip_suffix(')')) {
        let (p, px) = eval_calc(inner, lc)?;
        return Some(if p == 0.0 { Length::Px(px) } else { Length::Calc(p, px) });
    }
    let fname = ["min(", "max(", "clamp("].into_iter().find(|f| v.starts_with(f));
    if let (Some(f), Some(inner)) = (fname, v.strip_prefix("min(").or_else(|| v.strip_prefix("max(")).or_else(|| v.strip_prefix("clamp(")).and_then(|s| s.strip_suffix(')'))) {
        let args: Vec<(f32, f32)> = css::split_top_level(inner, ',').into_iter().filter_map(|a| eval_calc(a.trim(), lc)).collect();
        return match (f, args.as_slice()) {
            ("clamp(", [lo, v, hi]) => Some(Length::Clamp(*lo, *v, *hi)),
            ("min(", [a, rest @ ..]) | ("max(", [a, rest @ ..]) if !rest.is_empty() => {
                // fold longer lists pairwise by keeping the first two (a good approximation for min/max of 3+)
                Some(Length::MinMax(*a, rest[0], f == "max("))
            }
            ("min(", [a]) | ("max(", [a]) => Some(if a.0 == 0.0 { Length::Px(a.1) } else { Length::Calc(a.0, a.1) }),
            _ => None,
        };
    }
    let (n, unit) = parse_number_unit(&v)?;
    Some(match unit {
        "" if n == 0.0 => Length::Px(0.0),
        "px" => Length::Px(n * zoom()),
        "%" => Length::Percent(n),
        "em" => Length::Px(n * lc.font_size),
        "rem" => Length::Px(n * lc.root_font_size),
        "ex" | "ch" => Length::Px(n * lc.font_size * 0.5),
        "pt" => Length::Px((n * 96.0 / 72.0) * zoom()),
        "pc" => Length::Px((n * 16.0) * zoom()),
        "in" => Length::Px((n * 96.0) * zoom()),
        "cm" => Length::Px((n * 96.0 / 2.54) * zoom()),
        "mm" => Length::Px((n * 96.0 / 25.4) * zoom()),
        "vw" => Length::Px(n * lc.vw / 100.0),
        "vh" | "dvh" | "svh" | "lvh" => Length::Px(n * lc.vh / 100.0),
        "vmin" => Length::Px(n * lc.vw.min(lc.vh) / 100.0),
        "vmax" => Length::Px(n * lc.vw.max(lc.vh) / 100.0),
        _ => return None,
    })
}

/// Minimal calc evaluator; values are (percent, px) pairs.
fn split_tokens(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut depth) = (vec![], String::new(), 0i32);
    for c in s.chars() {
        match c {
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth -= 1;
                cur.push(c);
            }
            c if c.is_whitespace() && depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// First `linear-gradient(...)` / `radial-gradient(...)` found in a `background-image` value.
fn parse_gradient(v: &str, lc: &LenCtx) -> Option<Gradient> {
    let lower = v.to_ascii_lowercase();
    let start = ["linear-gradient(", "repeating-linear-gradient(", "radial-gradient(", "conic-gradient("].iter().filter_map(|k| lower.find(k).map(|i| (i, *k))).min()?;
    let open = start.0 + start.1.len();
    // matching close paren
    let mut depth = 1;
    let mut end = None;
    for (i, c) in v[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(open + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let inner = &v[open..end?];
    let mut dir = GradDir::Angle(180.0);
    let mut stops = vec![];
    for (i, part) in css::split_top_level(inner, ',').into_iter().enumerate() {
        let p = part.trim();
        let pl = p.to_ascii_lowercase();
        if i == 0 {
            if let Some(a) = pl.strip_suffix("deg") {
                if let Ok(d) = a.trim().parse::<f32>() {
                    dir = GradDir::Angle(d);
                    continue;
                }
            }
            if let Some(a) = pl.strip_suffix("turn") {
                if let Ok(d) = a.trim().parse::<f32>() {
                    dir = GradDir::Angle(d * 360.0);
                    continue;
                }
            }
            if let Some(rest) = pl.strip_prefix("to ") {
                let (mut x, mut y) = (0i8, 0i8);
                for w in rest.split_whitespace() {
                    match w {
                        "right" => x = 1,
                        "left" => x = -1,
                        "bottom" => y = 1,
                        "top" => y = -1,
                        _ => {}
                    }
                }
                dir = match (x, y) {
                    (0, -1) => GradDir::Angle(0.0),
                    (1, 0) => GradDir::Angle(90.0),
                    (0, 1) => GradDir::Angle(180.0),
                    (-1, 0) => GradDir::Angle(270.0),
                    (x, y) => GradDir::Corner(x, y),
                };
                continue;
            }
            if pl.starts_with("circle") || pl.starts_with("ellipse") || pl.starts_with("from ") || pl.starts_with("closest") || pl.starts_with("farthest") || pl.contains(" at ") {
                continue;
            }
        }
        let toks = split_tokens(p);
        let mut color = None;
        let mut pos = None;
        for t in toks {
            if let Some(c) = css::parse_color(&t.to_ascii_lowercase()) {
                color = Some(c);
            } else if let Some(pct) = t.strip_suffix('%') {
                pos = pct.parse::<f32>().ok().map(|x| x / 100.0);
            } else if let Some(Length::Px(_)) = parse_length(&t, lc) {
                // px stop positions are spread evenly instead
            }
        }
        if let Some(c) = color {
            stops.push((c, pos));
        }
    }
    if stops.len() < 2 {
        return None;
    }
    Some(Gradient { angle: dir, stops })
}

fn parse_grid_tracks(v: &str, lc: &LenCtx, style: &mut ComputedStyle) {
    fn one(tok: &str, lc: &LenCtx, out: &mut Vec<GridTrack>, auto_min: &mut Option<f32>) {
        let t = tok.trim();
        if t.is_empty() || t.starts_with('[') {
            return;
        }
        if let Some(inner) = t.strip_prefix("repeat(").and_then(|x| x.strip_suffix(')')) {
            let parts = css::split_top_level(inner, ',');
            if parts.len() < 2 {
                return;
            }
            let count = parts[0].trim();
            let body = parts[1..].join(",");
            if count == "auto-fill" || count == "auto-fit" {
                // minmax(MIN, 1fr) or a fixed width
                let b = body.trim();
                let min = if let Some(m) = b.strip_prefix("minmax(").and_then(|x| x.strip_suffix(')')) { css::split_top_level(m, ',').first().map(|x| x.trim().to_string()) } else { Some(b.to_string()) };
                if let Some(Length::Px(px)) = min.and_then(|m| parse_length(&m, lc)) {
                    *auto_min = Some(px);
                }
                return;
            }
            let n: usize = count.parse().unwrap_or(1).min(64);
            let mut inner_tracks = vec![];
            let mut dummy = None;
            for tk in split_ws(&body) {
                one(&tk, lc, &mut inner_tracks, &mut dummy);
            }
            for _ in 0..n {
                out.extend(inner_tracks.iter().copied());
            }
            return;
        }
        if let Some(inner) = t.strip_prefix("minmax(").and_then(|x| x.strip_suffix(')')) {
            let parts = css::split_top_level(inner, ',');
            if let Some(max) = parts.get(1) {
                return one(max.trim(), lc, out, auto_min);
            }
        }
        if let Some(f) = t.strip_suffix("fr") {
            out.push(GridTrack::Fr(f.trim().parse().unwrap_or(1.0)));
        } else if t == "auto" || t.contains("content") {
            out.push(GridTrack::Auto);
        } else {
            match parse_length(t, lc) {
                Some(Length::Px(p)) => out.push(GridTrack::Px(p)),
                Some(Length::Percent(p)) => out.push(GridTrack::Pct(p)),
                _ => out.push(GridTrack::Auto),
            }
        }
    }
    fn split_ws(s: &str) -> Vec<String> {
        let (mut out, mut cur, mut depth) = (vec![], String::new(), 0i32);
        for c in s.chars() {
            match c {
                '(' | '[' => {
                    depth += 1;
                    cur.push(c);
                }
                ')' | ']' => {
                    depth -= 1;
                    cur.push(c);
                }
                c if c.is_whitespace() && depth == 0 => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                c => cur.push(c),
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
        out
    }
    let mut tracks = vec![];
    let mut auto_min = None;
    for tk in split_ws(v) {
        one(&tk, lc, &mut tracks, &mut auto_min);
    }
    style.grid_cols = tracks;
    style.grid_auto_min = auto_min;
}

fn eval_calc(expr: &str, lc: &LenCtx) -> Option<(f32, f32)> {
    if crate::css::paren_depth(expr) > crate::css::MAX_NESTING {
        return None;
    }
    #[derive(Clone, Copy)]
    struct V(f32, f32, bool); // pct, px, is_plain_number
    fn tokenize(s: &str) -> Vec<String> {
        let mut out = vec![];
        let mut cur = String::new();
        let mut depth = 0;
        let chars: Vec<char> = s.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '(' {
                depth += 1;
                cur.push(c);
            } else if c == ')' {
                depth -= 1;
                cur.push(c);
            } else if depth == 0 && (c == '+' || c == '-' || c == '*' || c == '/') && (c == '*' || c == '/' || (i > 0 && chars[i - 1].is_whitespace())) {
                if !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                }
                cur.clear();
                out.push(c.to_string());
            } else {
                cur.push(c);
            }
            i += 1;
        }
        if !cur.trim().is_empty() {
            out.push(cur.trim().to_string());
        }
        out
    }
    fn term(t: &str, lc: &LenCtx) -> Option<V> {
        if let Some(inner) = t.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            let (p, px) = eval_calc(inner, lc)?;
            return Some(V(p, px, false));
        }
        if let Ok(n) = t.parse::<f32>() {
            return Some(V(0.0, n, true));
        }
        match parse_length(t, lc)? {
            Length::Px(p) => Some(V(0.0, p, false)),
            Length::Percent(p) => Some(V(p, 0.0, false)),
            Length::Calc(p, px) => Some(V(p, px, false)),
            Length::Clamp(..) | Length::MinMax(..) => None,
            Length::Auto => None,
        }
    }
    let toks = tokenize(expr);
    let mut it = toks.iter().peekable();
    // first pass: handle * and /
    let mut vals: Vec<V> = vec![];
    let mut ops: Vec<char> = vec![];
    let first = term(it.next()?, lc)?;
    vals.push(first);
    while let Some(op) = it.next() {
        let op = op.chars().next()?;
        let rhs = term(it.next()?, lc)?;
        match op {
            '*' => {
                let l = vals.pop()?;
                let k = if rhs.2 { rhs.1 } else { l.1 };
                vals.push(if rhs.2 { V(l.0 * k, l.1 * k, l.2) } else { V(rhs.0 * l.1, rhs.1 * l.1, false) });
            }
            '/' => {
                let l = vals.pop()?;
                if rhs.1 == 0.0 {
                    return None;
                }
                vals.push(V(l.0 / rhs.1, l.1 / rhs.1, l.2));
            }
            '+' | '-' => {
                ops.push(op);
                vals.push(rhs);
            }
            _ => return None,
        }
    }
    let mut acc = vals[0];
    for (i, op) in ops.iter().enumerate() {
        let r = vals[i + 1];
        if *op == '+' {
            acc = V(acc.0 + r.0, acc.1 + r.1, false);
        } else {
            acc = V(acc.0 - r.0, acc.1 - r.1, false);
        }
    }
    Some((acc.0, acc.1))
}

fn parse_font_size(value: &str, parent: f32, lc: &LenCtx) -> Option<f32> {
    let v = value.trim().to_ascii_lowercase();
    Some(match v.as_str() {
        "xx-small" => 9.0 * zoom(),
        "x-small" => 10.0 * zoom(),
        "small" => 13.0 * zoom(),
        "medium" => 16.0 * zoom(),
        "large" => 18.0 * zoom(),
        "x-large" => 24.0 * zoom(),
        "xx-large" => 32.0 * zoom(),
        "smaller" => parent / 1.2,
        "larger" => parent * 1.2,
        _ => {
            let l = parse_length(&v, &LenCtx { font_size: parent, ..*lc_copy(lc) })?;
            match l {
                Length::Px(p) => p,
                Length::Percent(p) => parent * p / 100.0,
                Length::Calc(p, px) => parent * p / 100.0 + px,
                l @ (Length::Clamp(..) | Length::MinMax(..)) => l.resolve(parent).unwrap_or(0.0),
                Length::Auto => return None,
            }
        }
    })
}

fn lc_copy(lc: &LenCtx) -> Box<LenCtx> {
    Box::new(LenCtx { font_size: lc.font_size, root_font_size: lc.root_font_size, vw: lc.vw, vh: lc.vh })
}

fn border_width_value(v: &str, lc: &LenCtx) -> Option<f32> {
    match v.trim() {
        "thin" => Some(1.0 * zoom()),
        "medium" => Some(3.0 * zoom()),
        "thick" => Some(5.0 * zoom()),
        other => match parse_length(other, lc)? {
            Length::Px(p) => Some(p.max(0.0)),
            _ => None,
        },
    }
}

fn parse_color_value(v: &str, current: Color) -> Option<Option<Color>> {
    let t = v.trim().to_ascii_lowercase();
    if t == "currentcolor" {
        return Some(None);
    }
    let _ = current;
    css::parse_color(&t).map(Some)
}

fn side_index(s: &str) -> Option<usize> {
    match s {
        "top" => Some(0),
        "right" => Some(1),
        "bottom" => Some(2),
        "left" => Some(3),
        _ => None,
    }
}

fn parse_flex_align(v: &str) -> Option<Align> {
    Some(match v.trim() {
        "stretch" | "normal" => Align::Stretch,
        "flex-start" | "start" | "self-start" => Align::Start,
        "flex-end" | "end" | "self-end" => Align::End,
        "center" => Align::Center,
        "baseline" => Align::Baseline,
        _ => return None,
    })
}

/// Apply one longhand declaration to `style`.
fn apply_property(style: &mut ComputedStyle, parent: &ComputedStyle, name: &str, value: &str, lc: &LenCtx) {
    let v = value.trim();
    let lv = v.to_ascii_lowercase();
    let lc_self = LenCtx { font_size: style.font_size, root_font_size: lc.root_font_size, vw: lc.vw, vh: lc.vh };
    let lc = &lc_self;

    if lv == "inherit" {
        match name {
            "color" => style.color = parent.color,
            "background-color" => style.background_color = parent.background_color,
            "font-weight" => style.font_weight = parent.font_weight,
            "font-family" => style.font_family = parent.font_family.clone(),
            "line-height" => style.line_height = parent.line_height,
            "text-align" => style.text_align = parent.text_align,
            "display" => style.display = parent.display,
            "visibility" => style.visible = parent.visible,
            "width" => style.width = parent.width,
            "height" => style.height = parent.height,
            "opacity" => style.opacity = parent.opacity,
            "white-space" => style.white_space = parent.white_space,
            _ => {}
        }
        return;
    }
    if lv == "initial" || lv == "unset" || lv == "revert" {
        let d = ComputedStyle::default();
        match name {
            "display" => style.display = d.display,
            "position" => style.position = d.position,
            "background-color" => style.background_color = d.background_color,
            "background-image" => style.background_image = None,
            "mask-image" | "-webkit-mask-image" => style.mask_image = None,
            "width" => style.width = Length::Auto,
            "height" => style.height = Length::Auto,
            "opacity" => style.opacity = 1.0,
            "text-decoration" | "text-decoration-line" => {
                style.underline = false;
                style.line_through = false;
            }
            _ => {}
        }
        return;
    }

    if style.motion.apply(name, v) {
        return;
    }
    if name == "transform" {
        style.transform = crate::anim::Transform::parse(&lv);
        return;
    }
    match name {
        "display" => {
            style.is_grid = lv == "grid" || lv == "inline-grid";
            if style.is_grid {
                style.flex_wrap = true;
            }
            style.display = match lv.as_str() {
                "none" => Display::None,
                "block" | "flow-root" | "table" | "table-row-group" | "table-caption" => Display::Block,
                "inline" => Display::Inline,
                "inline-block" | "inline-table" => Display::InlineBlock,
                "grid" | "flex" | "table-row" => Display::Flex,
                "inline-grid" => Display::InlineFlex,
                "inline-flex" => Display::InlineFlex,
                "list-item" => Display::ListItem,
                "table-cell" => Display::Block,
                "contents" => Display::Block,
                _ => style.display,
            }
        }
        "position" => {
            style.position = match lv.as_str() {
                "relative" | "sticky" => Position::Relative,
                "absolute" => Position::Absolute,
                "fixed" => Position::Fixed,
                _ => Position::Static,
            }
        }
        "visibility" => style.visible = lv != "hidden" && lv != "collapse",
        "overflow-x" | "overflow-y" => {
            if matches!(lv.as_str(), "hidden" | "scroll" | "auto" | "clip") {
                style.clip_overflow = true;
            }
        }
        "float" => style.floated = lv == "left" || lv == "right" || lv == "inline-start" || lv == "inline-end",
        "z-index" => style.z_index = lv.parse().ok(),
        "opacity" => {
            if let Some(p) = lv.strip_suffix('%') {
                style.opacity = p.parse::<f32>().map(|x| x / 100.0).unwrap_or(1.0).clamp(0.0, 1.0);
            } else {
                style.opacity = lv.parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0);
            }
        }
        "color" => {
            if lv == "currentcolor" {
                style.color = parent.color;
            } else if let Some(c) = css::parse_color(&lv) {
                style.color = c;
            }
        }
        "background-color" => {
            if lv == "currentcolor" {
                style.background_color = style.color;
            } else if let Some(c) = css::parse_color(&lv) {
                style.background_color = c;
            }
        }
        "background-image" => {
            style.background_image = if lv == "none" { None } else { css::extract_url(v) };
            style.gradient = None;
            if let Some(g) = parse_gradient(v, lc) {
                if style.background_color.a == 0 && lv.contains("radial-gradient(") || lv.contains("conic-gradient(") {
                    // not drawn: fall back to a flat colour so text stays readable on it
                    if let Some((c, _)) = g.stops.first() {
                        style.background_color = *c;
                    }
                } else if !lv.contains("radial-gradient(") && !lv.contains("conic-gradient(") {
                    style.gradient = Some(Rc::new(g));
                }
            }
        }
        "box-shadow" => {
            style.box_shadow = None;
            if lv != "none" {
                for layer in css::split_top_level(v, ',') {
                    let l = layer.trim();
                    if l.to_ascii_lowercase().contains("inset") {
                        continue;
                    }
                    let (mut nums, mut color) = (vec![], Color { r: 0, g: 0, b: 0, a: 64 });
                    for tok in split_tokens(l) {
                        if let Some(Length::Px(p)) = parse_length(&tok, lc) {
                            nums.push(p);
                        } else if let Some(c) = css::parse_color(&tok.to_ascii_lowercase()) {
                            color = c;
                        }
                    }
                    if nums.len() >= 2 {
                        style.box_shadow = Some(Shadow { dx: nums[0], dy: nums[1], blur: nums.get(2).copied().unwrap_or(0.0).max(0.0), spread: nums.get(3).copied().unwrap_or(0.0), color });
                        break;
                    }
                }
            }
        }
        "mask-image" | "-webkit-mask-image" => {
            style.mask_image = if lv == "none" { None } else { css::extract_url(v) };
        }
        "font-size" => {
            if let Some(px) = parse_font_size(&lv, parent.font_size, lc) {
                style.font_size = px.max(0.0);
            }
        }
        "font-weight" => {
            style.font_weight = match lv.as_str() {
                "normal" => 400,
                "bold" => 700,
                "bolder" => (parent.font_weight + 300).min(900),
                "lighter" => parent.font_weight.saturating_sub(300).max(100),
                n => n.parse().unwrap_or(style.font_weight),
            }
        }
        "font-style" => style.italic = lv.starts_with("italic") || lv.starts_with("oblique"),
        "font-family" => style.font_family = lv.clone(),
        "line-height" => {
            style.line_height = if lv == "normal" {
                LineHeight::Normal
            } else if let Ok(n) = lv.parse::<f32>() {
                LineHeight::Mult(n)
            } else if let Some(Length::Px(p)) = parse_length(&lv, lc) {
                LineHeight::Px(p)
            } else if let Some(Length::Percent(p)) = parse_length(&lv, lc) {
                LineHeight::Mult(p / 100.0)
            } else {
                style.line_height
            }
        }
        "text-align" => {
            style.text_align = match lv.as_str() {
                "center" | "-webkit-center" => TextAlign::Center,
                "right" | "end" => TextAlign::Right,
                "justify" => TextAlign::Justify,
                _ => TextAlign::Left,
            }
        }
        "text-decoration" | "text-decoration-line" => {
            style.underline = lv.contains("underline");
            style.line_through = lv.contains("line-through");
        }
        "white-space" => {
            style.white_space = match lv.as_str() {
                "pre" => WhiteSpace::Pre,
                "nowrap" => WhiteSpace::NoWrap,
                "pre-wrap" | "break-spaces" => WhiteSpace::PreWrap,
                "pre-line" => WhiteSpace::PreLine,
                _ => WhiteSpace::Normal,
            }
        }
        "text-transform" => {
            style.text_transform = match lv.as_str() {
                "uppercase" => TextTransform::Upper,
                "lowercase" => TextTransform::Lower,
                "capitalize" => TextTransform::Capitalize,
                _ => TextTransform::None,
            }
        }
        "letter-spacing" => {
            if let Some(Length::Px(p)) = parse_length(&lv, lc) {
                style.letter_spacing = p;
            } else {
                style.letter_spacing = 0.0;
            }
        }
        "list-style-type" | "list-style" => {
            style.list_style = if lv.contains("none") {
                ListStyle::None
            } else if lv.contains("decimal") {
                ListStyle::Decimal
            } else if lv.contains("circle") {
                ListStyle::Circle
            } else if lv.contains("square") {
                ListStyle::Square
            } else if lv.contains("disc") {
                ListStyle::Disc
            } else {
                style.list_style
            }
        }
        "width" => set_len(&mut style.width, &lv, lc),
        "height" => set_len(&mut style.height, &lv, lc),
        "min-width" => set_len(&mut style.min_width, &lv, lc),
        "max-width" => set_len(&mut style.max_width, &lv, lc),
        "min-height" => set_len(&mut style.min_height, &lv, lc),
        "max-height" => set_len(&mut style.max_height, &lv, lc),
        "box-sizing" => style.border_box = lv == "border-box",
        "top" | "right" | "bottom" | "left" => {
            if let Some(i) = side_index(name) {
                set_len(&mut style.inset[i], &lv, lc);
            }
        }
        "border-radius" => {
            if let Some(first) = css::split_values(&lv).first() {
                if let Some(l) = parse_length(first, lc) {
                    style.border_radius = l;
                }
            }
        }
        "flex-direction" => {
            style.flex_direction = match lv.as_str() {
                "row-reverse" => FlexDirection::RowReverse,
                "column" => FlexDirection::Column,
                "column-reverse" => FlexDirection::ColumnReverse,
                _ => FlexDirection::Row,
            }
        }
        "flex-wrap" => style.flex_wrap = lv.starts_with("wrap"),
        "justify-content" => {
            style.justify_content = match lv.as_str() {
                "flex-end" | "end" | "right" => Justify::End,
                "center" => Justify::Center,
                "space-between" => Justify::SpaceBetween,
                "space-around" => Justify::SpaceAround,
                "space-evenly" => Justify::SpaceEvenly,
                _ => Justify::Start,
            }
        }
        "align-items" => {
            if let Some(a) = parse_flex_align(&lv) {
                style.align_items = a;
            }
        }
        "align-self" => style.align_self = parse_flex_align(&lv),
        "flex-grow" => style.flex_grow = lv.parse().unwrap_or(0.0),
        "flex-shrink" => style.flex_shrink = lv.parse().unwrap_or(1.0),
        "flex-basis" => set_len(&mut style.flex_basis, &lv, lc),
        "grid-template-columns" => {
            style.grid_cols.clear();
            style.grid_auto_min = None;
            parse_grid_tracks(&lv, lc, style);
        }
        "grid-column" | "grid-column-end" => {
            // `span 2`, `1 / -1`, `1 / span 3`, `2 / 4`
            let t = lv.replace(' ', "");
            style.grid_span = if let Some(n) = t.strip_prefix("span") {
                n.parse().unwrap_or(1)
            } else if let Some((a, b)) = t.split_once('/') {
                if b == "-1" {
                    usize::MAX
                } else if let Some(n) = b.strip_prefix("span") {
                    n.parse().unwrap_or(1)
                } else {
                    match (a.parse::<i32>(), b.parse::<i32>()) {
                        (Ok(a), Ok(b)) if b > a => (b - a) as usize,
                        _ => 1,
                    }
                }
            } else {
                1
            };
        }
        "row-gap" => set_len(&mut style.row_gap, &lv, lc),
        "column-gap" => set_len(&mut style.column_gap, &lv, lc),
        "order" => style.order = lv.parse().unwrap_or(0),
        _ => {
            if let Some(rest) = name.strip_prefix("margin-") {
                if let Some(i) = side_index(rest) {
                    set_len(&mut style.margin[i], &lv, lc);
                }
            } else if let Some(rest) = name.strip_prefix("padding-") {
                if let Some(i) = side_index(rest) {
                    set_len(&mut style.padding[i], &lv, lc);
                }
            } else if let Some(rest) = name.strip_prefix("border-") {
                if let Some((side, prop)) = rest.split_once('-') {
                    if let Some(i) = side_index(side) {
                        match prop {
                            "width" => {
                                if let Some(w) = border_width_value(&lv, lc) {
                                    style.border_width[i] = w;
                                }
                            }
                            "style" => style.border_visible[i] = !matches!(lv.as_str(), "none" | "hidden"),
                            "color" => {
                                if let Some(c) = parse_color_value(&lv, style.color) {
                                    style.border_color_set[i] = c;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}

fn set_len(slot: &mut Length, v: &str, lc: &LenCtx) {
    if let Some(l) = parse_length(v, lc) {
        *slot = l;
    }
}

// ---------------------------------------------------------------------------
// var() substitution
// ---------------------------------------------------------------------------

fn substitute_vars(value: &str, vars: &HashMap<String, String>, depth: u32) -> Option<String> {
    if depth > 8 {
        return None;
    }
    let mut out = String::new();
    let mut rest = value;
    while let Some(idx) = rest.find("var(") {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 4..];
        // find matching paren
        let mut level = 1;
        let mut end = None;
        for (i, c) in after.char_indices() {
            match c {
                '(' => level += 1,
                ')' => {
                    level -= 1;
                    if level == 0 {
                        end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = end?;
        let inner = &after[..end];
        let (name, fallback) = match inner.find(',') {
            Some(c) => (inner[..c].trim(), Some(inner[c + 1..].trim())),
            None => (inner.trim(), None),
        };
        let replacement = match vars.get(name) {
            Some(v) => substitute_vars(v, vars, depth + 1)?,
            None => substitute_vars(fallback?, vars, depth + 1)?,
        };
        out.push_str(&replacement);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

// ---------------------------------------------------------------------------
// Cascade
// ---------------------------------------------------------------------------

pub const UA_CSS: &str = r#"
html, body, address, article, aside, blockquote, center, details, dialog, dd, div, dl, dt,
fieldset, figcaption, figure, footer, form, header, hgroup, main, menu, nav, ol, p, pre,
section, summary, ul, h1, h2, h3, h4, h5, h6, hr, table, caption, tbody, thead, tfoot, optgroup { display: block; }
head, script, style, title, meta, link, base, template, noscript, area, datalist, param,
source, track, [hidden], input[type=hidden] { display: none; }
body { margin: 8px; }
h1 { font-size: 2em; margin: .67em 0; font-weight: bold; }
h2 { font-size: 1.5em; margin: .83em 0; font-weight: bold; }
h3 { font-size: 1.17em; margin: 1em 0; font-weight: bold; }
h4 { margin: 1.33em 0; font-weight: bold; }
h5 { font-size: .83em; margin: 1.67em 0; font-weight: bold; }
h6 { font-size: .67em; margin: 2.33em 0; font-weight: bold; }
p, dl, pre, figure { margin: 1em 0; }
ul, ol { margin: 1em 0; padding-left: 40px; }
ul ul, ol ul, ul ol, ol ol { margin: 0; }
blockquote { margin: 1em 40px; }
dd { margin-left: 40px; }
li { display: list-item; }
ul { list-style-type: disc; } ol { list-style-type: decimal; }
ul ul { list-style-type: circle; } ul ul ul { list-style-type: square; }
b, strong, th { font-weight: bold; }
i, em, cite, var, dfn, address { font-style: italic; }
u, ins { text-decoration: underline; }
s, strike, del { text-decoration: line-through; }
a[href] { color: #0000ee; text-decoration: underline; }
code, kbd, samp, pre, tt { font-family: monospace; }
pre { white-space: pre; }
small { font-size: .83em; } big { font-size: 1.17em; }
sub, sup { font-size: .83em; }
mark { background-color: #ffff00; }
hr { height: 0; margin: 8px 0; border-top: 1px solid #9a9a9a; }
img, svg, canvas, video, iframe, object, embed { display: inline-block; }
button, input, select, textarea { display: inline-block; padding: 2px 8px; border: 1px solid #767676; border-radius: 3px; background-color: #efefef; color: #000; font-size: 13.33px; }
input[type=checkbox], input[type=radio] { padding: 0; width: 13px; height: 13px; }
textarea { background-color: #fff; }
input[type=text], input[type=search], input[type=email], input[type=password], input[type=url], input[type=number] { background-color: #fff; padding: 2px 4px; }
table { margin: 0; }
tr { display: flex; }
td, th { display: block; flex: 1 1 0; padding: 1px; }
th { text-align: center; }
center { text-align: center; }
"#;

struct Matched<'a> {
    decl: &'a Declaration,
    key: (bool, u8, (u32, u32, u32), usize),
}

struct RuleIndex<'a> {
    sheets: Vec<(&'a Stylesheet, u8)>,
    by_id: HashMap<&'a str, Vec<(usize, usize, usize)>>,
    by_class: HashMap<&'a str, Vec<(usize, usize, usize)>>,
    by_tag: HashMap<&'a str, Vec<(usize, usize, usize)>>,
    universal: Vec<(usize, usize, usize)>,
}

impl<'a> RuleIndex<'a> {
    fn build(sheets: &[(&'a Stylesheet, u8)]) -> Self {
        let mut idx = RuleIndex {
            sheets: sheets.to_vec(),
            by_id: HashMap::new(),
            by_class: HashMap::new(),
            by_tag: HashMap::new(),
            universal: vec![],
        };
        for (si, (sheet, _)) in sheets.iter().enumerate() {
            for (ri, rule) in sheet.rules.iter().enumerate() {
                for (seli, sel) in rule.selectors.iter().enumerate() {
                    if sel.pseudo_element.is_some() {
                        continue;
                    }
                    let key = (si, ri, seli);
                    let last = sel.compounds.last().unwrap();
                    if let Some(id) = &last.id {
                        idx.by_id.entry(id.as_str()).or_default().push(key);
                    } else if let Some(c) = last.classes.first() {
                        idx.by_class.entry(c.as_str()).or_default().push(key);
                    } else if let Some(t) = &last.tag {
                        idx.by_tag.entry(t.as_str()).or_default().push(key);
                    } else {
                        idx.universal.push(key);
                    }
                }
            }
        }
        idx
    }

    fn candidates(&self, dom: &Dom, node: NodeId) -> Vec<(usize, usize, usize)> {
        let mut out: Vec<(usize, usize, usize)> = self.universal.clone();
        if let Some(el) = dom.element(node) {
            if let Some(id) = el.id() {
                if let Some(v) = self.by_id.get(id) {
                    out.extend(v);
                }
            }
            for c in el.classes() {
                if let Some(v) = self.by_class.get(c) {
                    out.extend(v);
                }
            }
            if let Some(v) = self.by_tag.get(el.tag.as_str()) {
                out.extend(v);
            }
        }
        out
    }
}

pub struct Styles {
    pub by_node: Vec<Option<ComputedStyle>>,
}

impl Styles {
    pub fn get(&self, id: NodeId) -> Option<&ComputedStyle> {
        self.by_node.get(id).and_then(|s| s.as_ref())
    }
}

/// Compute styles for every element. `ua` has lowest priority, `author` sheets follow in order.
pub fn compute_styles(dom: &Dom, ua: &Stylesheet, author: &[Stylesheet], ctx: StyleCtx) -> Styles {
    let mut sheets: Vec<(&Stylesheet, u8)> = vec![(ua, 0)];
    sheets.extend(author.iter().map(|s| (s, 1u8)));
    let index = RuleIndex::build(&sheets);
    let mut by_node: Vec<Option<ComputedStyle>> = vec![None; dom.nodes.len()];
    let mut root_style = ComputedStyle::default();
    root_style.font_size = 16.0 * zoom();
    compute_node(dom, DOCUMENT, &root_style, &index, ctx, 16.0 * zoom(), &mut by_node, 0);
    Styles { by_node }
}

fn compute_node(
    dom: &Dom,
    node: NodeId,
    parent: &ComputedStyle,
    index: &RuleIndex,
    ctx: StyleCtx,
    root_font: f32,
    out: &mut Vec<Option<ComputedStyle>>,
    depth: usize,
) {
    if depth > 2000 {
        return;
    }
    let mut root_font = root_font;
    let style = match &dom.nodes[node].data {
        NodeData::Element(el) => {
            let s = compute_element(dom, node, parent, index, ctx, root_font);
            if el.tag == "html" {
                root_font = s.font_size;
            }
            Some(s)
        }
        _ => None,
    };
    let for_children: &ComputedStyle = style.as_ref().unwrap_or(parent);
    let children: Vec<NodeId> = dom.children(node).to_vec();
    for c in children {
        compute_node(dom, c, for_children, index, ctx, root_font, out, depth + 1);
    }
    out[node] = style;
}

fn compute_element(dom: &Dom, node: NodeId, parent: &ComputedStyle, index: &RuleIndex, ctx: StyleCtx, root_font: f32) -> ComputedStyle {
    let el = dom.element(node).unwrap();
    let mut matched: Vec<Matched> = vec![];
    for (si, ri, seli) in index.candidates(dom, node) {
        let (sheet, origin) = index.sheets[si];
        let rule = &sheet.rules[ri];
        let sel = &rule.selectors[seli];
        if !css::matches_selector(dom, node, sel) {
            continue;
        }
        // The same rule may match through several selectors; keep the most specific.
        let order = si * 1_000_000 + ri;
        let spec = sel.specificity();
        for d in &rule.declarations {
            matched.push(Matched { decl: d, key: (d.important, origin, spec, order) });
        }
    }
    let inline_decls: Vec<Declaration> = el.attr("style").map(css::parse_declarations).unwrap_or_default();
    let mut all: Vec<Matched> = matched;
    for d in &inline_decls {
        all.push(Matched { decl: d, key: (d.important, 2, (1000, 0, 0), usize::MAX) });
    }
    // Presentational attributes
    let mut pres: Vec<Declaration> = vec![];
    if let Some(bg) = el.attr("bgcolor") {
        pres.push(Declaration { name: "background-color".into(), value: bg.into(), important: false });
    }
    if el.tag == "font" {
        if let Some(c) = el.attr("color") {
            pres.push(Declaration { name: "color".into(), value: c.into(), important: false });
        }
    }
    if let Some(a) = el.attr("align") {
        if matches!(el.tag.as_str(), "div" | "p" | "td" | "th" | "h1" | "h2" | "h3" | "table") {
            pres.push(Declaration { name: "text-align".into(), value: a.into(), important: false });
        }
    }
    for d in &pres {
        all.push(Matched { decl: d, key: (false, 0, (0, 0, 0), 0) });
    }
    all.sort_by(|a, b| a.key.partial_cmp(&b.key).unwrap_or(std::cmp::Ordering::Equal));

    // custom properties
    let mut vars: HashMap<String, String> = (*parent.custom).clone();
    let mut has_own_vars = false;
    for m in &all {
        if m.decl.name.starts_with("--") {
            vars.insert(m.decl.name.clone(), m.decl.value.clone());
            has_own_vars = true;
        }
    }

    let mut style = ComputedStyle::inherit_from(parent);
    if has_own_vars {
        style.custom = Rc::new(vars.clone());
    }
    let lc = LenCtx { font_size: parent.font_size, root_font_size: root_font, vw: ctx.viewport_w, vh: ctx.viewport_h };

    let resolve = |d: &Declaration| -> Option<Vec<(String, String)>> {
        let value = if d.value.contains("var(") {
            substitute_vars(&d.value, &vars, 0)?
        } else {
            d.value.clone()
        };
        Some(css::expand_shorthand(&d.name, &value))
    };

    // Pass 1: font-size (so em units in other properties use the element's own size).
    for m in &all {
        if m.decl.name.starts_with("--") {
            continue;
        }
        if let Some(expanded) = resolve(m.decl) {
            for (n, v) in expanded {
                if n == "font-size" {
                    apply_property(&mut style, parent, &n, &v, &lc);
                }
            }
        }
    }
    // Pass 2: everything else.
    for m in &all {
        if m.decl.name.starts_with("--") {
            continue;
        }
        if let Some(expanded) = resolve(m.decl) {
            for (n, v) in expanded {
                if n != "font-size" {
                    apply_property(&mut style, parent, &n, &v, &lc);
                }
            }
        }
    }

    // finalize colors
    for i in 0..4 {
        style.border_color[i] = style.border_color_set[i].unwrap_or(style.color);
        if !style.border_visible[i] {
            style.border_width[i] = 0.0;
        }
    }
    // Floats/inline-block/absolute are blockified in layout; inline-level replaced elements keep display.
    if style.out_of_flow() && matches!(style.display, Display::Inline | Display::InlineBlock) {
        style.display = Display::Block;
    }
    style
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styles_for(html: &str, css: &str) -> (Dom, Styles) {
        let dom = crate::html::parse(html);
        let ua = Stylesheet::parse(UA_CSS, (800.0, 600.0));
        let author = vec![Stylesheet::parse(css, (800.0, 600.0))];
        let styles = compute_styles(&dom, &ua, &author, StyleCtx { viewport_w: 800.0, viewport_h: 600.0 });
        (dom, styles)
    }

    #[test]
    fn cascade_specificity_and_inheritance() {
        let (dom, st) = styles_for(
            "<div id=a class=c style='margin-left:5px'><p>hi</p></div>",
            "div{color:red;margin-left:1px} .c{color:blue} #a{padding-top:3px} p{margin-top:2em}",
        );
        let div = dom.find_by_tag("div").unwrap();
        let p = dom.find_by_tag("p").unwrap();
        let sd = st.get(div).unwrap();
        assert_eq!(sd.color, Color::rgb(0, 0, 255));
        assert_eq!(sd.margin[3], Length::Px(5.0));
        assert_eq!(sd.padding[0], Length::Px(3.0));
        let sp = st.get(p).unwrap();
        assert_eq!(sp.color, Color::rgb(0, 0, 255)); // inherited
        assert_eq!(sp.margin[0], Length::Px(32.0));
    }

    #[test]
    fn custom_properties_and_calc() {
        let (dom, st) = styles_for(
            "<div><span>x</span></div>",
            ":root{--gap:12px} div{--c:#0f0; padding:var(--gap); color:var(--c); width:calc(100% - 20px)} span{margin-left:var(--missing, 4px)}",
        );
        let div = st.get(dom.find_by_tag("div").unwrap()).unwrap();
        assert_eq!(div.padding[1], Length::Px(12.0));
        assert_eq!(div.color, Color::rgb(0, 255, 0));
        assert_eq!(div.width, Length::Calc(100.0, -20.0));
        let span = st.get(dom.find_by_tag("span").unwrap()).unwrap();
        assert_eq!(span.margin[3], Length::Px(4.0));
    }

    #[test]
    fn ua_defaults() {
        let (dom, st) = styles_for("<h1>T</h1><script>x</script>", "");
        assert_eq!(st.get(dom.find_by_tag("h1").unwrap()).unwrap().font_size, 32.0);
        assert_eq!(st.get(dom.find_by_tag("script").unwrap()).unwrap().display, Display::None);
    }
}
