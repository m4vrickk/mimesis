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

pub struct Options {
    pub data_dir: Option<PathBuf>,
    pub profile: String,
    pub initial: Option<String>,
}

pub fn run(event_loop: EventLoop<()>, opts: Options) {
    let window = Rc::new(WindowBuilder::new().with_title("Mimi").with_inner_size(winit::dpi::LogicalSize::new(1200.0, 800.0)).build(&event_loop).expect("window"));
    let context = softbuffer::Context::new(window.clone()).expect("softbuffer context");
    let mut surface = softbuffer::Surface::new(&context, window.clone()).expect("softbuffer surface");
    window.set_ime_allowed(true);

    let size = window.inner_size();
    let mut app = App::new(opts.data_dir.clone(), &opts.profile, size.width.max(1), size.height.max(1), window.scale_factor() as f32);
    if let Some(t) = &opts.initial {
        app.go(t);
    }

    let mut cursor = (0.0f32, 0.0f32);
    let mut mods = ModifiersState::empty();
    // touch gesture state: (last position, total travel, started)
    let mut touch: Option<((f32, f32), f32)> = None;

    let _ = event_loop.run(move |event, elwt| {
        elwt.set_control_flow(if app.busy() { ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(30)) } else { ControlFlow::Wait });
        match event {
            Event::AboutToWait => {
                if app.pump() {
                    window.request_redraw();
                }
            }
            Event::WindowEvent { event, .. } => match event {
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
                    app.handle(Input::Wheel { dy });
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
            },
            _ => {}
        }
    });
}

/// Android entry point (built as a cdylib by cargo-apk).
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;
    let data_dir = app.internal_data_path();
    let event_loop = winit::event_loop::EventLoopBuilder::new().with_android_app(app).build().expect("event loop");
    run(event_loop, Options { data_dir, profile: "default".into(), initial: None });
}
