//! Drives the real app loop for a few seconds and reports how many frames the page produced.
//! `cargo run --release --example anim_bench -- page.html`
use mimesis::ui::App;
use std::time::{Duration, Instant};

fn main() {
    let mut app = App::new(None, "bench", 1080, 2340, 2.75);
    app.set_native_ime(true);
    app.set_insets(90.0, 60.0);
    let path = std::env::args().nth(1).unwrap_or("examples/hello.html".into());
    app.go(&path);
    let t = Instant::now();
    while app.busy() && t.elapsed().as_secs() < 20 {
        app.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    println!("load: {:?}", t.elapsed());
    let (mut frames, start, mut last) = (0u32, Instant::now(), Vec::<f64>::new());
    let mut prev = Instant::now();
    while start.elapsed() < Duration::from_secs(4) {
        if app.pump() {
            frames += 1;
            last.push(prev.elapsed().as_secs_f64() * 1000.0);
            prev = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    last.sort_by(|a, b| a.total_cmp(b));
    let med = last.get(last.len() / 2).copied().unwrap_or(0.0);
    println!("{frames} frames in 4s = {:.1} fps (median interval {med:.0} ms)", frames as f64 / 4.0);
}
