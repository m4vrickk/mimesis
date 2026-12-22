//! Display list construction and software rasterization.

use std::sync::Arc;
use std::rc::Rc;

use crate::css::Color;
use crate::font::{FontSystem, ShapedRun};
use crate::layout::*;
use crate::style::{ComputedStyle, ListStyle};

#[derive(Clone)]
pub struct Canvas {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

impl Canvas {
    pub fn new(w: u32, h: u32, bg: Color) -> Canvas {
        let n = (w * h * 4) as usize;
        let mut data = vec![255u8; n];
        if n >= 4 && (bg.r, bg.g, bg.b) != (255, 255, 255) {
            // seed one pixel, then double the filled prefix with memcpy (much faster than a per-pixel loop)
            data[..4].copy_from_slice(&[bg.r, bg.g, bg.b, 255]);
            let mut filled = 4;
            while filled < n {
                let take = filled.min(n - filled);
                data.copy_within(0..take, filled);
                filled += take;
            }
        }
        Canvas { w, h, data }
    }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, c: Color, coverage: f32) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return;
        }
        let a = (c.a as f32 / 255.0) * coverage;
        if a <= 0.0 {
            return;
        }
        let i = ((y as u32 * self.w + x as u32) * 4) as usize;
        let d = &mut self.data[i..i + 4];
        d[0] = (c.r as f32 * a + d[0] as f32 * (1.0 - a)).round() as u8;
        d[1] = (c.g as f32 * a + d[1] as f32 * (1.0 - a)).round() as u8;
        d[2] = (c.b as f32 * a + d[2] as f32 * (1.0 - a)).round() as u8;
        d[3] = 255;
    }

    fn bounds(&self, r: Rect, clip: Option<Rect>) -> (i32, i32, i32, i32) {
        let mut x0 = r.x.floor();
        let mut y0 = r.y.floor();
        let mut x1 = r.right().ceil();
        let mut y1 = r.bottom().ceil();
        if let Some(c) = clip {
            x0 = x0.max(c.x.floor());
            y0 = y0.max(c.y.floor());
            x1 = x1.min(c.right().ceil());
            y1 = y1.min(c.bottom().ceil());
        }
        (x0.max(0.0) as i32, y0.max(0.0) as i32, (x1.min(self.w as f32)) as i32, (y1.min(self.h as f32)) as i32)
    }

    pub fn fill_rect(&mut self, r: Rect, c: Color, clip: Option<Rect>, opacity: f32) {
        let c = with_opacity(c, opacity);
        let (x0, y0, x1, y1) = self.bounds(r, clip);
        for y in y0..y1 {
            // fractional edge coverage
            let cy = ((y as f32 + 1.0).min(r.bottom()) - (y as f32).max(r.y)).clamp(0.0, 1.0);
            for x in x0..x1 {
                let cx = ((x as f32 + 1.0).min(r.right()) - (x as f32).max(r.x)).clamp(0.0, 1.0);
                self.blend(x, y, c, cx * cy);
            }
        }
    }

    fn rrect_coverage(px: f32, py: f32, r: Rect, radius: f32) -> f32 {
        let hx = r.w / 2.0;
        let hy = r.h / 2.0;
        let rad = radius.min(hx).min(hy);
        let qx = (px - (r.x + hx)).abs() - (hx - rad);
        let qy = (py - (r.y + hy)).abs() - (hy - rad);
        let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rad;
        (0.5 - d).clamp(0.0, 1.0)
    }

    pub fn fill_rrect(&mut self, r: Rect, radius: f32, c: Color, clip: Option<Rect>, opacity: f32) {
        if radius <= 0.5 {
            return self.fill_rect(r, c, clip, opacity);
        }
        let c = with_opacity(c, opacity);
        let (x0, y0, x1, y1) = self.bounds(r, clip);
        for y in y0..y1 {
            for x in x0..x1 {
                let cov = Self::rrect_coverage(x as f32 + 0.5, y as f32 + 0.5, r, radius);
                self.blend(x, y, c, cov);
            }
        }
    }

    pub fn stroke_rrect(&mut self, outer: Rect, radius: f32, widths: [f32; 4], c: Color, clip: Option<Rect>, opacity: f32) {
        let c = with_opacity(c, opacity);
        let inner = Rect { x: outer.x + widths[3], y: outer.y + widths[0], w: (outer.w - widths[1] - widths[3]).max(0.0), h: (outer.h - widths[0] - widths[2]).max(0.0) };
        let inner_r = (radius - widths[0].max(widths[1])).max(0.0);
        let (x0, y0, x1, y1) = self.bounds(outer, clip);
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let o = Self::rrect_coverage(px, py, outer, radius);
                let i = if inner.w > 0.0 && inner.h > 0.0 { Self::rrect_coverage(px, py, inner, inner_r) } else { 0.0 };
                self.blend(x, y, c, o * (1.0 - i));
            }
        }
    }

    pub fn draw_image(&mut self, dest: Rect, img: &Image, clip: Option<Rect>, opacity: f32) {
        if dest.w <= 0.0 || dest.h <= 0.0 || img.w == 0 || img.h == 0 {
            return;
        }
        let (x0, y0, x1, y1) = self.bounds(dest, clip);
        let sx = img.w as f32 / dest.w;
        let sy = img.h as f32 / dest.h;
        let get = |x: i32, y: i32| -> [f32; 4] {
            let x = x.clamp(0, img.w as i32 - 1) as u32;
            let y = y.clamp(0, img.h as i32 - 1) as u32;
            let i = ((y * img.w + x) * 4) as usize;
            [img.rgba[i] as f32, img.rgba[i + 1] as f32, img.rgba[i + 2] as f32, img.rgba[i + 3] as f32]
        };
        for y in y0..y1 {
            for x in x0..x1 {
                let u = (x as f32 + 0.5 - dest.x) * sx - 0.5;
                let v = (y as f32 + 0.5 - dest.y) * sy - 0.5;
                let (ix, iy) = (u.floor() as i32, v.floor() as i32);
                let (fx, fy) = (u - u.floor(), v - v.floor());
                let (p00, p10, p01, p11) = (get(ix, iy), get(ix + 1, iy), get(ix, iy + 1), get(ix + 1, iy + 1));
                let mut px = [0f32; 4];
                for k in 0..4 {
                    let top = p00[k] * (1.0 - fx) + p10[k] * fx;
                    let bot = p01[k] * (1.0 - fx) + p11[k] * fx;
                    px[k] = top * (1.0 - fy) + bot * fy;
                }
                let c = Color { r: px[0] as u8, g: px[1] as u8, b: px[2] as u8, a: px[3] as u8 };
                self.blend(x, y, with_opacity(c, opacity), 1.0);
            }
        }
    }

    /// Copy `h` rows of `src` starting at `src_y` to (`dx`, `dy`); widths are clipped to the smaller canvas.
    pub fn blit_rows(&mut self, src: &Canvas, src_y: i32, dx: i32, dy: i32, h: i32) {
        let w = (src.w as i32).min(self.w as i32 - dx).max(0) as usize;
        for row in 0..h {
            let sy = src_y + row;
            let ty = dy + row;
            if sy < 0 || sy >= src.h as i32 || ty < 0 || ty >= self.h as i32 || dx < 0 {
                continue;
            }
            let s0 = (sy as usize * src.w as usize) * 4;
            let d0 = (ty as usize * self.w as usize + dx as usize) * 4;
            self.data[d0..d0 + w * 4].copy_from_slice(&src.data[s0..s0 + w * 4]);
        }
    }

    /// Antialiased line segment with round-ish caps.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thick: f32, c: Color) {
        let half = thick / 2.0;
        let (minx, maxx) = (x0.min(x1) - half - 1.0, x0.max(x1) + half + 1.0);
        let (miny, maxy) = (y0.min(y1) - half - 1.0, y0.max(y1) + half + 1.0);
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        for y in (miny.floor() as i32).max(0)..(maxy.ceil() as i32).min(self.h as i32) {
            for x in (minx.floor() as i32).max(0)..(maxx.ceil() as i32).min(self.w as i32) {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let t = (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0);
                let (cx, cy) = (x0 + t * dx, y0 + t * dy);
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                self.blend(x, y, c, (half + 0.5 - d).clamp(0.0, 1.0));
            }
        }
    }

    pub fn disc(&mut self, cx: f32, cy: f32, r: f32, c: Color) {
        for y in ((cy - r - 1.0).floor() as i32).max(0)..((cy + r + 1.0).ceil() as i32).min(self.h as i32) {
            for x in ((cx - r - 1.0).floor() as i32).max(0)..((cx + r + 1.0).ceil() as i32).min(self.w as i32) {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                self.blend(x, y, c, (r + 0.5 - d).clamp(0.0, 1.0));
            }
        }
    }

    /// Polyline arc around (cx, cy) from angle `a0` to `a1` (radians).
    pub fn arc(&mut self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32, thick: f32, c: Color) {
        let steps = 24;
        let mut prev = (cx + r * a0.cos(), cy + r * a0.sin());
        for i in 1..=steps {
            let a = a0 + (a1 - a0) * i as f32 / steps as f32;
            let p = (cx + r * a.cos(), cy + r * a.sin());
            self.line(prev.0, prev.1, p.0, p.1, thick, c);
            prev = p;
        }
    }

    /// Filled polygon (even-odd), 4x4 supersampled.
    pub fn polygon(&mut self, pts: &[(f32, f32)], c: Color) {
        if pts.len() < 3 {
            return;
        }
        let minx = pts.iter().map(|p| p.0).fold(f32::MAX, f32::min).floor() as i32;
        let maxx = pts.iter().map(|p| p.0).fold(f32::MIN, f32::max).ceil() as i32;
        let miny = pts.iter().map(|p| p.1).fold(f32::MAX, f32::min).floor() as i32;
        let maxy = pts.iter().map(|p| p.1).fold(f32::MIN, f32::max).ceil() as i32;
        for y in miny.max(0)..maxy.min(self.h as i32) {
            for x in minx.max(0)..maxx.min(self.w as i32) {
                let mut hit = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let (px, py) = (x as f32 + (sx as f32 + 0.5) / 4.0, y as f32 + (sy as f32 + 0.5) / 4.0);
                        let mut inside = false;
                        let mut j = pts.len() - 1;
                        for i in 0..pts.len() {
                            let (a, b) = (pts[i], pts[j]);
                            if (a.1 > py) != (b.1 > py) && px < (b.0 - a.0) * (py - a.1) / (b.1 - a.1) + a.0 {
                                inside = !inside;
                            }
                            j = i;
                        }
                        hit += inside as u32;
                    }
                }
                if hit > 0 {
                    self.blend(x, y, c, hit as f32 / 16.0);
                }
            }
        }
    }

    /// Draw single-line text. `baseline` is the y of the text baseline. Returns the drawn width.
    /// If `max_w` is set and the text is wider, it is truncated with an ellipsis.
    pub fn draw_text(&mut self, fonts: &FontSystem, text: &str, x: f32, baseline: f32, px: f32, color: Color, bold: bool, max_w: Option<f32>) -> f32 {
        let font = fonts.pick("sans-serif", if bold { 700 } else { 400 }, false);
        let mut shown: String = text.chars().filter(|c| !c.is_control()).collect();
        let mut run = fonts.shape(font, &shown, px, 0.0);
        if let Some(mw) = max_w {
            if run.width > mw {
                let mut chars: Vec<char> = shown.chars().collect();
                while !chars.is_empty() {
                    chars.pop();
                    let cand: String = chars.iter().collect::<String>() + "…";
                    let r = fonts.shape(font, &cand, px, 0.0);
                    if r.width <= mw {
                        shown = cand;
                        run = r;
                        break;
                    }
                }
                if chars.is_empty() {
                    return 0.0;
                }
            }
        }
        for g in &run.glyphs {
            let bmp = fonts.rasterize(run.font, g.id, px);
            let (m, cov) = (&bmp.0, &bmp.1);
            if m.width == 0 || m.height == 0 {
                continue;
            }
            let gx = (x + g.x + m.xmin as f32).round() as i32;
            let gy = (baseline + g.y - m.ymin as f32 - m.height as f32).round() as i32;
            for row in 0..m.height {
                for col in 0..m.width {
                    let a = cov[row * m.width + col];
                    if a != 0 {
                        self.blend(gx + col as i32, gy + row as i32, color, a as f32 / 255.0);
                    }
                }
            }
        }
        run.width
    }

    pub fn text_width(fonts: &FontSystem, text: &str, px: f32, bold: bool) -> f32 {
        let font = fonts.pick("sans-serif", if bold { 700 } else { 400 }, false);
        fonts.shape(font, text, px, 0.0).width
    }

    pub fn save_png(&self, path: &str) -> Result<(), String> {
        let img = image::RgbaImage::from_raw(self.w, self.h, self.data.clone()).ok_or("bad canvas size")?;
        img.save(path).map_err(|e| e.to_string())
    }
}

