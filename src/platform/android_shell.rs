//! Android shell on `GameActivity` (via `android-activity`), without winit.
//!
//! Why not winit: its Android backend has no input-method bridge, so Gboard could only send raw
//! key events (no swipe typing, autocorrect, voice or emoji). GameActivity owns a real
//! `InputConnection`; this shell mirrors the focused text field into it and applies whole-text
//! updates back to the app, which is exactly what an IME expects.

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use android_activity::input::{ImeOptions, InputEvent, InputType, KeyAction, Keycode, MotionAction, TextInputAction, TextInputState, TextSpan};
use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent};
use raw_window_handle::{AndroidNdkWindowHandle, DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle, WindowHandle};

use crate::ui::{App, Input, Key, Mods, TextKind};

/// The `ANativeWindow`, as something softbuffer can draw into.
struct Win(android_activity::ndk::native_window::NativeWindow);

impl HasWindowHandle for Win {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let h = AndroidNdkWindowHandle::new(self.0.ptr().cast());
        // SAFETY: the pointer stays valid as long as `self.0` is alive, which outlives the borrow.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::AndroidNdk(h)) })
    }
}

impl HasDisplayHandle for Win {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::android())
    }
}

type Surface = softbuffer::Surface<Rc<Win>, Rc<Win>>;

struct Shell {
    app: AndroidApp,
    data_dir: Option<PathBuf>,
    win: Option<Rc<Win>>,
    surface: Option<Surface>,
    ui: Option<App>,
    last_insets: (f32, f32),
    insets_known: bool,
    last_inset_poll: Option<Instant>,
    // touch gesture: last position, total travel, last move time
    touch: Option<((f32, f32), f32)>,
    velocity: f32,
    last_move: Option<Instant>,
    fling: f32,
    // two-finger pinch: starting distance (None when not pinching)
    pinch: Option<f32>,
    // input-method mirror
    ime_active: bool,
    ime_epoch: u64,
    ime_text: String,
    redraw: bool,
    quit: bool,
    input_ready: bool,
}

fn key_of(code: Keycode) -> Option<Key> {
    Some(match code {
        Keycode::Enter | Keycode::NumpadEnter => Key::Enter,
        Keycode::Del => Key::Backspace,
        Keycode::ForwardDel => Key::Delete,
        Keycode::Escape => Key::Escape,
        Keycode::Tab => Key::Tab,
        Keycode::DpadLeft => Key::Left,
        Keycode::DpadRight => Key::Right,
        Keycode::DpadUp => Key::Up,
        Keycode::DpadDown => Key::Down,
        Keycode::PageUp => Key::PageUp,
        Keycode::PageDown => Key::PageDown,
        Keycode::MoveHome => Key::Home,
        Keycode::MoveEnd => Key::End,
        Keycode::F5 => Key::F5,
        _ => return None,
    })
}

impl Shell {
    fn scale(&self) -> f32 {
        self.app.config().density().map(|d| d as f32 / 160.0).filter(|s| *s > 0.5).unwrap_or(2.75)
    }

    fn window_size(&self) -> Option<(u32, u32)> {
        let w = self.win.as_ref()?;
        Some((w.0.width().max(1) as u32, w.0.height().max(1) as u32))
    }

    fn attach_window(&mut self) {
        let Some(nw) = self.app.native_window() else { return };
        let win = Rc::new(Win(nw));
        self.surface = softbuffer::Context::new(win.clone()).ok().and_then(|ctx| softbuffer::Surface::new(&ctx, win.clone()).ok());
        self.win = Some(win);
        let (w, h) = self.window_size().unwrap_or((1, 1));
        let scale = self.scale();
        match self.ui.as_mut() {
            Some(ui) => {
                ui.handle(Input::Resize { w, h, scale });
            }
            None => {
                let mut ui = App::new(self.data_dir.clone(), "default", w, h, scale);
                ui.set_native_ime(true);
                self.ui = Some(ui);
            }
        }
        self.redraw = true;
    }

    fn detach_window(&mut self) {
        self.surface = None;
        self.win = None;
        if let Some(ui) = self.ui.as_ref() {
            ui.save();
        }
    }

    fn resized(&mut self) {
        if let (Some((w, h)), scale) = (self.window_size(), self.scale()) {
            if let Some(ui) = self.ui.as_mut() {
                ui.handle(Input::Resize { w, h, scale });
            }
        }
        self.redraw = true;
    }

    fn draw(&mut self) {
        let (Some((w, h)), Some(surface), Some(ui)) = (self.window_size(), self.surface.as_mut(), self.ui.as_mut()) else { return };
        let (Some(nw), Some(nh)) = (NonZeroU32::new(w), NonZeroU32::new(h)) else { return };
        if surface.resize(nw, nh).is_err() {
            return;
        }
        let canvas = ui.render();
        if let Ok(mut buf) = surface.buffer_mut() {
            if canvas.w == w {
                let n = buf.len().min((canvas.w * canvas.h) as usize);
                // RGBA bytes -> 0RGB words; a straight word loop that the compiler vectorises
                for (dst, src) in buf[..n].iter_mut().zip(canvas.data.chunks_exact(4)) {
                    let v = u32::from_le_bytes([src[0], src[1], src[2], src[3]]);
                    *dst = ((v & 0xff) << 16) | (v & 0xff00) | ((v >> 16) & 0xff);
                }
            }
            let _ = buf.present();
        }
    }

