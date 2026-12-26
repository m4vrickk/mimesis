//! CSS parser: stylesheets, rules, selectors, declarations, colors, media queries.

use crate::dom::{Dom, NodeId};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const BLACK: Color = Color { r: 0, g: 0, b: 0, a: 255 };
    pub const WHITE: Color = Color { r: 255, g: 255, b: 255, a: 255 };
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0 };
    pub fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color { r, g, b, a: 255 }
    }
}

#[derive(Debug, Clone)]
pub struct Declaration {
    pub name: String,
    pub value: String,
    pub important: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Combinator {
    Descendant,
    Child,
    Adjacent,
    Sibling,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AttrOp {
    Exists,
    Equals,
    Includes,  // ~=
    DashMatch, // |=
    Prefix,    // ^=
    Suffix,    // $=
    Substring, // *=
}

#[derive(Debug, Clone)]
pub struct AttrSel {
    pub name: String,
    pub op: AttrOp,
    pub value: String,
}

#[derive(Debug, Clone)]
pub enum Pseudo {
    FirstChild,
    LastChild,
    OnlyChild,
    NthChild(i32, i32),
    Not(Box<Compound>),
    /// `:is(a, b)` / `:where(a, b)` / `:not(a, b)` (negated) over simple compounds
    Any(Vec<Compound>, bool),
    LastOfType,
    FirstOfType,
    OnlyOfType,
    NthLastChild(i32, i32),
    Root,
    Empty,
    /// :hover, :focus, :active, :visited … — never match in a static render.
    Never,
}

#[derive(Debug, Clone, Default)]
pub struct Compound {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSel>,
    pub pseudos: Vec<Pseudo>,
}

#[derive(Debug, Clone)]
pub struct Selector {
    pub compounds: Vec<Compound>,
    /// `combs[i]` relates `compounds[i]` to `compounds[i-1]` (index 0 unused).
    pub combs: Vec<Combinator>,
    pub pseudo_element: Option<String>,
}

impl Selector {
    pub fn specificity(&self) -> (u32, u32, u32) {
        let (mut a, mut b, mut c) = (0, 0, 0);
        for comp in &self.compounds {
            let (x, y, z) = comp.specificity();
            a += x;
            b += y;
            c += z;
        }
        if self.pseudo_element.is_some() {
            c += 1;
        }
        (a, b, c)
    }
}

impl Compound {
    fn specificity(&self) -> (u32, u32, u32) {
        let mut s = (
            self.id.is_some() as u32,
            (self.classes.len() + self.attrs.len()) as u32,
            self.tag.is_some() as u32,
        );
        for p in &self.pseudos {
            match p {
                Pseudo::Not(inner) => {
                    let i = inner.specificity();
                    s = (s.0 + i.0, s.1 + i.1, s.2 + i.2);
                }
                Pseudo::Any(list, _) => {
                    // :is()/:not() take the specificity of the most specific argument
                    let best = list.iter().map(|c| c.specificity()).max().unwrap_or((0, 0, 0));
                    s = (s.0 + best.0, s.1 + best.1, s.2 + best.2);
                }
                _ => s.1 += 1,
            }
        }
        s
    }
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
}

#[derive(Debug, Clone, Default)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
    /// URLs from `@import` rules, in order (resolved by the loader).
    pub imports: Vec<String>,
    /// `@keyframes name { ... }`, offsets sorted ascending
    pub keyframes: std::collections::HashMap<String, Vec<crate::anim::Keyframe>>,
}

// ---------------------------------------------------------------------------
// Stylesheet parsing
// ---------------------------------------------------------------------------

fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let b = src.as_bytes();
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'/' if i + 1 < b.len() && b[i + 1] == b'*' => {
                out.push_str(&src[start..i]);
                match src[i + 2..].find("*/") {
                    Some(e) => i += 2 + e + 2,
                    None => i = b.len(),
                }
                start = i.min(b.len());
            }
            _ => i += 1,
        }
    }
    if start < src.len() {
        out.push_str(&src[start..]);
    }
    out
}

/// Index of the `}` matching the `{` at `open`, or `len` if unbalanced.
fn find_block_end(s: &str, open: usize) -> usize {
    let b = s.as_bytes();
    let mut depth = 0;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Find the next top-level `{` or `;` (skipping strings and parens). Returns (index, byte).
/// Split a style rule body into its own declarations and nested rule blocks (CSS nesting).
fn split_nested(body: &str) -> (String, Vec<(String, String)>) {
    if !body.contains('{') {
        return (body.to_string(), vec![]);
    }
    let (mut own, mut nested) = (String::new(), vec![]);
    let mut i = 0;
    while i < body.len() {
        match find_prelude_end(body, i) {
            Some((end, b';')) => {
                own.push_str(&body[i..=end]);
                i = end + 1;
            }
            Some((end, _)) => {
                let close = find_block_end(body, end);
                let prelude = body[i..end].trim().to_string();
                let inner = body[(end + 1).min(body.len())..close.min(body.len())].to_string();
                nested.push((prelude, inner));
                i = (close + 1).min(body.len() + 1);
            }
            None => {
                own.push_str(&body[i..]);
                break;
            }
        }
    }
    (own, nested)
}

fn find_prelude_end(s: &str, from: usize) -> Option<(usize, u8)> {
    let b = s.as_bytes();
    let mut i = from;
    let mut paren = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' | b'[' => paren += 1,
            b')' | b']' => paren -= 1,
            b'{' if paren <= 0 => return Some((i, b'{')),
            b';' if paren <= 0 => return Some((i, b';')),
            _ => {}
        }
        i += 1;
    }
    None
}