fn with_opacity(mut c: Color, o: f32) -> Color {
    c.a = (c.a as f32 * o.clamp(0.0, 1.0)).round() as u8;
    c
}

#[derive(Clone)]
enum Kind {
    Rect { rect: Rect, color: Color, radius: f32 },
    Border { rect: Rect, widths: [f32; 4], colors: [Color; 4], radius: f32 },
    /// `scale` stretches the shaped glyph offsets when a transform scaled the text (`px` is already scaled)
    Text { x: f32, baseline: f32, width: f32, run: Arc<ShapedRun>, px: f32, scale: f32, color: Color, underline: bool, line_through: bool },
    Image { rect: Rect, img: Arc<Image> },
    Tiled { rect: Rect, img: Arc<Image> },
}

#[derive(Clone)]
struct Item {
    key: (i32, usize),
    clip: Option<Rect>,
    opacity: f32,
    kind: Kind,
}

struct Builder<'a> {
    fonts: &'a FontSystem,
    items: Vec<Item>,
    seq: usize,
}

/// Rasterise a linear gradient for a `w` x `h` box (capped so huge boxes stay cheap).
fn gradient_image(g: &crate::style::Gradient, w: f32, h: f32) -> Option<Arc<Image>> {
    use crate::style::GradDir;
    let scale = (1024.0f32 / w.max(h)).min(1.0);
    let (iw, ih) = (((w * scale).ceil() as u32).max(1), ((h * scale).ceil() as u32).max(1));
    // resolve stop positions: missing ones are spread evenly between known neighbours
    let n = g.stops.len();
    let mut pos: Vec<f32> = g.stops.iter().map(|s| s.1.unwrap_or(f32::NAN)).collect();
    if pos[0].is_nan() {
        pos[0] = 0.0;
    }
    if pos[n - 1].is_nan() {
        pos[n - 1] = 1.0;
    }
    let mut i = 0;
    while i < n {
        if pos[i].is_nan() {
            let a = i - 1;
            let mut bi = i;
            while pos[bi].is_nan() {
                bi += 1;
            }
            for k in i..bi {
                pos[k] = pos[a] + (pos[bi] - pos[a]) * (k - a) as f32 / (bi - a) as f32;
            }
            i = bi;
        }
        i += 1;
    }
    let (dx, dy) = match g.angle {
        GradDir::Angle(a) => {
            let r = a.to_radians();
            (r.sin(), -r.cos())
        }
        GradDir::Corner(sx, sy) => {
            let (fx, fy) = (h * sx as f32, w * sy as f32);
            let l = (fx * fx + fy * fy).sqrt().max(0.0001);
            (fx / l, fy / l)
        }
    };
    let len = (w * dx).abs() + (h * dy).abs();
    let mut rgba = vec![0u8; (iw * ih * 4) as usize];
    for y in 0..ih {
        for x in 0..iw {
            let px = (x as f32 + 0.5) / iw as f32 * w - w / 2.0;
            let py = (y as f32 + 0.5) / ih as f32 * h - h / 2.0;
            let t = ((px * dx + py * dy) / len.max(0.0001) + 0.5).clamp(0.0, 1.0);
            // find the segment
            let mut j = 0;
            while j + 1 < n - 1 && t > pos[j + 1] {
                j += 1;
            }
            let (t0, t1) = (pos[j], pos[j + 1]);
            let f = if t1 > t0 { ((t - t0) / (t1 - t0)).clamp(0.0, 1.0) } else { 1.0 };
            let (c0, c1) = (g.stops[j].0, g.stops[j + 1].0);
            // interpolate premultiplied so fades to transparent have no dark fringe
            let (a0, a1) = (c0.a as f32, c1.a as f32);
            let a = a0 + (a1 - a0) * f;
            let ch = |u: u8, v: u8| -> f32 { (u as f32 * a0 / 255.0) * (1.0 - f) + (v as f32 * a1 / 255.0) * f };
            let o = ((y * iw + x) * 4) as usize;
            if a > 0.5 {
                let k = 255.0 / a;
                rgba[o] = (ch(c0.r, c1.r) * k).clamp(0.0, 255.0) as u8;
                rgba[o + 1] = (ch(c0.g, c1.g) * k).clamp(0.0, 255.0) as u8;
                rgba[o + 2] = (ch(c0.b, c1.b) * k).clamp(0.0, 255.0) as u8;
                rgba[o + 3] = a.round() as u8;
            }
        }
    }
    Some(Arc::new(Image { w: iw, h: ih, rgba }))
}