    fn poll_insets(&mut self) {
        let due = self.last_inset_poll.map_or(true, |t| t.elapsed() > Duration::from_millis(if self.ime_active { 80 } else { 400 }));
        if !due {
            return;
        }
        self.last_inset_poll = Some(Instant::now());
        let got = crate::android_insets::system_insets(self.app.vm_as_ptr(), self.app.activity_as_ptr()).map(|(_l, top, _r, bottom)| (top as f32, bottom as f32));
        self.insets_known = got.is_some();
        let scale = self.scale();
        let ins = got.unwrap_or((24.0 * scale, 0.0));
        if ins != self.last_insets {
            self.last_insets = ins;
            if let Some(ui) = self.ui.as_mut() {
                ui.set_insets(ins.0, ins.1);
            }
            self.redraw = true;
        }
    }

    /// Keep the OS input method showing the same text as the focused field.
    fn sync_ime(&mut self) {
        let Some(ui) = self.ui.as_mut() else { return };
        match ui.text_state() {
            Some(st) => {
                let push = |app: &AndroidApp, text: &str, all: bool| {
                    let end = text.len();
                    app.set_text_input_state(TextInputState { text: text.to_string(), selection: TextSpan { start: if all { 0 } else { end }, end }, compose_region: None });
                };
                if !self.ime_active || st.epoch != self.ime_epoch {
                    let (ty, action) = match st.kind {
                        TextKind::Address => (InputType::TYPE_CLASS_TEXT | InputType::TYPE_TEXT_VARIATION_URI, TextInputAction::Go),
                        TextKind::Find => (InputType::TYPE_CLASS_TEXT, TextInputAction::Search),
                        TextKind::Field => (InputType::TYPE_CLASS_TEXT | InputType::TYPE_TEXT_VARIATION_WEB_EDIT_TEXT, TextInputAction::Go),
                    };
                    self.app.set_ime_editor_info(ty, action, ImeOptions::IME_FLAG_NO_FULLSCREEN);
                    push(&self.app, &st.text, st.select_all);
                    self.ime_active = true;
                    self.ime_epoch = st.epoch;
                    self.ime_text = st.text;
                    self.app.show_soft_input(true);
                } else if st.text != self.ime_text {
                    // the app changed the text itself (e.g. a suggestion was tapped)
                    push(&self.app, &st.text, false);
                    self.ime_text = st.text;
                }
            }
            None => {
                if self.ime_active {
                    self.ime_active = false;
                    self.app.hide_soft_input(false);
                }
            }
        }
    }

    fn handle_input(&mut self, ev: &InputEvent) -> InputStatus {
        let Some(ui) = self.ui.as_mut() else { return InputStatus::Unhandled };
        match ev {
            InputEvent::MotionEvent(m) => {
                // two fingers: pinch to zoom (live preview, relayout when a finger lifts)
                if m.pointer_count() >= 2 {
                    let (a, b) = (m.pointer_at_index(0), m.pointer_at_index(1));
                    let d = ((a.x() - b.x()).powi(2) + (a.y() - b.y()).powi(2)).sqrt();
                    if self.pinch.is_none() {
                        self.pinch = Some(d.max(1.0));
                        self.touch = None; // a pinch is neither a tap nor a scroll
                        self.fling = 0.0;
                    }
                    let start = self.pinch.unwrap_or(1.0);
                    ui.pinch(d / start, (a.x() + b.x()) / 2.0, (a.y() + b.y()) / 2.0);
                    self.redraw = true;
                    return InputStatus::Handled;
                }
                if self.pinch.take().is_some() {
                    // the gesture just dropped to one finger or ended
                    ui.pinch_end();
                    self.redraw = true;
                    self.touch = None;
                    return InputStatus::Handled;
                }
                let p = m.pointer_at_index(0);
                let (x, y) = (p.x(), p.y());
                let scale = self.app.config().density().map(|d| d as f32 / 160.0).unwrap_or(2.75);
                match m.action() {
                    MotionAction::Down => {
                        self.touch = Some(((x, y), 0.0));
                        self.fling = 0.0;
                        self.velocity = 0.0;
                        self.last_move = Some(Instant::now());
                    }
                    MotionAction::Move => {
                        if let Some((last, travel)) = self.touch {
                            let dy = last.1 - y;
                            self.touch = Some(((x, y), travel + (x - last.0).abs() + dy.abs()));
                            // only scroll once the finger has clearly moved, so taps stay taps
                            if travel + (x - last.0).abs() + dy.abs() > 8.0 * scale {
                                ui.handle(Input::Wheel { dy });
                                let now = Instant::now();
                                let dt = self.last_move.map_or(16.0, |t| now.duration_since(t).as_secs_f32() * 1000.0).max(1.0);
                                self.velocity = 0.6 * self.velocity + 0.4 * (dy / dt * 16.0);
                                self.last_move = Some(now);
                                self.redraw = true;
                            }
                        }
                    }
                    MotionAction::Up => {
                        if let Some(((lx, ly), travel)) = self.touch.take() {
                            if travel < 12.0 * scale {
                                ui.handle(Input::Click { x: lx, y: ly, mods: Mods::default(), middle: false });
                            } else if self.velocity.abs() > 2.0 && self.last_move.map_or(false, |t| t.elapsed() < Duration::from_millis(80)) {
                                self.fling = self.velocity;
                            }
                            self.redraw = true;
                        }
                    }
                    MotionAction::Cancel => self.touch = None,
                    _ => {}
                }
                InputStatus::Handled
            }
            InputEvent::KeyEvent(k) => {
                let code = k.key_code();
                if code == Keycode::Back {
                    if ui.can_go_back() {
                        if k.action() == KeyAction::Down {
                            ui.handle(Input::Key { key: Key::Back, mods: Mods::default() });
                            self.redraw = true;
                        }
                        return InputStatus::Handled;
                    }
                    return InputStatus::Unhandled; // let Android close the app
                }
                if k.action() == KeyAction::Down {
                    if let Some(key) = key_of(code) {
                        ui.handle(Input::Key { key, mods: Mods::default() });
                        self.redraw = true;
                        return InputStatus::Handled;
                    }
                }
                InputStatus::Unhandled
            }
            InputEvent::TextEvent(state) => {
                if self.ime_active && state.text != self.ime_text {
                    self.ime_text = state.text.clone();
                    ui.set_text(&state.text);
                    self.redraw = true;
                }
                InputStatus::Handled
            }
            InputEvent::TextAction(_) => {
                ui.handle(Input::Key { key: Key::Enter, mods: Mods::default() });
                self.redraw = true;
                InputStatus::Handled
            }
            _ => InputStatus::Unhandled,
        }
    }

