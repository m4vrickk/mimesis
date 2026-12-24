//! Headless screenshots of the Mimi UI: cargo run --example ui_shot -- <out_dir>
use mimesis::ui::*;

fn ctrl() -> Mods { Mods { ctrl: true, ..Mods::default() } }

fn main() {
    let out = std::env::args().nth(1).unwrap_or(".".into());
    let dir = std::env::temp_dir().join("mimi-shot");
    let _ = std::fs::remove_dir_all(&dir);

    // Desktop
    let mut app = App::new(Some(dir.clone()), "shot", 1100, 700, 1.0);
    app.go(&std::fs::canonicalize("examples/hello.html").unwrap().to_string_lossy());
    app.wait_idle(30000);
    app.handle(Input::Char { c: 't', mods: ctrl() });
    app.go("about:compat");
    app.wait_idle(30000);
    app.handle(Input::Char { c: 't', mods: ctrl() });
    app.go("about:version");
    app.wait_idle(30000);
    app.handle(Input::Char { c: 'd', mods: ctrl() }); // bookmark it
    app.handle(Input::Click { x: 100.0, y: 20.0, mods: Mods::default(), middle: false }); // first tab
    app.handle(Input::Char { c: 'f', mods: ctrl() });
    for c in "engine".chars() { app.handle(Input::Char { c, mods: Mods::default() }); }
    app.render().save_png(&format!("{}/desktop.png", out)).unwrap();

    app.handle(Input::Key { key: Key::Escape, mods: Mods::default() });
    app.handle(Input::Char { c: 'l', mods: ctrl() });
    for c in "12*(3+4)".chars() { app.handle(Input::Char { c, mods: Mods::default() }); }
    app.render().save_png(&format!("{}/omnibox.png", out)).unwrap();

    // Phone: 360x780 dp at 2.5x
    let mut ph = App::new(Some(dir.join("phone")), "phone", 900, 1950, 2.5);
    ph.set_insets(85.0, 35.0);
    ph.wait_idle(30000);
    ph.render().save_png(&format!("{}/phone_newtab.png", out)).unwrap();
    ph.go(&std::fs::canonicalize("examples/hello.html").unwrap().to_string_lossy());
    ph.wait_idle(30000);
    ph.render().save_png(&format!("{}/phone.png", out)).unwrap();
    // open the menu (tap the three dots) and the tab switcher
    ph.handle(Input::Click { x: 832.0, y: 160.0, mods: Mods::default(), middle: false });
    settle(&ph); // menus fade in; capture the settled frame
    ph.render().save_png(&format!("{}/phone_menu.png", out)).unwrap();
    ph.handle(Input::Key { key: Key::Back, mods: Mods::default() });
    ph.handle(Input::Click { x: 730.0, y: 160.0, mods: Mods::default(), middle: false });
    settle(&ph);
    ph.render().save_png(&format!("{}/phone_tabs.png", out)).unwrap();
    ph.handle(Input::Key { key: Key::Back, mods: Mods::default() });
    ph.handle(Input::Key { key: Key::Back, mods: Mods::default() });
    ph.handle(Input::Click { x: 300.0, y: 85.0 + 30.0 * 2.5, mods: Mods::default(), middle: false });
    for c in "rust lang".chars() { ph.handle(Input::Char { c, mods: Mods::default() }); }
    ph.render().save_png(&format!("{}/phone_kb.png", out)).unwrap();
    println!("ok");
}

/// Draw one frame (which starts an overlay fade) and wait for the fade to finish.
fn settle(app: &App) {
    let _ = app.render();
    std::thread::sleep(std::time::Duration::from_millis(250));
}