impl Stylesheet {
    pub fn parse(src: &str, viewport: (f32, f32)) -> Stylesheet {
        let src = strip_comments(src);
        let mut sheet = Stylesheet::default();
        parse_rules(&src, viewport, &mut sheet, 0);
        sheet
    }
}

fn parse_keyframes(body: &str) -> Vec<crate::anim::Keyframe> {
    let mut out = vec![];
    let mut i = 0;
    while i < body.len() {
        let Some(open) = body[i..].find('{').map(|o| o + i) else { break };
        let close = find_block_end(body, open).min(body.len());
        let decls: Vec<(String, String)> = parse_declarations(&body[open + 1..close]).into_iter().map(|d| (d.name, d.value)).collect();
        for sel in body[i..open].split(',') {
            let offset = match sel.trim().to_ascii_lowercase().as_str() {
                "from" => Some(0.0),
                "to" => Some(1.0),
                s => s.strip_suffix('%').and_then(|p| p.trim().parse::<f32>().ok()).map(|p| p / 100.0).filter(|p| (0.0..=1.0).contains(p)),
            };
            if let Some(offset) = offset {
                out.push(crate::anim::Keyframe { offset, decls: decls.clone() });
            }
        }
        i = close + 1;
    }
    out.sort_by(|a, b| a.offset.total_cmp(&b.offset)); // stable: later duplicates stay later
    out
}

fn parse_rules(src: &str, vp: (f32, f32), sheet: &mut Stylesheet, depth: usize) {
    if depth > MAX_NESTING {
        return;
    }
    let mut i = 0;
    while i < src.len() {
        while i < src.len() && src.as_bytes()[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= src.len() {
            break;
        }
        // stray closers / CDO / CDC
        if matches!(src.as_bytes()[i], b'}' | b'<' | b'-') && (src[i..].starts_with("<!--") || src[i..].starts_with("-->")) {
            i += if src[i..].starts_with("<!--") { 4 } else { 3 };
            continue;
        }
        let Some((end, kind)) = find_prelude_end(src, i) else { break };
        let prelude = src[i..end].trim();
        if kind == b';' {
            if let Some(rest) = prelude.strip_prefix("@import") {
                if let Some(u) = extract_url(rest.trim()) {
                    sheet.imports.push(u);
                }
            }
            i = end + 1;
            continue;
        }
        let close = find_block_end(src, end);
        let body = &src[(end + 1).min(src.len())..close.min(src.len())];
        i = (close + 1).min(src.len() + 1);
        if let Some(at) = prelude.strip_prefix('@') {
            let name_end = at.find(|c: char| c.is_whitespace() || c == '(').unwrap_or(at.len());
            let name = at[..name_end].to_ascii_lowercase();
            let cond = at[name_end..].trim();
            match name.as_str() {
                "media" => {
                    if media_matches(cond, vp) {
                        parse_rules(body, vp, sheet, depth + 1);
                    }
                }
                "supports" => {
                    if supports_matches(cond) {
                        parse_rules(body, vp, sheet, depth + 1);
                    }
                }
                "layer" | "document" | "scope" => parse_rules(body, vp, sheet, depth + 1),
                "container" => parse_rules(body, vp, sheet, depth + 1), // no container queries: assume the wide form
                "keyframes" | "-webkit-keyframes" => {
                    let name = cond.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
                    if !name.is_empty() {
                        sheet.keyframes.insert(name, parse_keyframes(body));
                    }
                }
                _ => {} // @font-face, @page, @container … ignored for now
            }
        } else {
            let (own, nested) = split_nested(body);
            let selectors = parse_selector_list(prelude);
            let declarations = parse_declarations(&own);
            if !selectors.is_empty() && !declarations.is_empty() {
                sheet.rules.push(Rule { selectors, declarations });
            }
            if !nested.is_empty() {
                let parents: Vec<&str> = split_top_level(prelude, ',');
                for (np, nb) in nested {
                    let text = if let Some(at) = np.strip_prefix('@') {
                        // @media/@supports inside a rule: re-wrap the parent around the inner declarations
                        let inner = format!("{}{{{}}}", prelude, nb);
                        format!("@{}{{{}}}", at, inner)
                    } else {
                        // nested selector lists multiply at every level
                        if parents.len() * split_top_level(&np, ',').len() > 1024 {
                            continue;
                        }
                        let mut joined = vec![];
                        for par in &parents {
                            for ch in split_top_level(&np, ',') {
                                let ch = ch.trim();
                                joined.push(if ch.contains('&') { ch.replace('&', par.trim()) } else { format!("{} {}", par.trim(), ch) });
                            }
                        }
                        format!("{}{{{}}}", joined.join(","), nb)
                    };
                    parse_rules(&text, vp, sheet, depth + 1);
                }
            }
        }
    }
}

/// Deepest nesting of rules, brackets and functions worth following; each level is a stack frame.
pub(crate) const MAX_NESTING: usize = 32;

/// How deeply `(` nest in `s`.
pub(crate) fn paren_depth(s: &str) -> usize {
    let (mut now, mut max) = (0usize, 0);
    for b in s.bytes() {
        match b {
            b'(' => now += 1,
            b')' => now = now.saturating_sub(1),
            _ => {}
        }
        max = max.max(now);
    }
    max
}

/// Answer `@supports` honestly for the properties this engine implements.
fn supports_matches(cond: &str) -> bool {
    let c = cond.trim();
    if c.len() > 2048 {
        return false;
    }
    if let Some(rest) = c.strip_prefix("not") {
        if rest.starts_with(|ch: char| ch.is_whitespace() || ch == '(') {
            return !supports_matches(rest);
        }
    }
    let parts_or = split_top_level_word(c, " or ");
    if parts_or.len() > 1 {
        return parts_or.iter().any(|p| supports_matches(p));
    }
    let parts_and = split_top_level_word(c, " and ");
    if parts_and.len() > 1 {
        return parts_and.iter().all(|p| supports_matches(p));
    }
    let c = c.trim();
    if let Some(inner) = c.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        let inner = inner.trim();
        if inner.starts_with('(') || inner.starts_with("not") {
            return supports_matches(inner);
        }
        let (prop, val) = match inner.split_once(':') {
            Some((p, v)) => (p.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase()),
            None => return true,
        };
        if prop.starts_with("--") {
            return true;
        }
        if prop.starts_with('-') {
            return prop == "-webkit-mask-image" || prop == "-webkit-line-clamp";
        }
        if matches!(prop.as_str(), "backdrop-filter" | "container-type" | "container-name" | "text-wrap" | "content-visibility" | "scroll-timeline" | "view-transition-name" | "anchor-name" | "field-sizing" | "interpolate-size" | "subgrid") {
            return false;
        }
        if prop == "display" && (val == "subgrid" || val.contains("masonry")) {
            return false;
        }
        return true;
    }
    if c.starts_with("selector(") || c.starts_with("font-tech(") || c.starts_with("font-format(") {
        return !c.starts_with("font-");
    }
    true
}

