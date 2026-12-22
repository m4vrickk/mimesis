//! Windowing shell (winit + softbuffer): forwards input to `ui::App` and presents its pixels.
//! Shared by the Windows/Linux/macOS binary and the Android entry point.

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use winit::event::{ElementState, Event, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ControlFlow, EventLoop};
use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
use winit::window::WindowBuilder;

use crate::ui::{App, Input, Key, Mods};

fn mods_of(m: ModifiersState) -> Mods {
    Mods { ctrl: m.control_key() || m.super_key(), shift: m.shift_key(), alt: m.alt_key() }
}

/// Returns (top, bottom) system-bar insets in device pixels given (window height, scale);
/// `None` when the system cannot say yet.
pub type InsetFn = Box<dyn Fn(u32, f32) -> Option<(f32, f32)>>;

pub struct Options {
    pub insets: Option<InsetFn>,
    pub data_dir: Option<PathBuf>,
    pub profile: String,
    pub initial: Option<String>,
}

pub fn run(event_loop: EventLoop<()>, opts: Options) {
    // The window, surface and app are created on `Resumed`: Android has no native window
    // before that event (creating one earlier panics), and it can be destroyed/recreated
    // on Suspended/Resumed.
    type Win = Rc<winit::window::Window>;
    let mut window_o: Option<Win> = None;
    let mut surface_o: Option<softbuffer::Surface<Win, Win>> = None;
    let mut app_o: Option<App> = None;
    let mut started_target = opts.initial.clone();
    let mut last_insets = (-1.0f32, -1.0f32);
    let mut last_inset_poll: Option<Instant> = None;
    let mut insets_known = opts.insets.is_none();

    let mut cursor = (0.0f32, 0.0f32);
    let mut mods = ModifiersState::empty();
    // touch gesture state: (last position, total travel, started)
    let mut touch: Option<((f32, f32), f32)> = None;

    let _ = event_loop.run(move |event, elwt| {
        let busy = app_o.as_ref().map(|a| a.busy()).unwrap_or(false);
        elwt.set_control_flow(if busy || !insets_known { ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(30)) } else { ControlFlow::Wait });
        match event {
            Event::Resumed => {
                if let Some(app) = app_o.as_mut() {
                    app.set_visible(true);
                }
                let window = match &window_o {
                    Some(w) => w.clone(),
                    None => {
                        let w = Rc::new(
                            WindowBuilder::new()
                                .with_title("Mimi")
                                .with_inner_size(winit::dpi::LogicalSize::new(1200.0, 800.0))
                                .build(elwt)
                                .expect("window"),
                        );
                        w.set_ime_allowed(true);
                        window_o = Some(w.clone());
                        w
                    }
                };
                // (Re)create the surface: on Android the native window is new after each resume.
                if let Ok(ctx) = softbuffer::Context::new(window.clone()) {
                    surface_o = softbuffer::Surface::new(&ctx, window.clone()).ok();
                }
                let size = window.inner_size();
                match app_o.as_mut() {
                    Some(app) => {
                        app.handle(Input::Resize { w: size.width.max(1), h: size.height.max(1), scale: window.scale_factor() as f32 });
                    }
                    None => {
                        let mut app = App::new(opts.data_dir.clone(), &opts.profile, size.width.max(1), size.height.max(1), window.scale_factor() as f32);
                        if let Some(t) = started_target.take() {
                            app.go(&t);
                        }
                        app_o = Some(app);
                    }
                }
                window.request_redraw();
            }
            Event::Suspended => {
                if let Some(app) = app_o.as_mut() {
                    app.set_visible(false);
                }
                surface_o = None;
            }
            Event::AboutToWait => {
                if let (Some(app), Some(window)) = (app_o.as_mut(), window_o.as_ref()) {
                    let mut redraw = app.pump();
                    let due = last_inset_poll.map_or(true, |t| t.elapsed() > Duration::from_millis(400));
                    if let (true, Some(f)) = (due, &opts.insets) {
                        last_inset_poll = Some(Instant::now());
                        let scale = window.scale_factor() as f32;
                        let got = f(window.inner_size().height, scale);
                        insets_known = got.is_some();
                        // until Android answers, assume the usual 24dp status bar and no navigation bar
                        let ins = got.unwrap_or((24.0 * scale, 0.0));
                        if ins != last_insets {
                            last_insets = ins;
                            app.set_insets(ins.0, ins.1);
                            redraw = true;
                        }
                    }
                    if redraw {
                        window.request_redraw();
                    }
                    // sleep until the next page timer; pump() may just have started a turn
                    let poll = app.busy().then(|| Instant::now() + Duration::from_millis(16));
                    if let Some(at) = poll.into_iter().chain(app.next_wake()).min() {
                        elwt.set_control_flow(ControlFlow::WaitUntil(at));
                    }
                }
            }
            Event::WindowEvent { event, .. } => {
              let (Some(window), Some(app)) = (window_o.clone(), app_o.as_mut()) else { return };
              match event {
                WindowEvent::Occluded(hidden) => {
                    if let Some(app) = app_o.as_mut() {
                        app.set_visible(!hidden);
                    }
                }
                WindowEvent::CloseRequested => {
                    app.save();
                    elwt.exit();
                }
                WindowEvent::Resized(s) => {
                    if s.width > 0 && s.height > 0 {
                        app.handle(Input::Resize { w: s.width, h: s.height, scale: window.scale_factor() as f32 });
                        window.request_redraw();
                    }
                }
                WindowEvent::ScaleFactorChanged { .. } => {
                    let s = window.inner_size();
                    app.handle(Input::Resize { w: s.width.max(1), h: s.height.max(1), scale: window.scale_factor() as f32 });
                    window.request_redraw();
                }
                WindowEvent::ModifiersChanged(m) => mods = m.state(),
                WindowEvent::CursorMoved { position, .. } => cursor = (position.x as f32, position.y as f32),
                WindowEvent::MouseInput { state: ElementState::Pressed, button, .. } => {
                    let middle = button == MouseButton::Middle;
                    if button == MouseButton::Left || middle {
                        app.handle(Input::Click { x: cursor.0, y: cursor.1, mods: mods_of(mods), middle });
                        window.request_redraw();
                    }
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    let dy = match delta {
                        MouseScrollDelta::LineDelta(_, y) => -y * 60.0 * window.scale_factor() as f32,
                        MouseScrollDelta::PixelDelta(p) => -p.y as f32,
                    };
                    if mods_of(mods).ctrl {
                        app.zoom_step(if dy < 0.0 { 1 } else { -1 });
                    } else {
                        app.handle(Input::Wheel { dy });
                    }
                    window.request_redraw();
                }
                WindowEvent::Touch(t) => {
                    let p = (t.location.x as f32, t.location.y as f32);
                    match t.phase {
                        TouchPhase::Started => touch = Some((p, 0.0)),
                        TouchPhase::Moved => {
                            if let Some((last, travel)) = touch {
                                let dy = last.1 - p.1;
                                touch = Some((p, travel + (p.0 - last.0).abs() + dy.abs()));
                                app.handle(Input::Wheel { dy });
                                window.request_redraw();
                            }
                        }
                        TouchPhase::Ended => {
                            if let Some((_, travel)) = touch.take() {
                                if travel < 12.0 * window.scale_factor() as f32 {
                                    app.handle(Input::Click { x: p.0, y: p.1, mods: Mods::default(), middle: false });
                                    window.request_redraw();
                                }
                            }
                        }
                        TouchPhase::Cancelled => touch = None,
                    }
                }
                WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                    let m = mods_of(mods);
                    let named = match &event.logical_key {
                        WKey::Named(NamedKey::Enter) => Some(Key::Enter),
                        WKey::Named(NamedKey::Backspace) => Some(Key::Backspace),
                        WKey::Named(NamedKey::Delete) => Some(Key::Delete),
                        WKey::Named(NamedKey::Escape) => Some(Key::Escape),
                        WKey::Named(NamedKey::Tab) => Some(Key::Tab),
                        WKey::Named(NamedKey::ArrowLeft) => Some(Key::Left),
                        WKey::Named(NamedKey::ArrowRight) => Some(Key::Right),
                        WKey::Named(NamedKey::ArrowUp) => Some(Key::Up),
                        WKey::Named(NamedKey::ArrowDown) => Some(Key::Down),
                        WKey::Named(NamedKey::PageUp) => Some(Key::PageUp),
                        WKey::Named(NamedKey::PageDown) => Some(Key::PageDown),
                        WKey::Named(NamedKey::Home) => Some(Key::Home),
                        WKey::Named(NamedKey::End) => Some(Key::End),
                        WKey::Named(NamedKey::F5) => Some(Key::F5),
                        WKey::Named(NamedKey::GoBack) | WKey::Named(NamedKey::BrowserBack) => Some(Key::Back),
                        _ => None,
                    };
                    if let Some(key) = named {
                        app.handle(Input::Key { key, mods: m });
                    } else if let WKey::Character(s) = &event.logical_key {
                        if let Some(c) = s.chars().next() {
                            if m.ctrl {
                                app.handle(Input::Char { c: c.to_ascii_lowercase(), mods: m });
                            } else {
                                for ch in event.text.as_deref().unwrap_or(s.as_str()).chars() {
                                    app.handle(Input::Char { c: ch, mods: Mods::default() });
                                }
                            }
                        }
                    } else if matches!(event.logical_key, WKey::Named(NamedKey::Space)) {
                        app.handle(Input::Char { c: ' ', mods: m });
                    }
                    window.request_redraw();
                }
                WindowEvent::Ime(winit::event::Ime::Commit(text)) => {
                    app.handle(Input::Paste(text));
                    window.request_redraw();
                }
                WindowEvent::RedrawRequested => {
                    let size = window.inner_size();
                    let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return };
                    let Some(surface) = surface_o.as_mut() else { return };
                    if surface.resize(w, h).is_err() {
                        return;
                    }
                    let canvas = app.render();
                    if let Ok(mut buf) = surface.buffer_mut() {
                        let n = buf.len().min((canvas.w * canvas.h) as usize);
                        if canvas.w == size.width {
                            for (i, px) in canvas.data.chunks_exact(4).take(n).enumerate() {
                                buf[i] = (px[0] as u32) << 16 | (px[1] as u32) << 8 | px[2] as u32;
                            }
                        }
                        let _ = buf.present();
                    }
                }
                _ => {}
              }
            }
            _ => {}
        }
    });
}
