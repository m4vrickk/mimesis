#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Mimi: desktop browser built on the Mimesis engine.
//!   mimi [--profile NAME] [url|search|path]

fn main() {
    let mut profile = "default".to_string();
    let mut initial: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--profile" => profile = args.next().unwrap_or(profile),
            other => initial = Some(other.to_string()),
        }
    }
    let event_loop = winit::event_loop::EventLoop::new().expect("event loop");
    mimesis::shell::run(event_loop, mimesis::shell::Options { insets: None, data_dir: None, profile, initial });
}
