//! Canvas 2D for page scripts, rasterised with tiny-skia (the same engine resvg uses).
//!
//! The pixels live here, in the script context, so `getImageData`/`toDataURL` can read them back; when
//! a script finishes, drawn canvases are handed to the renderer as images (`images()`).
//!
//! Supported: paths (lines, curves, arcs, ellipses, roundRect, Path2D), fill/stroke/clip with both fill
//! rules, solid colours, linear and radial gradients, patterns, line style and dashes, transforms,
//! save/restore, globalAlpha and blend modes, rect helpers, text (fill; stroke draws filled glyphs),
//! measureText, drawImage (raster images, other canvases), image data, toDataURL (PNG/JPEG).
//! Not supported: shadows, filters, conic gradients, `font` features beyond family/size/weight/style,
//! rotated or skewed *text* (glyphs are placed along the transform but not rotated), WebGL.

use crate::layout::Image;
use boa_engine::object::builtins::JsArrayBuffer;
use boa_engine::{Context, JsResult, JsString, JsValue};
use resvg::tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, GradientStop, IntRect, LineCap, LineJoin, LinearGradient, Mask, Paint, Path, PathBuilder, Pattern, Pixmap, PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode,
    Stroke, StrokeDash, Transform,
};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;

const MAX_PIXELS: u64 = 64 << 20; // 64 Mpx: keeps one canvas under 256 MB

#[derive(Clone)]
enum Style {
    Color(Color),
    Linear(Point, Point, Vec<(f32, Color)>),
    Radial(Point, f32, Point, f32, Vec<(f32, Color)>),
    Pattern(Arc<Pixmap>, bool),
}

#[derive(Clone)]
struct State {
    ts: Transform,
    fill: Style,
    stroke: Style,
    line_width: f32,
    cap: LineCap,
    join: LineJoin,
    miter: f32,
    dash: Vec<f32>,
    dash_offset: f32,
    alpha: f32,
    blend: BlendMode,
    clip: Option<Mask>,
    font: String,
    align: String,
    baseline: String,
    smooth: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            ts: Transform::identity(),
            fill: Style::Color(Color::BLACK),
            stroke: Style::Color(Color::BLACK),
            line_width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: vec![],
            dash_offset: 0.0,
            alpha: 1.0,
            blend: BlendMode::SourceOver,
            clip: None,
            font: "10px sans-serif".into(),
            align: "start".into(),
            baseline: "alphabetic".into(),
            smooth: true,
        }
    }
}

struct Ctx2d {
    pm: Pixmap,
    st: State,
    stack: Vec<State>,
    pb: PathBuilder,
    cur: Option<(f32, f32)>,
    start: Option<(f32, f32)>,
    saved_paths: Vec<(PathBuilder, Option<(f32, f32)>, Option<(f32, f32)>)>,
}

#[derive(Default)]
struct Registry {
    canvases: HashMap<usize, Ctx2d>,
    dirty: HashSet<usize>,
    images: HashMap<usize, Arc<Image>>,
    grads: Vec<Style>,
    loaded: HashMap<String, Option<Arc<Pixmap>>>,
}

thread_local! {
    static REG: RefCell<Registry> = RefCell::new(Registry::default());
}

/// Forget everything: a new page starts on this thread.
pub fn reset() {
    REG.with(|r| *r.borrow_mut() = Registry::default());
}

/// Bitmaps of every canvas drawn on so far (cheap to clone; only dirty ones are re-encoded).
pub fn images() -> HashMap<usize, Arc<Image>> {
    REG.with(|r| {
        let mut r = r.borrow_mut();
        let dirty: Vec<usize> = r.dirty.drain().collect();
        for id in dirty {
            let Some(c) = r.canvases.get(&id) else { continue };
            let (w, h) = (c.pm.width(), c.pm.height());
            let mut rgba = Vec::with_capacity((w * h * 4) as usize);
            for p in c.pm.pixels() {
                let u = p.demultiply();
                rgba.extend_from_slice(&[u.red(), u.green(), u.blue(), u.alpha()]);
            }
            r.images.insert(id, Arc::new(Image { w, h, rgba }));
        }
        r.images.clone()
    })
}

fn touch(r: &mut Registry, id: usize) {
    r.dirty.insert(id);
    // a new DOM revision makes the renderer lay the page out again with the fresh bitmap
    super::with_host(|h| {
        h.dirty = true;
        h.rev += 1;
    });
}

// ---------------------------------------------------------------------------
// parsing helpers
// ---------------------------------------------------------------------------

fn css_color(s: &str) -> Option<Color> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("transparent") {
        return Some(Color::from_rgba8(0, 0, 0, 0));
    }
    crate::css::parse_color(&s.to_ascii_lowercase()).map(|c| Color::from_rgba8(c.r, c.g, c.b, c.a))
}

fn color_string(c: Color) -> String {
    let u = c.to_color_u8();
    if u.alpha() == 255 {
        format!("#{:02x}{:02x}{:02x}", u.red(), u.green(), u.blue())
    } else {
        format!("rgba({}, {}, {}, {})", u.red(), u.green(), u.blue(), (c.alpha() * 1000.0).round() / 1000.0)
    }
}

