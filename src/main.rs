use mimesis::font::FontSystem;
use mimesis::page::{render_html, RenderOptions};
use url::Url;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: mimesis <url|file> [-o out.png] [-w 1024] [-H 768] [--viewport-only]");
        std::process::exit(2);
    }
    let mut target = String::new();
    let mut out = "out.png".to_string();
    let mut opts = RenderOptions::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" => { i += 1; out = args[i].clone(); }
            "-w" => { i += 1; opts.width = args[i].parse().unwrap_or(1024); }
            "-H" => { i += 1; opts.height = args[i].parse().unwrap_or(768); }
            "--viewport-only" => opts.full_page = false,
            a => target = a.to_string(),
        }
        i += 1;
    }
    let url = Url::parse(&target).or_else(|_| {
        let p = std::fs::canonicalize(&target).map_err(|e| format!("{}: {}", target, e))?;
        Url::from_file_path(p).map_err(|_| "bad path".to_string())
    });
    let url = match url { Ok(u) => u, Err(e) => { eprintln!("{}", e); std::process::exit(1) } };
    let fonts = match FontSystem::load_system() { Ok(f) => f, Err(e) => { eprintln!("{}", e); std::process::exit(1) } };
    let html = match mimesis::net::fetch_text(&url) { Ok(h) => h, Err(e) => { eprintln!("{}", e); std::process::exit(1) } };
    let r = render_html(&html, &url, opts, &fonts);
    for l in &r.log { eprintln!("warn: {}", l); }
    if let Err(e) = r.canvas.save_png(&out) { eprintln!("{}", e); std::process::exit(1) }
    println!("rendered '{}' -> {} ({}x{})", r.title, out, r.canvas.w, r.canvas.h);
}