fn intersect(a: Option<Rect>, b: Rect) -> Rect {
    match a {
        None => b,
        Some(a) => {
            let x0 = a.x.max(b.x);
            let y0 = a.y.max(b.y);
            let x1 = a.right().min(b.right());
            let y1 = a.bottom().min(b.bottom());
            Rect { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) }
        }
    }
}

impl<'a> Builder<'a> {
    fn push(&mut self, key: i32, clip: Option<Rect>, opacity: f32, kind: Kind) {
        self.seq += 1;
        self.items.push(Item { key: (key, self.seq), clip, opacity, kind });
    }

    fn radius_of(b: &LayoutBox) -> f32 {
        let r = b.style.border_radius;
        r.resolve(b.border_rect.w.min(b.border_rect.h)).unwrap_or(0.0)
    }

    fn emit(&mut self, b: &LayoutBox, depth: u32, z: i32, clip: Option<Rect>, opacity: f32) {
        let start = self.items.len();
        self.emit_box(b, depth, z, clip, opacity);
        if let Some(t) = b.style.transform.filter(|t| !t.is_identity()) {
            self.transform_items(start, b.border_rect, &t, clip);
        }
    }

    /// Apply `t` (about the centre of `r`) to everything the box just emitted.
    fn transform_items(&mut self, start: usize, r: Rect, t: &crate::anim::Transform, outer_clip: Option<Rect>) {
        let (ox, oy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let (dx, dy) = (t.tx + t.txp * r.w, t.ty + t.typ * r.h);
        let (sx, sy) = (t.sx.abs(), t.sy.abs());
        let k = (sx + sy) / 2.0;
        let tr = |q: Rect| Rect { x: ox + (q.x - ox) * t.sx + dx, y: oy + (q.y - oy) * t.sy + dy, w: q.w * sx, h: q.h * sy };
        // fix up a rect that a negative scale mirrored
        let norm = |q: Rect| Rect { x: if t.sx < 0.0 { q.x - q.w } else { q.x }, y: if t.sy < 0.0 { q.y - q.h } else { q.y }, ..q };
        for it in &mut self.items[start..] {
            // a clip inherited from outside the box stays where it is
            if it.clip != outer_clip {
                it.clip = it.clip.map(|c| norm(tr(c)));
            }
            match &mut it.kind {
                Kind::Rect { rect, radius, .. } => {
                    *rect = norm(tr(*rect));
                    *radius *= k;
                }
                Kind::Border { rect, widths, radius, .. } => {
                    *rect = norm(tr(*rect));
                    *radius *= k;
                    *widths = [widths[0] * sy, widths[1] * sx, widths[2] * sy, widths[3] * sx];
                }
                Kind::Image { rect, .. } | Kind::Tiled { rect, .. } => *rect = norm(tr(*rect)),
                Kind::Text { x, baseline, width, px, scale, .. } => {
                    *x = ox + (*x - ox) * t.sx + dx;
                    *baseline = oy + (*baseline - oy) * t.sy + dy;
                    *width *= sx;
                    *px *= k;
                    *scale *= k;
                }
            }
        }
    }

    fn emit_box(&mut self, b: &LayoutBox, depth: u32, z: i32, clip: Option<Rect>, opacity: f32) {
        let s = &b.style;
        let opacity = opacity * s.opacity;
        let mut z = z;
        if s.is_positioned() {
            z = match s.z_index {
                Some(i) if i < 0 => i,
                Some(i) => i + 1,
                None => 1,
            };
        }
        let visible = s.visible;
        let radius = Self::radius_of(b);

        if visible && b.node.is_some() {
            if let Some(sh) = &s.box_shadow {
                let r = b.border_rect;
                if r.w > 0.0 && r.h > 0.0 && sh.color.a > 0 {
                    let steps = ((sh.blur / 2.0).ceil() as usize).clamp(1, 10);
                    let a = sh.color.a as f32 / 255.0;
                    let per = 1.0 - (1.0 - a).powf(1.0 / steps as f32);
                    for k in 0..steps {
                        let grow = sh.spread + sh.blur * 0.5 * (1.0 - k as f32 / steps as f32);
                        let rr = Rect { x: r.x + sh.dx - grow, y: r.y + sh.dy - grow, w: r.w + 2.0 * grow, h: r.h + 2.0 * grow };
                        if rr.w <= 0.0 || rr.h <= 0.0 {
                            continue;
                        }
                        let col = Color { a: (per * 255.0).round().clamp(1.0, 255.0) as u8, ..sh.color };
                        self.push(z, clip, opacity, Kind::Rect { rect: rr, color: col, radius: radius + grow.max(0.0) });
                    }
                }
            }
            if s.background_color.a > 0 && s.mask_image.is_none() && b.border_rect.w > 0.0 && b.border_rect.h > 0.0 {
                self.push(z, clip, opacity, Kind::Rect { rect: b.border_rect, color: s.background_color, radius });
            }
            if let Some(g) = &s.gradient {
                let r = b.border_rect;
                if r.w > 0.0 && r.h > 0.0 {
                    if let Some(img) = gradient_image(g, r.w, r.h) {
                        self.push(z, clip, opacity, Kind::Image { rect: r, img });
                    }
                }
            }
            if let Some(img) = &b.bg_image {
                let pr = b.padding_rect();
                let c = Some(intersect(clip, pr));
                if s.mask_image.is_some() && img.w > 0 && img.h > 0 {
                    // mask-size: contain, centred, no repeat
                    let k = (pr.w / img.w as f32).min(pr.h / img.h as f32);
                    let (w, h) = (img.w as f32 * k, img.h as f32 * k);
                    let r = Rect { x: pr.x + (pr.w - w) / 2.0, y: pr.y + (pr.h - h) / 2.0, w, h };
                    self.push(z, c, opacity, Kind::Image { rect: r, img: img.clone() });
                } else {
                    self.push(z, c, opacity, Kind::Tiled { rect: pr, img: img.clone() });
                }
            }
            if b.border.iter().any(|&w| w > 0.0) {
                self.push(z, clip, opacity, Kind::Border { rect: b.border_rect, widths: b.border, colors: s.border_color, radius });
            }
            if b.replaced == Replaced::Image {
                if let Some(img) = &b.image {
                    let c = b.content_rect();
                    self.push(z, Some(intersect(clip, c)), opacity, Kind::Image { rect: c, img: img.clone() });
                }
            }
        }

        // `html` and `body` overflow belongs to the viewport, which already scrolls the whole page.
        let child_clip = if s.clip_overflow && depth >= 2 { Some(intersect(clip, b.padding_rect())) } else { clip };

        for c in &b.children {
            self.emit(c, depth + 1, z, child_clip, opacity);
        }

        if visible {
            for d in &b.decos {
                if d.style.background_color.a > 0 {
                    let r = d.style.border_radius.resolve(d.rect.h).unwrap_or(0.0);
                    self.push(z, child_clip, opacity * d.style.opacity, Kind::Rect { rect: d.rect, color: d.style.background_color, radius: r });
                }
                if d.style.border_width.iter().any(|&w| w > 0.0) {
                    let mut w = d.style.border_width;
                    if !d.left_edge {
                        w[3] = 0.0;
                    }
                    if !d.right_edge {
                        w[1] = 0.0;
                    }
                    self.push(z, child_clip, opacity, Kind::Border { rect: d.rect, widths: w, colors: d.style.border_color, radius: 0.0 });
                }
            }
        }
        for l in &b.lines {
            for f in &l.frags {
                match f {
                    Frag::Text(t) => {
                        if t.style.visible && !t.text.trim().is_empty() || (t.style.visible && (t.style.underline || t.style.line_through)) {
                            let text_opacity = if Rc::ptr_eq(&t.style, &b.style) || b.host_style.as_ref().is_some_and(|h| Rc::ptr_eq(&t.style, h)) { opacity } else { opacity * t.style.opacity };
                            self.push(z, child_clip, text_opacity, Kind::Text { x: t.x, baseline: t.baseline, width: t.width, run: t.run.clone(), px: t.px, scale: 1.0, color: t.style.color, underline: t.style.underline, line_through: t.style.line_through });
                        }
                    }
                    Frag::Atomic(ab) => self.emit(ab, depth + 1, z, child_clip, opacity),
                }
            }
        }

        if visible {
            if let Some(m) = &b.marker {
                self.emit_marker(b, m, z, child_clip, opacity);
            }
        }
        for c in &b.abs_children {
            self.emit(c, depth + 1, z, child_clip, opacity);
        }
    }

    fn first_baseline(b: &LayoutBox) -> Option<f32> {
        if let Some(l) = b.lines.first() {
            return Some(l.baseline);
        }
        b.children.iter().find_map(Self::first_baseline)
    }

    fn emit_marker(&mut self, b: &LayoutBox, m: &Marker, z: i32, clip: Option<Rect>, opacity: f32) {
        let Some(baseline) = Self::first_baseline(b) else { return };
        let left = b.content_rect().x;
        let px = m.font_px;
        match m.style {
            ListStyle::Disc | ListStyle::Circle | ListStyle::Square => {
                let d = (px * 0.34).max(4.0);
                let r = Rect { x: left - d - px * 0.5, y: baseline - px * 0.30 - d / 2.0, w: d, h: d };
                if m.style == ListStyle::Circle {
                    self.push(z, clip, opacity, Kind::Border { rect: r, widths: [1.0; 4], colors: [m.color; 4], radius: d / 2.0 });
                } else {
                    let radius = if m.style == ListStyle::Disc { d / 2.0 } else { 0.0 };
                    self.push(z, clip, opacity, Kind::Rect { rect: r, color: m.color, radius });
                }
            }
            ListStyle::Decimal => {
                let font = self.fonts.pick(&b.style.font_family, b.style.font_weight, b.style.italic);
                let run = self.fonts.shape(font, &format!("{}.", m.number), px, 0.0);
                let w = run.width;
                self.push(z, clip, opacity, Kind::Text { x: left - w - px * 0.3, baseline, width: w, run, px, scale: 1.0, color: b.style.color, underline: b.style.underline, line_through: b.style.line_through });
            }
            ListStyle::None => {}
        }
    }
}

/// Height of the scrollable document: the root box plus anything that overflows it
/// (e.g. `html, body { height: 100% }` pages whose content is taller than the viewport).
/// Content inside an `overflow: hidden/auto` box, and fixed-position boxes, do not extend the page.
pub fn document_height(root: &LayoutBox) -> f32 {
    fn extent(b: &LayoutBox, depth: u32, h: &mut f32) {
        for c in b.children.iter().chain(b.abs_children.iter()) {
            if c.style.position == crate::style::Position::Fixed {
                continue;
            }
            *h = h.max(c.border_rect.bottom());
            // html (depth 0) and body (depth 1) overflow propagates to the viewport; deeper boxes clip
            if depth < 2 || !c.style.clip_overflow {
                extent(c, depth + 1, h);
            }
        }
        for l in &b.lines {
            for f in &l.frags {
                if let crate::layout::Frag::Atomic(ab) = f {
                    *h = h.max(ab.border_rect.bottom());
                }
            }
        }
    }
    let mut h = root.border_rect.bottom();
    extent(root, 0, &mut h);
    h
}

impl Kind {
    /// The range of page rows this item can touch (with a margin for glyph overhang).
    fn rows(&self) -> (f32, f32) {
        match self {
            Kind::Rect { rect, .. } | Kind::Border { rect, .. } | Kind::Image { rect, .. } => (rect.y - 2.0, rect.bottom() + 2.0),
            Kind::Tiled { rect, img } => (rect.y - 2.0, rect.bottom() + img.h as f32),
            Kind::Text { baseline, px, .. } => (baseline - 2.0 * px, baseline + px),
        }
    }
}

/// Everything needed to paint any part of a laid-out page, without keeping a bitmap of all of it.
#[derive(Clone)]
pub struct DisplayList {
    items: Vec<Item>,
    pub bg: Color,
}

/// Equal shaped text, even when a new layout shaped it again.
fn same_run(a: &Arc<ShapedRun>, b: &Arc<ShapedRun>) -> bool {
    Arc::ptr_eq(a, b) || (a.font == b.font && a.glyphs.len() == b.glyphs.len() && a.glyphs.iter().zip(&b.glyphs).all(|(p, q)| p.id == q.id && p.x == q.x && p.y == q.y))
}

fn same_image(a: &Arc<Image>, b: &Arc<Image>) -> bool {
    Arc::ptr_eq(a, b) || (a.w == b.w && a.h == b.h && a.rgba == b.rgba)
}

fn same_kind(a: &Kind, b: &Kind) -> bool {
    match (a, b) {
        (Kind::Rect { rect: r1, color: c1, radius: d1 }, Kind::Rect { rect: r2, color: c2, radius: d2 }) => r1 == r2 && c1 == c2 && d1 == d2,
        (Kind::Border { rect: r1, widths: w1, colors: c1, radius: d1 }, Kind::Border { rect: r2, widths: w2, colors: c2, radius: d2 }) => r1 == r2 && w1 == w2 && c1 == c2 && d1 == d2,
        (
            Kind::Text { x: x1, baseline: b1, width: w1, run: u1, px: p1, scale: s1, color: c1, underline: l1, line_through: t1 },
            Kind::Text { x: x2, baseline: b2, width: w2, run: u2, px: p2, scale: s2, color: c2, underline: l2, line_through: t2 },
        ) => x1 == x2 && b1 == b2 && w1 == w2 && same_run(u1, u2) && p1 == p2 && s1 == s2 && c1 == c2 && l1 == l2 && t1 == t2,
        (Kind::Image { rect: r1, img: i1 }, Kind::Image { rect: r2, img: i2 }) | (Kind::Tiled { rect: r1, img: i1 }, Kind::Tiled { rect: r2, img: i2 }) => r1 == r2 && same_image(i1, i2),
        _ => false,
    }
}

impl DisplayList {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Row ranges (merged, ascending) whose pixels differ from `old`. `None` when the two lists are not
    /// item-for-item comparable (something appeared or disappeared), so the caller must repaint fully.
    pub fn dirty_bands(&self, old: &DisplayList) -> Option<Vec<(f32, f32)>> {
        if self.items.len() != old.items.len() || self.bg != old.bg {
            return None;
        }
        let mut bands: Vec<(f32, f32)> = vec![];
        for (a, b) in self.items.iter().zip(&old.items) {
            if a.key == b.key && a.clip == b.clip && a.opacity == b.opacity && same_kind(&a.kind, &b.kind) {
                continue;
            }
            bands.push(a.kind.rows());
            bands.push(b.kind.rows());
        }
        bands.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out: Vec<(f32, f32)> = vec![];
        for b in bands {
            match out.last_mut() {
                Some(l) if b.0 <= l.1 => l.1 = l.1.max(b.1),
                _ => out.push(b),
            }
        }
        Some(out)
    }