fn blend_mode(s: &str) -> Option<BlendMode> {
    Some(match s {
        "source-over" => BlendMode::SourceOver,
        "source-in" => BlendMode::SourceIn,
        "source-out" => BlendMode::SourceOut,
        "source-atop" => BlendMode::SourceAtop,
        "destination-over" => BlendMode::DestinationOver,
        "destination-in" => BlendMode::DestinationIn,
        "destination-out" => BlendMode::DestinationOut,
        "destination-atop" => BlendMode::DestinationAtop,
        "lighter" => BlendMode::Plus,
        "copy" => BlendMode::Source,
        "xor" => BlendMode::Xor,
        "multiply" => BlendMode::Multiply,
        "screen" => BlendMode::Screen,
        "overlay" => BlendMode::Overlay,
        "darken" => BlendMode::Darken,
        "lighten" => BlendMode::Lighten,
        "color-dodge" => BlendMode::ColorDodge,
        "color-burn" => BlendMode::ColorBurn,
        "hard-light" => BlendMode::HardLight,
        "soft-light" => BlendMode::SoftLight,
        "difference" => BlendMode::Difference,
        "exclusion" => BlendMode::Exclusion,
        "hue" => BlendMode::Hue,
        "saturation" => BlendMode::Saturation,
        "color" => BlendMode::Color,
        "luminosity" => BlendMode::Luminosity,
        _ => return None,
    })
}

struct FontSpec {
    family: String,
    px: f32,
    weight: u16,
    italic: bool,
}

