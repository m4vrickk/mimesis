//! The Mimi browser application: chrome (tabs, toolbar, find bar, menu) drawn by the engine's own
//! rasterizer, input handling and background page loading. Platform shells only forward input
//! events and present the pixel buffer, so Windows, Linux and Android share this code.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;

use crate::about::{esc, wrap};
use crate::browser::{self, Browser, Profile};
use crate::css::Color;
use crate::font::FontSystem;
use crate::layout::Rect;
use crate::omnibox::{self, Resolved};
use crate::page::{self, Loaded, RenderOptions, Rendered};
use crate::paint::Canvas;

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default, Debug)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Enter,
    Backspace,
    Delete,
    Escape,
    Tab,
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    F5,
    /// Android system Back.
    Back,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TextKind {
    Address,
    Find,
    Field,
}

/// Snapshot of the focused text field (see `App::text_state`).
#[derive(Clone, Debug)]
pub struct TextState {
    /// Changes whenever a different field gets focus.
    pub epoch: u64,
    pub text: String,
    /// The whole text is selected, so the next typed character replaces it.
    pub select_all: bool,
    pub kind: TextKind,
}

#[derive(Clone, Debug)]
pub enum Input {
    Resize { w: u32, h: u32, scale: f32 },
    Click { x: f32, y: f32, mods: Mods, middle: bool },
    Wheel { dy: f32 },
    Key { key: Key, mods: Mods },
    /// Text typed, or a shortcut letter when `mods.ctrl` is set (always lowercase).
    Char { c: char, mods: Mods },
    Paste(String),
}

// ---------------------------------------------------------------------------
// Background page loading
// ---------------------------------------------------------------------------

enum Source {
    Target(String),
    Html { html: String, url: String },
    /// Deliver an input event to the page's live script context and re-render.
    Event { js: crate::js::JsHandle, kind: EventKind, base: String, log: Vec<String>, url: String, follow: Option<String>, anim: crate::anim::SharedAnim },
    /// Next animation frame of a page without scripts.
    Frame { dom: std::sync::Arc<crate::dom::Dom>, base: String, log: Vec<String>, url: String, anim: crate::anim::SharedAnim },
}

