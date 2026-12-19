use mimesis::font::FontSystem;
use mimesis::omnibox::{self, Resolved};
use mimesis::page::{render_html, RenderOptions};
use mimesis::{about, features, net, reader};
use url::Url;

const HELP: &str = "usage: mimesis <url|file|about:page|search|calculation> [options]

  -o FILE            output PNG (default out.png)
  -w N / -H N        viewport width / height (default 1024x768)
  --zoom F           device scale factor (2 = HiDPI / phone), width/height are device px
  --viewport-only    render only the viewport instead of the full page
  --reader           reader mode (extract main article)
  --user-agent UA    override the user agent
  --no-https-upgrade do not try https for http URLs
  --net-log          print a network request table
  --dump-layout      print the layout box tree
  --dump-dom         print the DOM after scripts ran
  --features-md      print the feature status table as markdown
";

fn die(msg: &str) -> ! {
    eprintln!("{}", msg);
    std::process::exit(1)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{}", HELP);
        std::process::exit(if args.is_empty() { 2 } else { 0 });
    }
    let mut target = String::new();
    let mut out = "out.png".to_string();
    let mut opts = RenderOptions::default();
    let (mut want_reader, mut net_log) = (false, false);
    let mut i = 0;
    while i < args.len() {
        let next = |i: &mut usize| -> String {
            *i += 1;
            args.get(*i).cloned().unwrap_or_else(|| die("missing value for option"))
        };
        match args[i].as_str() {
            "-o" => out = next(&mut i),
            "-w" => opts.width = next(&mut i).parse().unwrap_or(1024),
            "-H" => opts.height = next(&mut i).parse().unwrap_or(768),
            "--viewport-only" => opts.full_page = false,
            "--zoom" => opts.zoom = next(&mut i).parse().unwrap_or(1.0),
            "--reader" => want_reader = true,
            "--user-agent" => net::set_user_agent(&next(&mut i)),
            "--no-https-upgrade" => net::set_https_upgrade(false),
            "--net-log" => net_log = true,
            "--dump-layout" => opts.dump_layout = true,
            "--dump-dom" => opts.dump_dom = true,
            "--features-md" => {
                print!("{}", features::markdown());
                return;
            }
            a => {
                if target.is_empty() {
                    target = a.to_string()
                } else {
                    target.push(' ');
                    target.push_str(a)
                }
            }
        }
        i += 1;
    }

    let fonts = FontSystem::load_system().unwrap_or_else(|e| die(&e));

    // Decide what to load.
    let (html, base): (String, Url) = if about::is_about(&target) {
        let page = about::page(&target, Some(&fonts)).unwrap_or_else(|| die(&format!("unknown internal page: {}", target)));
        (page, Url::parse("about:blank").unwrap())
    } else if let Some(rest) = target.strip_prefix("view-source:") {
        let u = Url::parse(rest).unwrap_or_else(|e| die(&format!("{}: {}", rest, e)));
        let src = net::fetch_text(&u).unwrap_or_else(|e| die(&e));
        (format!("<!doctype html><html><head><title>view-source:{u}</title></head><body style='margin:12px'><pre style='font-size:12px;white-space:pre-wrap'>{}</pre></body></html>", escape(&src)), u)
    } else if std::path::Path::new(&target).exists() {
        let p = std::fs::canonicalize(&target).unwrap();
        let u = Url::from_file_path(p).unwrap_or_else(|_| die("bad path"));
        (net::fetch_text(&u).unwrap_or_else(|e| die(&e)), u)
    } else {
        match omnibox::resolve(&target) {
            Resolved::Calc(v) => {
                println!("{} = {}", target.trim(), v);
                return;
            }
            Resolved::Convert(v) => {
                println!("{}", v);
                return;
            }
            Resolved::Url(u) | Resolved::Search { url: u, .. } => {
                if about::is_about(&u) {
                    let page = about::page(&u, Some(&fonts)).unwrap_or_else(|| die("unknown internal page"));
                    (page, Url::parse("about:blank").unwrap())
                } else {
                    let cleaned = omnibox::clean_url(&u);
                    let url = Url::parse(&cleaned).unwrap_or_else(|e| die(&format!("{}: {}", cleaned, e)));
                    (net::fetch_text(&url).unwrap_or_else(|e| die(&e)), url)
                }
            }
        }
    };

    let html = if want_reader {
        let dom = mimesis::html::parse(&html);
        match reader::extract(&dom) {
            Some(a) => reader::render_page(&a),
            None => die("reader mode: no article found"),
        }
    } else {
        html
    };

    let r = render_html(&html, &base, opts, &fonts);
    for l in &r.log {
        eprintln!("warn: {}", l);
    }
    if opts.dump_dom {
        println!("{}", r.dom_html);
    }
    if opts.dump_layout {
        print!("{}", r.layout_dump);
    }
    if net_log {
        println!("{:<6} {:>8} {:>7}  URL", "STATUS", "BYTES", "MS");
        for e in net::take_log() {
            println!("{:<6} {:>8} {:>7}  {}", e.status, e.bytes, e.ms, e.url);
        }
    }
    r.canvas.save_png(&out).unwrap_or_else(|e| die(&e));
    println!("rendered '{}' -> {} ({}x{})", r.title, out, r.canvas.w, r.canvas.h);
}
