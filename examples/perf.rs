use mimesis::ui::{App, Input};
use std::time::Instant;
fn main() {
    let mut app = App::new(None, "perf", 1080, 2340, 2.75);
    app.set_native_ime(true);
    app.set_insets(90.0, 60.0);
    let path = std::env::args().nth(1).unwrap_or("examples/hello.html".into());
    app.go(&path);
    let t = Instant::now();
    while app.busy() && t.elapsed().as_secs() < 20 { app.pump(); std::thread::sleep(std::time::Duration::from_millis(5)); }
    app.pump();
    println!("load: {:?}", t.elapsed());
    let t = Instant::now();
    for i in 0..60 { app.handle(Input::Wheel { dy: 40.0 + (i % 3) as f32 }); let _c = app.render(); }
    println!("scroll+render x60: {:?} ({:.1} ms/frame)", t.elapsed(), t.elapsed().as_secs_f64() * 1000.0 / 60.0);
}
