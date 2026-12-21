//! Internal `about:` pages, generated as HTML and rendered by the engine itself.

use crate::features::{self, Status};
use crate::font::FontSystem;
use crate::omnibox::PROVIDERS;

const CSS: &str = "body{font-family:sans-serif;margin:0;background:#1c1b22;color:#fbfbfe}main{max-width:860px;margin:0 auto;padding:28px 24px}h1{font-size:28px;margin:0 0 6px}h2{font-size:18px;margin-top:28px}.sub{color:#a6a6b6;margin:0 0 18px}a{color:#8fb0ff}table{width:100%}th{text-align:left;background:#2b2a33}td,th{padding:6px 10px;border-bottom:1px solid #3e3d49}.pill{display:inline-block;padding:1px 9px;border-radius:10px;font-size:12px;color:#fff}.done{background:#1f9d57}.partial{background:#d98a00}.planned{background:#6b6f85}pre{background:#23222a;border:1px solid #3e3d49;padding:12px;white-space:pre-wrap;font-size:12px}code{background:#3e3d49;padding:1px 5px;border-radius:3px}.box{background:#23222a;border:1px solid #3e3d49;border-radius:8px;padding:14px 18px;margin:12px 0}";

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn wrap(title: &str, sub: &str, body: &str) -> String {
    format!("<!doctype html><html><head><title>{t}</title><style>{CSS}</style></head><body><main><h1>{t}</h1><p class=sub>{s}</p>{b}</main></body></html>", t = esc(title), s = esc(sub), b = body)
}

fn pill(s: Status) -> String {
    let c = match s {
        Status::Done => "done",
        Status::Partial => "partial",
        Status::Planned => "planned",
    };
    format!("<span class='pill {}'>{}</span>", c, s.label())
}

fn table(rows: &[(String, String)]) -> String {
    let mut t = String::from("<table>");
    for (k, v) in rows {
        t.push_str(&format!("<tr><th>{}</th><td>{}</td></tr>", esc(k), v));
    }
    t.push_str("</table>");
    t
}

pub fn is_about(input: &str) -> bool {
    input.trim().to_ascii_lowercase().starts_with("about:")
}

