//! Font discovery, text shaping (rustybuzz) and glyph rasterization (fontdue).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Debug, Clone, Copy)]
pub struct Glyph {
    pub id: u16,
    /// Pen position of this glyph relative to the start of the run.
    pub x: f32,
    pub y: f32,
}

#[derive(Debug)]
pub struct ShapedRun {
    pub font: usize,
    pub glyphs: Vec<Glyph>,
    pub width: f32,
}

pub struct Font {
    pub name: String,
    face: rustybuzz::Face<'static>,
    raster: fontdue::Font,
    units_per_em: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    Sans,
    Serif,
    Mono,
}

pub struct FontSystem {
    fonts: Vec<Font>,
    /// (kind, bold, italic) -> font index
    table: HashMap<(Kind, bool, bool), usize>,
    fallback: Option<usize>,
    shape_cache: RefCell<HashMap<(usize, u32, u32, String), Rc<ShapedRun>>>,
    raster_cache: RefCell<HashMap<(usize, u16, u32), Rc<(fontdue::Metrics, Vec<u8>)>>>,
}

const CANDIDATES: &[(Kind, bool, bool, &[&str])] = &[
    (Kind::Sans, false, false, &["LiberationSans-Regular.ttf", "Roboto-Regular.ttf", "DejaVuSans.ttf", "NotoSans-Regular.ttf", "Arial.ttf", "arial.ttf", "Helvetica.ttc"]),
    (Kind::Sans, true, false, &["LiberationSans-Bold.ttf", "Roboto-Bold.ttf", "DejaVuSans-Bold.ttf", "NotoSans-Bold.ttf", "Arial Bold.ttf", "arialbd.ttf"]),
    (Kind::Sans, false, true, &["LiberationSans-Italic.ttf", "Roboto-Italic.ttf", "DejaVuSans-Oblique.ttf", "NotoSans-Italic.ttf", "Arial Italic.ttf", "ariali.ttf"]),
    (Kind::Sans, true, true, &["LiberationSans-BoldItalic.ttf", "DejaVuSans-BoldOblique.ttf", "NotoSans-BoldItalic.ttf", "arialbi.ttf"]),
    (Kind::Serif, false, false, &["LiberationSerif-Regular.ttf", "NotoSerif-Regular.ttf", "DroidSerif-Regular.ttf", "DejaVuSerif.ttf", "NotoSerif-Regular.ttf", "times.ttf", "Times New Roman.ttf"]),
    (Kind::Serif, true, false, &["LiberationSerif-Bold.ttf", "DejaVuSerif-Bold.ttf", "NotoSerif-Bold.ttf", "timesbd.ttf"]),
    (Kind::Serif, false, true, &["LiberationSerif-Italic.ttf", "DejaVuSerif-Italic.ttf", "NotoSerif-Italic.ttf", "timesi.ttf"]),
    (Kind::Serif, true, true, &["LiberationSerif-BoldItalic.ttf", "DejaVuSerif-BoldItalic.ttf", "NotoSerif-BoldItalic.ttf", "timesbi.ttf"]),
    (Kind::Mono, false, false, &["LiberationMono-Regular.ttf", "DroidSansMono.ttf", "DejaVuSansMono.ttf", "NotoSansMono-Regular.ttf", "cour.ttf", "Courier New.ttf"]),
    (Kind::Mono, true, false, &["LiberationMono-Bold.ttf", "DejaVuSansMono-Bold.ttf", "NotoSansMono-Bold.ttf", "courbd.ttf"]),
    (Kind::Mono, false, true, &["LiberationMono-Italic.ttf", "DejaVuSansMono-Oblique.ttf", "NotoSansMono-Italic.ttf", "couri.ttf"]),
    (Kind::Mono, true, true, &["LiberationMono-BoldItalic.ttf", "DejaVuSansMono-BoldOblique.ttf", "NotoSansMono-BoldItalic.ttf", "courbi.ttf"]),
];

fn scan_dir(dir: &Path, depth: u32, out: &mut HashMap<String, PathBuf>) {
    if depth > 5 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            scan_dir(&p, depth + 1, out);
        } else if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".ttf") || lower.ends_with(".otf") || lower.ends_with(".ttc") {
                out.entry(lower).or_insert(p);
            }
        }
    }
}

impl FontSystem {
    pub fn load_system() -> Result<FontSystem, String> {
        let mut roots: Vec<PathBuf> = vec![];
        if let Ok(d) = std::env::var("EMBER_FONT_DIR") {
            roots.push(d.into());
        }
        let only = std::env::var("EMBER_FONT_ONLY").is_ok();
        for r in [
            "/usr/share/fonts",
            "/usr/local/share/fonts",
            "/system/fonts",
            "/Library/Fonts",
            "/System/Library/Fonts",
            "C:\\Windows\\Fonts",
        ] {
            if !only {
                roots.push(r.into());
            }
        }
        if let (false, Ok(home)) = (only, std::env::var("HOME")) {
            roots.push(Path::new(&home).join(".fonts"));
            roots.push(Path::new(&home).join(".local/share/fonts"));
        }
        let mut files = HashMap::new();
        for r in &roots {
            scan_dir(r, 0, &mut files);
        }
        let mut fs = FontSystem {
            fonts: vec![],
            table: HashMap::new(),
            fallback: None,
            shape_cache: RefCell::new(HashMap::new()),
            raster_cache: RefCell::new(HashMap::new()),
        };
        let mut loaded: HashMap<PathBuf, usize> = HashMap::new();
        for (kind, bold, italic, names) in CANDIDATES {
            for n in *names {
                if let Some(path) = files.get(&n.to_ascii_lowercase()) {
                    let idx = match loaded.get(path) {
                        Some(&i) => i,
                        None => match fs.load_file(path) {
                            Ok(i) => {
                                loaded.insert(path.clone(), i);
                                i
                            }
                            Err(_) => continue,
                        },
                    };
                    fs.table.insert((*kind, *bold, *italic), idx);
                    break;
                }
            }
        }
        if fs.fonts.is_empty() {
            // last resort: any font at all
            if let Some(path) = files.values().next() {
                let i = fs.load_file(path)?;
                fs.table.insert((Kind::Sans, false, false), i);
            }
        }
        if fs.fonts.is_empty() {
            return Err("no usable fonts found; set EMBER_FONT_DIR to a directory containing .ttf files".into());
        }
        // Wide-coverage fallback for missing glyphs.
        fs.fallback = ["dejavusans.ttf", "notosans-regular.ttf", "notosanssymbols-regular.ttf", "seguisym.ttf", "segoeui.ttf", "roboto-regular.ttf"]
            .iter()
            .find_map(|n| files.get(*n))
            .and_then(|p| loaded.get(p).copied().or_else(|| fs.load_file(p).ok()));
        Ok(fs)
    }

