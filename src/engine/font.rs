//! Font discovery, text shaping (rustybuzz) and glyph rasterization (fontdue).

use std::sync::Arc;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

/// Bound on each cache; a full cache is emptied and refills with what is on screen.
const SHAPE_CACHE_MAX: usize = 8192;
const RASTER_CACHE_MAX: usize = 4096;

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

/// A parsed face. Loaded once per process and shared by every `FontSystem`.
struct Face {
    shaper: rustybuzz::Face<'static>,
    raster: fontdue::Font,
    units_per_em: f32,
}

fn load_face(path: &Path) -> Result<&'static Face, String> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, &'static Face>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&f) = cache.get(path) {
        return Ok(f);
    }
    let data: &'static [u8] = Box::leak(std::fs::read(path).map_err(|e| e.to_string())?.into_boxed_slice());
    let shaper = rustybuzz::Face::from_slice(data, 0).ok_or("bad font")?;
    let raster = fontdue::Font::from_bytes(data, fontdue::FontSettings::default())?;
    let units_per_em = shaper.units_per_em() as f32;
    let face: &'static Face = Box::leak(Box::new(Face { shaper, raster, units_per_em }));
    cache.insert(path.to_path_buf(), face);
    Ok(face)
}

pub struct Font {
    pub name: String,
    path: PathBuf,
    /// Filled on first use, so unused styles cost nothing.
    face: OnceCell<Option<&'static Face>>,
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
    default: usize,
    shape_cache: RefCell<HashMap<(usize, u32, u32, String), Arc<ShapedRun>>>,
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
            default: 0,
            shape_cache: RefCell::new(HashMap::new()),
            raster_cache: RefCell::new(HashMap::new()),
        };
        let mut loaded: HashMap<PathBuf, usize> = HashMap::new();
        for (kind, bold, italic, names) in CANDIDATES {
            if let Some(path) = names.iter().find_map(|n| files.get(&n.to_ascii_lowercase())) {
                let idx = *loaded.entry(path.clone()).or_insert_with(|| fs.add(path));
                fs.table.insert((*kind, *bold, *italic), idx);
            }
        }
        // The default face must work: it stands in for any face that fails to load.
        let preferred = fs.table.get(&(Kind::Sans, false, false)).map(|&i| fs.fonts[i].path.clone());
        let base = preferred.iter().chain(files.values()).find(|p| load_face(p).is_ok()).cloned();
        let Some(base) = base else {
            return Err("no usable fonts found; set EMBER_FONT_DIR to a directory containing .ttf files".into());
        };
        let idx = *loaded.entry(base.clone()).or_insert_with(|| fs.add(&base));
        fs.table.insert((Kind::Sans, false, false), idx);
        fs.default = idx;
        // Wide-coverage fallback for missing glyphs.
        fs.fallback = ["dejavusans.ttf", "notosans-regular.ttf", "notosanssymbols-regular.ttf", "seguisym.ttf", "segoeui.ttf", "roboto-regular.ttf"]
            .iter()
            .find_map(|n| files.get(*n))
            .map(|p| *loaded.entry(p.clone()).or_insert_with(|| fs.add(p)));
        Ok(fs)
    }

    fn add(&mut self, path: &Path) -> usize {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string();
        self.fonts.push(Font { name, path: path.to_path_buf(), face: OnceCell::new() });
        self.fonts.len() - 1
    }

    fn face(&self, idx: usize) -> &'static Face {
        let f = &self.fonts[idx];
        match *f.face.get_or_init(|| load_face(&f.path).ok()) {
            Some(face) => face,
            None => self.face(self.default),
        }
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
        match self.face(font).raster.horizontal_line_metrics(px) {
            Some(m) => (m.ascent, -m.descent, m.line_gap),
            None => (px * 0.9, px * 0.2, 0.0),
        }
    }

    pub fn shape(&self, font: usize, text: &str, px: f32, letter_spacing: f32) -> Arc<ShapedRun> {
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
        let rc = Arc::new(run);
        let mut cache = self.shape_cache.borrow_mut();
        if cache.len() >= SHAPE_CACHE_MAX {
            cache.clear();
        }
        cache.insert(key, rc.clone());
        rc
    }

    fn shape_uncached(&self, font: usize, text: &str, px: f32, letter_spacing: f32) -> ShapedRun {
        let f = self.face(font);
        let mut buf = rustybuzz::UnicodeBuffer::new();
        buf.push_str(text);
        buf.guess_segment_properties();
        let out = rustybuzz::shape(&f.shaper, &[], buf);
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
        let r = Rc::new(self.face(font).raster.rasterize_indexed(glyph, px));
        let mut cache = self.raster_cache.borrow_mut();
        if cache.len() >= RASTER_CACHE_MAX {
            cache.clear();
        }
        cache.insert(key, r.clone());
        r
    }
}