fn split_top_level_word<'a>(s: &'a str, word: &str) -> Vec<&'a str> {
    let mut out = vec![];
    let (mut depth, mut start) = (0i32, 0usize);
    let b = s.as_bytes();
    let w = word.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0 && b[i..].starts_with(w) => {
                out.push(&s[start..i]);
                i += w.len();
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

pub fn extract_url(s: &str) -> Option<String> {
    let s = s.trim();
    let inner = if let Some(r) = s.strip_prefix("url(") {
        let end = r.find(')')?;
        r[..end].trim().to_string()
    } else {
        let q = s.chars().next()?;
        if q == '"' || q == '\'' {
            let r = &s[1..];
            r[..r.find(q)?].to_string()
        } else {
            return None;
        }
    };
    Some(inner.trim_matches(|c| c == '"' || c == '\'').to_string())
}

// ---------------------------------------------------------------------------
// Media queries
// ---------------------------------------------------------------------------

pub fn media_matches(cond: &str, vp: (f32, f32)) -> bool {
    let cond = cond.trim();
    if cond.is_empty() {
        return true;
    }
    cond.split(',').any(|q| single_media_query(q.trim(), vp))
}

fn single_media_query(q: &str, vp: (f32, f32)) -> bool {
    let q = q.to_ascii_lowercase();
    let mut negate = false;
    let mut rest = q.trim();
    if let Some(r) = rest.strip_prefix("not ") {
        negate = true;
        rest = r.trim();
    }
    let rest = rest.strip_prefix("only ").unwrap_or(rest).trim();
    let mut result = true;
    // split on " and "
    for part in rest.split(" and ") {
        let part = part.trim();
        let ok = match part {
            "screen" | "all" | "" => true,
            "print" | "speech" | "tv" | "projection" => false,
            _ if part.starts_with('(') => feature_matches(part.trim_matches(|c| c == '(' || c == ')'), vp),
            _ => false,
        };
        result &= ok;
    }
    result != negate
}

fn feature_matches(f: &str, vp: (f32, f32)) -> bool {
    let (name, value) = match f.split_once(':') {
        Some((n, v)) => (n.trim(), v.trim()),
        None => (f.trim(), ""),
    };
    let px = |v: &str| -> Option<f32> {
        if let Some(n) = v.strip_suffix("px") {
            n.trim().parse().ok()
        } else if let Some(n) = v.strip_suffix("em").or_else(|| v.strip_suffix("rem")) {
            n.trim().parse::<f32>().ok().map(|x| x * 16.0)
        } else {
            v.parse().ok()
        }
    };
    match name {
        "min-width" => px(value).map_or(false, |v| vp.0 >= v),
        "max-width" => px(value).map_or(false, |v| vp.0 <= v),
        "min-height" => px(value).map_or(false, |v| vp.1 >= v),
        "max-height" => px(value).map_or(false, |v| vp.1 <= v),
        "width" => px(value).map_or(false, |v| (vp.0 - v).abs() < 0.5),
        "orientation" => (value == "landscape") == (vp.0 >= vp.1),
        "prefers-color-scheme" => value == "light",
        "prefers-reduced-motion" => value == "no-preference",
        "hover" => value == "hover",
        "pointer" => value == "fine",
        "min-resolution" | "-webkit-min-device-pixel-ratio" | "min--moz-device-pixel-ratio" => {
            let v = value.trim_end_matches("dppx").trim_end_matches('x');
            v.parse::<f32>().map_or(false, |v| v <= 1.0)
        }
        "color" | "min-color" => true,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Declarations
// ---------------------------------------------------------------------------

/// Split on `sep` at nesting depth 0, ignoring separators inside strings/parens.
pub fn split_top_level(s: &str, sep: char) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut depth = 0;
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            c if c as char == sep && depth <= 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start.min(s.len())..]);
    out
}