enum EventKind {
    Click { node: usize, x: f32, y: f32 },
    Input { node: usize, op: &'static str, text: String },
    Submit { node: usize },
    /// A timer or animation frame came due.
    Tick,
}

#[derive(Default)]
struct After {
    update: bool,
    prevented: bool,
    nav: Option<String>,
    follow: Option<String>,
    /// New wake-up time for a page that was not re-rendered.
    next_timer: Option<Option<std::time::Instant>>,
}

struct Request {
    tab_id: u64,
    seq: u64,
    source: Source,
    opts: RenderOptions,
    reader: bool,
    user_agent: Option<String>,
    /// Relayout only: reuse what was already downloaded.
    cached: bool,
}

struct Response {
    tab_id: u64,
    seq: u64,
    loaded: Option<Loaded>,
    after: After,
}

fn spawn_worker(rx: Receiver<Request>, tx: Sender<Response>) {
    // layout and paint recurse once per level of nesting: more than the 2 MB default holds
    let worker = thread::Builder::new().name("mimesis-load".into()).stack_size(32 << 20);
    let spawned = worker.spawn(move || {
        let fonts = match FontSystem::load_system() {
            Ok(f) => f,
            Err(_) => return,
        };
        while let Ok(req) = rx.recv() {
            match &req.user_agent {
                Some(ua) => crate::net::set_user_agent(ua),
                None => crate::net::clear_user_agent(),
            }
            crate::net::set_prefer_cache(req.cached);
            let (loaded, after) = match req.source {
                Source::Target(t) => (Some(page::load_target(&t, &fonts, req.opts, req.reader)), After::default()),
                Source::Html { html, url } => (Some(page::load_html(&html, &url, &fonts, req.opts)), After::default()),
                Source::Frame { dom, base, log, url, anim } => {
                    let rendered = page::render_frame(&dom, &base, log, req.opts, &fonts, anim);
                    (Some(Loaded { url, rendered }), After { update: true, ..After::default() })
                }
                Source::Event { js, kind, base, log, url, follow, anim } => {
                    let reply = match &kind {
                        EventKind::Click { node, x, y } => {
                            // a link tap only waits briefly for a cancelling handler
                            let wait = std::time::Duration::from_millis(if follow.is_some() { 350 } else { 2500 });
                            js.event(*node as i64, "click", &format!("{{\"clientX\":{},\"clientY\":{},\"button\":0}}", x, y), wait)
                        }
                        EventKind::Input { node, op, text } => js.input(*node as i64, op, text),
                        EventKind::Submit { node } => js.submit(*node as i64),
                        EventKind::Tick => js.tick(),
                    };
                    match reply {
                        // nothing visible changed: skip layout and only reschedule
                        Some(r) if matches!(kind, EventKind::Tick) && !r.changed && r.nav.is_none() && !crate::anim::lock(&anim).active => {
                            (None, After { update: true, next_timer: Some(r.next_timer), ..After::default() })
                        }
                        // navigating away anyway: rendering the old page again would just waste seconds
                        Some(r) if follow.is_some() && !r.prevented && r.nav.is_none() => (None, After { update: true, prevented: false, nav: None, follow, next_timer: None }),
                        Some(r) => {
                            let nav = r.nav.clone().and_then(|n| url::Url::parse(&base).ok().and_then(|b| b.join(&n).ok()).map(|u| u.to_string()));
                            let after = After { update: true, prevented: r.prevented, nav, follow, next_timer: None };
                            let rendered = page::render_update(r, &base, log, js, req.opts, &fonts, anim);
                            (Some(Loaded { url, rendered }), after)
                        }
                        // the script thread is gone: behave as if the page had no scripts
                        None => (None, After { update: true, prevented: false, nav: None, follow, next_timer: None }),
                    }
                }
            };
            crate::storage::flush();
            if tx.send(Response { tab_id: req.tab_id, seq: req.seq, loaded, after }).is_err() {
                break;
            }
        }
    });
    spawned.expect("page loading thread");
}

/// Would opening this address, as `go` reads it, show a file from disk?
fn opens_local_file(href: &str) -> bool {
    let target = match omnibox::resolve(href) {
        Resolved::Url(u) | Resolved::Search { url: u, .. } => u,
        Resolved::Calc(_) | Resolved::Convert(_) => return false,
    };
    let target = target.strip_prefix("view-source:").unwrap_or(&target);
    url::Url::parse(target).is_ok_and(|u| u.scheme() == "file")
}

struct PageView {
    /// `RefCell`: painting a new band of the page happens while drawing a frame.
    rendered: RefCell<Rendered>,
    /// Site zoom this was laid out at.
    zoom: f32,
}

// ---------------------------------------------------------------------------
// Shortcut icons
// ---------------------------------------------------------------------------

/// Where a site keeps its icon by convention.
fn favicon_url(page: &str) -> Option<url::Url> {
    let u = url::Url::parse(page).ok()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    u.join("/favicon.ico").ok()
}

/// Sharpest first: the home screen icon is far larger than the classic favicon.
fn download_icon(favicon: &url::Url) -> Option<String> {
    let large = favicon.join("/apple-touch-icon.png").ok()?;
    [&large, favicon].into_iter().find_map(|u| crate::net::fetch(u).ok().and_then(|r| icon_data_url(&r.bytes)))
}

/// A small PNG `data:` address for a downloaded icon, or `None` if it is not an image.
fn icon_data_url(bytes: &[u8]) -> Option<String> {
    let img = page::decode_image(bytes)?;
    let rgba = image::RgbaImage::from_raw(img.w, img.h, img.rgba.clone())?;
    // smooth resampling: the engine's own scaling looks blocky on tiny icons
    let small = image::imageops::resize(&rgba, 96, 96, image::imageops::FilterType::CatmullRom);
    let mut png = std::io::Cursor::new(Vec::new());
    small.write_to(&mut png, image::ImageFormat::Png).ok()?;
    let encoded: String = png.into_inner().iter().map(|b| format!("%{b:02X}")).collect();
    Some(format!("data:image/png,{encoded}"))
}

// ---------------------------------------------------------------------------
// Theme
// ---------------------------------------------------------------------------

/// how long menus and the tab switcher take to fade in: noticeable, never in the way
const OVERLAY_FADE: f32 = 0.16;

/// Blend `dst` toward `base` inside `r`: `t` = 1 keeps `dst`, 0 shows `base`.
fn mix_region(dst: &mut Canvas, base: &Canvas, r: Rect, t: f32) {
    let (x0, x1) = (r.x.floor().max(0.0) as usize, (r.x + r.w).ceil().min(dst.w as f32) as usize);
    let (y0, y1) = (r.y.floor().max(0.0) as usize, (r.y + r.h).ceil().min(dst.h as f32) as usize);
    for y in y0..y1 {
        let row = (y * dst.w as usize + x0) * 4..(y * dst.w as usize + x1) * 4;
        for (d, b) in dst.data[row.clone()].iter_mut().zip(&base.data[row]) {
            *d = (*b as f32 + (*d as f32 - *b as f32) * t).round() as u8;
        }
    }
}

const BG: Color = Color { r: 18, g: 18, b: 18, a: 255 };
const TOOLBAR: Color = Color { r: 31, g: 31, b: 31, a: 255 };
const TEXT: Color = Color { r: 232, g: 232, b: 232, a: 255 };
const MUTED: Color = Color { r: 154, g: 154, b: 154, a: 255 };
/// the light gray accent: loading bar, focus rings, starred/active icons, primary buttons
const ACCENT: Color = Color { r: 208, g: 208, b: 208, a: 255 };
const FIELD: Color = Color { r: 45, g: 45, b: 45, a: 255 };
const FIELD_HI: Color = Color { r: 61, g: 61, b: 61, a: 255 };
const SURFACE: Color = Color { r: 38, g: 38, b: 38, a: 255 };
const SEL: Color = Color { r: 85, g: 85, b: 85, a: 255 };
const WHITE: Color = Color { r: 255, g: 255, b: 255, a: 255 };
const BORDER: Color = Color { r: 68, g: 68, b: 68, a: 255 };
const FIND_HIT: Color = Color { r: 128, g: 128, b: 128, a: 90 };
const FIND_CUR: Color = Color { r: 80, g: 80, b: 80, a: 150 };

struct FindState {
    query: String,
    matches: Vec<Rect>,
    cur: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Page,
    Address,
    Find,
    /// A text field inside the page (`App::field`).
    Field,
}

/// Chrome's zoom levels.
const ZOOM_LEVELS: &[f32] = &[0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

#[derive(Clone, Copy)]
enum Row {
    /// Back, forward, bookmark, reload.
    Nav,
    Sep,
    Zoom,
    /// Label and desktop shortcut hint.
    Item(&'static str, &'static str),
}

const MENU: &[Row] = &[
    Row::Nav,
    Row::Sep,
    Row::Item("New tab", "Ctrl+T"),
    Row::Item("Reopen closed tab", "Ctrl+Shift+T"),
    Row::Item("Close duplicate tabs", ""),
    Row::Sep,
    Row::Item("History", "Ctrl+H"),
    Row::Item("Bookmarks", "Ctrl+B"),
    Row::Item("Recent tabs", ""),
    Row::Sep,
    Row::Zoom,
    Row::Item("Find in page", "Ctrl+F"),
    Row::Item("Reader mode", ""),
    Row::Sep,
    Row::Item("Settings", ""),
    Row::Item("About Mimi", ""),
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kk {
    Ch(char),
    Shift,
    Back,
    Sym,
    Space,
    Go,
    Gap,
}

pub struct App {
    pub browser: Browser,
    profile: Profile,
    fonts: FontSystem,
    tx: Sender<Request>,
    rx: Receiver<Response>,
    /// Shortcut icons by icon address; `None` while downloading or if the site has none.
    icons: HashMap<String, Option<String>>,
    icons_pending: usize,
    icon_tx: Sender<(String, Option<String>)>,
    icon_rx: Receiver<(String, Option<String>)>,
    pages: HashMap<u64, PageView>,
    /// Most recently used tab ids, newest first (older pages are discarded to save memory).
    mru: Vec<u64>,
    pending: HashMap<u64, u64>,
    /// False while the app is in the background: page timers pause.
    visible: bool,
    seq: u64,
    pub w: u32,
    pub h: u32,
    scale: f32,
    focus: Focus,
    addr: String,
    /// The whole address text is selected: the next typed character replaces it.
    addr_sel: bool,
    sugg: Vec<(String, String)>,
    sugg_sel: Option<usize>,
    find: Option<FindState>,
    menu_open: bool,
    tabs_open: bool,
    tabs_scroll: f32,
    /// Scale and focus point applied to the old picture while a zoom is in progress.
    preview: Option<(f32, f32, f32)>,
    pinch_target: Option<f32>,
    /// Tab and height on screen to hold still when its relayout arrives.
    zoom_anchor: Option<(u64, f32)>,
    /// System bars (device px): status bar on top, navigation bar at the bottom.
    inset_top: f32,
    inset_bottom: f32,
    kb_shift: bool,
    kb_sym: bool,
    field: Option<usize>,
    /// Mirror of the focused page field's text (the page's own value lags one re-render behind).
    field_text: String,
    /// The OS keyboard (Gboard etc.) is used, so the built-in drawn keyboard stays hidden.
    native_ime: bool,
    anim_t0: std::time::Instant,
    /// when the menu / tab switcher started fading in (set by the first frame that draws them)
    menu_anim: std::cell::Cell<Option<std::time::Instant>>,
    tabs_anim: std::cell::Cell<Option<std::time::Instant>>,
    focus_epoch: u64,
    focus_sig: (u8, Option<usize>, u64),
    last_size_requested: (u32, u32),
}

impl App {
    pub fn new(data_dir: Option<PathBuf>, profile_name: &str, w: u32, h: u32, scale: f32) -> App {
        let base = data_dir.unwrap_or_else(browser::default_data_dir);
        let profile = Profile::open(&base, profile_name);
        let browser = profile.load();
        // Unit tests run in parallel and must not swap the process-wide store under each other.
        #[cfg(not(test))]
        crate::storage::init(&profile.dir);
        let (req_tx, req_rx) = channel();
        let (resp_tx, resp_rx) = channel();
        spawn_worker(req_rx, resp_tx);
        let fonts = FontSystem::load_system().expect("no fonts available");
        let (icon_tx, icon_rx) = channel();
        let mut app = App { icons: HashMap::new(), icons_pending: 0, icon_tx, icon_rx, browser, profile, fonts, tx: req_tx, rx: resp_rx, pages: HashMap::new(), mru: vec![], pending: HashMap::new(), visible: true, seq: 0, w, h, scale: scale.max(0.5), focus: Focus::Page, addr: String::new(), addr_sel: false, sugg: vec![], sugg_sel: None, find: None, menu_open: false, tabs_open: false, tabs_scroll: 0.0, preview: None, pinch_target: None, zoom_anchor: None, inset_top: 0.0, inset_bottom: 0.0, kb_shift: false, kb_sym: false, field: None, field_text: String::new(), native_ime: false, anim_t0: std::time::Instant::now(), menu_anim: Default::default(), tabs_anim: Default::default(), focus_epoch: 0, focus_sig: (0, None, 0), last_size_requested: (0, 0) };
        app.load_active();
        app
    }

    pub fn busy(&self) -> bool {
        !self.pending.is_empty() || self.icons_pending > 0 || self.overlay_fading()
    }

    /// A menu or the tab switcher is still fading in, so frames must keep coming.
    fn overlay_fading(&self) -> bool {
        let fading = |open: bool, t: &std::cell::Cell<Option<std::time::Instant>>| open && t.get().is_some_and(|t| t.elapsed().as_secs_f32() < OVERLAY_FADE);
        fading(self.menu_open, &self.menu_anim) || fading(self.tabs_open, &self.tabs_anim)
    }

    /// 0..1 progress of an overlay's fade-in (eased out); starts the clock on the first drawn frame.
    fn overlay_progress(&self, open: bool, t: &std::cell::Cell<Option<std::time::Instant>>) -> f32 {
        if !open {
            t.set(None);
            return 1.0;
        }
        let t0 = t.get().unwrap_or_else(|| {
            let now = std::time::Instant::now();
            t.set(Some(now));
            now
        });
        let x = (t0.elapsed().as_secs_f32() / OVERLAY_FADE).min(1.0);
        1.0 - (1.0 - x).powi(3)
    }

    // ---- geometry (all in device pixels) ----

    fn s(&self) -> f32 {
        self.scale
    }
    /// System bar sizes in device pixels (top status bar, bottom navigation bar).
    pub fn set_insets(&mut self, top: f32, bottom: f32) {
        self.inset_top = top.max(0.0);
        self.inset_bottom = bottom.max(0.0);
    }

    /// `https://www.example.com/a/b?q=1` -> `example.com/a/b`; anything else unchanged.
    /// Nearest-neighbour zoom of the visible page around a point, for instant zoom feedback.
    fn blit_scaled(c: &mut Canvas, src: &Canvas, area: Rect, src_top: f32, (k, ax, ay): (f32, f32, f32), bg: Color) {
        let fill = [bg.r, bg.g, bg.b, 255];
        let cols: Vec<i64> = (0..c.w).map(|x| (ax + (x as f32 - ax) / k).floor() as i64).collect();
        for y in 0..(area.h as u32).min(c.h.saturating_sub(area.y as u32)) {
            let sy = (src_top + ay + (y as f32 - ay) / k).floor() as i64;
            let row = (y + area.y as u32) as usize * c.w as usize;
            for (x, &sx) in cols.iter().enumerate() {
                let d = (row + x) * 4;
                if sx >= 0 && sx < src.w as i64 && sy >= 0 && sy < src.h as i64 {
                    let o = (sy as usize * src.w as usize + sx as usize) * 4;
                    c.data[d..d + 4].copy_from_slice(&src.data[o..o + 4]);
                } else {
                    c.data[d..d + 4].copy_from_slice(&fill);
                }
            }
        }
    }
    fn friendly_addr(url: &str) -> String {
        let Some(rest) = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")) else { return url.to_string() };
        let rest = rest.strip_prefix("www.").unwrap_or(rest);
        let rest = rest.split(['?', '#']).next().unwrap_or(rest).trim_end_matches('/');
        let mut out: String = rest.chars().take(60).collect();
        if rest.chars().count() > 60 {
            out.push('…');
        }
        out
    }

    fn kb_visible(&self) -> bool {
        self.mobile() && !self.native_ime && self.focus != Focus::Page
    }

    /// Use the platform's own keyboard through the shell instead of drawing one.
    pub fn set_native_ime(&mut self, on: bool) {
        self.native_ime = on;
    }

    /// Whether the Back key would do something inside the app (otherwise the OS may close it).
    pub fn can_go_back(&self) -> bool {
        self.menu_open || self.tabs_open || self.focus != Focus::Page || self.browser.tab().can_back()
    }

    /// The text field that currently has focus, for a shell that mirrors it into the OS input method.
    pub fn text_state(&mut self) -> Option<TextState> {
        let (text, select_all, kind, tag) = match self.focus {
            Focus::Address => (self.addr.clone(), self.addr_sel, TextKind::Address, 1u8),
            Focus::Find => (self.find.as_ref().map(|f| f.query.clone()).unwrap_or_default(), false, TextKind::Find, 2),
            Focus::Field => (self.field_text.clone(), false, TextKind::Field, 3),
            Focus::Page => return None,
        };
        let sig = (tag, self.field, self.browser.tab().id);
        if sig != self.focus_sig {
            self.focus_sig = sig;
            self.focus_epoch += 1;
        }
        Some(TextState { epoch: self.focus_epoch, text, select_all, kind })
    }

    /// The OS input method changed the whole text of the focused field (typing, swipe, autocorrect, voice, paste).
    pub fn set_text(&mut self, text: &str) {
        let text = text.replace(['\n', '\r'], " ");
        match self.focus {
            Focus::Address => {
                self.addr = text;
                self.addr_sel = false;
                self.update_suggestions();
            }
            Focus::Find => {
                if let Some(f) = self.find.as_mut() {
                    f.query = text;
                }
                self.refresh_find();
                self.find_step(0);
            }
            Focus::Field => {
                self.field_text = text.clone();
                if let Some(n) = self.field {
                    self.send_event(EventKind::Input { node: n, op: "set", text }, None);
                }
            }
            Focus::Page => {}
        }
    }
    fn kb_row_h(&self) -> f32 {
        50.0 * self.s()
    }
    fn kb_h(&self) -> f32 {
        5.0 * self.kb_row_h() + 10.0 * self.s() + self.inset_bottom
    }
    fn kb_top(&self) -> f32 {
        self.h as f32 - self.kb_h()
    }
    /// Key rows as (kind, weight); built per layer (letters / symbols).
    fn kb_rows(&self) -> Vec<Vec<(Kk, f32)>> {
        let ch = |s: &str| -> Vec<(Kk, f32)> { s.chars().map(|c| (Kk::Ch(c), 1.0)).collect() };
        let mut r = vec![ch("1234567890")];
        if self.kb_sym {
            r.push(ch("@#$%&-_+()"));
            r.push(ch("!'\":;/?=~*"));
            let mut r3 = vec![(Kk::Ch(','), 1.0)];
            r3.extend(ch("<>[]{}|"));
            r3.push((Kk::Back, 1.5));
            r.push(r3);
        } else {
            r.push(ch("qwertyuiop"));
            let mut r2 = vec![(Kk::Gap, 0.5)];
            r2.extend(ch("asdfghjkl"));
            r2.push((Kk::Gap, 0.5));
            r.push(r2);
            let mut r3 = vec![(Kk::Shift, 1.5)];
            r3.extend(ch("zxcvbnm"));
            r3.push((Kk::Back, 1.5));
            r.push(r3);
        }
        r.push(vec![(Kk::Sym, 1.5), (Kk::Ch('/'), 1.0), (Kk::Space, 4.0), (Kk::Ch('.'), 1.0), (Kk::Go, 1.8)]);
        r
    }
    fn kb_keys(&self) -> Vec<(Rect, Kk)> {
        let s = self.s();
        let (pad, gap) = (4.0 * s, 5.0 * s);
        let mut out = vec![];
        for (ri, row) in self.kb_rows().iter().enumerate() {
            let n = row.len() as f32;
            let total: f32 = row.iter().map(|k| k.1).sum();
            let unit = (self.w as f32 - 2.0 * pad - gap * (n - 1.0)) / total;
            let y = self.kb_top() + 5.0 * s + ri as f32 * self.kb_row_h();
            let mut x = pad;
            for (k, wt) in row {
                let w = unit * wt;
                if *k != Kk::Gap {
                    out.push((Rect { x, y, w, h: self.kb_row_h() - gap }, *k));
                }
                x += w + gap;
            }
        }
        out
    }
    fn kb_press(&mut self, k: Kk) {
        let none = Mods::default();
        match k {
            Kk::Ch(c) => {
                let c = if self.kb_shift && !self.kb_sym { c.to_ascii_uppercase() } else { c };
                self.chr(c, none);
                self.kb_shift = false;
            }
            Kk::Space => {
                self.chr(' ', none);
            }
            Kk::Back => {
                self.key(Key::Backspace, none);
            }
            Kk::Go => {
                self.key(Key::Enter, none);
            }
            Kk::Shift => self.kb_shift = !self.kb_shift,
            Kk::Sym => self.kb_sym = !self.kb_sym,
            Kk::Gap => {}
        }
    }

    /// Phone-sized window: one toolbar row, tab switcher instead of a tab strip.
    fn mobile(&self) -> bool {
        self.w as f32 / self.s() < 720.0
    }
    /// An on-screen keyboard is wanted (address or find field focused).
    pub fn wants_text(&self) -> bool {
        self.focus != Focus::Page
    }
    fn tab_h(&self) -> f32 {
        if self.mobile() { self.inset_top } else { 36.0 * self.s() }
    }
    fn bar_h(&self) -> f32 {
        if self.mobile() { 60.0 * self.s() } else { 46.0 * self.s() }
    }
    fn item_h(&self) -> f32 {
        if self.mobile() { 42.0 * self.s() } else { 34.0 * self.s() }
    }
    fn tabs_btn_rect(&self) -> Rect {
        let s = self.s();
        let m = self.menu_btn_rect();
        Rect { x: m.x - 42.0 * s, y: m.y, w: 40.0 * s, h: m.h }
    }
    fn card_rect(&self, i: usize) -> Rect {
        let s = self.s();
        let w = (self.w as f32 - 36.0 * s) / 2.0;
        Rect { x: 12.0 * s + (i % 2) as f32 * (w + 12.0 * s), y: self.content_top() + 64.0 * s + (i / 2) as f32 * 192.0 * s - self.tabs_scroll, w, h: 180.0 * s }
    }
    fn card_close_rect(&self, i: usize) -> Rect {
        let c = self.card_rect(i);
        let s = self.s();
        Rect { x: c.right() - 40.0 * s, y: c.y + 2.0 * s, w: 38.0 * s, h: 38.0 * s }
    }
    fn new_tab_btn_rect(&self) -> Rect {
        let s = self.s();
        Rect { x: self.w as f32 - 12.0 * s - 110.0 * s, y: self.content_top() + 10.0 * s, w: 110.0 * s, h: 44.0 * s }
    }
    fn find_h(&self) -> f32 {
        if self.find.is_some() { 36.0 * self.s() } else { 0.0 }
    }
    fn content_top(&self) -> f32 {
        self.tab_h() + self.bar_h() + self.find_h()
    }
    fn viewport_h(&self) -> f32 {
        (self.h as f32 - self.content_top() - if self.mobile() { self.inset_bottom } else { 0.0 }).max(1.0)
    }

    fn tab_rects(&self) -> Vec<Rect> {
        let n = self.browser.tabs.len().max(1) as f32;
        let s = self.s();
        let avail = self.w as f32 - 44.0 * s - 6.0 * s;
        let tw = (avail / n).clamp(72.0 * s, 220.0 * s);
        (0..self.browser.tabs.len()).map(|i| Rect { x: 6.0 * s + i as f32 * tw, y: 5.0 * s, w: tw - 2.0 * s, h: self.tab_h() - 5.0 * s }).collect()
    }
    fn tab_close_rect(&self, t: Rect) -> Rect {
        let s = self.s();
        Rect { x: t.right() - 24.0 * s, y: t.y + (t.h - 18.0 * s) / 2.0, w: 18.0 * s, h: 18.0 * s }
    }
    fn newtab_rect(&self) -> Rect {
        let s = self.s();
        let end = self.tab_rects().last().map_or(6.0 * s, |r| r.right() + 2.0 * s);
        Rect { x: end, y: 7.0 * s, w: 30.0 * s, h: 26.0 * s }
    }
    fn btn(&self, i: usize) -> Rect {
        let s = self.s();
        Rect { x: 8.0 * s + i as f32 * 38.0 * s, y: self.tab_h() + 5.0 * s, w: 34.0 * s, h: 34.0 * s }
    }
    fn home_rect(&self) -> Rect {
        let s = self.s();
        Rect { x: 6.0 * s, y: self.tab_h() + (self.bar_h() - 40.0 * s) / 2.0, w: 38.0 * s, h: 40.0 * s }
    }
    fn addr_rect(&self) -> Rect {
        let s = self.s();
        if self.mobile() {
            let x = self.home_rect().right() + 4.0 * s;
            let right = self.w as f32 - 8.0 * s - 38.0 * s - 42.0 * s - 6.0 * s;
            return Rect { x, y: self.tab_h() + (self.bar_h() - 44.0 * s) / 2.0, w: (right - x).max(40.0), h: 44.0 * s };
        }
        let x = 8.0 * s + 3.0 * 38.0 * s + 4.0 * s;
        let right = self.w as f32 - 8.0 * s - 76.0 * s;
        Rect { x, y: self.tab_h() + 6.0 * s, w: (right - x).max(40.0), h: 32.0 * s }
    }
    fn star_rect(&self) -> Rect {
        let s = self.s();
        if self.mobile() {
            return Rect { x: -100.0, y: -100.0, w: 0.0, h: 0.0 };
        }
        Rect { x: self.w as f32 - 8.0 * s - 72.0 * s, y: self.tab_h() + 5.0 * s, w: 34.0 * s, h: 34.0 * s }
    }
    fn menu_btn_rect(&self) -> Rect {
        let s = self.s();
        if self.mobile() {
            return Rect { x: self.w as f32 - 8.0 * s - 38.0 * s, y: self.tab_h() + (self.bar_h() - 40.0 * s) / 2.0, w: 38.0 * s, h: 40.0 * s };
        }
        Rect { x: self.w as f32 - 8.0 * s - 34.0 * s, y: self.tab_h() + 5.0 * s, w: 34.0 * s, h: 34.0 * s }
    }
    fn row_h(&self, row: Row) -> f32 {
        match row {
            Row::Sep => 9.0 * self.s(),
            Row::Nav => 48.0 * self.s(),
            _ => self.item_h(),
        }
    }
    fn menu_rect(&self) -> Rect {
        let s = self.s();
        let w = (280.0 * s).min(self.w as f32 - 16.0 * s);
        let h = MENU.iter().map(|&r| self.row_h(r)).sum::<f32>() + 12.0 * s;
        Rect { x: (self.w as f32 - w - 8.0 * s).max(0.0), y: self.tab_h() + self.bar_h() - 2.0 * s, w, h }
    }
    fn menu_row_rect(&self, i: usize) -> Rect {
        let m = self.menu_rect();
        let y = m.y + 6.0 * self.s() + MENU[..i].iter().map(|&r| self.row_h(r)).sum::<f32>();
        Rect { x: m.x, y, w: m.w, h: self.row_h(MENU[i]) }
    }
    fn nav_rect(&self, row: Rect, i: usize) -> Rect {
        Rect { x: row.x + row.w / 4.0 * i as f32, y: row.y, w: row.w / 4.0, h: row.h }
    }
    /// The minus, percentage (reset) and plus buttons of the zoom row.
    fn zoom_rects(&self, row: Rect) -> [Rect; 3] {
        let s = self.s();
        let at = |from_right: f32, w: f32| Rect { x: row.right() - from_right * s, y: row.y, w: w * s, h: row.h };
        [at(152.0, 44.0), at(108.0, 60.0), at(48.0, 44.0)]
    }
    fn zoom_chip_rect(&self) -> Option<Rect> {
        if self.focus == Focus::Address || (self.current_zoom() - 1.0).abs() < 0.001 {
            return None;
        }
        let (a, s) = (self.addr_rect(), self.s());
        Some(Rect { x: a.right() - 56.0 * s, y: a.y + (a.h - 24.0 * s) / 2.0, w: 50.0 * s, h: 24.0 * s })
    }
    fn sugg_rect(&self, i: usize) -> Rect {
        let a = self.addr_rect();
        let s = self.s();
        Rect { x: a.x, y: a.bottom() + 4.0 * s + i as f32 * 34.0 * s, w: a.w.max(280.0 * s), h: 34.0 * s }
    }

    fn inside(r: Rect, x: f32, y: f32) -> bool {
        x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
    }

    // ---- loading ----

    fn site_for(&self, url: &str) -> browser::SiteSettings {
        self.browser.site(&Self::site_key(url))
    }

    /// Pages without a host (files, `about:`) share one entry.
    fn site_key(url: &str) -> String {
        let host = browser::host_of(url);
        if host.is_empty() { "local".to_string() } else { host }
    }

    fn internal_html(&self, url: &str) -> Option<String> {
        let b = &self.browser;
        match url {
            "about:newtab" | "about:home" | "about:welcome" => {
                let mut tiles = String::new();
                for (url, name) in self.shortcuts() {
                    let letter = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?').to_uppercase().to_string();
                    let icon = favicon_url(&url).and_then(|u| self.icons.get(u.as_str()).cloned().flatten());
                    let face = match icon {
                        Some(src) => format!("<div class=\"ic pic\"><img src=\"{src}\" width=28 height=28></div>"),
                        None => format!("<div class=ic>{}</div>", esc(&letter)),
                    };
                    tiles.push_str(&format!("<a class=tile href=\"{u}\">{face}<div class=nm>{n}</div></a>", u = esc(&url), n = esc(&name.chars().take(14).collect::<String>())));
                }
                let shortcuts = if tiles.is_empty() { "<p class=hint>Sites you visit and bookmark show up here.</p>".to_string() } else { format!("<div class=grid>{}</div>", tiles) };
                Some(format!("<!doctype html><html><head><title>New tab</title><style>body{{font-family:sans-serif;margin:0;background:#121212;color:#e8e8e8}}main{{max-width:520px;margin:0 auto;padding:48px 16px 24px;text-align:center}}.logo{{font-size:54px;font-weight:bold;color:#e8e8e8;margin:36px 0 4px}}.search{{display:block;margin:24px 0 32px;padding:16px 22px;border-radius:28px;background:#2d2d2d;color:#9a9a9a;text-align:left;text-decoration:none}}.grid{{display:flex;flex-wrap:wrap;justify-content:center}}.tile{{display:block;width:25%;box-sizing:border-box;padding:8px 2px;text-decoration:none;color:#e8e8e8}}.ic{{width:56px;height:56px;line-height:56px;margin:0 auto 8px;border-radius:28px;background:#2d2d2d;font-size:24px;font-weight:bold;color:#e8e8e8}}.pic{{background:#e8e8e8}}.pic img{{display:block;margin:0 auto;padding-top:14px}}.nm{{font-size:12px;color:#9a9a9a}}.hint{{color:#9a9a9a}}h2{{font-size:14px;color:#9a9a9a;text-align:left;margin:0 0 10px}}</style></head><body><main><div class=logo>Mimi</div><a class=search href=\"mimi:focus-address\">Search or type URL</a>{}</main></body></html>", shortcuts))
            }
            "about:settings" => Some(self.settings_html()),
            "about:bookmarks" => {
                let mut body = String::new();
                if b.bookmarks.is_empty() {
                    body.push_str("<div class=box>No bookmarks yet. Press the star in the toolbar (Ctrl+D).</div>");
                }
                for bm in &b.bookmarks {
                    let tags = bm.tags.iter().map(|t| format!("<span class='pill planned'>{}</span> ", esc(t))).collect::<String>();
                    body.push_str(&format!("<div class=box><a href=\"{u}\">{t}</a><br><small style='color:#8a8a8a'>{u}</small> {tags}</div>", u = esc(&bm.url), t = esc(if bm.title.is_empty() { &bm.url } else { &bm.title }), tags = tags));
                }
                Some(wrap("Bookmarks", &format!("{} saved", b.bookmarks.len()), &body))
            }
            "about:history" => {
                let mut body = String::new();
                for e in b.search_history("", 200) {
                    body.push_str(&format!("<div class=box><a href=\"{u}\">{t}</a><br><small style='color:#8a8a8a'>{u} &middot; {v} visit(s)</small></div>", u = esc(&e.url), t = esc(if e.title.is_empty() { &e.url } else { &e.title }), v = e.visits));
                }
                if body.is_empty() {
                    body.push_str("<div class=box>Nothing here yet.</div>");
                }
                Some(wrap("History", "Most recent first", &body))
            }
            "about:sessionrestore" => {
                let mut body = String::from("<h2>Open tabs</h2>");
                for t in &b.tabs {
                    body.push_str(&format!("<div class=box><a href=\"{u}\">{t}</a></div>", u = esc(t.url()), t = esc(&t.display_title())));
                }
                body.push_str("<h2>Recently closed</h2>");
                if b.closed.is_empty() {
                    body.push_str("<div class=box>No recently closed tabs.</div>");
                }
                for (i, c) in b.closed.iter().enumerate().rev() {
                    let u = c.history.get(c.index).cloned().unwrap_or_default();
                    body.push_str(&format!("<div class=box><a href=\"mimi:reopen/{i}\">{t}</a><br><small style='color:#8a8a8a'>{u}</small></div>", i = i, t = esc(if c.title.is_empty() { &u } else { &c.title }), u = esc(&u)));
                }
                body.push_str(&format!("<h2>Export (Markdown)</h2><pre>{}</pre>", esc(&b.export_tabs_markdown())));
                Some(wrap("Session", "Open tabs, recently closed tabs and an export of this session.", &body))
            }
            "about:permissions" | "about:site-data" => {
                let mut body = String::new();
                for (host, s) in &b.sites {
                    let perms: Vec<String> = s.permissions.iter().map(|(k, v)| format!("{}: {}", esc(k), if *v { "allowed" } else { "blocked" })).collect();
                    body.push_str(&format!("<div class=box><b>{}</b><br>zoom {:.0}% &middot; reader {} &middot; {}</div>", esc(host), s.zoom * 100.0, if s.reader { "on" } else { "off" }, if perms.is_empty() { "no permissions set".to_string() } else { perms.join(", ") }));
                }
                if body.is_empty() {
                    body.push_str("<div class=box>No per-site settings yet. Zoom a page with Ctrl +/- to create one.</div>");
                }
                body.push_str("<div class=box><a href=\"mimi:clear-site-data\">Clear all cookies and site storage</a></div>");
                Some(wrap("Per-site settings", "Zoom, reader mode and permissions remembered for each site.", &body))
            }
            "about:profiles" => {
                let base = self.profile.dir.parent().and_then(|p| p.parent()).map(|p| p.to_path_buf()).unwrap_or_default();
                let list: String = Profile::list(&base).iter().map(|n| format!("<div class=box>{}{}</div>", esc(n), if *n == self.profile.name { " (current)" } else { "" })).collect();
                Some(wrap("Profiles", "Each profile has its own tabs, bookmarks, history and site settings. Start with <code>mimi --profile NAME</code>.", &list))
            }
            _ => None,
        }
    }

    /// New tab shortcuts: bookmarks, then recent history, then well-known sites.
    fn shortcuts(&self) -> Vec<(String, String)> {
        let b = &self.browser;
        let mut list: Vec<(String, String)> = vec![];
        let mut add = |url: &str, title: &str| {
            if list.len() >= 12 || list.iter().any(|(u, _)| browser::host_of(u) == browser::host_of(url)) || url.starts_with("about:") || title.starts_with("This page can't") {
                return;
            }
            let name = if title.is_empty() { browser::host_of(url) } else { title.to_string() };
            list.push((url.to_string(), name));
        };
        for bm in &b.bookmarks {
            add(&bm.url, &bm.title);
        }
        for e in b.search_history("", 40) {
            add(&e.url, &e.title);
        }
        for (u, n) in [("https://m.youtube.com", "YouTube"), ("https://en.wikipedia.org", "Wikipedia"), ("https://github.com", "GitHub"), ("https://duckduckgo.com", "DuckDuckGo"), ("https://www.reddit.com", "Reddit"), ("https://news.ycombinator.com", "Hacker News"), ("https://www.bbc.com", "BBC"), ("https://www.google.com", "Google")] {
            add(u, n);
        }
        list
    }

    /// Download missing shortcut icons in the background; letters show until they arrive.
    fn fetch_icons(&mut self) {
        // unit tests stay off the network
        if cfg!(test) {
            return;
        }
        for (page, _) in self.shortcuts() {
            let Some(icon) = favicon_url(&page) else { continue };
            let key = icon.to_string();
            if self.icons.contains_key(&key) {
                continue;
            }
            self.icons.insert(key.clone(), None);
            self.icons_pending += 1;
            let tx = self.icon_tx.clone();
            thread::spawn(move || {
                let data = download_icon(&icon);
                let _ = tx.send((key, data));
            });
        }
    }

    /// Chrome-like settings: grouped rows on cards.
    fn settings_html(&self) -> String {
        let row = |href: &str, title: &str, note: &str| format!("<a class=row href=\"{href}\"><div>{}</div><div class=note>{}</div></a>", esc(title), esc(note));
        let engines: String = omnibox::PROVIDERS.iter().map(|p| row(&format!("mimi:settings/search/{}", p.keyword), p.name, if p.keyword == self.browser.search { "\u{2713} Selected" } else { "" })).collect();
        let basics = [row("about:bookmarks", "Bookmarks", &format!("{} saved", self.browser.bookmarks.len())), row("about:history", "History", "Pages you visited"), row("about:sessionrestore", "Recent tabs", "Open and recently closed")].concat();
        let privacy = [row("mimi:settings/clear-history", "Clear browsing history", &format!("{} entries", self.browser.history.len())), row("mimi:clear-site-data", "Clear cookies and site data", "Signs you out of sites"), row("about:site-data", "Site settings", "Zoom, reader mode, permissions")].concat();
        let about = [row("about:version", "About Mimi", env!("CARGO_PKG_VERSION")), row("about:license", "License", "")].concat();
        format!("<!doctype html><html><head><title>Settings</title><style>body{{font-family:sans-serif;margin:0;background:#121212;color:#e8e8e8}}main{{max-width:600px;margin:0 auto;padding:20px 12px}}h1{{font-size:24px;margin:0 4px 8px}}h2{{font-size:13px;color:#bdbdbd;margin:20px 4px 8px}}.card{{background:#1f1f1f;border-radius:14px;padding:4px 0}}.row{{display:block;padding:12px 16px;color:#e8e8e8;text-decoration:none;font-size:16px}}.note{{font-size:12px;color:#9a9a9a}}</style></head><body><main><h1>Settings</h1><h2>Search engine</h2><div class=card>{engines}</div><h2>Basics</h2><div class=card>{basics}</div><h2>Privacy and security</h2><div class=card>{privacy}</div><h2>About</h2><div class=card>{about}</div></main></body></html>")
    }

    fn page_opts(&self, url: &str) -> RenderOptions {
        let site = self.site_for(url);
        RenderOptions { width: self.w.max(64), height: self.viewport_h() as u32, full_page: true, windowed: true, dump_layout: false, dump_dom: false, zoom: self.scale * site.zoom, site_zoom: site.zoom, scroll: 0 }
    }

    fn load_active(&mut self) {
        self.preview = None;
        self.zoom_anchor = None;
        self.load(false);
    }

    fn load(&mut self, cached: bool) {
        let tab = self.browser.tab().clone();
        let url = tab.url().to_string();
        self.addr = if url == browser::START_PAGE { String::new() } else { url.clone() };
        if url == browser::START_PAGE {
            self.fetch_icons();
        }
        self.seq += 1;
        self.pending.insert(tab.id, self.seq);
        self.browser.tab_mut().loading = true;
        let site = self.site_for(&url);
        let source = match self.internal_html(&url) {
            Some(html) => Source::Html { html, url: url.clone() },
            None => Source::Target(url.clone()),
        };
        let _ = self.tx.send(Request { tab_id: tab.id, seq: self.seq, source, opts: self.page_opts(&url), reader: tab.reader || site.reader, user_agent: site.user_agent, cached });
        self.last_size_requested = (self.w, self.h);
    }

    /// Navigate the active tab to whatever the user typed or clicked.
    pub fn go(&mut self, input: &str) {
        let input = input.trim();
        if input.is_empty() {
            return;
        }
        if input == "mimi:clear-site-data" {
            // only from our own settings page, never from a web page
            if matches!(self.browser.tab().url(), "about:site-data" | "about:permissions" | "about:settings") {
                crate::storage::clear_all();
                self.load_active();
            }
            return;
        }
        if input == "mimi:focus-address" || input.starts_with("mimi:settings/") {
            self.settings_command(input);
            return;
        }
        if let Some(rest) = input.strip_prefix("mimi:reopen/") {
            if let Ok(i) = rest.parse::<usize>() {
                if i < self.browser.closed.len() {
                    let c = self.browser.closed.remove(i);
                    self.browser.closed.push(c);
                    self.browser.reopen_closed();
                    self.after_tab_change();
                }
            }
            return;
        }
        let target = match omnibox::resolve_with(input, &self.browser.search) {
            Resolved::Url(u) => u,
            Resolved::Search { url, .. } => url,
            // Calculator and conversions are shown as a page keyed by the typed text.
            Resolved::Calc(_) | Resolved::Convert(_) => input.to_string(),
        };
        self.browser.navigate(&target);
        self.focus = Focus::Page;
        self.sugg.clear();
        self.load_active();
        self.save();
    }

    /// Buttons on the new tab and settings pages.
    fn settings_command(&mut self, command: &str) {
        let url = self.browser.tab().url().to_string();
        if command == "mimi:focus-address" && url == browser::START_PAGE {
            self.focus = Focus::Address;
            self.addr_sel = true;
            self.update_suggestions();
        } else if url == "about:settings" {
            if let Some(kw) = command.strip_prefix("mimi:settings/search/") {
                if omnibox::search_url(kw, "").is_some() {
                    self.browser.search = kw.to_string();
                }
            } else if command == "mimi:settings/clear-history" {
                self.browser.clear_history();
            }
            self.save();
            self.load_active();
        }
    }

    /// A link or script in the current page asks to open `href`. Unlike `go`, the address
    /// comes from page content: web pages reach neither local files nor the app's commands.
    fn open_from_page(&mut self, href: &str, new_tab: bool) {
        if href == "mimi:back" {
            if self.browser.back() {
                self.after_tab_change_reload();
            }
            return;
        }
        let id = self.browser.tab().id;
        let base = self.pages.get(&id).map(|p| p.rendered.borrow().base.clone()).unwrap_or_default();
        let trusted = base.starts_with("file:") || base.starts_with("about:");
        if !trusted && (href.starts_with("mimi:") || opens_local_file(href)) {
            return;
        }
        if new_tab && !href.starts_with("mimi:") {
            self.browser.open_or_switch(href);
            self.after_tab_change();
        } else {
            self.go(href);
        }
    }

    fn after_tab_change(&mut self) {
        self.tabs_open = false;
        self.find = None;
        let id = self.browser.tab().id;
        self.touch(id);
        if self.pages.contains_key(&id) && self.pending.get(&id).is_none() {
            let url = self.browser.tab().url().to_string();
            self.addr = if url == browser::START_PAGE { String::new() } else { url };
            // Re-render if the window size changed while this tab was in the background.
            if self.last_size_requested != (self.w, self.h) {
                self.load_active();
            }
        } else {
            self.load_active();
        }
        self.save();
    }

    fn touch(&mut self, id: u64) {
        self.mru.retain(|&x| x != id);
        self.mru.insert(0, id);
        // Automatic tab discarding: keep only the 4 most recently used pages in memory.
        let keep: Vec<u64> = self.mru.iter().take(4).copied().collect();
        self.pages.retain(|k, _| keep.contains(k));
    }

    pub fn save(&self) {
        let _ = self.profile.save(&self.browser);
        crate::storage::flush();
    }

    /// Apply finished page loads. Returns true if anything changed.
    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        self.run_due_timers();
        let mut new_icons = false;
        while let Ok((key, data)) = self.icon_rx.try_recv() {
            self.icons_pending = self.icons_pending.saturating_sub(1);
            new_icons |= data.is_some();
            self.icons.insert(key, data);
        }
        // redraw the new tab page, but never while the user is typing an address
        if new_icons && self.browser.tab().url() == browser::START_PAGE && self.focus != Focus::Address {
            self.load(true);
            changed = true;
        }
        while let Ok(r) = self.rx.try_recv() {
            if self.pending.get(&r.tab_id) != Some(&r.seq) {
                continue; // stale (superseded by a newer navigation)
            }
            self.pending.remove(&r.tab_id);
            changed = true;
            if r.after.update {
                if let (Some(next), Some(p)) = (r.after.next_timer, self.pages.get(&r.tab_id)) {
                    p.rendered.borrow_mut().next_timer = next;
                }
                if let Some(l) = r.loaded {
                    let zoom = self.site_for(&l.url).zoom;
                    self.pages.insert(r.tab_id, PageView { rendered: RefCell::new(l.rendered), zoom });
                    self.touch(r.tab_id);
                    if self.find.is_some() {
                        self.refresh_find();
                    }
                    self.clamp_scroll();
                }
                // a page left in a background tab must not steer the one on screen
                if r.tab_id == self.browser.tab().id {
                    if let Some(nav) = r.after.nav {
                        self.open_from_page(&nav, false);
                    } else if let (false, Some(href)) = (r.after.prevented, r.after.follow) {
                        self.open_from_page(&href, false);
                    }
                }
                continue;
            }
            let Some(loaded) = r.loaded else { continue };
            let title = loaded.rendered.title.clone();
            if let Some(i) = self.browser.tabs.iter().position(|t| t.id == r.tab_id) {
                let prev = self.browser.active;
                self.browser.active = i;
                self.browser.tab_mut().loading = false;
                self.browser.replace_current(&loaded.url);
                if !title.starts_with("This page can't") {
                    self.browser.record_visit(&loaded.url, &title);
                }
                self.browser.active = prev;
                if i == prev {
                    self.addr = if loaded.url == browser::START_PAGE { String::new() } else { loaded.url.clone() };
                }
            }
            self.apply_zoom_anchor(r.tab_id, loaded.rendered.height);
            let zoom = self.site_for(&loaded.url).zoom;
            self.pages.insert(r.tab_id, PageView { rendered: RefCell::new(loaded.rendered), zoom });
            self.touch(r.tab_id);
            if self.find.is_some() {
                self.refresh_find();
            }
            self.clamp_scroll();
            self.save();
        }
        changed
    }

    /// Block until all pending loads have finished (tests and headless use).
    pub fn wait_idle(&mut self, timeout_ms: u64) {
        let start = std::time::Instant::now();
        while self.busy() && start.elapsed().as_millis() < timeout_ms as u128 {
            self.pump();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        self.pump();
    }

    // ---- scrolling & find ----

    fn page_height(&self) -> f32 {
        self.pages.get(&self.browser.tab().id).map_or(0.0, |p| p.rendered.borrow().height as f32)
    }

    fn clamp_scroll(&mut self) {
        let max = (self.page_height() - self.viewport_h()).max(0.0);
        let t = self.browser.tab_mut();
        t.scroll = t.scroll.clamp(0.0, max);
    }

    fn scroll_by(&mut self, dy: f32) {
        self.browser.tab_mut().scroll += dy;
        self.clamp_scroll();
    }

    fn refresh_find(&mut self) {
        let id = self.browser.tab().id;
        if let (Some(f), Some(p)) = (self.find.as_mut(), self.pages.get(&id)) {
            f.matches = browser::find_in_page(&p.rendered.borrow().words, &f.query);
            f.cur = f.cur.min(f.matches.len().saturating_sub(1));
        }
    }

    fn find_step(&mut self, dir: i32) {
        let n = self.find.as_ref().map_or(0, |f| f.matches.len());
        if n == 0 {
            return;
        }
        let f = self.find.as_mut().unwrap();
        f.cur = (f.cur as i32 + dir).rem_euclid(n as i32) as usize;
        let y = f.matches[f.cur].y;
        let vh = self.viewport_h();
        self.browser.tab_mut().scroll = (y - vh * 0.3).max(0.0);
        self.clamp_scroll();
    }

    // ---- input ----

    /// Returns true when the window needs to be redrawn.
    pub fn handle(&mut self, input: Input) -> bool {
        match input {
            Input::Resize { w, h, scale } => {
                let changed = (w, h) != (self.w, self.h) || (scale - self.scale).abs() > 0.01;
                self.w = w.max(1);
                self.h = h.max(1);
                self.scale = scale.max(0.5);
                if changed && self.pages.contains_key(&self.browser.tab().id) {
                    let t = self.browser.tab().scroll;
                    self.load_active();
                    self.browser.tab_mut().scroll = t;
                }
                true
            }
            Input::Wheel { dy } => {
                if self.tabs_open {
                    let total = self.browser.tabs.len().div_ceil(2) as f32 * 192.0 * self.s() + 80.0 * self.s();
                    let max = (total - self.viewport_h()).max(0.0);
                    self.tabs_scroll = (self.tabs_scroll + dy).clamp(0.0, max);
                } else {
                    self.scroll_by(dy);
                }
                true
            }
            Input::Click { x, y, mods, middle } => self.click(x, y, mods, middle),
            Input::Key { key, mods } => self.key(key, mods),
            Input::Char { c, mods } => self.chr(c, mods),
            Input::Paste(text) => {
                let text = text.replace(['\n', '\r'], " ");
                match self.focus {
                    Focus::Address => {
                        if self.addr_sel {
                            self.addr.clear();
                            self.addr_sel = false;
                        }
                        self.addr.push_str(&text);
                        self.update_suggestions();
                    }
                    Focus::Find => {
                        if let Some(f) = self.find.as_mut() {
                            f.query.push_str(&text);
                        }
                        self.refresh_find();
                    }
                    Focus::Field => {
                        self.field_text.push_str(&text);
                        if let Some(n) = self.field {
                            self.send_event(EventKind::Input { node: n, op: "insert", text }, None);
                        }
                    }
                    Focus::Page => {}
                }
                true
            }
        }
    }

    /// The next time the shell must call `pump` for page scripts. Only the visible tab runs.
    pub fn next_wake(&self) -> Option<std::time::Instant> {
        let id = self.browser.tab().id;
        if !self.visible || self.pending.contains_key(&id) {
            return None;
        }
        self.pages.get(&id)?.rendered.borrow().next_timer
    }

    /// Shells report backgrounding; page timers pause while hidden.
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    fn run_due_timers(&mut self) {
        if self.next_wake().is_none_or(|t| t > std::time::Instant::now()) {
            return;
        }
        if !self.send_event(EventKind::Tick, None) {
            self.send_frame();
        }
    }

    /// Render the next animation frame of a script-free page.
    fn send_frame(&mut self) {
        let id = self.browser.tab().id;
        let url = self.browser.tab().url().to_string();
        let Some(p) = self.pages.get(&id) else { return };
        let (dom, base, log, anim) = {
            let r = p.rendered.borrow();
            let Some(dom) = r.frame_dom.clone() else { return };
            (dom, r.base.clone(), r.log.clone(), r.anim.clone())
        };
        self.seq += 1;
        self.pending.insert(id, self.seq);
        let opts = RenderOptions { scroll: self.browser.tab().scroll.max(0.0) as u32, ..self.page_opts(&url) };
        let _ = self.tx.send(Request { tab_id: id, seq: self.seq, source: Source::Frame { dom, base, log, url, anim }, opts, reader: false, user_agent: None, cached: true });
    }

    /// Hand an input event to the active page's script context (re-rendered on reply).
    fn send_event(&mut self, kind: EventKind, follow: Option<String>) -> bool {
        let id = self.browser.tab().id;
        let url = self.browser.tab().url().to_string();
        let Some(p) = self.pages.get(&id) else { return false };
        let Some(js) = p.rendered.borrow().js.clone() else { return false };
        let (base, log, anim) = { let r = p.rendered.borrow(); (r.base.clone(), r.log.clone(), r.anim.clone()) };
        self.seq += 1;
        self.pending.insert(id, self.seq);
        let opts = RenderOptions { scroll: self.browser.tab().scroll.max(0.0) as u32, ..self.page_opts(&url) };
        // timer re-renders reuse downloaded images instead of fetching them every frame
        let cached = matches!(kind, EventKind::Tick);
        let _ = self.tx.send(Request { tab_id: id, seq: self.seq, source: Source::Event { js, kind, base, log, url, follow, anim }, opts, reader: false, user_agent: None, cached });
        true
    }

    fn click(&mut self, x: f32, y: f32, mods: Mods, middle: bool) -> bool {
        // Menu popup
        if self.menu_open {
            self.menu_click(x, y);
            return true;
        }
        // On-screen keyboard (phone layout)
        if self.kb_visible() && y >= self.kb_top() {
            for (r, k) in self.kb_keys() {
                if Self::inside(r, x, y) {
                    self.kb_press(k);
                    break;
                }
            }
            return true;
        }
        // Tab switcher (phone layout)
        if self.mobile() && Self::inside(self.tabs_btn_rect(), x, y) {
            self.tabs_open = !self.tabs_open;
            self.tabs_scroll = 0.0;
            self.focus = Focus::Page;
            self.sugg.clear();
            return true;
        }
        if self.tabs_open && y >= self.content_top() {
            if Self::inside(self.new_tab_btn_rect(), x, y) {
                self.browser.new_tab(None);
                self.after_tab_change();
                return true;
            }
            for i in 0..self.browser.tabs.len() {
                if Self::inside(self.card_close_rect(i), x, y) {
                    self.browser.close_tab(i);
                    self.after_tab_change();
                    self.tabs_open = true;
                    return true;
                }
                if Self::inside(self.card_rect(i), x, y) {
                    self.browser.activate(i);
                    self.after_tab_change();
                    return true;
                }
            }
            return true;
        }
        // Suggestions dropdown
        if self.focus == Focus::Address {
            for i in 0..self.sugg.len() {
                if Self::inside(self.sugg_rect(i), x, y) {
                    let t = self.sugg[i].1.clone();
                    self.go(&t);
                    return true;
                }
            }
        }
        // Tab strip
        if y < self.tab_h() {
            let rects = self.tab_rects();
            for (i, r) in rects.iter().enumerate() {
                if Self::inside(*r, x, y) {
                    if middle || Self::inside(self.tab_close_rect(*r), x, y) {
                        self.browser.close_tab(i);
                    } else {
                        self.browser.activate(i);
                    }
                    self.after_tab_change();
                    return true;
                }
            }
            if !self.mobile() && Self::inside(self.newtab_rect(), x, y) {
                self.browser.new_tab(None);
                self.after_tab_change();
            }
            return true;
        }
        // Toolbar
        if y < self.tab_h() + self.bar_h() {
            let desktop = !self.mobile();
            if desktop && Self::inside(self.btn(0), x, y) && self.browser.back() {
                self.after_tab_change_reload();
            } else if desktop && Self::inside(self.btn(1), x, y) && self.browser.forward() {
                self.after_tab_change_reload();
            } else if desktop && Self::inside(self.btn(2), x, y) {
                self.reload_or_stop();
            } else if !desktop && Self::inside(self.home_rect(), x, y) {
                self.tabs_open = false;
                let home = self.browser.start_page.clone();
                self.go(&home);
            } else if self.zoom_chip_rect().is_some_and(|r| Self::inside(r, x, y)) {
                self.zoom_reset();
            } else if Self::inside(self.addr_rect(), x, y) {
                if self.focus != Focus::Address {
                    self.addr_sel = true;
                }
                self.tabs_open = false;
                self.focus = Focus::Address;
                self.update_suggestions();
            } else if desktop && Self::inside(self.star_rect(), x, y) {
                let (u, t) = (self.browser.tab().url().to_string(), self.browser.tab().title.clone());
                self.browser.toggle_bookmark(&u, &t);
                self.save();
            } else if Self::inside(self.menu_btn_rect(), x, y) {
                self.menu_open = true;
            }
            return true;
        }
        // Find bar
        if self.find.is_some() && y < self.content_top() {
            self.focus = Focus::Find;
            return true;
        }
        // Page content
        self.focus = Focus::Page;
        self.sugg.clear();
        let id = self.browser.tab().id;
        let scroll = self.browser.tab().scroll;
        let (px, py) = (x, y - self.content_top() + scroll);
        let hit = self.pages.get(&id).and_then(|p| p.rendered.borrow().links.iter().rev().find(|l| Self::inside(l.rect, px, py)).map(|l| l.href.clone()));
        let target = self.pages.get(&id).and_then(|p| p.rendered.borrow().node_at(px, py).map(|n| n.clone()));
        if let Some(t) = &target {
            if t.editable {
                self.focus = Focus::Field;
                self.field = Some(t.node);
                self.field_text = t.value.clone();
                let vh = self.viewport_h();
                if t.rect.y - scroll > vh * 0.4 {
                    self.browser.tab_mut().scroll = t.rect.y - vh * 0.2;
                    self.clamp_scroll();
                }
            }
        }
        // Pages with scripts get the click first; a link is only followed if no handler cancels it.
        let scripted = self.pages.get(&id).map_or(false, |p| p.rendered.borrow().js.is_some());
        if let (Some(t), true, false) = (target, scripted, mods.ctrl || middle) {
            let follow = hit.clone().filter(|h| !h.starts_with("mimi:") && !(h.contains('#') && h.split('#').next() == self.browser.tab().url().split('#').next()));
            let internal = hit.clone().filter(|h| h.starts_with("mimi:"));
            if let Some(h) = internal {
                self.open_from_page(&h, false);
                return true;
            }
            if self.send_event(EventKind::Click { node: t.node, x: px, y: py }, follow) {
                return true;
            }
        }
        if let Some(href) = hit {
            let cur = self.browser.tab().url().to_string();
            let strip = |u: &str| u.split('#').next().unwrap_or("").to_string();
            if href.contains('#') && strip(&href) == strip(&cur) {
                return true; // in-page anchor: scrolling to fragments is not implemented yet
            }
            self.open_from_page(&href, mods.ctrl || middle);
        }
        true
    }

    fn after_tab_change_reload(&mut self) {
        self.load_active();
        self.save();
    }

    fn menu_click(&mut self, x: f32, y: f32) {
        let Some(i) = (0..MENU.len()).find(|&i| Self::inside(self.menu_row_rect(i), x, y)) else {
            self.menu_open = false;
            return;
        };
        let row = self.menu_row_rect(i);
        match MENU[i] {
            Row::Sep => {}
            Row::Zoom => {
                // the menu stays open so the level can be stepped repeatedly
                let [minus, reset, plus] = self.zoom_rects(row);
                if Self::inside(minus, x, y) {
                    self.zoom_step(-1);
                } else if Self::inside(plus, x, y) {
                    self.zoom_step(1);
                } else if Self::inside(reset, x, y) {
                    self.zoom_reset();
                }
            }
            Row::Nav => {
                self.menu_open = false;
                match (0..4).find(|&n| Self::inside(self.nav_rect(row, n), x, y)) {
                    Some(0) if self.browser.back() => self.after_tab_change_reload(),
                    Some(1) if self.browser.forward() => self.after_tab_change_reload(),
                    Some(2) => {
                        let (u, t) = (self.browser.tab().url().to_string(), self.browser.tab().title.clone());
                        self.browser.toggle_bookmark(&u, &t);
                        self.save();
                    }
                    Some(3) => self.reload_or_stop(),
                    _ => {}
                }
            }
            Row::Item(name, _) => {
                self.menu_open = false;
                self.menu_action(name);
            }
        }
    }

    fn menu_action(&mut self, name: &str) {
        match name {
            "New tab" => {
                self.browser.new_tab(None);
                self.after_tab_change();
            }
            "Reopen closed tab" => {
                if self.browser.reopen_closed() {
                    self.after_tab_change();
                }
            }
            "Close duplicate tabs" => {
                self.browser.close_duplicates();
                self.after_tab_change();
            }
            "History" => self.go("about:history"),
            "Bookmarks" => self.go("about:bookmarks"),
            "Recent tabs" => self.go("about:sessionrestore"),
            "Find in page" => self.open_find(),
            "Reader mode" => {
                let r = !self.browser.tab().reader;
                self.browser.tab_mut().reader = r;
                self.load_active();
            }
            "Settings" => self.go("about:settings"),
            "About Mimi" => self.go("about:version"),
            _ => {}
        }
    }

    fn loading(&self) -> bool {
        self.pending.contains_key(&self.browser.tab().id)
    }

    fn reload_or_stop(&mut self) {
        if self.loading() {
            let id = self.browser.tab().id;
            self.pending.remove(&id);
            self.browser.tab_mut().loading = false;
            self.preview = None;
            self.zoom_anchor = None;
        } else {
            self.load_active();
        }
    }

    // ---- zoom ----

    fn current_zoom(&self) -> f32 {
        self.site_for(self.browser.tab().url()).zoom
    }

    /// Move one level up (`dir` > 0) or down, keeping the middle of the screen in place.
    pub fn zoom_step(&mut self, dir: i32) {
        let z = self.current_zoom();
        let next = if dir > 0 { ZOOM_LEVELS.iter().find(|&&l| l > z + 0.001) } else { ZOOM_LEVELS.iter().rev().find(|&&l| l < z - 0.001) };
        if let Some(&next) = next {
            self.set_zoom(next, self.w as f32 / 2.0, self.viewport_h() / 2.0);
        }
    }

    pub fn zoom_reset(&mut self) {
        self.set_zoom(1.0, self.w as f32 / 2.0, self.viewport_h() / 2.0);
    }

    /// Follow a pinch: `ratio` of the finger distance to where it started, around (`x`, `y`).
    /// Only the picture is scaled until `pinch_end`.
    pub fn pinch(&mut self, ratio: f32, x: f32, y: f32) {
        let Some(shown) = self.pages.get(&self.browser.tab().id).map(|p| p.zoom) else { return };
        let target = (self.current_zoom() * ratio).clamp(0.5, 3.0);
        self.pinch_target = Some(target);
        self.preview = Some((target / shown, x, (y - self.content_top()).max(0.0)));
    }

    pub fn pinch_end(&mut self) {
        let (Some(target), Some((_, x, y))) = (self.pinch_target.take(), self.preview) else { return };
        if (target / self.current_zoom() - 1.0).abs() > 0.03 {
            self.set_zoom(target, x, y);
        } else {
            self.preview = None;
        }
    }

    /// `ax`, `ay` is the point of the page area that should stay put.
    fn set_zoom(&mut self, zoom: f32, ax: f32, ay: f32) {
        let id = self.browser.tab().id;
        let host = Self::site_key(self.browser.tab().url());
        self.browser.site_mut(&host).zoom = zoom;
        if let Some(shown) = self.pages.get(&id).map(|p| p.zoom) {
            self.preview = Some((zoom / shown, ax, ay));
            self.zoom_anchor = Some((id, ay));
        }
        self.load(true);
        self.save();
    }

    /// After a relayout, scroll so the anchored content is where it was.
    fn apply_zoom_anchor(&mut self, tab_id: u64, new_height: u32) {
        let Some((id, ay)) = self.zoom_anchor else { return };
        if id != tab_id || id != self.browser.tab().id {
            return;
        }
        self.zoom_anchor = None;
        self.preview = None;
        if let Some(p) = self.pages.get(&id) {
            let old = p.rendered.borrow().height.max(1) as f32;
            let t = self.browser.tab_mut();
            t.scroll = ((t.scroll + ay) / old * new_height as f32 - ay).max(0.0);
        }
    }

    fn open_find(&mut self) {
        if self.find.is_none() {
            self.find = Some(FindState { query: String::new(), matches: vec![], cur: 0 });
        }
        self.focus = Focus::Find;
    }

    fn update_suggestions(&mut self) {
        self.sugg.clear();
        self.sugg_sel = None;
        let q = self.addr.trim().to_string();
        if q.is_empty() {
            return;
        }
        match omnibox::resolve_with(&q, &self.browser.search) {
            Resolved::Calc(v) => self.sugg.push((format!("{} = {}", q, v), q.clone())),
            Resolved::Convert(v) => self.sugg.push((v, q.clone())),
            Resolved::Search { provider, url } => self.sugg.push((format!("Search {} for \"{}\"", provider, q), url)),
            Resolved::Url(u) => self.sugg.push((format!("Go to {}", u), u)),
        }
        let mut seen = vec![];
        for b in self.browser.search_bookmarks(&q).into_iter().take(2) {
            seen.push(b.url.clone());
            self.sugg.push((format!("Bookmark: {}", if b.title.is_empty() { &b.url } else { &b.title }), b.url.clone()));
        }
        for e in self.browser.search_history(&q, 4) {
            if !seen.contains(&e.url) {
                self.sugg.push((if e.title.is_empty() { e.url.clone() } else { format!("{}  —  {}", e.title, e.url) }, e.url.clone()));
            }
        }
        self.sugg.truncate(6);
    }

    fn key(&mut self, key: Key, mods: Mods) -> bool {
        if key == Key::Back {
            if self.menu_open {
                self.menu_open = false;
            } else if self.tabs_open {
                self.tabs_open = false;
            } else if self.focus != Focus::Page {
                self.focus = Focus::Page;
                self.sugg.clear();
                self.find = None;
            } else if self.browser.back() {
                self.after_tab_change_reload();
            }
            return true;
        }
        if self.menu_open {
            if key == Key::Escape {
                self.menu_open = false;
            }
            return true;
        }
        if mods.alt {
            match key {
                Key::Left => {
                    if self.browser.back() {
                        self.after_tab_change_reload();
                    }
                    return true;
                }
                Key::Right => {
                    if self.browser.forward() {
                        self.after_tab_change_reload();
                    }
                    return true;
                }
                _ => {}
            }
        }
        match (self.focus, key) {
            (Focus::Address, Key::Enter) => {
                let t = match self.sugg_sel.and_then(|i| self.sugg.get(i)) {
                    Some((_, target)) => target.clone(),
                    None => self.addr.clone(),
                };
                self.go(&t);
            }
            (Focus::Address, Key::Backspace) => {
                if self.addr_sel {
                    self.addr.clear();
                    self.addr_sel = false;
                } else {
                    self.addr.pop();
                }
                self.update_suggestions();
            }
            (Focus::Address, Key::Down) => {
                if !self.sugg.is_empty() {
                    self.sugg_sel = Some(self.sugg_sel.map_or(0, |i| (i + 1).min(self.sugg.len() - 1)));
                }
            }
            (Focus::Address, Key::Up) => {
                self.sugg_sel = match self.sugg_sel {
                    Some(0) | None => None,
                    Some(i) => Some(i - 1),
                };
            }
            (Focus::Address, Key::Escape) => {
                self.focus = Focus::Page;
                self.sugg.clear();
                self.addr = self.browser.tab().url().to_string();
                if self.addr == browser::START_PAGE {
                    self.addr.clear();
                }
            }
            (Focus::Field, Key::Enter) => {
                if let Some(n) = self.field {
                    self.send_event(EventKind::Submit { node: n }, None);
                }
            }
            (Focus::Field, Key::Backspace) => {
                self.field_text.pop();
                if let Some(n) = self.field {
                    self.send_event(EventKind::Input { node: n, op: "backspace", text: String::new() }, None);
                }
            }
            (Focus::Field, Key::Escape) => self.focus = Focus::Page,
            (Focus::Find, Key::Enter) => self.find_step(if mods.shift { -1 } else { 1 }),
            (Focus::Find, Key::Backspace) => {
                if let Some(f) = self.find.as_mut() {
                    f.query.pop();
                }
                self.refresh_find();
            }
            (Focus::Find, Key::Escape) => {
                self.find = None;
                self.focus = Focus::Page;
            }
            (_, Key::F5) => self.load_active(),
            (_, Key::Tab) if mods.ctrl => {
                if mods.shift { self.browser.prev_tab() } else { self.browser.next_tab() }
                self.after_tab_change();
            }
            (Focus::Page, Key::Down) => self.scroll_by(60.0 * self.s()),
            (Focus::Page, Key::Up) => self.scroll_by(-60.0 * self.s()),
            (Focus::Page, Key::PageDown) => self.scroll_by(self.viewport_h() * 0.9),
            (Focus::Page, Key::PageUp) => self.scroll_by(-self.viewport_h() * 0.9),
            (Focus::Page, Key::Home) => self.scroll_by(-1e9),
            (Focus::Page, Key::End) => self.scroll_by(1e9),
            (Focus::Page, Key::Escape) => {
                self.find = None;
            }
            _ => {}
        }
        true
    }

    fn chr(&mut self, c: char, mods: Mods) -> bool {
        if mods.ctrl {
            match c {
                't' if mods.shift => {
                    if self.browser.reopen_closed() {
                        self.after_tab_change();
                    }
                }
                't' => {
                    self.browser.new_tab(None);
                    self.after_tab_change();
                    self.focus = Focus::Address;
                    self.addr_sel = true;
                }
                'w' => {
                    let i = self.browser.active;
                    self.browser.close_tab(i);
                    self.after_tab_change();
                }
                'l' => {
                    self.focus = Focus::Address;
                    self.addr_sel = true;
                    self.update_suggestions();
                }
                'f' => self.open_find(),
                'r' => self.load_active(),
                'd' => {
                    let (u, t) = (self.browser.tab().url().to_string(), self.browser.tab().title.clone());
                    self.browser.toggle_bookmark(&u, &t);
                    self.save();
                }
                'h' => self.go("about:history"),
                'b' => self.go("about:bookmarks"),
                '=' | '+' => self.zoom_step(1),
                '-' => self.zoom_step(-1),
                '0' => self.zoom_reset(),
                _ => {}
            }
            return true;
        }
        if c.is_control() {
            return false;
        }
        match self.focus {
            Focus::Address => {
                if self.addr_sel {
                    self.addr.clear();
                    self.addr_sel = false;
                }
                self.addr.push(c);
                self.update_suggestions();
            }
            Focus::Find => {
                if let Some(f) = self.find.as_mut() {
                    f.query.push(c);
                }
                self.refresh_find();
                self.find_step(0);
            }
            Focus::Field => {
                self.field_text.push(c);
                if let Some(n) = self.field {
                    self.send_event(EventKind::Input { node: n, op: "insert", text: c.to_string() }, None);
                }
            }
            Focus::Page => {
                if c == ' ' {
                    self.scroll_by(self.viewport_h() * 0.9);
                }
            }
        }
        true
    }

    // ---- drawing ----

    fn text_baseline(&self, cy: f32, px: f32) -> f32 {
        let f = self.fonts.pick("sans-serif", 400, false);
        let (asc, desc, _) = self.fonts.metrics(f, px);
        cy + (asc - desc) / 2.0
    }

    fn label(&self, c: &mut Canvas, s: &str, x: f32, cy: f32, px: f32, color: Color, bold: bool, max_w: Option<f32>) -> f32 {
        c.draw_text(&self.fonts, s, x, self.text_baseline(cy, px), px, color, bold, max_w)
    }

    /// Vector icons (no dependency on system fonts having the glyphs).
    fn icon(&self, c: &mut Canvas, r: Rect, name: &str, color: Color) {
        let s = self.s();
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let t = 2.0 * s;
        match name {
            "back" | "forward" => {
                let d = if name == "back" { -1.0 } else { 1.0 };
                c.line(cx - 7.0 * s * d, cy, cx + 7.0 * s * d, cy, t, color);
                c.line(cx + 7.0 * s * d, cy, cx + 1.0 * s * d, cy - 6.0 * s, t, color);
                c.line(cx + 7.0 * s * d, cy, cx + 1.0 * s * d, cy + 6.0 * s, t, color);
            }
            "reload" => {
                c.arc(cx, cy, 7.0 * s, -0.6, 4.6, t, color);
                let (ax, ay) = (cx + 7.0 * s * (-0.6f32).cos(), cy + 7.0 * s * (-0.6f32).sin());
                c.polygon(&[(ax + 4.5 * s, ay - 1.0 * s), (ax - 2.0 * s, ay - 5.0 * s), (ax - 1.0 * s, ay + 3.0 * s)], color);
            }
            "star" | "star_on" => {
                let mut pts = vec![];
                for i in 0..10 {
                    let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                    let rr = if i % 2 == 0 { 9.0 * s } else { 3.8 * s };
                    pts.push((cx + rr * a.cos(), cy + 0.5 * s + rr * a.sin()));
                }
                if name == "star_on" {
                    c.polygon(&pts, color);
                } else {
                    for i in 0..10 {
                        let (a, b) = (pts[i], pts[(i + 1) % 10]);
                        c.line(a.0, a.1, b.0, b.1, 1.6 * s, color);
                    }
                }
            }
            "home" => {
                let pts = [(-8.0, -1.0), (0.0, -8.0), (8.0, -1.0), (8.0, 8.0), (-8.0, 8.0), (-8.0, -1.0)];
                for w in pts.windows(2) {
                    c.line(cx + w[0].0 * s, cy + w[0].1 * s, cx + w[1].0 * s, cy + w[1].1 * s, t, color);
                }
            }
            "search" => {
                c.arc(cx - 1.5 * s, cy - 1.5 * s, 5.5 * s, 0.0, 6.3, t, color);
                c.line(cx + 2.5 * s, cy + 2.5 * s, cx + 7.0 * s, cy + 7.0 * s, t, color);
            }
            "menu" => {
                for k in [-6.0, 0.0, 6.0] {
                    c.disc(cx, cy + k * s, 1.9 * s, color);
                }
            }
            "close" => {
                let d = 4.5 * s;
                c.line(cx - d, cy - d, cx + d, cy + d, 1.7 * s, color);
                c.line(cx - d, cy + d, cx + d, cy - d, 1.7 * s, color);
            }
            "minus" => c.line(cx - 7.0 * s, cy, cx + 7.0 * s, cy, t, color),
            "lock" => {
                c.fill_rrect(Rect { x: cx - 5.5 * s, y: cy - 1.0 * s, w: 11.0 * s, h: 8.0 * s }, 2.0 * s, color, None, 1.0);
                c.arc(cx, cy - 2.0 * s, 3.5 * s, std::f32::consts::PI, std::f32::consts::TAU, 1.6 * s, color);
            }
            "warn" => {
                c.arc(cx, cy, 7.0 * s, 0.0, std::f32::consts::TAU, 1.6 * s, color);
                c.line(cx, cy - 1.0 * s, cx, cy + 3.5 * s, 1.8 * s, color);
                c.disc(cx, cy - 3.5 * s, 1.1 * s, color);
            }
            "plus" => {
                let d = 7.0 * s;
                c.line(cx - d, cy, cx + d, cy, t, color);
                c.line(cx, cy - d, cx, cy + d, t, color);
            }
            _ => {}
        }
    }

    pub fn render(&self) -> Canvas {
        let s = self.s();
        let mut c = Canvas::new(self.w, self.h, WHITE);
        let top = self.content_top();

        // page content
        let tab = self.browser.tab();
        let vh = self.viewport_h();
        if let Some(p) = self.pages.get(&tab.id) {
            let mut page = p.rendered.borrow_mut();
            page.show(&self.fonts, tab.scroll as u32, vh as u32);
            let pbg = page.canvas.data.get(0..3).map(|d| Color { r: d[0], g: d[1], b: d[2], a: 255 }).unwrap_or(WHITE);
            let pbg = page.list.as_ref().map_or(pbg, |l| l.bg);
            // only paint the background where the page canvas does not reach (short pages / overscroll)
            let covered = (page.height as f32 - tab.scroll).clamp(0.0, vh);
            if covered < vh || page.canvas.w != self.w {
                c.fill_rect(Rect { x: 0.0, y: top + covered, w: self.w as f32, h: vh - covered }, pbg, None, 1.0);
                if page.canvas.w != self.w {
                    c.fill_rect(Rect { x: 0.0, y: top, w: self.w as f32, h: covered }, pbg, None, 1.0);
                }
            }
            match self.preview {
                Some((k, ax, ay)) => {
                    let area = Rect { x: 0.0, y: top, w: self.w as f32, h: vh };
                    Self::blit_scaled(&mut c, &page.canvas, area, tab.scroll - page.top as f32, (k, ax, ay), pbg);
                }
                None => c.blit_rows(&page.canvas, tab.scroll as i32 - page.top as i32, 0, top as i32, vh as i32),
            }
            // find highlights
            if let Some(f) = &self.find {
                let clip = Rect { x: 0.0, y: top, w: self.w as f32, h: vh };
                for (i, m) in f.matches.iter().enumerate() {
                    let r = Rect { x: m.x, y: m.y - tab.scroll + top, w: m.w, h: m.h };
                    c.fill_rect(r, if i == f.cur { FIND_CUR } else { FIND_HIT }, Some(clip), 1.0);
                }
            }
            // scrollbar
            let total = page.height as f32;
            if total > vh + 1.0 {
                let th = (vh * vh / total).max(28.0 * s);
                let ty = top + (vh - th) * (tab.scroll / (total - vh));
                c.fill_rrect(Rect { x: self.w as f32 - 8.0 * s, y: ty, w: 5.0 * s, h: th }, 2.5 * s, Color { r: 128, g: 128, b: 128, a: 130 }, None, 1.0);
            }
        } else {
            c.fill_rect(Rect { x: 0.0, y: top, w: self.w as f32, h: vh }, BG, None, 1.0);
            let msg = if self.loading() { "Loading…" } else { "Stopped" };
            let px = 16.0 * s;
            let wd = Canvas::text_width(&self.fonts, msg, px, false);
            self.label(&mut c, msg, (self.w as f32 - wd) / 2.0, top + vh / 2.0, px, MUTED, false, None);
        }

        // tab strip (desktop layout only)
        let mobile = self.mobile();
        c.fill_rect(Rect { x: 0.0, y: 0.0, w: self.w as f32, h: self.tab_h() }, if mobile { TOOLBAR } else { BG }, None, 1.0);
        let strip: Vec<Rect> = if mobile { vec![] } else { self.tab_rects() };
        for (i, r) in strip.iter().enumerate() {
            let t = &self.browser.tabs[i];
            let active = i == self.browser.active;
            c.fill_rrect(Rect { x: r.x, y: r.y, w: r.w, h: r.h + 8.0 * s }, 8.0 * s, if active { TOOLBAR } else { Color { r: 24, g: 24, b: 24, a: 255 } }, None, 1.0);
            let mut title = t.display_title();
            if t.loading {
                title = format!("… {}", title);
            }
            let cr = self.tab_close_rect(*r);
            self.label(&mut c, &title, r.x + 10.0 * s, r.y + r.h / 2.0, 13.0 * s, if active { TEXT } else { MUTED }, false, Some(r.w - 40.0 * s));
            self.icon(&mut c, cr, "close", MUTED);
        }
        if !mobile {
            self.icon(&mut c, self.newtab_rect(), "plus", TEXT);
        }

        // toolbar
        c.fill_rect(Rect { x: 0.0, y: self.tab_h(), w: self.w as f32, h: self.bar_h() }, TOOLBAR, None, 1.0);
        c.fill_rect(Rect { x: 0.0, y: self.tab_h() + self.bar_h() - 1.0, w: self.w as f32, h: 1.0 }, BORDER, None, 1.0);
        if self.pending.contains_key(&tab.id) || tab.loading {
            let t = self.anim_t0.elapsed().as_secs_f32();
            let seg = self.w as f32 * 0.35;
            let x = ((t * 0.9) % 1.0) * (self.w as f32 + seg) - seg;
            let y = self.tab_h() + self.bar_h() - 3.0 * s;
            c.fill_rect(Rect { x: x.max(0.0), y, w: (x + seg).min(self.w as f32) - x.max(0.0), h: 3.0 * s }, ACCENT, None, 1.0);
        }
        if !mobile {
            self.icon(&mut c, self.btn(0), "back", if tab.can_back() { TEXT } else { BORDER });
            self.icon(&mut c, self.btn(1), "forward", if tab.can_forward() { TEXT } else { BORDER });
            self.icon(&mut c, self.btn(2), if self.loading() { "close" } else { "reload" }, TEXT);
        }
        if mobile {
            self.icon(&mut c, self.home_rect(), "home", TEXT);
        }
        let a = self.addr_rect();
        c.fill_rrect(a, a.h / 2.0, if self.focus == Focus::Address { FIELD_HI } else { FIELD }, None, 1.0);
        let tx = if mobile { a.x + 50.0 * s } else { a.x + 36.0 * s };
        let url = tab.url();
        let site_icon = if self.focus == Focus::Address { "search" } else if url.starts_with("https://") { "lock" } else if url.starts_with("http://") { "warn" } else { "search" };
        if mobile {
            let chip = Rect { x: a.x + 5.0 * s, y: a.y + 5.0 * s, w: a.h - 10.0 * s, h: a.h - 10.0 * s };
            c.fill_rrect(chip, chip.h / 2.0, BG, None, 1.0);
            self.icon(&mut c, chip, site_icon, TEXT);
        } else {
            self.icon(&mut c, Rect { x: a.x + 8.0 * s, y: a.y, w: 22.0 * s, h: a.h }, site_icon, MUTED);
        }
        if self.focus == Focus::Address {
            c.stroke_rrect(a, a.h / 2.0, [2.0 * s; 4], ACCENT, None, 1.0);
        }
        if self.focus == Focus::Address && self.addr_sel && !self.addr.is_empty() {
            let wd = Canvas::text_width(&self.fonts, &self.addr, 14.0 * s, false).min(a.w - (tx - a.x) - 14.0 * s);
            c.fill_rect(Rect { x: tx, y: a.y + 6.0 * s, w: wd, h: a.h - 12.0 * s }, SEL, None, 1.0);
        }
        let shown = if self.focus == Focus::Address { if self.addr_sel { self.addr.clone() } else { format!("{}|", self.addr) } } else if self.addr.is_empty() { "Search or enter address".to_string() } else { Self::friendly_addr(&self.addr) };
        let muted = self.focus != Focus::Address && self.addr.is_empty();
        let chip = self.zoom_chip_rect();
        let chip_w = if chip.is_some() { 56.0 * s } else { 0.0 };
        self.label(&mut c, &shown, tx, a.y + a.h / 2.0, if mobile { 16.0 * s } else { 14.0 * s }, if muted { MUTED } else { TEXT }, false, Some(a.w - (tx - a.x) - 14.0 * s - chip_w));
        if let Some(r) = chip {
            c.fill_rrect(r, r.h / 2.0, BG, None, 1.0);
            let label = format!("{:.0}%", self.current_zoom() * 100.0);
            let wd = Canvas::text_width(&self.fonts, &label, 12.0 * s, false);
            self.label(&mut c, &label, r.x + (r.w - wd) / 2.0, r.y + r.h / 2.0, 12.0 * s, TEXT, false, None);
        }
        let starred = self.browser.is_bookmarked(tab.url());
        if !mobile {
            self.icon(&mut c, self.star_rect(), if starred { "star_on" } else { "star" }, if starred { ACCENT } else { TEXT });
        } else {
            // tab counter: rounded square with the number of tabs
            let tb = self.tabs_btn_rect();
            let sq = Rect { x: tb.x + (tb.w - 26.0 * s) / 2.0, y: tb.y + (tb.h - 26.0 * s) / 2.0, w: 26.0 * s, h: 26.0 * s };
            c.stroke_rrect(sq, 7.0 * s, [2.0 * s; 4], if self.tabs_open { ACCENT } else { TEXT }, None, 1.0);
            let n = self.browser.tabs.len().to_string();
            let wd = Canvas::text_width(&self.fonts, &n, 13.0 * s, true);
            self.label(&mut c, &n, sq.x + (sq.w - wd) / 2.0, sq.y + sq.h / 2.0, 13.0 * s, if self.tabs_open { ACCENT } else { TEXT }, true, None);
        }
        self.icon(&mut c, self.menu_btn_rect(), "menu", TEXT);

        // find bar
        if let Some(f) = &self.find {
            let y = self.tab_h() + self.bar_h();
            c.fill_rect(Rect { x: 0.0, y, w: self.w as f32, h: self.find_h() }, TOOLBAR, None, 1.0);
            let fr = Rect { x: 10.0 * s, y: y + 4.0 * s, w: 260.0 * s, h: 28.0 * s };
            c.fill_rrect(fr, 6.0 * s, FIELD, None, 1.0);
            c.stroke_rrect(fr, 6.0 * s, [1.0; 4], if self.focus == Focus::Find { ACCENT } else { BORDER }, None, 1.0);
            self.label(&mut c, &format!("{}|", f.query), fr.x + 8.0 * s, fr.y + fr.h / 2.0, 14.0 * s, TEXT, false, Some(fr.w - 16.0 * s));
            let info = if f.query.is_empty() { String::new() } else if f.matches.is_empty() { "No matches".to_string() } else { format!("{} of {}", f.cur + 1, f.matches.len()) };
            self.label(&mut c, &info, fr.right() + 12.0 * s, y + self.find_h() / 2.0, 13.0 * s, MUTED, false, None);
        }

        // suggestions
        if self.focus == Focus::Address && !self.sugg.is_empty() {
            let first = self.sugg_rect(0);
            c.fill_rrect(Rect { x: first.x - 1.0, y: first.y - 3.0 * s, w: first.w + 2.0, h: self.sugg.len() as f32 * 34.0 * s + 6.0 * s }, 8.0 * s, BORDER, None, 1.0);
            c.fill_rrect(Rect { x: first.x, y: first.y - 2.0 * s, w: first.w, h: self.sugg.len() as f32 * 34.0 * s + 4.0 * s }, 8.0 * s, SURFACE, None, 1.0);
            for (i, (label, _)) in self.sugg.iter().enumerate() {
                let r = self.sugg_rect(i);
                if self.sugg_sel == Some(i) {
                    c.fill_rect(r, SEL, None, 1.0);
                }
                self.label(&mut c, label, r.x + 14.0 * s, r.y + r.h / 2.0, 14.0 * s, TEXT, i == 0 && label.contains('='), Some(r.w - 28.0 * s));
            }
        }

        // menu
        let menu_p = self.overlay_progress(self.menu_open, &self.menu_anim);
        let menu_base = (menu_p < 1.0).then(|| c.clone());
        if self.menu_open {
            let m = self.menu_rect();
            c.fill_rrect(Rect { x: m.x - 1.0, y: m.y - 1.0, w: m.w + 2.0, h: m.h + 2.0 }, 12.0 * s, BORDER, None, 1.0);
            c.fill_rrect(m, 12.0 * s, SURFACE, None, 1.0);
            let px = if mobile { 16.0 * s } else { 14.0 * s };
            for (i, &row) in MENU.iter().enumerate() {
                let r = self.menu_row_rect(i);
                let mid = r.y + r.h / 2.0;
                match row {
                    Row::Sep => c.fill_rect(Rect { x: r.x, y: mid, w: r.w, h: 1.0 }, BORDER, None, 1.0),
                    Row::Nav => {
                        let on = |yes: bool| if yes { TEXT } else { BORDER };
                        self.icon(&mut c, self.nav_rect(r, 0), "back", on(tab.can_back()));
                        self.icon(&mut c, self.nav_rect(r, 1), "forward", on(tab.can_forward()));
                        self.icon(&mut c, self.nav_rect(r, 2), if starred { "star_on" } else { "star" }, if starred { ACCENT } else { TEXT });
                        self.icon(&mut c, self.nav_rect(r, 3), if self.loading() { "close" } else { "reload" }, TEXT);
                    }
                    Row::Zoom => {
                        self.label(&mut c, "Zoom", r.x + 16.0 * s, mid, px, TEXT, false, None);
                        let [minus, reset, plus] = self.zoom_rects(r);
                        self.icon(&mut c, minus, "minus", TEXT);
                        self.icon(&mut c, plus, "plus", TEXT);
                        let label = format!("{:.0}%", self.current_zoom() * 100.0);
                        let wd = Canvas::text_width(&self.fonts, &label, px, false);
                        self.label(&mut c, &label, reset.x + (reset.w - wd) / 2.0, mid, px, TEXT, false, None);
                    }
                    Row::Item(name, keys) => {
                        let label = if name == "Reader mode" { format!("Reader mode: {}", if tab.reader { "on" } else { "off" }) } else { name.to_string() };
                        self.label(&mut c, &label, r.x + 16.0 * s, mid, px, TEXT, false, None);
                        if !mobile && !keys.is_empty() {
                            let wd = Canvas::text_width(&self.fonts, keys, 12.0 * s, false);
                            self.label(&mut c, keys, r.right() - 16.0 * s - wd, mid, 12.0 * s, MUTED, false, None);
                        }
                    }
                }
            }
        }

        // bottom system bar area + on-screen keyboard
        if mobile && self.inset_bottom > 0.0 && !self.kb_visible() {
            c.fill_rect(Rect { x: 0.0, y: self.h as f32 - self.inset_bottom, w: self.w as f32, h: self.inset_bottom }, TOOLBAR, None, 1.0);
        }
        if let Some(base) = &menu_base {
            let m = self.menu_rect();
            mix_region(&mut c, base, Rect { x: m.x - 2.0, y: m.y - 2.0, w: m.w + 4.0, h: m.h + 4.0 }, menu_p);
        }
        if self.kb_visible() {
            c.fill_rect(Rect { x: 0.0, y: self.kb_top(), w: self.w as f32, h: self.kb_h() }, SURFACE, None, 1.0);
            c.fill_rect(Rect { x: 0.0, y: self.kb_top(), w: self.w as f32, h: 1.0 }, BORDER, None, 1.0);
            for (r, k) in self.kb_keys() {
                let special = !matches!(k, Kk::Ch(_) | Kk::Space);
                let bg = match k {
                    Kk::Go => ACCENT,
                    Kk::Shift if self.kb_shift => ACCENT,
                    _ if special => FIELD_HI,
                    _ => FIELD,
                };
                c.fill_rrect(r, 9.0 * s, bg, None, 1.0);
                let fg = if matches!(k, Kk::Go) || (matches!(k, Kk::Shift) && self.kb_shift) { BG } else { TEXT };
                match k {
                    Kk::Back => {
                        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                        c.line(cx - 9.0 * s, cy, cx + 7.0 * s, cy, 2.0 * s, fg);
                        c.line(cx - 9.0 * s, cy, cx - 3.0 * s, cy - 6.0 * s, 2.0 * s, fg);
                        c.line(cx - 9.0 * s, cy, cx - 3.0 * s, cy + 6.0 * s, 2.0 * s, fg);
                    }
                    Kk::Shift => {
                        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                        c.polygon(&[(cx, cy - 9.0 * s), (cx + 9.0 * s, cy + 1.0 * s), (cx + 4.0 * s, cy + 1.0 * s), (cx + 4.0 * s, cy + 8.0 * s), (cx - 4.0 * s, cy + 8.0 * s), (cx - 4.0 * s, cy + 1.0 * s), (cx - 9.0 * s, cy + 1.0 * s)], fg);
                    }
                    _ => {
                        let label = match k {
                            Kk::Ch(ch) => (if self.kb_shift && !self.kb_sym { ch.to_ascii_uppercase() } else { ch }).to_string(),
                            Kk::Space => "space".to_string(),
                            Kk::Go => "Go".to_string(),
                            Kk::Sym => if self.kb_sym { "abc".to_string() } else { "?123".to_string() },
                            _ => String::new(),
                        };
                        let px = if label.chars().count() > 1 { 15.0 * s } else { 21.0 * s };
                        let wd = Canvas::text_width(&self.fonts, &label, px, false);
                        self.label(&mut c, &label, r.x + (r.w - wd) / 2.0, r.y + r.h / 2.0, px, if k == Kk::Space { MUTED } else { fg }, matches!(k, Kk::Go), None);
                    }
                }
            }
        }

        // tab switcher (phone layout)
        let tabs_p = self.overlay_progress(self.tabs_open, &self.tabs_anim);
        let tabs_base = (tabs_p < 1.0).then(|| c.clone());
        if self.tabs_open {
            let top = self.content_top();
            c.fill_rect(Rect { x: 0.0, y: top, w: self.w as f32, h: self.h as f32 - top }, BG, None, 1.0);
            let clip = Rect { x: 0.0, y: top + 64.0 * s, w: self.w as f32, h: self.h as f32 - top - 64.0 * s };
            let n = self.browser.tabs.len();
            self.label(&mut c, &format!("{} tab{}", n, if n == 1 { "" } else { "s" }), 16.0 * s, top + 32.0 * s, 20.0 * s, TEXT, true, None);
            let nb = self.new_tab_btn_rect();
            c.fill_rrect(nb, nb.h / 2.0, ACCENT, None, 1.0);
            self.icon(&mut c, Rect { x: nb.x, y: nb.y, w: 40.0 * s, h: nb.h }, "plus", BG);
            self.label(&mut c, "New", nb.x + 40.0 * s, nb.y + nb.h / 2.0, 15.0 * s, BG, true, None);
            for (i, t) in self.browser.tabs.iter().enumerate() {
                let r = self.card_rect(i);
                if r.bottom() < clip.y || r.y > self.h as f32 {
                    continue;
                }
                let active = i == self.browser.active;
                c.fill_rrect(r, 14.0 * s, if active { ACCENT } else { BORDER }, Some(clip), 1.0);
                c.fill_rrect(Rect { x: r.x + 2.0 * s, y: r.y + 2.0 * s, w: r.w - 4.0 * s, h: r.h - 4.0 * s }, 12.0 * s, SURFACE, Some(clip), 1.0);
                let mut title = t.display_title();
                if t.loading {
                    title = format!("… {}", title);
                }
                let url = if t.url() == browser::START_PAGE { "New tab".to_string() } else { t.url().to_string() };
                // Chrome-style card: title bar above a preview area
                c.fill_rrect(Rect { x: r.x + 8.0 * s, y: r.y + 42.0 * s, w: r.w - 16.0 * s, h: r.h - 50.0 * s }, 8.0 * s, BG, Some(clip), 1.0);
                if r.y + 24.0 * s > clip.y {
                    self.label(&mut c, &title, r.x + 12.0 * s, r.y + 22.0 * s, 14.0 * s, TEXT, true, Some(r.w - 54.0 * s));
                }
                if r.y + 112.0 * s > clip.y {
                    self.label(&mut c, &url, r.x + 16.0 * s, r.y + 112.0 * s, 12.0 * s, MUTED, false, Some(r.w - 32.0 * s));
                }
                self.icon(&mut c, self.card_close_rect(i), "close", MUTED);
            }
        }
        if let Some(base) = &tabs_base {
            let top = self.content_top();
            mix_region(&mut c, base, Rect { x: 0.0, y: top, w: self.w as f32, h: self.h as f32 - top }, tabs_p);
        }
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_app(tag: &str) -> (App, PathBuf) {
        let dir = std::env::temp_dir().join(format!("mimi-ui-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (App::new(Some(dir.clone()), "test", 900, 600, 1.0), dir)
    }

    #[test]
    fn navigates_and_clicks_links() {
        let (mut app, dir) = temp_app("nav");
        let page = dir.join("a.html");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("b.html"), "<title>Page B</title><h1>Second</h1>").unwrap();
        std::fs::write(&page, "<title>Page A</title><p><a href='b.html' style='font-size:30px'>Go to B</a></p>").unwrap();
        app.wait_idle(20000);
        app.go(page.to_str().unwrap());
        app.wait_idle(20000);
        assert_eq!(app.browser.tab().title, "Page A");
        // click the link (it sits near the top-left of the content area)
        let top = app.content_top();
        app.handle(Input::Click { x: 40.0, y: top + 40.0, mods: Mods::default(), middle: false });
        app.wait_idle(20000);
        assert_eq!(app.browser.tab().title, "Page B");
        assert!(app.browser.back());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn menu_and_tab_switcher_fade_in_then_settle() {
        let (mut app, dir) = temp_app("fade");
        app.wait_idle(20000);
        app.handle(Input::Click { x: app.w as f32 - 20.0, y: 20.0, mods: Mods::default(), middle: false }); // menu button (desktop)
        if !app.menu_open {
            app.menu_open = true;
        }
        assert!(!app.busy(), "nothing is fading before the first frame is drawn");
        let first = app.render();
        assert!(app.busy(), "the first frame starts the fade");
        std::thread::sleep(std::time::Duration::from_millis(250));
        let settled = app.render();
        assert!(!app.busy(), "the fade ends and frames stop being forced");
        let m = app.menu_rect();
        let at = |c: &Canvas| {
            let i = (((m.y + m.h / 2.0) as u32 * c.w + (m.x + 10.0) as u32) * 4) as usize;
            c.data[i]
        };
        // mid-fade the menu surface is closer to the page behind it than once settled
        assert_ne!(at(&first), at(&settled));
        app.menu_open = false;
        app.render();
        assert!(app.menu_anim.get().is_none(), "closing resets the fade for the next open");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mix_region_blends_only_inside_the_rect() {
        let mut a = Canvas::new(4, 1, Color { r: 200, g: 200, b: 200, a: 255 });
        let b = Canvas::new(4, 1, Color { r: 0, g: 0, b: 0, a: 255 });
        mix_region(&mut a, &b, Rect { x: 1.0, y: 0.0, w: 2.0, h: 1.0 }, 0.5);
        assert_eq!((a.data[0], a.data[4], a.data[8], a.data[12]), (200, 100, 100, 200));
    }

    #[test]
    fn tabs_find_and_bookmarks() {
        let (mut app, dir) = temp_app("tabs");
        app.go("about:version");
        app.wait_idle(20000);
        app.handle(Input::Char { c: 't', mods: Mods { ctrl: true, ..Mods::default() } });
        app.go("about:compat");
        app.wait_idle(20000);
        assert_eq!(app.browser.tabs.len(), 2);
        app.handle(Input::Char { c: 'f', mods: Mods { ctrl: true, ..Mods::default() } });
        for ch in "webgpu".chars() {
            app.handle(Input::Char { c: ch, mods: Mods::default() });
        }
        assert_eq!(app.find.as_ref().unwrap().matches.len(), 1);
        app.handle(Input::Char { c: 'd', mods: Mods { ctrl: true, ..Mods::default() } });
        assert!(app.browser.is_bookmarked("about:compat"));
        app.handle(Input::Char { c: 'w', mods: Mods { ctrl: true, ..Mods::default() } });
        assert_eq!(app.browser.tabs.len(), 1);
        assert!(app.browser.reopen_closed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_survives_restart() {
        let (mut app, dir) = temp_app("sess");
        app.go("about:version");
        app.wait_idle(20000);
        app.save();
        drop(app);
        let app2 = App::new(Some(dir.clone()), "test", 900, 600, 1.0);
        assert_eq!(app2.browser.tab().url(), "about:version");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn focusing_address_selects_all_so_typing_replaces() {
        let (mut app, dir) = temp_app("sel");
        app.go("about:version");
        app.wait_idle(20000);
        app.handle(Input::Char { c: 'l', mods: Mods { ctrl: true, ..Mods::default() } });
        for ch in "1+1".chars() {
            app.handle(Input::Char { c: ch, mods: Mods::default() });
        }
        assert_eq!(app.addr, "1+1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn omnibox_suggestions_include_calculator() {
        let (mut app, dir) = temp_app("omni");
        app.handle(Input::Char { c: 'l', mods: Mods { ctrl: true, ..Mods::default() } });
        for ch in "12*(3+4)".chars() {
            app.handle(Input::Char { c: ch, mods: Mods::default() });
        }
        assert_eq!(app.sugg[0].0, "12*(3+4) = 84");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phone_layout_tab_switcher_and_back_key() {
        let (mut app, dir) = temp_app("phone");
        app.handle(Input::Resize { w: 900, h: 1950, scale: 2.5 });
        assert!(app.mobile());
        assert_eq!(app.tab_h(), 0.0);
        app.handle(Input::Click { x: 900.0 - 78.0 * 2.5, y: 30.0 * 2.5, mods: Mods::default(), middle: false });
        assert!(app.tabs_open);
        // "New" in the switcher opens a second tab and closes the switcher
        let nb = app.new_tab_btn_rect();
        app.handle(Input::Click { x: nb.x + 5.0, y: nb.y + 5.0, mods: Mods::default(), middle: false });
        assert!(!app.tabs_open);
        assert_eq!(app.browser.tabs.len(), 2);
        // Back closes the menu first
        app.handle(Input::Click { x: 900.0 - 30.0 * 2.5, y: 30.0 * 2.5, mods: Mods::default(), middle: false });
        assert!(app.menu_open);
        app.handle(Input::Key { key: Key::Back, mods: Mods::default() });
        assert!(!app.menu_open);
        // tapping the address wants the on-screen keyboard
        let a = app.addr_rect();
        app.handle(Input::Click { x: a.x + 100.0, y: a.y + 10.0, mods: Mods::default(), middle: false });
        assert!(app.wants_text());
        app.handle(Input::Key { key: Key::Back, mods: Mods::default() });
        assert!(!app.wants_text());
        let c = app.render();
        assert_eq!((c.w, c.h), (900, 1950));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn phone_keyboard_types_into_address_and_respects_insets() {
        let (mut app, dir) = temp_app("kb");
        app.handle(Input::Resize { w: 900, h: 1950, scale: 2.5 });
        app.set_insets(85.0, 35.0);
        assert!(app.addr_rect().y >= 85.0, "toolbar must sit below the status bar");
        assert!(app.content_top() > 85.0);
        let a = app.addr_rect();
        app.handle(Input::Click { x: a.x + 100.0, y: a.y + 10.0, mods: Mods::default(), middle: false });
        assert!(app.kb_visible());
        let tap = |app: &mut App, k: Kk| {
            let r = app.kb_keys().into_iter().find(|(_, kk)| *kk == k).expect("key").0;
            app.handle(Input::Click { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0, mods: Mods::default(), middle: false });
        };
        tap(&mut app, Kk::Shift);
        tap(&mut app, Kk::Ch('r'));
        tap(&mut app, Kk::Ch('u'));
        tap(&mut app, Kk::Ch('s'));
        tap(&mut app, Kk::Ch('t'));
        assert_eq!(app.addr, "Rust");
        tap(&mut app, Kk::Back);
        assert_eq!(app.addr, "Rus");
        tap(&mut app, Kk::Sym);
        tap(&mut app, Kk::Ch('@'));
        assert_eq!(app.addr, "Rus@");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn page_scripts_receive_clicks_and_typing() {
        let (mut app, dir) = temp_app("js");
        app.handle(Input::Resize { w: 900, h: 700, scale: 1.0 });
        let html = "<!doctype html><html><body><button id=b style='width:200px;height:40px'>go</button><p id=out>idle</p><input id=q name=q style='width:200px;height:30px'><p id=echo></p>\
<script>document.getElementById('b').addEventListener('click',function(){document.getElementById('out').textContent='clicked';});\
document.getElementById('q').addEventListener('input',function(e){document.getElementById('echo').textContent='typed:'+e.target.value;});</script></body></html>";
        let path = dir.join("t.html");
        std::fs::write(&path, html).unwrap();
        app.go(path.to_str().unwrap());
        app.wait_idle(8000);
        let words = |app: &App| -> String { app.pages.get(&app.browser.tab().id).unwrap().rendered.borrow().words.iter().map(|w| w.text.clone()).collect::<Vec<_>>().join(" ") };
        assert!(words(&app).contains("idle"), "{}", words(&app));
        let ct = app.content_top();
        let click_at = |app: &mut App, sel_y: f32| {
            app.handle(Input::Click { x: 30.0, y: ct + sel_y, mods: Mods::default(), middle: false });
            app.wait_idle(8000);
        };
        let nodes = app.pages.get(&app.browser.tab().id).unwrap().rendered.borrow().nodes.clone();
        let rect_of = |tag_idx: usize| nodes.iter().filter(|n| n.editable == (tag_idx == 1)).next().unwrap().rect;
        let _ = rect_of;
        // button is the first element box with height 40
        let b = nodes.iter().filter(|n| !n.editable && n.rect.w >= 190.0 && n.rect.w < 260.0 && n.rect.h >= 30.0 && n.rect.h < 80.0).last().unwrap_or_else(|| panic!("button box in {:?}", nodes)).rect;
        click_at(&mut app, b.y + 10.0);
        assert!(words(&app).contains("clicked"), "{}", words(&app));
        let q = app.pages.get(&app.browser.tab().id).unwrap().rendered.borrow().nodes.iter().find(|n| n.editable).expect("input box").rect;
        click_at(&mut app, q.y + 5.0);
        assert!(app.wants_text());
        for ch in "hi".chars() {
            app.handle(Input::Char { c: ch, mods: Mods::default() });
            app.wait_idle(8000);
        }
        assert!(words(&app).contains("typed:hi"), "{}", words(&app));
        app.handle(Input::Key { key: Key::Backspace, mods: Mods::default() });
        app.wait_idle(8000);
        assert!(words(&app).contains("typed:h") && !words(&app).contains("typed:hi"), "{}", words(&app));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn web_content_cannot_open_local_files_or_app_commands() {
        for href in ["file:///etc/passwd", "FILE:///etc/passwd", "view-source:file:///etc/passwd", "c:/Windows/win.ini", "/etc/passwd"] {
            assert!(opens_local_file(href), "{href}");
        }
        assert!(!opens_local_file("https://site.test/file:///x"));

        let (mut app, dir) = temp_app("local");
        app.handle(Input::Resize { w: 900, h: 700, scale: 1.0 });
        app.go("data:text/html,<p>untrusted</p>");
        app.wait_idle(8000);
        let before = app.browser.tab().url().to_string();
        app.open_from_page("file:///etc/passwd", false);
        app.open_from_page("file:///etc/passwd", true);
        app.open_from_page("mimi:reopen/0", false);
        assert_eq!(app.browser.tab().url(), before);
        assert_eq!(app.browser.tabs.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn settings_change_only_from_the_settings_page() {
        let (mut app, dir) = temp_app("settings");
        app.handle(Input::Resize { w: 900, h: 1950, scale: 2.5 });
        app.go("data:text/html,x");
        app.wait_idle(8000);
        app.go("mimi:settings/search/g");
        assert_eq!(app.browser.search, "ddg");
        app.go("about:settings");
        app.wait_idle(8000);
        app.go("mimi:settings/search/g");
        app.go("how do tabs work");
        assert!(app.browser.tab().url().starts_with("https://www.google.com/search"));
        // the phone toolbar's home button
        let h = app.home_rect();
        app.handle(Input::Click { x: h.x + h.w / 2.0, y: h.y + h.h / 2.0, mods: Mods::default(), middle: false });
        assert_eq!(app.browser.tab().url(), browser::START_PAGE);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shortcut_icons_become_small_data_images() {
        assert_eq!(favicon_url("https://github.com/a/b?c").unwrap().as_str(), "https://github.com/favicon.ico");
        assert!(favicon_url("file:///etc/passwd").is_none());
        let mut ico = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(128, 128, image::Rgba([255, 0, 0, 255])).write_to(&mut ico, image::ImageFormat::Png).unwrap();
        let data = icon_data_url(ico.get_ref()).unwrap();
        let loaded = crate::net::fetch(&url::Url::parse(&data).unwrap()).unwrap();
        assert_eq!(page::decode_image(&loaded.bytes).unwrap().w, 96);
        assert!(icon_data_url(b"<html>not found</html>").is_none());
    }

    #[test]
    fn a_tap_anywhere_on_a_settings_row_works() {
        let (mut app, dir) = temp_app("row");
        app.handle(Input::Resize { w: 720, h: 1600, scale: 2.0 });
        app.go("about:settings");
        app.wait_idle(8000);
        let id = app.browser.tab().id;
        let row = app.pages[&id].rendered.borrow().links.iter().find(|l| l.href == "mimi:settings/search/g").expect("Google row").rect;
        assert!(row.w > 500.0, "row is only {} wide", row.w);
        let y = app.content_top() + row.y + row.h / 2.0;
        app.handle(Input::Click { x: row.right() - 10.0, y, mods: Mods::default(), middle: false });
        assert_eq!(app.browser.search, "g");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn script_history_back_returns_to_the_previous_page() {
        let (mut app, dir) = temp_app("back");
        app.handle(Input::Resize { w: 900, h: 700, scale: 1.0 });
        app.go("about:version");
        app.wait_idle(8000);
        app.go("about:compat");
        app.wait_idle(8000);
        app.open_from_page("mimi:back", false);
        assert_eq!(app.browser.tab().url(), "about:version");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Pixel in the middle of the page area after scrolling to the very end.
    fn bottom_pixel(css: &str) -> (u8, u8, u8) {
        let (mut app, dir) = temp_app(&format!("tall{}", css.len()));
        let file = dir.join("tall.html");
        std::fs::write(&file, format!("<!doctype html><style>{css} body{{margin:0}} div{{height:20000px;background:#00f}} p{{margin:0;height:2000px;background:#f00}}</style><body><div></div><p></p></body>")).unwrap();
        app.go(file.to_str().unwrap());
        app.wait_idle(20000);
        app.handle(Input::Wheel { dy: 1e9 });
        let c = app.render();
        let o = (c.h as usize / 2 * c.w as usize + 100) * 4;
        (c.data[o], c.data[o + 1], c.data[o + 2])
    }

    #[test]
    fn very_long_pages_scroll_to_the_end() {
        assert_eq!(bottom_pixel(""), (255, 0, 0));
    }

    #[test]
    fn overflow_on_screen_high_body_does_not_clip_the_page() {
        assert_eq!(bottom_pixel("html,body{height:100%} body{overflow-x:hidden}"), (255, 0, 0));
        assert_eq!(bottom_pixel("html{height:100%;overflow:auto} body{height:100%}"), (255, 0, 0));
    }

    #[test]
    fn zoom_steps_through_levels_and_keeps_the_place() {
        let (mut app, dir) = temp_app("zoom");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("long.html");
        std::fs::write(&file, format!("<title>L</title><body>{}", "<p style='height:100px;margin:0'>x</p>".repeat(100))).unwrap();
        app.go(file.to_str().unwrap());
        app.wait_idle(20000);
        app.handle(Input::Wheel { dy: 4000.0 });
        let middle = |a: &App| (a.browser.tab().scroll + a.viewport_h() / 2.0) / a.page_height();
        let before = middle(&app);
        app.zoom_step(1);
        app.render(); // preview of the old picture
        app.wait_idle(20000);
        assert_eq!(app.current_zoom(), 1.1);
        assert!((middle(&app) - before).abs() < 0.01);
        app.pinch(2.0, 450.0, 300.0);
        app.pinch_end();
        app.wait_idle(20000);
        assert!((app.current_zoom() - 2.2).abs() < 0.01);
        app.zoom_reset();
        app.wait_idle(20000);
        assert_eq!(app.current_zoom(), 1.0);
        assert!((middle(&app) - before).abs() < 0.01);
    }
}