    fn load_file(&mut self, path: &Path) -> Result<usize, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let data: &'static [u8] = Box::leak(bytes.into_boxed_slice());
        let face = rustybuzz::Face::from_slice(data, 0).ok_or("bad font")?;
        let raster = fontdue::Font::from_bytes(data, fontdue::FontSettings::default()).map_err(|e| e.to_string())?;
        let upem = face.units_per_em() as f32;
        self.fonts.push(Font {
            name: path.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string(),
            face,
            raster,
            units_per_em: upem,
        });
        Ok(self.fonts.len() - 1)
    }

    pub fn font_names(&self) -> Vec<String> {
        self.fonts.iter().map(|f| f.name.clone()).collect()
    }

    pub fn font_name(&self, idx: usize) -> &str {
        &self.fonts[idx].name
    }

    /// Choose a font for a CSS font-family list, weight and style.
    pub fn pick(&self, family: &str, weight: u16, italic: bool) -> usize {
        let f = family.to_ascii_lowercase();
        let kind = if f.contains("mono") || f.contains("courier") || f.contains("consolas") || f.contains("menlo") {
            Kind::Mono
        } else if f.split(',').any(|p| {
            let p = p.trim().trim_matches(|c| c == '"' || c == '\'');
            matches!(p, "serif" | "georgia" | "times" | "times new roman" | "garamond" | "palatino" | "cambria")
        }) {
            Kind::Serif
        } else {
            Kind::Sans
        };
        let bold = weight >= 600;
        for key in [(kind, bold, italic), (kind, bold, false), (kind, false, italic), (kind, false, false), (Kind::Sans, bold, italic), (Kind::Sans, false, false)] {
            if let Some(&i) = self.table.get(&key) {
                return i;
            }
        }
        0
    }

    /// (ascent, descent (positive), line_gap) in pixels.
    pub fn metrics(&self, font: usize, px: f32) -> (f32, f32, f32) {
        match self.fonts[font].raster.horizontal_line_metrics(px) {
            Some(m) => (m.ascent, -m.descent, m.line_gap),
            None => (px * 0.9, px * 0.2, 0.0),
        }
    }

    pub fn shape(&self, font: usize, text: &str, px: f32, letter_spacing: f32) -> Rc<ShapedRun> {
        let key = (font, px.to_bits(), letter_spacing.to_bits(), text.to_string());
        if let Some(r) = self.shape_cache.borrow().get(&key) {
            return r.clone();
        }
        let mut run = self.shape_uncached(font, text, px, letter_spacing);
        if let Some(fb) = self.fallback {
            if fb != font && run.glyphs.iter().any(|g| g.id == 0) {
                let alt = self.shape_uncached(fb, text, px, letter_spacing);
                if alt.glyphs.iter().filter(|g| g.id == 0).count() < run.glyphs.iter().filter(|g| g.id == 0).count() {
                    run = alt;
                }
            }
        }
        let rc = Rc::new(run);
        self.shape_cache.borrow_mut().insert(key, rc.clone());
        rc
    }

    fn shape_uncached(&self, font: usize, text: &str, px: f32, letter_spacing: f32) -> ShapedRun {
        let f = &self.fonts[font];
        let mut buf = rustybuzz::UnicodeBuffer::new();
        buf.push_str(text);
        buf.guess_segment_properties();
        let out = rustybuzz::shape(&f.face, &[], buf);
        let scale = px / f.units_per_em;
        let mut x = 0.0;
        let mut glyphs = Vec::with_capacity(out.len());
        for (info, pos) in out.glyph_infos().iter().zip(out.glyph_positions()) {
            glyphs.push(Glyph {
                id: info.glyph_id as u16,
                x: x + pos.x_offset as f32 * scale,
                y: -(pos.y_offset as f32) * scale,
            });
            x += pos.x_advance as f32 * scale + letter_spacing;
        }
        ShapedRun { font, glyphs, width: x }
    }

    pub fn rasterize(&self, font: usize, glyph: u16, px: f32) -> Rc<(fontdue::Metrics, Vec<u8>)> {
        let key = (font, glyph, px.to_bits());
        if let Some(r) = self.raster_cache.borrow().get(&key) {
            return r.clone();
        }
        let r = Rc::new(self.fonts[font].raster.rasterize_indexed(glyph, px));
        self.raster_cache.borrow_mut().insert(key, r.clone());
        r
    }
}
