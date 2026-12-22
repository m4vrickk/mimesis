//! CSS animations and transitions.
//!
//! The cascade produces *target* values. `AnimState` remembers, per element, which animations
//! are running and which transitions are in flight, and overlays the sampled value for the
//! current page time on top of the cascade. Page time is a plain millisecond number given by
//! the caller (the script clock, or wall time for script-free pages), so everything here is
//! deterministic and testable. Animatable properties: `opacity`, `color`, `background-color`,
//! `width`, `height` (px values only).

use crate::css::{parse_color, split_top_level, Color, Stylesheet};
use crate::dom::{Dom, NodeId};
use crate::style::{ComputedStyle, Display, Length, Styles};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const PROPS: [&str; 6] = ["opacity", "color", "background-color", "width", "height", "transform"];

/// Properties that change geometry; everything else only repaints.
pub fn affects_layout(prop: &str) -> bool {
    !matches!(prop, "opacity" | "transform" | "color" | "background-color")
}

/// 2D translate + scale about the box centre. Rotation and skew are not supported.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub tx: f32,
    pub ty: f32,
    /// translation as a fraction of the border box (`translate(50%)` = 0.5)
    pub txp: f32,
    pub typ: f32,
    pub sx: f32,
    pub sy: f32,
}

impl Transform {
    pub const IDENTITY: Transform = Transform { tx: 0.0, ty: 0.0, txp: 0.0, typ: 0.0, sx: 1.0, sy: 1.0 };

    pub fn is_identity(&self) -> bool {
        *self == Transform::IDENTITY
    }

    /// Parse a `transform` value. `None` for `none` and for anything unsupported (rotate, matrix, ...).
    pub fn parse(v: &str) -> Option<Transform> {
        let v = v.trim().to_ascii_lowercase();
        if v == "none" || v.is_empty() {
            return None;
        }
        let mut t = Transform::IDENTITY;
        let mut rest = v.as_str();
        while !rest.trim().is_empty() {
            let open = rest.find('(')?;
            let close = rest.find(')')?;
            let name = rest[..open].trim();
            let args: Vec<&str> = rest[open + 1..close].split(',').map(str::trim).collect();
            rest = &rest[close + 1..];
            // (px, percent) for translate arguments
            let len = |a: &str| -> Option<(f32, f32)> {
                if a == "0" { Some((0.0, 0.0)) } else if let Some(p) = a.strip_suffix('%') { Some((0.0, p.trim().parse::<f32>().ok()? / 100.0)) } else { Some((a.strip_suffix("px")?.trim().parse().ok()?, 0.0)) }
            };
            let num = |a: &str| a.parse::<f32>().ok();
            // M = M * F: a translation is scaled by what has been accumulated so far
            let mut translate = |t: &mut Transform, x: (f32, f32), y: (f32, f32)| {
                t.tx += t.sx * x.0;
                t.txp += t.sx * x.1;
                t.ty += t.sy * y.0;
                t.typ += t.sy * y.1;
            };
            match (name, args.len()) {
                ("translate", 1) => translate(&mut t, len(args[0])?, (0.0, 0.0)),
                ("translate", 2) => translate(&mut t, len(args[0])?, len(args[1])?),
                ("translatex", 1) => translate(&mut t, len(args[0])?, (0.0, 0.0)),
                ("translatey", 1) => translate(&mut t, (0.0, 0.0), len(args[0])?),
                ("scale", 1) => {
                    let s = num(args[0])?;
                    t.sx *= s;
                    t.sy *= s;
                }
                ("scale", 2) => {
                    t.sx *= num(args[0])?;
                    t.sy *= num(args[1])?;
                }
                ("scalex", 1) => t.sx *= num(args[0])?,
                ("scaley", 1) => t.sy *= num(args[0])?,
                _ => return None,
            }
        }
        Some(t).filter(|t| !t.is_identity())
    }

    fn lerp(a: Transform, b: Transform, t: f32) -> Transform {
        let f = |x: f32, y: f32| x + (y - x) * t;
        Transform { tx: f(a.tx, b.tx), ty: f(a.ty, b.ty), txp: f(a.txp, b.txp), typ: f(a.typ, b.typ), sx: f(a.sx, b.sx), sy: f(a.sy, b.sy) }
    }
}

// ---------------------------------------------------------------------------
// Declarations kept on the computed style
// ---------------------------------------------------------------------------

/// Raw comma-separated longhand lists, resolved into specs when needed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Motion {
    pub a_name: Vec<String>,
    pub a_duration: Vec<String>,
    pub a_delay: Vec<String>,
    pub a_iter: Vec<String>,
    pub a_dir: Vec<String>,
    pub a_fill: Vec<String>,
    pub a_timing: Vec<String>,
    pub a_state: Vec<String>,
    pub t_prop: Vec<String>,
    pub t_duration: Vec<String>,
    pub t_delay: Vec<String>,
    pub t_timing: Vec<String>,
}