pub fn page(name: &str, fonts: Option<&FontSystem>) -> Option<String> {
    let key = name.trim().to_ascii_lowercase();
    let key = key.split(['?', '#']).next().unwrap_or("").to_string();
    let feat = features::find(&key)?;
    let ver = env!("CARGO_PKG_VERSION");
    Some(match key.as_str() {
        "about:blank" => "<!doctype html><html><head><title></title></head><body></body></html>".to_string(),
        "about:about" => {
            let mut b = String::from("<table>");
            for f in features::all().iter().filter(|f| f.name.starts_with("about:")) {
                b.push_str(&format!("<tr><td><code>{}</code></td><td>{}</td><td>{}</td></tr>", f.name, pill(f.status), esc(&f.note)));
            }
            b.push_str("</table>");
            wrap("Internal pages", "Every about: page and whether it is implemented.", &b)
        }
        "about:version" => wrap("Mimesis", "Browser engine written from scratch in Rust.", &table(&[
            ("Engine".into(), format!("Mimesis {}", ver)),
            ("Platform".into(), format!("{} / {}", std::env::consts::OS, std::env::consts::ARCH)),
            ("User agent".into(), esc(&crate::net::user_agent())),
            ("JavaScript".into(), "Boa (pure-Rust ECMAScript engine) + custom DOM bridge".into()),
            ("Text".into(), "rustybuzz (HarfBuzz port) shaping, fontdue rasterization".into()),
            ("Networking".into(), "ureq (HTTP/1.1 over rustls), file:, data:".into()),
        ])),
        "about:config" => wrap("Settings (read-only)", "Engine configuration. Editing is not implemented yet.", &table(&[
            ("net.https_upgrade".into(), "true".into()),
            ("net.max_images_per_page".into(), "60".into()),
            ("js.timer_budget".into(), "2000 ms virtual time, 500 callbacks".into()),
            ("search.default".into(), crate::omnibox::DEFAULT_PROVIDER.into()),
            ("layout.default_viewport".into(), "1024 x 768".into()),
            ("layout.max_page_height".into(), "16384 px".into()),
        ])),
        "about:fonts" => {
            let mut rows = vec![];
            if let Some(fs) = fonts {
                for n in fs.font_names() {
                    rows.push((n, "loaded".to_string()));
                }
            } else {
                rows.push(("(font system not available)".into(), "".into()));
            }
            wrap("Fonts", "Fonts discovered and loaded from the system.", &table(&rows))
        }
        "about:license" => wrap("License", "", &format!("<pre>{}</pre>", esc(include_str!("../../LICENSE")))),
        "about:credits" => wrap("Credits", "Open-source crates used by the engine.", &table(&[
            ("boa_engine".into(), "JavaScript engine".into()),
            ("rustybuzz".into(), "Text shaping".into()),
            ("fontdue".into(), "Glyph rasterization".into()),
            ("image".into(), "PNG / JPEG / GIF decoding and PNG output".into()),
            ("ureq".into(), "HTTP client".into()),
            ("url".into(), "URL parsing".into()),
        ])),
        "about:buildconfig" => wrap("Build configuration", "", &table(&[
            ("Version".into(), ver.into()),
            ("Profile".into(), if cfg!(debug_assertions) { "debug" } else { "release" }.into()),
            ("Target".into(), format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)),
        ])),
        "about:protocols" | "about:schemes" => wrap("URL schemes", "", &table(&[
            ("http, https".into(), "Supported (https preferred)".into()),
            ("file".into(), "Supported".into()),
            ("data".into(), "Supported (base64 and percent-encoded)".into()),
            ("about".into(), "Supported".into()),
            ("view-source".into(), "Supported".into()),
            ("ftp, ws, wss, blob".into(), "Not supported".into()),
        ])),
        "about:compat" => {
            let (d, p, pl) = features::counts();
            let mut b = format!("<div class=box><b>{}</b> implemented &middot; <b>{}</b> partial &middot; <b>{}</b> planned</div><table>", d, p, pl);
            for f in features::all() {
                b.push_str(&format!("<tr><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&f.name), pill(f.status), esc(&f.note)));
            }
            b.push_str("</table>");
            wrap("Feature compatibility", "Honest status of every tracked feature.", &b)
        }
        "about:rendering" => wrap("Rendering pipeline", "", "<div class=box><ol><li>Fetch (file, data, http/https)</li><li>HTML tokenizer and tree builder into an arena DOM</li><li>JavaScript runs against the DOM (scripts, DOMContentLoaded, timers, promises)</li><li>CSS parse, selector matching, cascade, inheritance, var(), calc(), media queries</li><li>Layout: block flow with margin collapsing, inline line breaking, flexbox, positioned boxes, images</li><li>Paint: display list, z-order, clipping, antialiased shapes, shaped text</li><li>Software raster to PNG</li></ol><p>Not yet: grid, tables, floats, transforms, canvas/WebGL, incremental layout.</p></div>"),
        "about:networking" => wrap("Networking", "", &table(&[
            ("Client".into(), "ureq with rustls".into()),
            ("HTTPS upgrade".into(), "http requests try https first and fall back".into()),
            ("Subresources".into(), "stylesheets, @import, scripts, images".into()),
            ("Inspector".into(), "run with <code>--net-log</code>".into()),
            ("Not implemented".into(), "HTTP/2, HTTP/3, cookies, cache, fetch() and XHR from JavaScript".into()),
        ])),
        "about:home" | "about:newtab" | "about:welcome" => {
            let (d, p, pl) = features::counts();
            wrap("Welcome to Mimesis", "A browser engine, built from the ground up.", &format!("<div class=box>Type a URL, a search, a calculation (<code>12*(3+4)</code>) or a conversion (<code>5 km to mi</code>).</div><div class=box>Feature status: {} implemented, {} partial, {} planned. See <code>about:compat</code>.</div>", d, p, pl))
        }
        "about:neterror" => wrap("This page can't be reached", "The server could not be contacted.", "<div class=box>Check the address, your connection, or try again.</div>"),
        "about:certerror" => wrap("Connection is not secure", "The site's certificate could not be verified.", "<div class=box>Mimesis refuses to load pages with invalid certificates.</div>"),
        "about:blocked" => wrap("Content blocked", "This content was blocked by a policy.", "<div class=box>Nothing was loaded.</div>"),
        "about:robots" => wrap("Robots", "", "<div class=box>We come in peace. Beep boop.</div>"),
        "about:reader" => wrap("Reader mode", "Distraction-free article view.", "<div class=box>Run <code>mimesis --reader &lt;url&gt;</code> to extract the main article using paragraph-density scoring.</div>"),
        "about:search" | "about:shortcuts" => {
            let mut rows = vec![];
            for p in PROVIDERS {
                rows.push((format!("{} {}", p.keyword, if p.keyword == crate::omnibox::DEFAULT_PROVIDER { "(default)" } else { "" }), format!("{} &mdash; <code>{}</code>", esc(p.name), esc(p.template))));
            }
            wrap("Search providers", "Type a keyword and a query: <keyword> <query>.", &table(&rows))
        }
        _ => wrap(&feat.name, &format!("Status: {}", feat.status.label()), &format!("<div class=box>{} This page is {}.</div>", pill(feat.status), if feat.status == Status::Planned { "planned but not implemented yet" } else { "available" })),
    })
}
