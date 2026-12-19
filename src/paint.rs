//! Display list construction and software rasterization.

use std::rc::Rc;

use crate::css::Color;
use crate::font::{FontSystem, ShapedRun};
use crate::layout::*;
use crate::style::{ComputedStyle, ListStyle};

pub struct Canvas {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

impl Canvas {
    pub fn new(w: u32, h: u32, bg: Color) -> Canvas {
        let mut data = vec![0u8; (w * h * 4) as usize];
        for px in data.chunks_exact_mut(4) {
            px[0] = bg.r;
            px[1] = bg.g;
            px[2] = bg.b;
            px[3] = 255;
        }
        Canvas { w, h, data }
    }

    #[inline]
    fn blend(&mut self, x: i32, y: i32, c: Color, coverage: f32) {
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

    pub fn save_png(&self, path: &str) -> Result<(), String> {
        let img = image::RgbaImage::from_raw(self.w, self.h, self.data.clone()).ok_or("bad canvas size")?;
        img.save(path).map_err(|e| e.to_string())
    }
}

fn with_opacity(mut c: Color, o: f32) -> Color {
    c.a = (c.a as f32 * o.clamp(0.0, 1.0)).round() as u8;
    c
}

enum Kind {
    Rect { rect: Rect, color: Color, radius: f32 },
    Border { rect: Rect, widths: [f32; 4], colors: [Color; 4], radius: f32 },
    Text { x: f32, baseline: f32, width: f32, run: Rc<ShapedRun>, px: f32, style: Rc<ComputedStyle> },
    Image { rect: Rect, img: Rc<Image> },
    Tiled { rect: Rect, img: Rc<Image> },
}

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

    fn emit(&mut self, b: &LayoutBox, z: i32, clip: Option<Rect>, opacity: f32) {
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
            if s.background_color.a > 0 && b.border_rect.w > 0.0 && b.border_rect.h > 0.0 {
                self.push(z, clip, opacity, Kind::Rect { rect: b.border_rect, color: s.background_color, radius });
            }
            if let Some(img) = &b.bg_image {
                let pr = b.padding_rect();
                let c = Some(intersect(clip, pr));
                self.push(z, c, opacity, Kind::Tiled { rect: pr, img: img.clone() });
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

        let child_clip = if s.clip_overflow { Some(intersect(clip, b.padding_rect())) } else { clip };

        for c in &b.children {
            self.emit(c, z, child_clip, opacity);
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
                            self.push(z, child_clip, opacity * t.style.opacity, Kind::Text { x: t.x, baseline: t.baseline, width: t.width, run: t.run.clone(), px: t.px, style: t.style.clone() });
                        }
                    }
                    Frag::Atomic(ab) => self.emit(ab, z, child_clip, opacity),
                }
            }
        }

        if visible {
            if let Some(m) = &b.marker {
                self.emit_marker(b, m, z, child_clip, opacity);
            }
        }
        for c in &b.abs_children {
            self.emit(c, z, child_clip, opacity);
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
                self.push(z, clip, opacity, Kind::Text { x: left - w - px * 0.3, baseline, width: w, run, px, style: b.style.clone() });
            }
            ListStyle::None => {}
        }
    }
}

pub fn document_height(b: &LayoutBox) -> f32 {
    let mut h = b.border_rect.bottom();
    for c in &b.abs_children {
        if c.style.position != crate::style::Position::Fixed {
            h = h.max(document_height(c));
        }
    }
    h
}

pub fn paint(root: &LayoutBox, fonts: &FontSystem, bg: Color, width: u32, height: u32) -> Canvas {
    let mut builder = Builder { fonts, items: vec![], seq: 0 };
    builder.emit(root, 0, None, 1.0);
    let mut items = builder.items;
    items.sort_by_key(|i| i.key);
    let mut canvas = Canvas::new(width, height, bg);
    for it in items {
        let clip = it.clip;
        let o = it.opacity;
        match it.kind {
            Kind::Rect { rect, color, radius } => canvas.fill_rrect(rect, radius, color, clip, o),
            Kind::Border { rect, widths, colors, radius } => {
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
            Kind::Text { x, baseline, width: tw, run, px, style } => {
                let color = with_opacity(style.color, o);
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
                if style.underline {
                    canvas.fill_rect(Rect { x, y: baseline + px * 0.12, w: tw, h: thick }, style.color, clip, o);
                }
                if style.line_through {
                    canvas.fill_rect(Rect { x, y: baseline - px * 0.3, w: tw, h: thick }, style.color, clip, o);
                }
            }
            Kind::Image { rect, img } => canvas.draw_image(rect, &img, clip, o),
            Kind::Tiled { rect, img } => {
                let (iw, ih) = (img.w as f32, img.h as f32);
                if iw < 1.0 || ih < 1.0 {
                    continue;
                }
                let nx = ((rect.w / iw).ceil() as i32).clamp(1, 64);
                let ny = ((rect.h / ih).ceil() as i32).clamp(1, 64);
                for ty in 0..ny {
                    for tx in 0..nx {
                        canvas.draw_image(Rect { x: rect.x + tx as f32 * iw, y: rect.y + ty as f32 * ih, w: iw, h: ih }, &img, clip, o);
                    }
                }
            }
        }
    }
    canvas
}