/// `italic bold 22px "Helvetica Neue", sans-serif` -> family/size/weight/style.
fn parse_font(s: &str) -> Option<FontSpec> {
    let (mut italic, mut weight) = (false, 400u16);
    let mut rest = s.trim();
    loop {
        let (tok, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let t = tok.to_ascii_lowercase();
        match t.as_str() {
            "italic" | "oblique" => italic = true,
            "bold" | "bolder" => weight = 700,
            "lighter" => weight = 300,
            "normal" | "small-caps" => {}
            n if n.parse::<u16>().is_ok_and(|w| (1..=1000).contains(&w)) => weight = n.parse().ok()?,
            _ => break,
        }
        rest = tail.trim_start();
    }
    let (size, family) = rest.split_once(char::is_whitespace)?;
    let size = size.split('/').next()?;
    let px = if let Some(v) = size.strip_suffix("px") {
        v.parse::<f32>().ok()?
    } else if let Some(v) = size.strip_suffix("pt") {
        v.parse::<f32>().ok()? * 4.0 / 3.0
    } else if let Some(v) = size.strip_suffix("em").or_else(|| size.strip_suffix("rem")) {
        v.parse::<f32>().ok()? * 16.0
    } else {
        return None;
    };
    let family = family.split(',').next().unwrap_or("sans-serif").trim().trim_matches(|c| c == '"' || c == '\'').to_string();
    (px > 0.0).then_some(FontSpec { family: if family.is_empty() { "sans-serif".into() } else { family }, px, weight, italic })
}

// ---------------------------------------------------------------------------
// paths
// ---------------------------------------------------------------------------

impl Ctx2d {
    fn new(w: u32, h: u32) -> Option<Ctx2d> {
        if w == 0 || h == 0 || (w as u64) * (h as u64) > MAX_PIXELS {
            return None;
        }
        Some(Ctx2d { pm: Pixmap::new(w, h)?, st: State::default(), stack: vec![], pb: PathBuilder::new(), cur: None, start: None, saved_paths: vec![] })
    }

    fn move_to(&mut self, x: f32, y: f32) {
        if x.is_finite() && y.is_finite() {
            self.pb.move_to(x, y);
            self.cur = Some((x, y));
            self.start = Some((x, y));
        }
    }

    fn line_to(&mut self, x: f32, y: f32) {
        if !(x.is_finite() && y.is_finite()) {
            return;
        }
        if self.cur.is_none() {
            return self.move_to(x, y);
        }
        self.pb.line_to(x, y);
        self.cur = Some((x, y));
    }

    fn close(&mut self) {
        if self.cur.is_some() {
            self.pb.close();
            self.cur = self.start;
        }
    }

    /// Arc of an ellipse as cubic segments of at most a quarter turn.
    fn ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, rot: f32, a0: f32, a1: f32, ccw: bool) {
        let mut sweep = a1 - a0;
        if !ccw && sweep >= TAU {
            sweep = TAU;
        } else if ccw && sweep <= -TAU {
            sweep = -TAU;
        } else {
            sweep = sweep.rem_euclid(TAU);
            if ccw && sweep > 0.0 {
                sweep -= TAU;
            }
            // a full circle asked for exactly: `rem_euclid` would have made it 0
            if (a1 - a0).abs() >= TAU {
                sweep = if ccw { -TAU } else { TAU };
            }
        }
        let (sr, cr) = rot.sin_cos();
        let pt = |a: f32| {
            let (s, c) = a.sin_cos();
            let (x, y) = (rx * c, ry * s);
            (cx + x * cr - y * sr, cy + x * sr + y * cr)
        };
        let (sx, sy) = pt(a0);
        if self.cur.is_some() {
            self.line_to(sx, sy);
        } else {
            self.move_to(sx, sy);
        }
        let segs = ((sweep.abs() / FRAC_PI_2).ceil() as usize).max(1);
        let step = sweep / segs as f32;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let mut a = a0;
        for _ in 0..segs {
            let (s1, c1) = a.sin_cos();
            let (s2, c2) = (a + step).sin_cos();
            let p1 = (rx * (c1 - k * s1), ry * (s1 + k * c1));
            let p2 = (rx * (c2 + k * s2), ry * (s2 - k * c2));
            let p3 = (rx * c2, ry * s2);
            let tf = |p: (f32, f32)| (cx + p.0 * cr - p.1 * sr, cy + p.0 * sr + p.1 * cr);
            let (q1, q2, q3) = (tf(p1), tf(p2), tf(p3));
            self.pb.cubic_to(q1.0, q1.1, q2.0, q2.1, q3.0, q3.1);
            a += step;
        }
        let (ex, ey) = pt(a0 + sweep);
        self.cur = Some((ex, ey));
    }

    fn arc_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, r: f32) {
        let Some((x0, y0)) = self.cur else { return self.move_to(x1, y1) };
        let (d0, d1) = ((x0 - x1, y0 - y1), (x2 - x1, y2 - y1));
        let (l0, l1) = ((d0.0 * d0.0 + d0.1 * d0.1).sqrt(), (d1.0 * d1.0 + d1.1 * d1.1).sqrt());
        let cross = d0.0 * d1.1 - d0.1 * d1.0;
        if r == 0.0 || l0 == 0.0 || l1 == 0.0 || cross.abs() < 1e-6 {
            return self.line_to(x1, y1);
        }
        let cos = ((d0.0 * d1.0 + d0.1 * d1.1) / (l0 * l1)).clamp(-1.0, 1.0);
        let ang = cos.acos();
        let dist = r / (ang / 2.0).tan();
        let (u0, u1) = ((d0.0 / l0, d0.1 / l0), (d1.0 / l1, d1.1 / l1));
        let (t0, t1) = ((x1 + u0.0 * dist, y1 + u0.1 * dist), (x1 + u1.0 * dist, y1 + u1.1 * dist));
        let bis = (u0.0 + u1.0, u0.1 + u1.1);
        let bl = (bis.0 * bis.0 + bis.1 * bis.1).sqrt();
        let hyp = r / (ang / 2.0).sin();
        let c = (x1 + bis.0 / bl * hyp, y1 + bis.1 / bl * hyp);
        let (a0, a1) = ((t0.1 - c.1).atan2(t0.0 - c.0), (t1.1 - c.1).atan2(t1.0 - c.0));
        self.line_to(t0.0, t0.1);
        self.ellipse(c.0, c.1, r, r, 0.0, a0, a1, cross > 0.0);
    }

    fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radii: [f32; 4]) {
        let (x, w) = if w < 0.0 { (x + w, -w) } else { (x, w) };
        let (y, h) = if h < 0.0 { (y + h, -h) } else { (y, h) };
        let scale = [(w / (radii[0] + radii[1]).max(1e-6)), (w / (radii[3] + radii[2]).max(1e-6)), (h / (radii[0] + radii[3]).max(1e-6)), (h / (radii[1] + radii[2]).max(1e-6))].iter().cloned().fold(1.0f32, f32::min);
        let r: Vec<f32> = radii.iter().map(|v| v.max(0.0) * scale).collect(); // tl, tr, br, bl
        self.move_to(x + r[0], y);
        self.line_to(x + w - r[1], y);
        self.ellipse(x + w - r[1], y + r[1], r[1], r[1], 0.0, -FRAC_PI_2, 0.0, false);
        self.line_to(x + w, y + h - r[2]);
        self.ellipse(x + w - r[2], y + h - r[2], r[2], r[2], 0.0, 0.0, FRAC_PI_2, false);
        self.line_to(x + r[3], y + h);
        self.ellipse(x + r[3], y + h - r[3], r[3], r[3], 0.0, FRAC_PI_2, PI, false);
        self.line_to(x, y + r[0]);
        self.ellipse(x + r[0], y + r[0], r[0], r[0], 0.0, PI, PI + FRAC_PI_2, false);
        self.close();
    }

    fn path(&self) -> Option<Path> {
        self.pb.clone().finish()
    }

    fn rect_path(x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
        let mut pb = PathBuilder::new();
        pb.move_to(x, y);
        pb.line_to(x + w, y);
        pb.line_to(x + w, y + h);
        pb.line_to(x, y + h);
        pb.close();
        pb.finish()
    }

    // -- painting ----------------------------------------------------------

    fn paint(&self, style: &Style) -> Paint<'static> {
        let a = self.st.alpha;
        let shader = match style {
            Style::Color(c) => {
                let mut c = *c;
                c.apply_opacity(a);
                Shader::SolidColor(c)
            }
            Style::Linear(p0, p1, stops) => LinearGradient::new(*p0, *p1, scale_stops(stops, a), SpreadMode::Pad, Transform::identity()).unwrap_or(Shader::SolidColor(Color::TRANSPARENT)),
            Style::Radial(p0, r0, p1, r1, stops) => RadialGradient::new(*p0, *r0, *p1, *r1, scale_stops(stops, a), SpreadMode::Pad, Transform::identity()).unwrap_or(Shader::SolidColor(Color::TRANSPARENT)),
            // patterns borrow their pixmap, so they are painted by `with_pattern`
            Style::Pattern(..) => Shader::SolidColor(Color::TRANSPARENT),
        };
        let mut p = Paint::default();
        p.shader = shader;
        p.blend_mode = self.st.blend;
        p.anti_alias = true;
        p
    }

    fn fill_with(&mut self, path: &Path, style: &Style, rule: FillRule) {
        let (ts, mask) = (self.st.ts, self.st.clip.clone());
        if let Style::Pattern(pm, repeat) = style {
            let mut p = self.paint(&Style::Color(Color::BLACK));
            p.shader = Pattern::new(Pixmap::as_ref(&**pm), if *repeat { SpreadMode::Repeat } else { SpreadMode::Pad }, quality(self.st.smooth), self.st.alpha, Transform::identity());
            self.pm.fill_path(path, &p, rule, ts, mask.as_ref());
        } else {
            let p = self.paint(style);
            self.pm.fill_path(path, &p, rule, ts, mask.as_ref());
        }
    }

    fn stroke_with(&mut self, path: &Path, style: &Style) {
        let (ts, mask) = (self.st.ts, self.st.clip.clone());
        let mut stroke = Stroke { width: self.st.line_width, miter_limit: self.st.miter, line_cap: self.st.cap, line_join: self.st.join, dash: None };
        if self.st.dash.len() >= 2 && self.st.dash.iter().all(|d| *d >= 0.0) {
            stroke.dash = StrokeDash::new(self.st.dash.clone(), self.st.dash_offset);
        }
        if let Style::Pattern(pm, repeat) = style {
            let mut p = self.paint(&Style::Color(Color::BLACK));
            p.shader = Pattern::new(Pixmap::as_ref(&**pm), if *repeat { SpreadMode::Repeat } else { SpreadMode::Pad }, quality(self.st.smooth), self.st.alpha, Transform::identity());
            self.pm.stroke_path(path, &p, &stroke, ts, mask.as_ref());
        } else {
            let p = self.paint(style);
            self.pm.stroke_path(path, &p, &stroke, ts, mask.as_ref());
        }
    }

    fn clip_path(&mut self, path: &Path, rule: FillRule) {
        let (w, h) = (self.pm.width(), self.pm.height());
        match &mut self.st.clip {
            Some(m) => m.intersect_path(path, rule, true, self.st.ts),
            None => {
                if let Some(mut m) = Mask::new(w, h) {
                    m.fill_path(path, rule, true, self.st.ts);
                    self.st.clip = Some(m);
                }
            }
        }
    }

    /// Text: glyph coverage goes into a mask, and the fill style paints through it (so gradients,
    /// patterns, blend modes and the clip all apply).
    fn text(&mut self, text: &str, x: f32, y: f32, max_w: Option<f32>, stroke: bool) {
        let Some(spec) = parse_font(&self.st.font) else { return };
        let (w, h) = (self.pm.width(), self.pm.height());
        let style = if stroke { self.st.stroke.clone() } else { self.st.fill.clone() };
        let scale = (self.st.ts.sx * self.st.ts.sy - self.st.ts.kx * self.st.ts.ky).abs().sqrt().max(1e-3);
        let px = spec.px * scale;
        let cov = super::FONTS.with(|f| {
            let mut f = f.borrow_mut();
            let fonts = f.get_or_insert_with(|| crate::font::FontSystem::load_system().ok()).as_ref()?;
            let font = fonts.pick(&spec.family, spec.weight, spec.italic);
            let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
            let run = fonts.shape(font, &text, px, 0.0);
            let (asc, desc, _) = fonts.metrics(font, px);
            let mut width = run.width / scale;
            let squeeze = match max_w {
                Some(m) if m > 0.0 && width > m => m / width,
                _ => 1.0,
            };
            width *= squeeze;
            let ox = match self.st.align.as_str() {
                "center" => -width / 2.0,
                "right" | "end" => -width,
                _ => 0.0,
            };
            let oy = match self.st.baseline.as_str() {
                "top" | "hanging" => asc / scale,
                "middle" => (asc - desc) / 2.0 / scale,
                "bottom" | "ideographic" => -desc / scale,
                _ => 0.0,
            };
            // device position of the text origin
            let mut o = Point::from_xy(x + ox, y + oy);
            self.st.ts.map_points(std::slice::from_mut(&mut o));
            let mut mask = Mask::new(w, h)?;
            let data = mask.data_mut();
            for g in &run.glyphs {
                let bmp = fonts.rasterize(font, g.id, px);
                let (m, cv) = (&bmp.0, &bmp.1);
                if m.width == 0 || m.height == 0 {
                    continue;
                }
                let gx = (o.x + g.x * squeeze + m.xmin as f32).round() as i32;
                let gy = (o.y + g.y - m.ymin as f32 - m.height as f32).round() as i32;
                for row in 0..m.height as i32 {
                    let py = gy + row;
                    if py < 0 || py >= h as i32 {
                        continue;
                    }
                    for col in 0..m.width as i32 {
                        let px_ = gx + col;
                        if px_ < 0 || px_ >= w as i32 {
                            continue;
                        }
                        let c = cv[(row as usize) * m.width + col as usize];
                        let d = &mut data[py as usize * w as usize + px_ as usize];
                        *d = (*d).max(c);
                    }
                }
            }
            Some(mask)
        });
        let Some(mut mask) = cov else { return };
        if let Some(clip) = &self.st.clip {
            for (a, b) in mask.data_mut().iter_mut().zip(clip.data()) {
                *a = ((*a as u16 * *b as u16) / 255) as u8;
            }
        }
        let Some(full) = Rect::from_xywh(0.0, 0.0, w as f32, h as f32) else { return };
        // gradients and patterns are defined in user space; text is painted in device space
        let ts = self.st.ts;
        if let Style::Pattern(pm, repeat) = &style {
            let mut p = self.paint(&Style::Color(Color::BLACK));
            p.shader = Pattern::new(Pixmap::as_ref(&**pm), if *repeat { SpreadMode::Repeat } else { SpreadMode::Pad }, quality(self.st.smooth), self.st.alpha, ts);
            self.pm.fill_rect(full, &p, Transform::identity(), Some(&mask));
        } else {
            let mut p = self.paint(&style);
            p.shader.transform(ts);
            self.pm.fill_rect(full, &p, Transform::identity(), Some(&mask));
        }
    }
}