/// Split a value into whitespace-separated tokens, respecting parentheses and strings.
pub fn split_values(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut depth = 0;
    let mut start: Option<usize> = None;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' || c == b'\'' {
            start.get_or_insert(i);
            i += 1;
            while i < b.len() && b[i] != c {
                i += 1;
            }
        } else if c == b'(' {
            start.get_or_insert(i);
            depth += 1;
        } else if c == b')' {
            depth -= 1;
        } else if c.is_ascii_whitespace() && depth <= 0 {
            if let Some(st) = start.take() {
                out.push(&s[st..i]);
            }
        } else {
            start.get_or_insert(i);
        }
        i += 1;
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

pub fn parse_declarations(body: &str) -> Vec<Declaration> {
    let mut out = vec![];
    for seg in split_top_level(body, ';') {
        let Some(colon) = seg.find(':') else { continue };
        let name = seg[..colon].trim();
        if name.is_empty() || name.contains('{') {
            continue;
        }
        let name = if name.starts_with("--") { name.to_string() } else { name.to_ascii_lowercase() };
        let mut value = seg[colon + 1..].trim().to_string();
        let mut important = false;
        let lower = value.to_ascii_lowercase();
        if let Some(idx) = lower.rfind("!important") {
            if lower[idx + 10..].trim().is_empty() {
                important = true;
                value = value[..idx].trim().to_string();
            }
        }
        if value.is_empty() && !name.starts_with("--") {
            continue;
        }
        out.push(Declaration { name, value, important });
    }
    out
}

/// Expand shorthand properties into longhands. Unknown names pass through.
pub fn expand_shorthand(name: &str, value: &str) -> Vec<(String, String)> {
    let vals = split_values(value);
    let four = |prefix: &str, suffix: &str| -> Vec<(String, String)> {
        let (t, r, b, l) = match vals.len() {
            1 => (vals[0], vals[0], vals[0], vals[0]),
            2 => (vals[0], vals[1], vals[0], vals[1]),
            3 => (vals[0], vals[1], vals[2], vals[1]),
            4 => (vals[0], vals[1], vals[2], vals[3]),
            _ => return vec![],
        };
        [("top", t), ("right", r), ("bottom", b), ("left", l)]
            .iter()
            .map(|(side, v)| (format!("{}-{}{}", prefix, side, suffix), v.to_string()))
            .collect()
    };
    match name {
        "margin" => four("margin", ""),
        "padding" => four("padding", ""),
        "border-width" => four("border", "-width"),
        "border-style" => four("border", "-style"),
        "border-color" => four("border", "-color"),
        "inset" => {
            let v = four("inset", "");
            v.into_iter().map(|(k, v)| (k.trim_start_matches("inset-").to_string(), v)).collect()
        }
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let sides: Vec<&str> = if name == "border" {
                vec!["top", "right", "bottom", "left"]
            } else {
                vec![&name[7..]]
            };
            let mut width = "medium".to_string();
            let mut style = "none".to_string();
            let mut color = "currentcolor".to_string();
            if value.trim() == "none" || value.trim() == "0" {
                style = "none".into();
            }
            for v in &vals {
                let lv = v.to_ascii_lowercase();
                if matches!(
                    lv.as_str(),
                    "none" | "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" | "hidden"
                ) {
                    style = lv;
                } else if lv.chars().next().map_or(false, |c| c.is_ascii_digit() || c == '.')
                    || matches!(lv.as_str(), "thin" | "medium" | "thick")
                    || lv.starts_with("calc(")
                {
                    width = lv;
                } else {
                    color = v.to_string();
                }
            }
            let mut out = vec![];
            for s in sides {
                out.push((format!("border-{}-width", s), width.clone()));
                out.push((format!("border-{}-style", s), style.clone()));
                out.push((format!("border-{}-color", s), color.clone()));
            }
            out
        }
        "background" => {
            let mut color = "transparent".to_string();
            let mut image = "none".to_string();
            for v in &vals {
                let lv = v.to_ascii_lowercase();
                if lv.starts_with("url(") || lv.contains("gradient(") {
                    image = v.to_string();
                } else if parse_color(&lv).is_some() || lv == "currentcolor" || lv.starts_with("var(") {
                    color = v.to_string();
                }
            }
            vec![("background-color".into(), color), ("background-image".into(), image)]
        }
        "flex" => {
            // flex: none | auto | <grow> [<shrink>] [<basis>]
            let (g, s, b) = match value.trim() {
                "none" => ("0", "0", "auto"),
                "auto" => ("1", "1", "auto"),
                _ => {
                    let nums: Vec<&str> = vals.iter().copied().collect();
                    match nums.len() {
                        1 if nums[0].parse::<f32>().is_ok() => (nums[0], "1", "0%"),
                        1 => ("1", "1", nums[0]),
                        2 if nums[1].parse::<f32>().is_ok() => (nums[0], nums[1], "0%"),
                        2 => (nums[0], "1", nums[1]),
                        3 => (nums[0], nums[1], nums[2]),
                        _ => ("0", "1", "auto"),
                    }
                }
            };
            vec![
                ("flex-grow".into(), g.into()),
                ("flex-shrink".into(), s.into()),
                ("flex-basis".into(), b.into()),
            ]
        }
        "flex-flow" => {
            let mut out = vec![];
            for v in &vals {
                if v.starts_with("row") || v.starts_with("column") {
                    out.push(("flex-direction".into(), v.to_string()));
                } else if v.contains("wrap") {
                    out.push(("flex-wrap".into(), v.to_string()));
                }
            }
            out
        }
        "gap" | "grid-gap" => {
            let rg = vals.first().copied().unwrap_or("0");
            let cg = vals.get(1).copied().unwrap_or(rg);
            vec![("row-gap".into(), rg.into()), ("column-gap".into(), cg.into())]
        }
        "overflow" => {
            let x = vals.first().copied().unwrap_or("visible");
            let y = vals.get(1).copied().unwrap_or(x);
            vec![("overflow-x".into(), x.into()), ("overflow-y".into(), y.into())]
        }
        "font" => {
            // font: [style] [weight] size[/line-height] family
            let mut out = vec![];
            let mut family_start = None;
            for (i, v) in vals.iter().enumerate() {
                let lv = v.to_ascii_lowercase();
                if lv == "italic" || lv == "oblique" {
                    out.push(("font-style".into(), lv));
                } else if lv == "bold" || lv == "bolder" || lv == "lighter" || (lv.len() == 3 && lv.parse::<u32>().is_ok()) {
                    out.push(("font-weight".into(), lv));
                } else if lv.chars().next().map_or(false, |c| c.is_ascii_digit() || c == '.') || matches!(lv.as_str(), "small" | "medium" | "large" | "x-large" | "x-small") {
                    let (size, lh) = match lv.split_once('/') {
                        Some((s, l)) => (s.to_string(), Some(l.to_string())),
                        None => (lv.clone(), None),
                    };
                    out.push(("font-size".into(), size));
                    if let Some(l) = lh {
                        out.push(("line-height".into(), l));
                    }
                    family_start = Some(i + 1);
                    break;
                }
            }
            if let Some(fs) = family_start {
                if fs < vals.len() {
                    out.push(("font-family".into(), vals[fs..].join(" ")));
                }
            }
            out
        }
        _ => vec![(name.to_string(), value.to_string())],
    }
}