/// Comma-separated list, case preserved (animation names are case-sensitive).
fn list(v: &str) -> Vec<String> {
    split_top_level(v, ',').into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

fn lower_list(v: &str) -> Vec<String> {
    list(v).into_iter().map(|s| s.to_ascii_lowercase()).collect()
}

fn tokens(item: &str) -> Vec<String> {
    let (mut out, mut cur, mut depth) = (vec![], String::new(), 0);
    for c in item.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if c.is_whitespace() && depth == 0 {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn is_time(t: &str) -> bool {
    parse_time(t).is_some()
}

fn is_timing(t: &str) -> bool {
    matches!(t, "linear" | "ease" | "ease-in" | "ease-out" | "ease-in-out" | "step-start" | "step-end") || t.starts_with("steps(") || t.starts_with("cubic-bezier(")
}

impl Motion {
    /// Handle one declaration; returns false when `name` is not an animation/transition property.
    pub fn apply(&mut self, name: &str, value: &str) -> bool {
        let name = name.strip_prefix("-webkit-").unwrap_or(name);
        match name {
            "animation-name" => self.a_name = list(value),
            "animation-duration" => self.a_duration = lower_list(value),
            "animation-delay" => self.a_delay = lower_list(value),
            "animation-iteration-count" => self.a_iter = lower_list(value),
            "animation-direction" => self.a_dir = lower_list(value),
            "animation-fill-mode" => self.a_fill = lower_list(value),
            "animation-timing-function" => self.a_timing = lower_list(value),
            "animation-play-state" => self.a_state = lower_list(value),
            "transition-property" => self.t_prop = lower_list(value),
            "transition-duration" => self.t_duration = lower_list(value),
            "transition-delay" => self.t_delay = lower_list(value),
            "transition-timing-function" => self.t_timing = lower_list(value),
            "animation" => {
                let (mut n, mut du, mut de, mut it, mut di, mut fi, mut ti, mut st) = (vec![], vec![], vec![], vec![], vec![], vec![], vec![], vec![]);
                for item in list(value) {
                    let (mut times, mut name) = (0, "none".to_string());
                    let (mut d, mut dl, mut i, mut dr, mut f, mut t, mut s) = ("0s".to_string(), "0s".to_string(), "1".to_string(), "normal".to_string(), "none".to_string(), "ease".to_string(), "running".to_string());
                    for raw in tokens(&item) {
                        let tok = raw.to_ascii_lowercase();
                        if is_time(&tok) {
                            if times == 0 { d = tok } else { dl = tok }
                            times += 1;
                        } else if is_timing(&tok) {
                            t = tok
                        } else if tok == "infinite" || tok.parse::<f32>().is_ok() {
                            i = tok
                        } else if matches!(tok.as_str(), "normal" | "reverse" | "alternate" | "alternate-reverse") {
                            dr = tok
                        } else if matches!(tok.as_str(), "forwards" | "backwards" | "both") {
                            f = tok
                        } else if matches!(tok.as_str(), "running" | "paused") {
                            s = tok
                        } else {
                            name = raw
                        }
                    }
                    n.push(name);
                    du.push(d);
                    de.push(dl);
                    it.push(i);
                    di.push(dr);
                    fi.push(f);
                    ti.push(t);
                    st.push(s);
                }
                (self.a_name, self.a_duration, self.a_delay, self.a_iter, self.a_dir, self.a_fill, self.a_timing, self.a_state) = (n, du, de, it, di, fi, ti, st);
            }
            "transition" => {
                let (mut p, mut du, mut de, mut ti) = (vec![], vec![], vec![], vec![]);
                for item in list(value) {
                    let (mut times, mut prop) = (0, "all".to_string());
                    let (mut d, mut dl, mut t) = ("0s".to_string(), "0s".to_string(), "ease".to_string());
                    for tok in tokens(&item.to_ascii_lowercase()) {
                        if is_time(&tok) {
                            if times == 0 { d = tok } else { dl = tok }
                            times += 1;
                        } else if is_timing(&tok) {
                            t = tok
                        } else {
                            prop = tok
                        }
                    }
                    p.push(prop);
                    du.push(d);
                    de.push(dl);
                    ti.push(t);
                }
                (self.t_prop, self.t_duration, self.t_delay, self.t_timing) = (p, du, de, ti);
            }
            _ => return false,
        }
        true
    }
}

pub fn parse_time(t: &str) -> Option<f64> {
    let t = t.trim();
    if let Some(ms) = t.strip_suffix("ms") {
        return ms.trim().parse().ok();
    }
    t.strip_suffix('s')?.trim().parse::<f64>().ok().map(|s| s * 1000.0)
}

fn pick(v: &[String], i: usize, default: &str) -> String {
    if v.is_empty() { default.to_string() } else { v[i % v.len()].clone() }
}

// ---------------------------------------------------------------------------
// Timing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Timing {
    Bezier(f32, f32, f32, f32),
    Steps(u32, bool),
}

impl Timing {
    pub fn parse(s: &str) -> Timing {
        let s = s.trim();
        match s {
            "linear" => return Timing::Bezier(0.0, 0.0, 1.0, 1.0),
            "ease-in" => return Timing::Bezier(0.42, 0.0, 1.0, 1.0),
            "ease-out" => return Timing::Bezier(0.0, 0.0, 0.58, 1.0),
            "ease-in-out" => return Timing::Bezier(0.42, 0.0, 0.58, 1.0),
            "step-start" => return Timing::Steps(1, true),
            "step-end" => return Timing::Steps(1, false),
            _ => {}
        }
        let args = |p: &str| -> Option<Vec<String>> { Some(s.strip_prefix(p)?.strip_suffix(')')?.split(',').map(|x| x.trim().to_string()).collect()) };
        if let Some(a) = args("cubic-bezier(") {
            let n: Vec<f32> = a.iter().filter_map(|x| x.parse().ok()).collect();
            if n.len() == 4 && (0.0..=1.0).contains(&n[0]) && (0.0..=1.0).contains(&n[2]) {
                return Timing::Bezier(n[0], n[1], n[2], n[3]);
            }
        }
        if let Some(a) = args("steps(") {
            if let Some(n) = a.first().and_then(|x| x.parse::<u32>().ok()).filter(|n| *n > 0) {
                let start = matches!(a.get(1).map(String::as_str), Some("start") | Some("jump-start") | Some("jump-both"));
                return Timing::Steps(n, start);
            }
        }
        Timing::Bezier(0.25, 0.1, 0.25, 1.0) // ease
    }

    pub fn at(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Timing::Steps(n, start) => {
                if t >= 1.0 {
                    return 1.0;
                }
                let k = t * n as f32;
                (if start { k.ceil() } else { k.floor() } / n as f32).clamp(0.0, 1.0)
            }
            Timing::Bezier(x1, y1, x2, y2) => {
                let bez = |a: f32, b: f32, s: f32| 3.0 * (1.0 - s).powi(2) * s * a + 3.0 * (1.0 - s) * s * s * b + s.powi(3);
                let (mut lo, mut hi) = (0.0f32, 1.0f32);
                for _ in 0..24 {
                    let mid = (lo + hi) / 2.0;
                    if bez(x1, x2, mid) < t { lo = mid } else { hi = mid }
                }
                bez(y1, y2, (lo + hi) / 2.0)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Specs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dir {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnimSpec {
    pub name: String,
    pub duration: f64,
    pub delay: f64,
    pub iterations: f64,
    pub dir: Dir,
    pub backwards: bool,
    pub forwards: bool,
    pub timing: Timing,
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransSpec {
    pub prop: String,
    pub duration: f64,
    pub delay: f64,
    pub timing: Timing,
}

pub fn anim_specs(m: &Motion) -> Vec<AnimSpec> {
    (0..m.a_name.len())
        .filter(|&i| m.a_name[i] != "none")
        .map(|i| {
            let fill = pick(&m.a_fill, i, "none");
            let iter = pick(&m.a_iter, i, "1");
            AnimSpec {
                name: m.a_name[i].clone(),
                duration: parse_time(&pick(&m.a_duration, i, "0s")).unwrap_or(0.0).max(0.0),
                delay: parse_time(&pick(&m.a_delay, i, "0s")).unwrap_or(0.0),
                iterations: if iter == "infinite" { f64::INFINITY } else { iter.parse::<f64>().ok().filter(|n| *n >= 0.0).unwrap_or(1.0) },
                dir: match pick(&m.a_dir, i, "normal").as_str() {
                    "reverse" => Dir::Reverse,
                    "alternate" => Dir::Alternate,
                    "alternate-reverse" => Dir::AlternateReverse,
                    _ => Dir::Normal,
                },
                backwards: fill == "backwards" || fill == "both",
                forwards: fill == "forwards" || fill == "both",
                timing: Timing::parse(&pick(&m.a_timing, i, "ease")),
                paused: pick(&m.a_state, i, "running") == "paused",
            }
        })
        .collect()
}

/// The transition that applies to `prop`, if any. A later list entry wins; `all` matches everything.
pub fn trans_spec(m: &Motion, prop: &str) -> Option<TransSpec> {
    let mut found = None;
    for i in 0..m.t_prop.len() {
        if m.t_prop[i] == "all" || m.t_prop[i] == prop {
            found = Some(TransSpec {
                prop: m.t_prop[i].clone(),
                duration: parse_time(&pick(&m.t_duration, i, "0s")).unwrap_or(0.0).max(0.0),
                delay: parse_time(&pick(&m.t_delay, i, "0s")).unwrap_or(0.0),
                timing: Timing::parse(&pick(&m.t_timing, i, "ease")),
            });
        }
    }
    found.filter(|t| t.duration + t.delay > 0.0 && t.duration > 0.0)
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Val {
    Num(f32),
    Px(f32),
    Color(Color),
    Transform(Transform),
}

impl Val {
    fn lerp(a: Val, b: Val, t: f32) -> Val {
        let f = |x: f32, y: f32| x + (y - x) * t;
        match (a, b) {
            (Val::Num(x), Val::Num(y)) => Val::Num(f(x, y)),
            (Val::Px(x), Val::Px(y)) => Val::Px(f(x, y)),
            (Val::Color(x), Val::Color(y)) => {
                // interpolate premultiplied so fading from transparent does not pass through black
                let (ax, ay) = (x.a as f32 / 255.0, y.a as f32 / 255.0);
                let a = f(ax, ay);
                let ch = |cx: u8, cy: u8| if a <= 0.0 { 0.0 } else { (f(cx as f32 * ax, cy as f32 * ay) / a).round().clamp(0.0, 255.0) };
                Val::Color(Color { r: ch(x.r, y.r) as u8, g: ch(x.g, y.g) as u8, b: ch(x.b, y.b) as u8, a: (a * 255.0).round().clamp(0.0, 255.0) as u8 })
            }
            (Val::Transform(x), Val::Transform(y)) => Val::Transform(Transform::lerp(x, y, t)),
            _ => b, // not interpolable: flips at the end
        }
    }
}

fn parse_val(prop: &str, v: &str) -> Option<Val> {
    let v = v.trim().to_ascii_lowercase();
    match prop {
        "opacity" => {
            let n = if let Some(p) = v.strip_suffix('%') { p.trim().parse::<f32>().ok()? / 100.0 } else { v.parse::<f32>().ok()? };
            Some(Val::Num(n.clamp(0.0, 1.0)))
        }
        "color" | "background-color" => parse_color(&v).map(Val::Color),
        "transform" => Some(Val::Transform(Transform::parse(&v).unwrap_or(Transform::IDENTITY))),
        "width" | "height" => {
            if v == "0" { Some(Val::Px(0.0)) } else { v.strip_suffix("px")?.trim().parse().ok().map(Val::Px) }
        }
        _ => None,
    }
}

pub fn base_value(s: &ComputedStyle, prop: &str) -> Option<Val> {
    Some(match prop {
        "opacity" => Val::Num(s.opacity),
        "color" => Val::Color(s.color),
        "background-color" => Val::Color(s.background_color),
        "transform" => Val::Transform(s.transform.unwrap_or(Transform::IDENTITY)),
        "width" => match s.width { Length::Px(p) => Val::Px(p), _ => return None },
        "height" => match s.height { Length::Px(p) => Val::Px(p), _ => return None },
        _ => return None,
    })
}

fn set_value(s: &mut ComputedStyle, prop: &str, v: Val) {
    match (prop, v) {
        ("opacity", Val::Num(n)) => s.opacity = n.clamp(0.0, 1.0),
        ("color", Val::Color(c)) => s.color = c,
        ("background-color", Val::Color(c)) => s.background_color = c,
        ("transform", Val::Transform(t)) => s.transform = Some(t).filter(|t| !t.is_identity()),
        ("width", Val::Px(p)) => s.width = Length::Px(p.max(0.0)),
        ("height", Val::Px(p)) => s.height = Length::Px(p.max(0.0)),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Keyframes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Keyframe {
    pub offset: f32,
    pub decls: Vec<(String, String)>,
}

fn find_keyframes<'a>(sheets: &'a [Stylesheet], name: &str) -> Option<&'a Vec<Keyframe>> {
    sheets.iter().rev().find_map(|s| s.keyframes.get(name))
}

/// Interpolated value of `prop` at progress `p` (0..1) of one iteration.
fn sample_keyframes(frames: &[Keyframe], prop: &str, base: Option<Val>, p: f32, timing: Timing) -> Option<Val> {
    let mut pts: Vec<(f32, Val)> = vec![];
    for k in frames {
        if let Some((_, v)) = k.decls.iter().rev().find(|(n, _)| n == prop) {
            if let Some(v) = parse_val(prop, v) {
                pts.push((k.offset, v));
            }
        }
    }
    if pts.is_empty() {
        return None;
    }
    // a missing 0% / 100% frame uses the element's own value; with none (width: auto) the nearest frame
    if pts.first().is_some_and(|f| f.0 > 0.0) {
        pts.insert(0, (0.0, base.unwrap_or(pts[0].1)));
    }
    if pts.last().is_some_and(|l| l.0 < 1.0) {
        pts.push((1.0, base.unwrap_or(pts[pts.len() - 1].1)));
    }
    for w in pts.windows(2) {
        if p <= w[1].0 || w[1].0 >= 1.0 {
            let span = (w[1].0 - w[0].0).max(1e-6);
            let t = timing.at(((p - w[0].0) / span).clamp(0.0, 1.0));
            return Some(Val::lerp(w[0].1, w[1].1, t));
        }
    }
    pts.last().map(|l| l.1)
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

struct Run {
    start: f64,
    paused_at: Option<f64>,
    spec: AnimSpec,
}

struct Tr {
    from: Val,
    to: Val,
    start: f64,
    spec: TransSpec,
}

/// Progress through one iteration at page time `now`: `Some((progress, running))`, or `None` when
/// the animation has no effect (before start without backwards fill, or finished without forwards fill).
fn progress(spec: &AnimSpec, start: f64, now: f64) -> (Option<f32>, bool) {
    let local = now - start - spec.delay;
    let dir_p = |iter: f64, p: f64| -> f32 {
        let i = iter as u64;
        let rev = match spec.dir {
            Dir::Normal => false,
            Dir::Reverse => true,
            Dir::Alternate => i % 2 == 1,
            Dir::AlternateReverse => i % 2 == 0,
        };
        (if rev { 1.0 - p } else { p }) as f32
    };
    if local < 0.0 {
        return (spec.backwards.then(|| dir_p(0.0, 0.0)), true);
    }
    let total = if spec.duration <= 0.0 { f64::INFINITY } else { local / spec.duration };
    if total >= spec.iterations {
        let it = spec.iterations;
        let (iter, p) = if it.fract() == 0.0 && it >= 1.0 { (it - 1.0, 1.0) } else { (it.floor(), it.fract()) };
        return (spec.forwards.then(|| dir_p(iter, p)), false);
    }
    let iter = total.floor();
    (Some(dir_p(iter, total - iter)), true)
}

#[derive(Default)]
struct NodeState {
    prev: HashMap<&'static str, Val>,
    runs: Vec<(String, Run)>,
    trans: HashMap<&'static str, Tr>,
}

pub struct AnimState {
    /// Page time in milliseconds; set by whoever drives the page.
    pub now: f64,
    /// Something is still changing, so another frame is needed.
    pub active: bool,
    origin: Instant,
    nodes: HashMap<NodeId, NodeState>,
}

/// What `AnimState::apply` changed.
#[derive(Default, Debug, Clone)]
pub struct Applied {
    pub nodes: Vec<NodeId>,
    /// A touched property moves or resizes boxes, so cached layout cannot be reused.
    pub layout: bool,
}

pub type SharedAnim = Arc<Mutex<AnimState>>;

impl Default for AnimState {
    fn default() -> Self {
        AnimState { now: 0.0, active: false, origin: Instant::now(), nodes: HashMap::new() }
    }
}

pub fn lock(a: &SharedAnim) -> std::sync::MutexGuard<'_, AnimState> {
    a.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn shared() -> SharedAnim {
    Arc::new(Mutex::new(AnimState::default()))
}

impl AnimState {
    /// Milliseconds since this page started (page time for script-free pages).
    pub fn wall_ms(&self) -> f64 {
        self.origin.elapsed().as_secs_f64() * 1000.0
    }

    pub fn advance(&mut self, now: f64) {
        if now > self.now {
            self.now = now;
        }
    }

    /// Register what the cascade produced at `now`: start transitions for changed values, start and
    /// cancel animations, and forget elements that left the tree or stopped rendering.
    pub fn flush(&mut self, dom: &Dom, styles: &Styles, sheets: &[Stylesheet], now: f64) {
        self.advance(now);
        let mut seen = HashSet::new();
        let mut active = false;
        for n in dom.descendants(0) {
            let Some(style) = styles.get(n) else { continue };
            if style.display == Display::None {
                continue; // dropped below: hidden elements neither animate nor transition
            }
            seen.insert(n);
            let st = self.nodes.entry(n).or_default();
            let mut cur: HashMap<&'static str, Val> = HashMap::new();
            for p in PROPS {
                if let Some(v) = base_value(style, p) {
                    cur.insert(p, v);
                }
            }
            // transitions
            for p in PROPS {
                let (Some(&new), Some(&old)) = (cur.get(p), st.prev.get(p)) else {
                    st.trans.remove(p);
                    continue;
                };
                if new == old {
                    continue;
                }
                match trans_spec(&style.motion, p) {
                    Some(spec) => {
                        let shown = st.trans.get(p).map_or(old, |t| trans_value(t, now).unwrap_or(t.to));
                        st.trans.insert(p, Tr { from: shown, to: new, start: now, spec });
                    }
                    None => {
                        st.trans.remove(p);
                    }
                }
            }
            st.prev = cur;
            st.trans.retain(|_, t| now - t.start - t.spec.delay < t.spec.duration);
            active |= !st.trans.is_empty();
            // animations
            let specs = anim_specs(&style.motion);
            st.runs.retain(|(name, _)| specs.iter().any(|s| &s.name == name));
            for spec in specs {
                let have = st.runs.iter().position(|(n, _)| *n == spec.name);
                let run = match have {
                    Some(i) => &mut st.runs[i].1,
                    None => {
                        st.runs.push((spec.name.clone(), Run { start: now, paused_at: None, spec: spec.clone() }));
                        &mut st.runs.last_mut().unwrap().1
                    }
                };
                match (spec.paused, run.paused_at) {
                    (true, None) => run.paused_at = Some(now),
                    (false, Some(at)) => {
                        run.start += now - at;
                        run.paused_at = None;
                    }
                    _ => {}
                }
                run.spec = spec;
                if run.paused_at.is_none() && find_keyframes(sheets, &run.spec.name).is_some() {
                    active |= progress(&run.spec, run.start, now).1;
                }
            }
        }
        self.nodes.retain(|n, _| seen.contains(n));
        self.active = active;
    }

    /// Animated values for one element at the state's current time.
    pub fn overrides(&self, node: NodeId, style: &ComputedStyle, sheets: &[Stylesheet]) -> Vec<(&'static str, Val)> {
        let Some(st) = self.nodes.get(&node) else { return vec![] };
        let now = self.now;
        let mut out: Vec<(&'static str, Val)> = vec![];
        for (name, run) in &st.runs {
            let Some(frames) = find_keyframes(sheets, name) else { continue };
            let at = run.paused_at.unwrap_or(now);
            let (Some(p), _) = progress(&run.spec, run.start, at) else { continue };
            for prop in PROPS {
                if let Some(v) = sample_keyframes(frames, prop, base_value(style, prop), p, run.spec.timing) {
                    out.retain(|(k, _)| *k != prop);
                    out.push((prop, v));
                }
            }
        }
        for (&prop, t) in &st.trans {
            if let Some(v) = trans_value(t, now) {
                out.retain(|(k, _)| *k != prop);
                out.push((prop, v));
            }
        }
        out
    }

    /// Overlay animated values on the cascade result. Returns the elements that were touched and
    /// whether any touched property changes geometry.
    pub fn apply(&self, dom: &Dom, styles: &mut Styles, sheets: &[Stylesheet]) -> Applied {
        let mut out = Applied::default();
        for n in dom.descendants(0) {
            let Some(Some(style)) = styles.by_node.get(n) else { continue };
            let ov = self.overrides(n, style, sheets);
            if ov.is_empty() {
                continue;
            }
            out.nodes.push(n);
            out.layout |= ov.iter().any(|(p, _)| affects_layout(p));
            if let Some(Some(style)) = styles.by_node.get_mut(n) {
                for (p, v) in ov {
                    set_value(style, p, v);
                }
            }
        }
        out
    }

    /// The element's computed style with animated values applied.
    pub fn effective(&self, node: NodeId, style: &ComputedStyle, sheets: &[Stylesheet]) -> ComputedStyle {
        let mut s = style.clone();
        for (p, v) in self.overrides(node, style, sheets) {
            set_value(&mut s, p, v);
        }
        s
    }
}

fn trans_value(t: &Tr, now: f64) -> Option<Val> {
    let local = now - t.start - t.spec.delay;
    if local >= t.spec.duration {
        return None;
    }
    if local < 0.0 {
        return Some(t.from);
    }
    Some(Val::lerp(t.from, t.to, t.spec.timing.at((local / t.spec.duration) as f32)))
}

pub fn format_val(v: Val) -> String {
    let n = |x: f32| {
        let r = (x * 1000.0).round() / 1000.0;
        format!("{}", r)
    };
    match v {
        Val::Num(x) => n(x),
        Val::Px(x) => format!("{}px", n(x)),
        Val::Transform(t) if t.is_identity() => "none".to_string(),
        Val::Transform(t) => format!("matrix({}, 0, 0, {}, {}, {})", n(t.sx), n(t.sy), n(t.tx), n(t.ty)),
        Val::Color(c) if c.a == 255 => format!("rgb({}, {}, {})", c.r, c.g, c.b),
        Val::Color(c) => format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, n(c.a as f32 / 255.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::compute_styles;

    fn setup(html: &str) -> (Dom, Vec<Stylesheet>, Stylesheet) {
        let dom = crate::html::parse(html);
        let css: String = dom.descendants(0).into_iter().filter(|&n| dom.element(n).is_some_and(|e| e.tag == "style")).map(|n| dom.text_content(n)).collect();
        let ua = Stylesheet::parse(crate::style::UA_CSS, (800.0, 600.0));
        (dom, vec![Stylesheet::parse(&css, (800.0, 600.0))], ua)
    }

    fn set_style(dom: &mut Dom, n: NodeId, v: &str) {
        if let crate::dom::NodeData::Element(el) = &mut dom.nodes[n].data {
            el.set_attr("style", v);
        }
    }

    fn styles(dom: &Dom, ua: &Stylesheet, sheets: &[Stylesheet]) -> Styles {
        compute_styles(dom, ua, sheets, crate::style::StyleCtx { viewport_w: 800.0, viewport_h: 600.0 })
    }

    fn opacity_at(a: &mut AnimState, dom: &Dom, ua: &Stylesheet, sheets: &[Stylesheet], id: &str, now: f64) -> f32 {
        let st = styles(dom, ua, sheets);
        a.flush(dom, &st, sheets, now);
        let n = dom.find_by_id(id).unwrap();
        a.effective(n, st.get(n).unwrap(), sheets).opacity
    }

    const PAGE: &str = "<style>@keyframes f{from{opacity:0}to{opacity:1}} #a{animation:f 1s linear infinite alternate}</style><div id=a>x</div>";

    #[test]
    fn keyframes_are_parsed_and_sampled_over_time() {
        let (dom, sheets, ua) = setup(PAGE);
        assert_eq!(sheets[0].keyframes["f"].len(), 2);
        let mut a = AnimState::default();
        let v: Vec<f32> = [0.0, 250.0, 500.0, 1000.0, 1250.0, 2000.0].iter().map(|&t| opacity_at(&mut a, &dom, &ua, &sheets, "a", t)).collect();
        let want = [0.0, 0.25, 0.5, 1.0, 0.75, 0.0]; // alternate: forwards, then back
        for (g, w) in v.iter().zip(want) {
            assert!((g - w).abs() < 0.02, "{v:?}");
        }
        assert!(a.active, "an infinite animation keeps asking for frames");
    }

    #[test]
    fn finite_animation_completes_and_fill_forwards_holds() {
        for (fill, held) in [("", 1.0), ("forwards", 0.0)] {
            let page = format!("<style>@keyframes f{{from{{opacity:1}}to{{opacity:0}}}} #a{{animation:f 200ms linear {fill}}}</style><div id=a>x</div>");
            let (dom, sheets, ua) = setup(&page);
            let mut a = AnimState::default();
            assert!((opacity_at(&mut a, &dom, &ua, &sheets, "a", 0.0) - 1.0).abs() < 0.01);
            assert!((opacity_at(&mut a, &dom, &ua, &sheets, "a", 100.0) - 0.5).abs() < 0.02);
            assert!((opacity_at(&mut a, &dom, &ua, &sheets, "a", 500.0) - held).abs() < 0.01, "fill {fill:?}");
            assert!(!a.active, "a finished animation must stop scheduling frames");
        }
    }

    #[test]
    fn delay_and_backwards_fill() {
        let (dom, sheets, ua) = setup("<style>@keyframes f{from{opacity:.2}to{opacity:1}} #a{animation:f 1s linear 1s backwards}</style><div id=a>x</div>");
        let mut a = AnimState::default();
        assert!((opacity_at(&mut a, &dom, &ua, &sheets, "a", 0.0) - 0.2).abs() < 0.01);
        assert!((opacity_at(&mut a, &dom, &ua, &sheets, "a", 1500.0) - 0.6).abs() < 0.02);
    }

    #[test]
    fn steps_timing_is_discrete() {
        let (dom, sheets, ua) = setup("<style>@keyframes w{from{width:50px}to{width:100px}} #a{animation:w 1s steps(5,end) infinite}</style><div id=a>x</div>");
        let mut a = AnimState::default();
        let width = |a: &mut AnimState, t: f64| {
            let st = styles(&dom, &ua, &sheets);
            a.flush(&dom, &st, &sheets, t);
            let n = dom.find_by_id("a").unwrap();
            a.effective(n, st.get(n).unwrap(), &sheets).width
        };
        assert_eq!(width(&mut a, 0.0), Length::Px(50.0));
        assert_eq!(width(&mut a, 150.0), Length::Px(50.0));
        assert_eq!(width(&mut a, 250.0), Length::Px(60.0));
        assert_eq!(width(&mut a, 990.0), Length::Px(90.0));
    }

    #[test]
    fn multiple_animations_and_properties_combine() {
        let (dom, sheets, ua) = setup("<style>@keyframes o{to{opacity:0}} @keyframes c{from{color:rgb(0,0,0)}to{color:rgb(200,100,0)}} #a{animation:o 1s linear forwards, c 1s linear forwards}</style><div id=a>x</div>");
        let mut a = AnimState::default();
        let st = styles(&dom, &ua, &sheets);
        a.flush(&dom, &st, &sheets, 0.0);
        a.flush(&dom, &st, &sheets, 500.0);
        let n = dom.find_by_id("a").unwrap();
        let e = a.effective(n, st.get(n).unwrap(), &sheets);
        assert!((e.opacity - 0.5).abs() < 0.02);
        assert_eq!((e.color.r, e.color.g), (100, 50));
    }

    #[test]
    fn transition_interpolates_after_a_style_change_and_can_restart() {
        let (mut dom, sheets, ua) = setup("<style>#a{opacity:0;transition:opacity 400ms linear}</style><div id=a>x</div>");
        let n = dom.find_by_id("a").unwrap();
        let mut a = AnimState::default();
        assert_eq!(opacity_at(&mut a, &dom, &ua, &sheets, "a", 0.0), 0.0); // first style: no transition
        set_style(&mut dom, n, "opacity:1");
        let v = opacity_at(&mut a, &dom, &ua, &sheets, "a", 100.0);
        assert!(v.abs() < 0.01, "starts from the old value: {v}");
        let v = opacity_at(&mut a, &dom, &ua, &sheets, "a", 300.0);
        assert!((v - 0.5).abs() < 0.02, "{v}");
        // reverse half way: starts from what is currently shown
        set_style(&mut dom, n, "opacity:0");
        let v = opacity_at(&mut a, &dom, &ua, &sheets, "a", 300.0);
        assert!((v - 0.5).abs() < 0.02, "{v}");
        let v = opacity_at(&mut a, &dom, &ua, &sheets, "a", 500.0);
        assert!((v - 0.25).abs() < 0.02, "{v}");
        let v = opacity_at(&mut a, &dom, &ua, &sheets, "a", 900.0);
        assert_eq!(v, 0.0);
        assert!(!a.active);
    }

    #[test]
    fn removing_the_animation_cancels_it_and_re_adding_restarts_it() {
        let (mut dom, sheets, ua) = setup(PAGE);
        let n = dom.find_by_id("a").unwrap();
        let mut a = AnimState::default();
        opacity_at(&mut a, &dom, &ua, &sheets, "a", 0.0);
        assert!((opacity_at(&mut a, &dom, &ua, &sheets, "a", 400.0) - 0.4).abs() < 0.02);
        set_style(&mut dom, n, "animation:none");
        assert_eq!(opacity_at(&mut a, &dom, &ua, &sheets, "a", 500.0), 1.0);
        assert!(!a.active);
        set_style(&mut dom, n, "");
        assert!(opacity_at(&mut a, &dom, &ua, &sheets, "a", 1000.0) < 0.02, "restarted from its first frame");
    }

    #[test]
    fn paused_animation_freezes_and_resumes() {
        let (mut dom, sheets, ua) = setup(PAGE);
        let n = dom.find_by_id("a").unwrap();
        let mut a = AnimState::default();
        opacity_at(&mut a, &dom, &ua, &sheets, "a", 0.0);
        set_style(&mut dom, n, "animation-play-state:paused");
        let at = opacity_at(&mut a, &dom, &ua, &sheets, "a", 300.0);
        assert!(!a.active);
        assert_eq!(opacity_at(&mut a, &dom, &ua, &sheets, "a", 800.0), at);
        set_style(&mut dom, n, "");
        let v = opacity_at(&mut a, &dom, &ua, &sheets, "a", 900.0);
        assert!((v - at).abs() < 0.02, "resumes where it stopped");
        assert!((opacity_at(&mut a, &dom, &ua, &sheets, "a", 1000.0) - (at + 0.1)).abs() < 0.02);
    }

    #[test]
    fn hidden_elements_do_not_animate() {
        let (mut dom, sheets, ua) = setup(PAGE);
        let n = dom.find_by_id("a").unwrap();
        let mut a = AnimState::default();
        opacity_at(&mut a, &dom, &ua, &sheets, "a", 0.0);
        set_style(&mut dom, n, "display:none");
        let st = styles(&dom, &ua, &sheets);
        a.flush(&dom, &st, &sheets, 100.0);
        assert!(!a.active);
    }

    #[test]
    fn timing_functions() {
        assert!((Timing::parse("ease-in-out").at(0.5) - 0.5).abs() < 0.01);
        assert!(Timing::parse("ease-in").at(0.5) < 0.5);
        assert_eq!(Timing::parse("steps(4, start)").at(0.01), 0.25);
        assert_eq!(Timing::parse("cubic-bezier(0,0,1,1)").at(0.3), Timing::parse("linear").at(0.3));
        assert_eq!(Timing::parse("nonsense"), Timing::parse("ease"));
    }

    #[test]
    fn shorthand_parsing() {
        let mut m = Motion::default();
        m.apply("animation", "spin 2s cubic-bezier(.1, .2, .3, .4) 500ms infinite alternate both paused, fade .3s");
        let s = anim_specs(&m);
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].duration, s[0].delay, s[0].paused, s[0].forwards), (2000.0, 500.0, true, true));
        assert!(s[0].iterations.is_infinite() && s[0].dir == Dir::Alternate);
        assert_eq!((s[1].name.as_str(), s[1].duration), ("fade", 300.0));
        m.apply("transition", "opacity .2s ease-in 1s, transform 1s");
        let t = trans_spec(&m, "opacity").unwrap();
        assert_eq!((t.duration, t.delay), (200.0, 1000.0));
        assert!(trans_spec(&m, "color").is_none());
    }

    #[test]
    fn transform_parsing() {
        let t = Transform::parse("translate(10px, 20px) scale(2)").unwrap();
        assert_eq!((t.tx, t.ty, t.sx, t.sy), (10.0, 20.0, 2.0, 2.0));
        // order matters: scale first, then the translation is doubled
        let t = Transform::parse("scale(2) translate(10px, 0)").unwrap();
        assert_eq!((t.tx, t.sx), (20.0, 2.0));
        assert_eq!(Transform::parse("translateY(50%)").unwrap().typ, 0.5);
        assert!(Transform::parse("none").is_none());
        assert!(Transform::parse("rotate(45deg)").is_none(), "unsupported functions are ignored, not half-applied");
        assert!(Transform::parse("translate(1em)").is_none());
    }
}