    fn drain_input(&mut self) {
        let app = self.app.clone();
        if let Ok(mut it) = app.input_events_iter() {
            while it.next(|ev| self.handle_input(ev)) {}
        }
    }

    fn frame(&mut self) {
        let busy = self.ui.as_ref().map_or(false, |u| u.busy());
        if let Some(ui) = self.ui.as_mut() {
            if ui.pump() {
                self.redraw = true;
            }
            if self.fling.abs() > 0.5 {
                ui.handle(Input::Wheel { dy: self.fling });
                self.fling *= 0.94;
                self.redraw = true;
            } else {
                self.fling = 0.0;
            }
        }
        self.poll_insets();
        self.sync_ime();
        if self.redraw || busy {
            self.redraw = false;
            self.draw();
        }
    }
}

/// Android entry point: `libmimesis.so` is loaded by `MainActivity` (a `GameActivity` subclass).
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    let data_dir = app.internal_data_path();
    let mut sh = Shell {
        app: app.clone(),
        data_dir,
        win: None,
        surface: None,
        ui: None,
        last_insets: (-1.0, -1.0),
        insets_known: false,
        last_inset_poll: None,
        touch: None,
        velocity: 0.0,
        last_move: None,
        fling: 0.0,
        pinch: None,
        ime_active: false,
        ime_epoch: 0,
        ime_text: String::new(),
        redraw: true,
        quit: false,
        input_ready: false,
    };
    while !sh.quit {
        let animating = sh.fling.abs() > 0.5 || sh.touch.is_some();
        let busy = sh.ui.as_ref().map_or(false, |u| u.busy());
        let timeout = if animating || busy || !sh.insets_known { 16 } else if sh.ime_active { 60 } else { 250 };
        let mut timeout = Duration::from_millis(timeout);
        if let Some(at) = sh.ui.as_ref().and_then(|u| u.next_wake()) {
            timeout = timeout.min(at.saturating_duration_since(std::time::Instant::now()));
        }
        app.poll_events(Some(timeout), |event| {
            if let PollEvent::Main(main) = event {
                match main {
                    MainEvent::InitWindow { .. } => sh.attach_window(),
                    MainEvent::TerminateWindow { .. } => sh.detach_window(),
                    MainEvent::WindowResized { .. } | MainEvent::ContentRectChanged { .. } => sh.resized(),
                    MainEvent::RedrawNeeded { .. } => sh.redraw = true,
                    MainEvent::InputAvailable => sh.input_ready = true,
                    MainEvent::Resume { .. } => {
                        if let Some(ui) = sh.ui.as_mut() {
                            ui.set_visible(true);
                        }
                    }
                    MainEvent::Pause | MainEvent::SaveState { .. } => {
                        if let Some(ui) = sh.ui.as_mut() {
                            if matches!(main, MainEvent::Pause) {
                                ui.set_visible(false);
                            }
                            ui.save();
                        }
                    }
                    MainEvent::Destroy => sh.quit = true,
                    _ => {}
                }
            }
        });
        // input is drained on every turn: key and text events can arrive without a wake-up
        sh.input_ready = false;
        sh.drain_input();
        sh.frame();
    }
}