// ---------------------------------------------------------------------------
// Selectors
// ---------------------------------------------------------------------------

pub fn parse_selector_list(s: &str) -> Vec<Selector> {
    split_top_level(s, ',')
        .into_iter()
        .filter_map(|p| parse_selector(p.trim()))
        .collect()
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_' || !c.is_ascii()
}

fn read_ident(chars: &[char], i: &mut usize) -> String {
    let mut s = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        if c == '\\' && *i + 1 < chars.len() {
            s.push(chars[*i + 1]);
            *i += 2;
        } else if is_ident_char(c) {
            s.push(c);
            *i += 1;
        } else {
            break;
        }
    }
    s
}

fn parse_selector(s: &str) -> Option<Selector> {
    if paren_depth(s) > MAX_NESTING {
        return None;
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let mut i = 0;
    let mut compounds: Vec<Compound> = vec![];
    let mut combs: Vec<Combinator> = vec![];
    let mut cur = Compound::default();
    let mut have = false;
    let mut pending: Option<Combinator> = None;
    let mut pseudo_element = None;

    macro_rules! flush {
        () => {
            if have {
                compounds.push(std::mem::take(&mut cur));
                combs.push(pending.take().unwrap_or(Combinator::Descendant));
                have = false;
            }
        };
    }

    while i < chars.len() {
        let c = chars[i];
        match c {
            c if c.is_whitespace() => {
                flush!();
                if !compounds.is_empty() && pending.is_none() {
                    pending = Some(Combinator::Descendant);
                }
                i += 1;
            }
            '>' | '+' | '~' => {
                flush!();
                pending = Some(match c {
                    '>' => Combinator::Child,
                    '+' => Combinator::Adjacent,
                    _ => Combinator::Sibling,
                });
                i += 1;
            }
            '*' => {
                have = true;
                i += 1;
            }
            '#' => {
                i += 1;
                cur.id = Some(read_ident(&chars, &mut i));
                have = true;
            }
            '.' => {
                i += 1;
                cur.classes.push(read_ident(&chars, &mut i));
                have = true;
            }
            '&' => return None, // nesting selector: unsupported
            '[' => {
                i += 1;
                let mut inner = String::new();
                let mut quote: Option<char> = None;
                while i < chars.len() && (chars[i] != ']' || quote.is_some()) {
                    if let Some(q) = quote {
                        if chars[i] == q {
                            quote = None;
                        }
                    } else if chars[i] == '"' || chars[i] == '\'' {
                        quote = Some(chars[i]);
                    }
                    inner.push(chars[i]);
                    i += 1;
                }
                i += 1; // ]
                cur.attrs.push(parse_attr_selector(&inner)?);
                have = true;
            }
            ':' => {
                i += 1;
                let double = i < chars.len() && chars[i] == ':';
                if double {
                    i += 1;
                }
                let name = read_ident(&chars, &mut i).to_ascii_lowercase();
                let mut arg = String::new();
                if i < chars.len() && chars[i] == '(' {
                    let mut depth = 0;
                    i += 1;
                    depth += 1;
                    while i < chars.len() {
                        if chars[i] == '(' {
                            depth += 1;
                        } else if chars[i] == ')' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        arg.push(chars[i]);
                        i += 1;
                    }
                    i += 1;
                }
                have = true;
                if double || matches!(name.as_str(), "before" | "after" | "first-line" | "first-letter") {
                    pseudo_element = Some(name);
                    continue;
                }
                cur.pseudos.push(match name.as_str() {
                    "first-child" => Pseudo::FirstChild,
                    "last-child" => Pseudo::LastChild,
                    "only-child" => Pseudo::OnlyChild,
                    "root" => Pseudo::Root,
                    "empty" => Pseudo::Empty,
                    "nth-child" => {
                        let (a, b) = parse_nth(&arg)?;
                        Pseudo::NthChild(a, b)
                    }
                    "not" | "is" | "where" | "matches" | "-webkit-any" | "-moz-any" => {
                        let mut list = vec![];
                        for sel in parse_selector_list(&arg) {
                            if sel.compounds.len() != 1 {
                                continue; // complex selectors inside :is()/:not() are skipped
                            }
                            list.push(sel.compounds.into_iter().next().unwrap());
                        }
                        if list.is_empty() {
                            return None;
                        }
                        Pseudo::Any(list, name == "not")
                    }
                    "last-of-type" => Pseudo::LastOfType,
                    "first-of-type" => Pseudo::FirstOfType,
                    "only-of-type" => Pseudo::OnlyOfType,
                    "nth-last-child" => {
                        let (a, b) = parse_nth(&arg)?;
                        Pseudo::NthLastChild(a, b)
                    }
                    "nth-of-type" => {
                        let (a, b) = parse_nth(&arg)?;
                        Pseudo::NthChild(a, b) // close enough without type counting for the common case
                    }
                    "hover" | "focus" | "active" | "visited" | "focus-within" | "focus-visible" | "target" | "link" | "disabled" | "checked" => Pseudo::Never,
                    _ => return None,
                });
            }
            c if is_ident_char(c) || c == '\\' => {
                cur.tag = Some(read_ident(&chars, &mut i).to_ascii_lowercase());
                have = true;
            }
            _ => return None,
        }
    }
    flush!();
    if compounds.is_empty() {
        return None;
    }
    Some(Selector { compounds, combs, pseudo_element })
}

fn parse_attr_selector(inner: &str) -> Option<AttrSel> {
    let inner = inner.trim();
    let ops = [("~=", AttrOp::Includes), ("|=", AttrOp::DashMatch), ("^=", AttrOp::Prefix), ("$=", AttrOp::Suffix), ("*=", AttrOp::Substring), ("=", AttrOp::Equals)];
    for (tok, op) in ops {
        if let Some(idx) = inner.find(tok) {
            let name = inner[..idx].trim().to_ascii_lowercase();
            let mut value = inner[idx + tok.len()..].trim();
            // strip trailing case flag
            if value.ends_with(" i") || value.ends_with(" s") {
                value = value[..value.len() - 2].trim();
            }
            let value = value.trim_matches(|c| c == '"' || c == '\'').to_string();
            return Some(AttrSel { name, op, value });
        }
    }
    Some(AttrSel { name: inner.to_ascii_lowercase(), op: AttrOp::Exists, value: String::new() })
}

fn parse_nth(arg: &str) -> Option<(i32, i32)> {
    let a = arg.trim().to_ascii_lowercase().replace(' ', "");
    match a.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    if let Some(idx) = a.find('n') {
        let coeff = match &a[..idx] {
            "" | "+" => 1,
            "-" => -1,
            s => s.parse().ok()?,
        };
        let off = if a[idx + 1..].is_empty() { 0 } else { a[idx + 1..].parse().ok()? };
        Some((coeff, off))
    } else {
        Some((0, a.parse().ok()?))
    }
}

// ---------------------------------------------------------------------------
// Selector matching
// ---------------------------------------------------------------------------

fn element_siblings(dom: &Dom, node: NodeId) -> Vec<NodeId> {
    match dom.parent(node) {
        Some(p) => dom.children(p).iter().copied().filter(|&c| dom.element(c).is_some()).collect(),
        None => vec![node],
    }
}

fn same_type_siblings(dom: &Dom, node: NodeId) -> Vec<NodeId> {
    let tag = dom.tag(node).map(|t| t.to_string());
    element_siblings(dom, node).into_iter().filter(|&n| dom.tag(n).map(|t| t.to_string()) == tag).collect()
}

fn matches_compound(dom: &Dom, node: NodeId, c: &Compound) -> bool {
    let Some(el) = dom.element(node) else { return false };
    if let Some(t) = &c.tag {
        if *t != el.tag {
            return false;
        }
    }
    if let Some(id) = &c.id {
        if el.id() != Some(id.as_str()) {
            return false;
        }
    }
    for cls in &c.classes {
        if !el.classes().any(|x| x == cls) {
            return false;
        }
    }
    for a in &c.attrs {
        let Some(v) = el.attr(&a.name) else { return false };
        let ok = match a.op {
            AttrOp::Exists => true,
            AttrOp::Equals => v == a.value,
            AttrOp::Includes => v.split_whitespace().any(|x| x == a.value),
            AttrOp::DashMatch => v == a.value || v.starts_with(&format!("{}-", a.value)),
            AttrOp::Prefix => !a.value.is_empty() && v.starts_with(&a.value),
            AttrOp::Suffix => !a.value.is_empty() && v.ends_with(&a.value),
            AttrOp::Substring => !a.value.is_empty() && v.contains(&a.value),
        };
        if !ok {
            return false;
        }
    }
    for p in &c.pseudos {
        let ok = match p {
            Pseudo::Never => false,
            Pseudo::Root => dom.tag(node) == Some("html"),
            Pseudo::Empty => dom.children(node).is_empty(),
            Pseudo::FirstChild => element_siblings(dom, node).first() == Some(&node),
            Pseudo::LastChild => element_siblings(dom, node).last() == Some(&node),
            Pseudo::OnlyChild => element_siblings(dom, node).len() == 1,
            Pseudo::NthChild(a, b) => {
                let idx = element_siblings(dom, node).iter().position(|&n| n == node).unwrap_or(0) as i32 + 1;
                if *a == 0 {
                    idx == *b
                } else {
                    let diff = idx - b;
                    diff % a == 0 && diff / a >= 0
                }
            }
            Pseudo::Not(inner) => !matches_compound(dom, node, inner),
            Pseudo::Any(list, negate) => list.iter().any(|c| matches_compound(dom, node, c)) != *negate,
            Pseudo::LastOfType => same_type_siblings(dom, node).last() == Some(&node),
            Pseudo::FirstOfType => same_type_siblings(dom, node).first() == Some(&node),
            Pseudo::OnlyOfType => same_type_siblings(dom, node).len() == 1,
            Pseudo::NthLastChild(a, b) => {
                let sib = element_siblings(dom, node);
                let idx = (sib.len() - sib.iter().position(|&n| n == node).unwrap_or(0)) as i32;
                if *a == 0 {
                    idx == *b
                } else {
                    let diff = idx - b;
                    diff % a == 0 && diff / a >= 0
                }
            }
        };
        if !ok {
            return false;
        }
    }
    true
}

fn match_from(dom: &Dom, node: NodeId, sel: &Selector, idx: usize) -> bool {
    if !matches_compound(dom, node, &sel.compounds[idx]) {
        return false;
    }
    if idx == 0 {
        return true;
    }
    match sel.combs[idx] {
        Combinator::Descendant => {
            let mut p = dom.parent(node);
            while let Some(pp) = p {
                if match_from(dom, pp, sel, idx - 1) {
                    return true;
                }
                p = dom.parent(pp);
            }
            false
        }
        Combinator::Child => dom.parent(node).map_or(false, |p| match_from(dom, p, sel, idx - 1)),
        Combinator::Adjacent => {
            let sibs = element_siblings(dom, node);
            let pos = sibs.iter().position(|&n| n == node).unwrap_or(0);
            pos > 0 && match_from(dom, sibs[pos - 1], sel, idx - 1)
        }
        Combinator::Sibling => {
            let sibs = element_siblings(dom, node);
            let pos = sibs.iter().position(|&n| n == node).unwrap_or(0);
            sibs[..pos].iter().any(|&s| match_from(dom, s, sel, idx - 1))
        }
    }
}

pub fn matches_selector(dom: &Dom, node: NodeId, sel: &Selector) -> bool {
    match_from(dom, node, sel, sel.compounds.len() - 1)
}

/// Used by `querySelector` etc.
pub fn matches_any(dom: &Dom, node: NodeId, selector_text: &str) -> bool {
    parse_selector_list(selector_text)
        .iter()
        .any(|s| s.pseudo_element.is_none() && matches_selector(dom, node, s))
}

// ---------------------------------------------------------------------------
// Colors
// ---------------------------------------------------------------------------

fn parse_alpha(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        p.trim().parse::<f32>().ok().map(|v| (v / 100.0).clamp(0.0, 1.0))
    } else {
        s.parse::<f32>().ok().map(|v| v.clamp(0.0, 1.0))
    }
}