fn quality(smooth: bool) -> FilterQuality {
    if smooth { FilterQuality::Bilinear } else { FilterQuality::Nearest }
}

fn scale_stops(stops: &[(f32, Color)], a: f32) -> Vec<GradientStop> {
    stops
        .iter()
        .map(|(pos, c)| {
            let mut c = *c;
            c.apply_opacity(a);
            GradientStop::new(*pos, c)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// image sources
// ---------------------------------------------------------------------------

/// The address of the running document, which decides what its images may load.
fn page_url() -> url::Url {
    let location = super::with_host(|h| h.location.clone());
    url::Url::parse(&location).unwrap_or_else(|_| url::Url::parse("about:blank").expect("valid URL"))
}

fn image_pixmap(r: &mut Registry, page: &url::Url, src: &str) -> Option<Arc<Pixmap>> {
    if let Some(c) = r.loaded.get(src) {
        return c.clone();
    }
    let pm = (|| {
        let url = url::Url::parse(src).ok()?;
        let bytes = crate::net::fetch_for(page, &url).ok()?.bytes;
        let img = crate::page::decode_image(&bytes)?;
        let mut pm = Pixmap::new(img.w, img.h)?;
        for (dst, s) in pm.pixels_mut().iter_mut().zip(img.rgba.chunks_exact(4)) {
            *dst = resvg::tiny_skia::ColorU8::from_rgba(s[0], s[1], s[2], s[3]).premultiply();
        }
        Some(Arc::new(pm))
    })();
    r.loaded.insert(src.to_string(), pm.clone());
    pm
}

/// `kind` is "canvas" (ref = node id) or "image" (ref = absolute URL).
fn source_pixmap(r: &mut Registry, page: &url::Url, kind: &str, rf: &str) -> Option<Arc<Pixmap>> {
    match kind {
        "canvas" => r.canvases.get(&rf.parse::<usize>().ok()?).map(|c| Arc::new(c.pm.clone())),
        _ => image_pixmap(r, page, rf),
    }
}

// ---------------------------------------------------------------------------
// the native entry point: `__canvas(op, id, ...args)`
// ---------------------------------------------------------------------------

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn encode(pm: &Pixmap, mime: &str, quality: f32) -> (Vec<u8>, &'static str) {
    let (w, h) = (pm.width(), pm.height());
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for p in pm.pixels() {
        let u = p.demultiply();
        rgba.extend_from_slice(&[u.red(), u.green(), u.blue(), u.alpha()]);
    }
    let mut out = vec![];
    if mime == "image/jpeg" {
        // JPEG has no alpha: composite over black like browsers do
        let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [(p[0] as u16 * p[3] as u16 / 255) as u8, (p[1] as u16 * p[3] as u16 / 255) as u8, (p[2] as u16 * p[3] as u16 / 255) as u8]).collect();
        let q = if (0.0..=1.0).contains(&quality) { (quality * 100.0) as u8 } else { 92 };
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q.max(1));
        if enc.encode(&rgb, w, h, image::ExtendedColorType::Rgb8).is_ok() {
            return (out, "image/jpeg");
        }
        out.clear();
    }
    let enc = image::codecs::png::PngEncoder::new(&mut out);
    let _ = image::ImageEncoder::write_image(enc, &rgba, w, h, image::ExtendedColorType::Rgba8);
    (out, "image/png")
}

fn s(v: &str) -> JsValue {
    JsValue::from(JsString::from(v))
}

pub fn native(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let text = |i: usize, ctx: &mut Context| -> JsResult<String> { args.get(i).map_or(Ok(String::new()), |v| Ok(v.to_string(ctx)?.to_std_string_escaped())) };
    let op = text(0, ctx)?;
    let id = args.get(1).map_or(Ok(0.0), |v| v.to_number(ctx))? as usize;
    let mut n = [0f32; 12];
    for (k, slot) in n.iter_mut().enumerate() {
        *slot = match args.get(2 + k) {
            Some(v) if !v.is_string() && !v.is_object() => v.to_number(ctx).unwrap_or(0.0) as f32,
            _ => 0.0,
        };
    }
    let sarg = |i: usize, ctx: &mut Context| text(2 + i, ctx);

    // operations that do not need an existing canvas
    match op.as_str() {
        "color" => {
            let c = sarg(0, ctx)?;
            return Ok(css_color(&c).map_or(JsValue::null(), |c| s(&color_string(c))));
        }
        "gradLinear" => {
            return Ok(REG.with(|r| {
                let mut r = r.borrow_mut();
                r.grads.push(Style::Linear(Point::from_xy(n[0], n[1]), Point::from_xy(n[2], n[3]), vec![]));
                JsValue::from(r.grads.len() as i32 - 1)
            }));
        }
        "gradRadial" => {
            return Ok(REG.with(|r| {
                let mut r = r.borrow_mut();
                r.grads.push(Style::Radial(Point::from_xy(n[0], n[1]), n[2], Point::from_xy(n[3], n[4]), n[5], vec![]));
                JsValue::from(r.grads.len() as i32 - 1)
            }));
        }
        "gradStop" => {
            // id = gradient, n0 = offset, string arg 1 = colour
            let col = sarg(1, ctx)?;
            let Some(c) = css_color(&col) else { return Ok(JsValue::from(false)) };
            return Ok(REG.with(|r| {
                let mut r = r.borrow_mut();
                match r.grads.get_mut(id) {
                    Some(Style::Linear(_, _, st)) | Some(Style::Radial(_, _, _, _, st)) => {
                        let at = n[0].clamp(0.0, 1.0);
                        let pos = st.iter().position(|g| g.0 > at).unwrap_or(st.len());
                        st.insert(pos, (at, c));
                        JsValue::from(true)
                    }
                    _ => JsValue::from(false),
                }
            }));
        }
        "pattern" => {
            let (kind, rf, rep) = (sarg(0, ctx)?, sarg(1, ctx)?, sarg(2, ctx)?);
            return Ok(REG.with(|r| {
                let mut r = r.borrow_mut();
                match source_pixmap(&mut r, &page_url(), &kind, &rf) {
                    Some(pm) => {
                        r.grads.push(Style::Pattern(pm, rep != "no-repeat"));
                        JsValue::from(r.grads.len() as i32 - 1)
                    }
                    None => JsValue::from(-1),
                }
            }));
        }
        "init" => {
            let (w, h) = (n[0] as u32, n[1] as u32);
            return Ok(REG.with(|r| {
                let mut r = r.borrow_mut();
                match Ctx2d::new(w, h) {
                    Some(c) => {
                        r.canvases.insert(id, c);
                        touch(&mut r, id);
                        JsValue::from(true)
                    }
                    None => {
                        r.canvases.remove(&id);
                        JsValue::from(false)
                    }
                }
            }));
        }
        _ => {}
    }

    // buffers must be read before the registry is borrowed
    let put = if op == "putImageData" {
        args.get(2).and_then(|v| v.as_object()).and_then(|o| JsArrayBuffer::from_object(o.clone()).ok()).and_then(|b| b.data().map(|d| d.to_vec()))
    } else {
        None
    };
    let strs: Vec<String> = (0..4).map(|i| sarg(i, ctx).unwrap_or_default()).collect();

    enum Out {
        Undef,
        Val(JsValue),
        Bytes(Vec<u8>),
    }
    let out = REG.with(|reg| -> Out {
        let mut guard = reg.borrow_mut();
        let r = &mut *guard;
        let (kind, rf) = (strs.first().cloned().unwrap_or_default(), strs.get(1).cloned().unwrap_or_default());
        // drawImage resolves its source before the canvas is borrowed
        let src = if op == "drawImage" { source_pixmap(r, &page_url(), &kind, &rf) } else { None };
        let Some(c) = r.canvases.get_mut(&id) else { return Out::Undef };
        let mut draws = true;
        let rule = |t: &str| if t == "evenodd" { FillRule::EvenOdd } else { FillRule::Winding };
        let result = match op.as_str() {
            "save" => {
                c.stack.push(c.st.clone());
                draws = false;
                Out::Undef
            }
            "restore" => {
                if let Some(st) = c.stack.pop() {
                    c.st = st;
                }
                draws = false;
                Out::Undef
            }
            "setTransform" => {
                c.st.ts = Transform::from_row(n[0], n[1], n[2], n[3], n[4], n[5]);
                draws = false;
                Out::Undef
            }
            "transform" => {
                c.st.ts = c.st.ts.pre_concat(Transform::from_row(n[0], n[1], n[2], n[3], n[4], n[5]));
                draws = false;
                Out::Undef
            }
            "getTransform" => {
                let t = c.st.ts;
                draws = false;
                Out::Val(s(&format!("[{},{},{},{},{},{}]", t.sx, t.ky, t.kx, t.sy, t.tx, t.ty)))
            }
            "lineWidth" => {
                if n[0] > 0.0 && n[0].is_finite() {
                    c.st.line_width = n[0];
                }
                draws = false;
                Out::Undef
            }
            "lineCap" => {
                c.st.cap = match kind.as_str() {
                    "round" => LineCap::Round,
                    "square" => LineCap::Square,
                    _ => LineCap::Butt,
                };
                draws = false;
                Out::Undef
            }
            "lineJoin" => {
                c.st.join = match kind.as_str() {
                    "round" => LineJoin::Round,
                    "bevel" => LineJoin::Bevel,
                    _ => LineJoin::Miter,
                };
                draws = false;
                Out::Undef
            }
            "miterLimit" => {
                if n[0] > 0.0 {
                    c.st.miter = n[0];
                }
                draws = false;
                Out::Undef
            }
            "lineDash" => {
                let v: Vec<f32> = kind.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                c.st.dash = if v.len() % 2 == 1 { v.iter().chain(v.iter()).cloned().collect() } else { v };
                draws = false;
                Out::Undef
            }
            "lineDashOffset" => {
                c.st.dash_offset = n[0];
                draws = false;
                Out::Undef
            }
            "alpha" => {
                if (0.0..=1.0).contains(&n[0]) {
                    c.st.alpha = n[0];
                }
                draws = false;
                Out::Undef
            }
            "composite" => {
                if let Some(b) = blend_mode(&kind) {
                    c.st.blend = b;
                }
                draws = false;
                Out::Undef
            }
            "font" => {
                let ok = parse_font(&kind).is_some();
                if ok {
                    c.st.font = kind;
                }
                draws = false;
                Out::Val(JsValue::from(ok))
            }
            "textAlign" => {
                c.st.align = kind;
                draws = false;
                Out::Undef
            }
            "textBaseline" => {
                c.st.baseline = kind;
                draws = false;
                Out::Undef
            }
            "smoothing" => {
                c.st.smooth = n[0] != 0.0;
                draws = false;
                Out::Undef
            }
            "fillStyle" | "strokeStyle" => {
                // kind = "color" | "grad"; rf = colour string or gradient id
                let style = match kind.as_str() {
                    "color" => css_color(&rf).map(Style::Color),
                    _ => rf.parse::<usize>().ok().and_then(|g| r.grads.get(g).cloned()),
                };
                draws = false;
                match style {
                    Some(st) => {
                        if op == "fillStyle" {
                            c.st.fill = st;
                        } else {
                            c.st.stroke = st;
                        }
                        Out::Val(JsValue::from(true))
                    }
                    None => Out::Val(JsValue::from(false)),
                }
            }
            "beginPath" => {
                c.pb = PathBuilder::new();
                c.cur = None;
                c.start = None;
                draws = false;
                Out::Undef
            }
            "closePath" => {
                c.close();
                draws = false;
                Out::Undef
            }
            "pathPush" => {
                c.saved_paths.push((std::mem::take(&mut c.pb), c.cur.take(), c.start.take()));
                draws = false;
                Out::Undef
            }
            "pathPop" => {
                if let Some((pb, cur, start)) = c.saved_paths.pop() {
                    c.pb = pb;
                    c.cur = cur;
                    c.start = start;
                }
                draws = false;
                Out::Undef
            }
            "moveTo" => {
                c.move_to(n[0], n[1]);
                draws = false;
                Out::Undef
            }
            "lineTo" => {
                c.line_to(n[0], n[1]);
                draws = false;
                Out::Undef
            }
            "quadTo" => {
                if c.cur.is_none() {
                    c.move_to(n[0], n[1]);
                }
                c.pb.quad_to(n[0], n[1], n[2], n[3]);
                c.cur = Some((n[2], n[3]));
                draws = false;
                Out::Undef
            }
            "cubicTo" => {
                if c.cur.is_none() {
                    c.move_to(n[0], n[1]);
                }
                c.pb.cubic_to(n[0], n[1], n[2], n[3], n[4], n[5]);
                c.cur = Some((n[4], n[5]));
                draws = false;
                Out::Undef
            }
            "arc" => {
                if n[2] >= 0.0 {
                    c.ellipse(n[0], n[1], n[2], n[2], 0.0, n[3], n[4], n[5] != 0.0);
                }
                draws = false;
                Out::Undef
            }
            "ellipse" => {
                if n[2] >= 0.0 && n[3] >= 0.0 {
                    c.ellipse(n[0], n[1], n[2], n[3], n[4], n[5], n[6], n[7] != 0.0);
                }
                draws = false;
                Out::Undef
            }
            "arcTo" => {
                c.arc_to(n[0], n[1], n[2], n[3], n[4]);
                draws = false;
                Out::Undef
            }
            "rect" => {
                c.move_to(n[0], n[1]);
                c.line_to(n[0] + n[2], n[1]);
                c.line_to(n[0] + n[2], n[1] + n[3]);
                c.line_to(n[0], n[1] + n[3]);
                c.close();
                draws = false;
                Out::Undef
            }
            "roundRect" => {
                c.round_rect(n[0], n[1], n[2], n[3], [n[4], n[5], n[6], n[7]]);
                draws = false;
                Out::Undef
            }
            "fill" => {
                if let Some(p) = c.path() {
                    let st = c.st.fill.clone();
                    c.fill_with(&p, &st, rule(&kind));
                }
                Out::Undef
            }
            "stroke" => {
                if let Some(p) = c.path() {
                    let st = c.st.stroke.clone();
                    c.stroke_with(&p, &st);
                }
                Out::Undef
            }
            "clip" => {
                if let Some(p) = c.path() {
                    c.clip_path(&p, rule(&kind));
                }
                draws = false;
                Out::Undef
            }
            "fillRect" | "strokeRect" | "clearRect" => {
                let (x, y, w, h) = (n[0], n[1], n[2], n[3]);
                if w != 0.0 && h != 0.0 {
                    if let Some(p) = Ctx2d::rect_path(x, y, w, h) {
                        match op.as_str() {
                            "fillRect" => {
                                let st = c.st.fill.clone();
                                c.fill_with(&p, &st, FillRule::Winding);
                            }
                            "strokeRect" => {
                                let st = c.st.stroke.clone();
                                c.stroke_with(&p, &st);
                            }
                            _ => {
                                let saved = c.st.blend;
                                let alpha = c.st.alpha;
                                c.st.blend = BlendMode::Clear;
                                c.st.alpha = 1.0;
                                c.fill_with(&p, &Style::Color(Color::BLACK), FillRule::Winding);
                                c.st.blend = saved;
                                c.st.alpha = alpha;
                            }
                        }
                    }
                }
                Out::Undef
            }
            "fillText" | "strokeText" => {
                // (op, id, text, x, y, maxWidth): the text takes slot 0
                let max = if n[3] > 0.0 { Some(n[3]) } else { None };
                c.text(&kind, n[1], n[2], max, op == "strokeText");
                Out::Undef
            }
            "measureText" => {
                draws = false;
                let spec = parse_font(&c.st.font);
                let m = spec.and_then(|sp| {
                    super::FONTS.with(|f| {
                        let mut f = f.borrow_mut();
                        let fonts = f.get_or_insert_with(|| crate::font::FontSystem::load_system().ok()).as_ref()?;
                        let font = fonts.pick(&sp.family, sp.weight, sp.italic);
                        let run = fonts.shape(font, &kind, sp.px, 0.0);
                        let (asc, desc, _) = fonts.metrics(font, sp.px);
                        Some(format!("[{},{},{}]", run.width, asc, desc))
                    })
                });
                Out::Val(s(&m.unwrap_or_else(|| "[0,0,0]".into())))
            }
            "drawImage" => {
                // args: kind, ref, [sx, sy, sw, sh, dx, dy, dw, dh] as numbers from index 4
                let nn = |i: usize| -> f32 { n[i] };
                if let Some(pm) = src {
                    let (mut sx, mut sy, mut sw, mut sh) = (nn(2), nn(3), nn(4), nn(5));
                    let (dx, dy, mut dw, mut dh) = (nn(6), nn(7), nn(8), nn(9));
                    if sw < 0.0 || sh < 0.0 {
                        (sx, sy, sw, sh) = (0.0, 0.0, pm.width() as f32, pm.height() as f32);
                    }
                    if dw < 0.0 || dh < 0.0 {
                        (dw, dh) = (sw, sh);
                    }
                    if sw != 0.0 && sh != 0.0 && dw != 0.0 && dh != 0.0 {
                        if let Some(sub) = IntRect::from_xywh(sx.floor() as i32, sy.floor() as i32, sw.ceil().max(1.0) as u32, sh.ceil().max(1.0) as u32).and_then(|ir| pm.clone_rect(ir)) {
                            let ts = c.st.ts.pre_translate(dx, dy).pre_scale(dw / sub.width() as f32, dh / sub.height() as f32);
                            let paint = PixmapPaint { opacity: c.st.alpha, blend_mode: c.st.blend, quality: quality(c.st.smooth) };
                            let mask = c.st.clip.clone();
                            c.pm.draw_pixmap(0, 0, Pixmap::as_ref(&sub), &paint, ts, mask.as_ref());
                        }
                    }
                }
                Out::Undef
            }
            "getImageData" => {
                draws = false;
                let (x, y, w, h) = (n[0] as i32, n[1] as i32, n[2].max(0.0) as i32, n[3].max(0.0) as i32);
                let (cw, ch) = (c.pm.width() as i32, c.pm.height() as i32);
                let mut out = vec![0u8; (w * h * 4) as usize];
                for row in 0..h {
                    for col in 0..w {
                        let (px, py) = (x + col, y + row);
                        if px < 0 || py < 0 || px >= cw || py >= ch {
                            continue;
                        }
                        let u = c.pm.pixels()[(py * cw + px) as usize].demultiply();
                        let o = ((row * w + col) * 4) as usize;
                        out[o..o + 4].copy_from_slice(&[u.red(), u.green(), u.blue(), u.alpha()]);
                    }
                }
                Out::Bytes(out)
            }
            "putImageData" => {
                // n: w, h, dx, dy, dirtyX, dirtyY, dirtyW, dirtyH (from index 3 on; buffer is arg 2)
                let m = |i: usize| -> i32 { args.get(3 + i).and_then(|v| v.as_number()).unwrap_or(0.0) as i32 };
                let (iw, ih, dx, dy) = (m(0), m(1), m(2), m(3));
                let (rx, ry, rw, rh) = (m(4), m(5), m(6), m(7));
                if let Some(buf) = &put {
                    let (cw, ch) = (c.pm.width() as i32, c.pm.height() as i32);
                    for row in ry..(ry + rh).min(ih) {
                        for col in rx..(rx + rw).min(iw) {
                            let (px, py) = (dx + col, dy + row);
                            if col < 0 || row < 0 || px < 0 || py < 0 || px >= cw || py >= ch {
                                continue;
                            }
                            let o = ((row * iw + col) * 4) as usize;
                            if o + 4 <= buf.len() {
                                let p = resvg::tiny_skia::ColorU8::from_rgba(buf[o], buf[o + 1], buf[o + 2], buf[o + 3]).premultiply();
                                c.pm.pixels_mut()[(py * cw + px) as usize] = p;
                            }
                        }
                    }
                }
                Out::Undef
            }
            "toDataURL" | "toBytes" => {
                draws = false;
                let (bytes, mime) = encode(&c.pm, &kind.to_ascii_lowercase(), n[1]);
                if op == "toBytes" {
                    Out::Bytes(bytes)
                } else {
                    Out::Val(s(&format!("data:{mime};base64,{}", b64(&bytes))))
                }
            }
            "isPointInPath" => {
                draws = false;
                let hit = c.path().is_some_and(|p| {
                    Mask::new(c.pm.width(), c.pm.height()).is_some_and(|mut m| {
                        m.fill_path(&p, rule(&kind), false, c.st.ts);
                        let (x, y) = (n[1].floor() as i32, n[2].floor() as i32);
                        // the point is given in canvas (device) coordinates, like the spec says
                        x >= 0 && y >= 0 && (x as u32) < m.width() && (y as u32) < m.height() && m.data()[y as usize * m.width() as usize + x as usize] > 127
                    })
                });
                Out::Val(JsValue::from(hit))
            }
            "size" => {
                draws = false;
                Out::Val(s(&format!("[{},{}]", c.pm.width(), c.pm.height())))
            }
            _ => {
                draws = false;
                Out::Undef
            }
        };
        if draws {
            touch(r, id);
        }
        result
    });
    match out {
        Out::Undef => Ok(JsValue::undefined()),
        Out::Val(v) => Ok(v),
        Out::Bytes(b) => {
            let buf = JsArrayBuffer::new(b.len(), ctx)?;
            if let Some(mut d) = buf.data_mut() {
                d.copy_from_slice(&b);
            }
            Ok(buf.into())
        }
    }
}