    /// Repaint the rows `y0..y1` of a canvas whose first row is page row `canvas_top`.
    pub fn repaint_band(&self, fonts: &FontSystem, canvas: &mut Canvas, canvas_top: u32, y0: f32, y1: f32) {
        let lo = (y0.floor().max(canvas_top as f32) as u32).min(canvas_top + canvas.h);
        let hi = (y1.ceil().max(0.0) as u32).min(canvas_top + canvas.h);
        if hi <= lo {
            return;
        }
        let band = self.paint(fonts, canvas.w, lo, hi - lo);
        let stride = canvas.w as usize * 4;
        let at = (lo - canvas_top) as usize * stride;
        canvas.data[at..at + band.data.len()].copy_from_slice(&band.data);
    }

    pub fn new(root: &LayoutBox, fonts: &FontSystem, bg: Color) -> DisplayList {
        let mut builder = Builder { fonts, items: vec![], seq: 0 };
        builder.emit(root, 0, 0, None, 1.0);
        let mut items = builder.items;
        items.sort_by_key(|i| i.key);
        DisplayList { items, bg }
    }

    /// Paint `height` rows of the page starting at row `top`.
    pub fn paint(&self, fonts: &FontSystem, width: u32, top: u32, height: u32) -> Canvas {
        let top = top as f32;
        let mut canvas = Canvas::new(width, height, self.bg);
    for it in &self.items {
        let (lo, hi) = it.kind.rows();
        if hi < top || lo > top + height as f32 {
            continue;
        }
        let up = |r: Rect| Rect { y: r.y - top, ..r };
        let clip = it.clip.map(up);
        let o = it.opacity;
        match it.kind {
            Kind::Rect { rect, color, radius } => canvas.fill_rrect(up(rect), radius, color, clip, o),
            Kind::Border { rect, widths, colors, radius } => {
                let rect = up(rect);
                let uniform = widths.iter().all(|&w| (w - widths[0]).abs() < 0.01) && colors.iter().all(|&c| c == colors[0]);
                if radius > 0.5 && uniform {
                    canvas.stroke_rrect(rect, radius, widths, colors[0], clip, o);
                } else {
                    let r = rect;
                    canvas.fill_rect(Rect { x: r.x, y: r.y, w: r.w, h: widths[0] }, colors[0], clip, o);
                    canvas.fill_rect(Rect { x: r.x, y: r.bottom() - widths[2], w: r.w, h: widths[2] }, colors[2], clip, o);
                    canvas.fill_rect(Rect { x: r.x, y: r.y + widths[0], w: widths[3], h: r.h - widths[0] - widths[2] }, colors[3], clip, o);
                    canvas.fill_rect(Rect { x: r.right() - widths[1], y: r.y + widths[0], w: widths[1], h: r.h - widths[0] - widths[2] }, colors[1], clip, o);
                }
            }
            Kind::Text { x, baseline, width: tw, ref run, px, scale, color: ink, underline, line_through } => {
                let baseline = baseline - top;
                let color = with_opacity(ink, o);
                for g in &run.glyphs {
                    let bmp = fonts.rasterize(run.font, g.id, px);
                    let (m, cov) = (&bmp.0, &bmp.1);
                    if m.width == 0 || m.height == 0 {
                        continue;
                    }
                    let gx = (x + g.x * scale + m.xmin as f32).round() as i32;
                    let gy = (baseline + g.y * scale - m.ymin as f32 - m.height as f32).round() as i32;
                    for row in 0..m.height {
                        for col in 0..m.width {
                            let a = cov[row * m.width + col];
                            if a == 0 {
                                continue;
                            }
                            let (px_, py_) = (gx + col as i32, gy + row as i32);
                            if let Some(c) = clip {
                                if (px_ as f32) < c.x || (px_ as f32) >= c.right() || (py_ as f32) < c.y || (py_ as f32) >= c.bottom() {
                                    continue;
                                }
                            }
                            canvas.blend(px_, py_, color, a as f32 / 255.0);
                        }
                    }
                }
                let thick = (px / 16.0).max(1.0);
                if underline {
                    canvas.fill_rect(Rect { x, y: baseline + px * 0.12, w: tw, h: thick }, ink, clip, o);
                }
                if line_through {
                    canvas.fill_rect(Rect { x, y: baseline - px * 0.3, w: tw, h: thick }, ink, clip, o);
                }
            }
            Kind::Image { rect, ref img } => canvas.draw_image(up(rect), img, clip, o),
            Kind::Tiled { rect, ref img } => {
                let rect = up(rect);
                let (iw, ih) = (img.w as f32, img.h as f32);
                if iw < 1.0 || ih < 1.0 {
                    continue;
                }
                let nx = ((rect.w / iw).ceil() as i32).clamp(1, 64);
                let ny = ((rect.h / ih).ceil() as i32).clamp(1, 64);
                for ty in 0..ny {
                    for tx in 0..nx {
                        canvas.draw_image(Rect { x: rect.x + tx as f32 * iw, y: rect.y + ty as f32 * ih, w: iw, h: ih }, img, clip, o);
                    }
                }
            }
        }
    }
        canvas
    }
}