fn parse_channel(s: &str) -> Option<u8> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        p.trim().parse::<f32>().ok().map(|v| (v * 2.55).round().clamp(0.0, 255.0) as u8)
    } else {
        s.parse::<f32>().ok().map(|v| v.round().clamp(0.0, 255.0) as u8)
    }
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let h = ((h % 360.0) + 360.0) % 360.0 / 360.0;
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f32| -> f32 {
        if t < 0.0 { t += 1.0 }
        if t > 1.0 { t -= 1.0 }
        if t < 1.0 / 6.0 { p + (q - p) * 6.0 * t }
        else if t < 0.5 { q }
        else if t < 2.0 / 3.0 { p + (q - p) * (2.0 / 3.0 - t) * 6.0 }
        else { p }
    };
    let to8 = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    (to8(f(h + 1.0 / 3.0)), to8(f(h)), to8(f(h - 1.0 / 3.0)))
}

pub fn parse_color(s: &str) -> Option<Color> {
    let s = s.trim().to_ascii_lowercase();
    if let Some(hex) = s.strip_prefix('#') {
        let d: Vec<u8> = hex.chars().map(|c| c.to_digit(16).map(|v| v as u8)).collect::<Option<_>>()?;
        return match d.len() {
            3 => Some(Color { r: d[0] * 17, g: d[1] * 17, b: d[2] * 17, a: 255 }),
            4 => Some(Color { r: d[0] * 17, g: d[1] * 17, b: d[2] * 17, a: d[3] * 17 }),
            6 => Some(Color { r: d[0] * 16 + d[1], g: d[2] * 16 + d[3], b: d[4] * 16 + d[5], a: 255 }),
            8 => Some(Color { r: d[0] * 16 + d[1], g: d[2] * 16 + d[3], b: d[4] * 16 + d[5], a: d[6] * 16 + d[7] }),
            _ => None,
        };
    }
    if let Some(open) = s.find('(') {
        let func = s[..open].trim();
        let inner = s[open + 1..].trim_end().strip_suffix(')')?;
        let inner = inner.replace('/', " ").replace(',', " ");
        let parts: Vec<&str> = inner.split_whitespace().collect();
        match func {
            "rgb" | "rgba" if parts.len() >= 3 => {
                let a = parts.get(3).and_then(|a| parse_alpha(a)).unwrap_or(1.0);
                return Some(Color { r: parse_channel(parts[0])?, g: parse_channel(parts[1])?, b: parse_channel(parts[2])?, a: (a * 255.0).round() as u8 });
            }
            "hsl" | "hsla" if parts.len() >= 3 => {
                let h: f32 = parts[0].trim_end_matches("deg").parse().ok()?;
                let sat: f32 = parts[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
                let l: f32 = parts[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
                let a = parts.get(3).and_then(|a| parse_alpha(a)).unwrap_or(1.0);
                let (r, g, b) = hsl_to_rgb(h, sat, l);
                return Some(Color { r, g, b, a: (a * 255.0).round() as u8 });
            }
            _ => return None,
        }
    }
    named_color(&s)
}

fn named_color(name: &str) -> Option<Color> {
    let (r, g, b) = match name {
        "transparent" => return Some(Color::TRANSPARENT),
        "black" => (0, 0, 0), "white" => (255, 255, 255), "red" => (255, 0, 0),
        "green" => (0, 128, 0), "blue" => (0, 0, 255), "yellow" => (255, 255, 0),
        "orange" => (255, 165, 0), "purple" => (128, 0, 128), "gray" | "grey" => (128, 128, 128),
        "silver" => (192, 192, 192), "maroon" => (128, 0, 0), "olive" => (128, 128, 0),
        "lime" => (0, 255, 0), "aqua" | "cyan" => (0, 255, 255), "teal" => (0, 128, 128),
        "navy" => (0, 0, 128), "fuchsia" | "magenta" => (255, 0, 255), "pink" => (255, 192, 203),
        "brown" => (165, 42, 42), "gold" => (255, 215, 0), "indigo" => (75, 0, 130),
        "violet" => (238, 130, 238), "coral" => (255, 127, 80), "crimson" => (220, 20, 60),
        "salmon" => (250, 128, 114), "tomato" => (255, 99, 71), "khaki" => (240, 230, 140),
        "lavender" => (230, 230, 250), "beige" => (245, 245, 220), "ivory" => (255, 255, 240),
        "azure" => (240, 255, 255), "tan" => (210, 180, 140), "turquoise" => (64, 224, 208),
        "skyblue" => (135, 206, 235), "steelblue" => (70, 130, 180), "royalblue" => (65, 105, 225),
        "dodgerblue" => (30, 144, 255), "slategray" | "slategrey" => (112, 128, 144),
        "lightgray" | "lightgrey" => (211, 211, 211), "darkgray" | "darkgrey" => (169, 169, 169),
        "dimgray" | "dimgrey" => (105, 105, 105), "gainsboro" => (220, 220, 220),
        "whitesmoke" => (245, 245, 245), "lightblue" => (173, 216, 230), "lightgreen" => (144, 238, 144),
        "darkgreen" => (0, 100, 0), "darkblue" => (0, 0, 139), "darkred" => (139, 0, 0),
        "forestgreen" => (34, 139, 34), "seagreen" => (46, 139, 87), "limegreen" => (50, 205, 50),
        "orangered" => (255, 69, 0), "firebrick" => (178, 34, 34), "chocolate" => (210, 105, 30),
        "sienna" => (160, 82, 45), "plum" => (221, 160, 221), "orchid" => (218, 112, 214),
        "midnightblue" => (25, 25, 112), "cornflowerblue" => (100, 149, 237), "aliceblue" => (240, 248, 255),
        "snow" => (255, 250, 250), "linen" => (250, 240, 230), "wheat" => (245, 222, 179),
        "hotpink" => (255, 105, 180), "deeppink" => (255, 20, 147), "darkorange" => (255, 140, 0),
        "mediumpurple" => (147, 112, 219), "rebeccapurple" => (102, 51, 153),
        _ => return None,
    };
    Some(Color::rgb(r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rules_and_media() {
        let css = "a{color:red}/*c*/ @media (max-width: 500px){p{margin:0}} @media (min-width:900px){h1{color:blue}} @import url('x.css');";
        let s = Stylesheet::parse(css, (800.0, 600.0));
        assert_eq!(s.rules.len(), 1);
        assert_eq!(s.imports, vec!["x.css"]);
        let s2 = Stylesheet::parse(css, (400.0, 600.0));
        assert_eq!(s2.rules.len(), 2);
        assert_eq!(s2.rules[1].declarations[0].name, "margin");
    }

    #[test]
    fn hostile_nesting_is_ignored_not_followed() {
        let n = 50_000;
        for css in [
            format!("{}{}", "a{".repeat(n), "}".repeat(n)),
            format!("{}{}", "@media screen{".repeat(n), "}".repeat(n)),
            format!("p{}a{}{{color:red}}", ":not(".repeat(n), ")".repeat(n)),
            format!("@supports {}color:red{} {{p{{color:red}}}}", "(".repeat(n), ")".repeat(n)),
        ] {
            Stylesheet::parse(&css, (800.0, 600.0));
        }
    }

    #[test]
    fn colors() {
        assert_eq!(parse_color("#f00"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(parse_color("rgb(0, 128, 255)"), Some(Color::rgb(0, 128, 255)));
        assert_eq!(parse_color("rgba(0,0,0,.5)").unwrap().a, 128);
        assert_eq!(parse_color("hsl(120, 100%, 50%)"), Some(Color::rgb(0, 255, 0)));
        assert_eq!(parse_color("notacolor"), None);
    }

    #[test]
    fn selector_specificity_and_matching() {
        let dom = crate::html::parse("<div id=a class='x y'><p class=z>hi</p><span></span></div>");
        let p = dom.find_by_tag("p").unwrap();
        let sels = parse_selector_list("div.x > p.z, #nope");
        assert!(matches_selector(&dom, p, &sels[0]));
        assert!(!matches_selector(&dom, p, &sels[1]));
        assert_eq!(sels[0].specificity(), (0, 2, 2));
        assert!(matches_any(&dom, p, "div p:first-child"));
        assert!(matches_any(&dom, p, "[class~=z]"));
        assert!(!matches_any(&dom, p, "span + p"));
        let span = dom.find_by_tag("span").unwrap();
        assert!(matches_any(&dom, span, "p + span"));
    }

    #[test]
    fn shorthands() {
        let m = expand_shorthand("margin", "1px 2px");
        assert_eq!(m.len(), 4);
        assert_eq!(m[3], ("margin-left".to_string(), "2px".to_string()));
        let b = expand_shorthand("border", "1px solid #333");
        assert_eq!(b.len(), 12);
    }
}
