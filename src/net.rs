//! Resource loading: file://, data:, http(s)://

use url::Url;

#[cfg(not(target_os = "android"))]
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (compatible; Mimesis/0.1; +https://github.com/m4vrickk/mimesis)";
/// Phones identify as a mobile browser so sites send their mobile layout (m.wikipedia.org, etc.).
#[cfg(target_os = "android")]
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36 Mimi/0.2";

use std::cell::RefCell;
use std::time::Instant;

pub struct NetEntry {
    pub url: String,
    pub status: String,
    pub bytes: usize,
    pub ms: u128,
}

thread_local! {
    static LOG: RefCell<Vec<NetEntry>> = const { RefCell::new(Vec::new()) };
    static UA: RefCell<Option<String>> = const { RefCell::new(None) };
    static UPGRADE: RefCell<bool> = const { RefCell::new(true) };
}

pub fn set_user_agent(ua: &str) {
    UA.with(|u| *u.borrow_mut() = Some(ua.to_string()));
}
pub fn clear_user_agent() {
    UA.with(|u| *u.borrow_mut() = None);
}
pub fn user_agent() -> String {
    UA.with(|u| u.borrow().clone()).unwrap_or_else(|| DEFAULT_USER_AGENT.to_string())
}
pub fn set_https_upgrade(on: bool) {
    UPGRADE.with(|u| *u.borrow_mut() = on);
}
pub fn take_log() -> Vec<NetEntry> {
    LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))
}
fn record(url: &Url, status: String, bytes: usize, start: Instant) {
    LOG.with(|l| l.borrow_mut().push(NetEntry { url: url.to_string(), status, bytes, ms: start.elapsed().as_millis() }));
}

fn is_local_host(u: &Url) -> bool {
    match u.host_str() {
        Some(h) => h == "localhost" || h.starts_with("127.") || h.starts_with("10.") || h.starts_with("192.168.") || h.ends_with(".local") || h == "[::1]",
        None => true,
    }
}

pub struct Resource {
    pub url: Url,
    pub bytes: Vec<u8>,
    pub content_type: String,
}

fn decode_percent(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 && i + 2 <= b.len() - 1 {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn base64_decode(s: &str) -> Vec<u8> {
    let mut out = vec![];
    let (mut buf, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    out
}

pub fn fetch(url: &Url) -> Result<Resource, String> {
    let start = Instant::now();
    let upgrade = url.scheme() == "http" && !is_local_host(url) && UPGRADE.with(|u| *u.borrow());
    if upgrade {
        let mut https = url.clone();
        if https.set_scheme("https").is_ok() {
            if let Ok(r) = fetch_inner(&https, start) {
                return Ok(r);
            }
        }
    }
    fetch_inner(url, start)
}

fn fetch_inner(url: &Url, start: Instant) -> Result<Resource, String> {
    let r = fetch_raw(url);
    match &r {
        Ok(res) => record(url, "200".into(), res.bytes.len(), start),
        Err(e) => record(url, format!("ERR {}", e.chars().take(40).collect::<String>()), 0, start),
    }
    r
}

fn ensure_tls() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn fetch_raw(url: &Url) -> Result<Resource, String> {
    ensure_tls();
    match url.scheme() {
        "file" => {
            let path = url.to_file_path().map_err(|_| "bad file url".to_string())?;
            let bytes = std::fs::read(&path).map_err(|e| format!("{}: {}", path.display(), e))?;
            let ct = match path.extension().and_then(|e| e.to_str()) {
                Some("html") | Some("htm") => "text/html",
                Some("css") => "text/css",
                Some("js") => "text/javascript",
                Some("png") => "image/png",
                Some("jpg") | Some("jpeg") => "image/jpeg",
                Some("gif") => "image/gif",
                _ => "application/octet-stream",
            };
            Ok(Resource { url: url.clone(), bytes, content_type: ct.into() })
        }
        "data" => {
            let rest = &url.as_str()[5..];
            let (meta, data) = rest.split_once(',').ok_or("bad data url")?;
            let is_b64 = meta.ends_with(";base64");
            let ct = meta.trim_end_matches(";base64").split(';').next().unwrap_or("text/plain");
            let bytes = if is_b64 { base64_decode(data) } else { decode_percent(data) };
            Ok(Resource { url: url.clone(), bytes, content_type: if ct.is_empty() { "text/plain".into() } else { ct.into() } })
        }
        "http" | "https" => {
            let mut resp = ureq::get(url.as_str())
                .header("User-Agent", &user_agent())
                .header("Accept", "text/html,application/xhtml+xml,*/*;q=0.8")
                .call()
                .map_err(|e| format!("{}: {}", url, e))?;
            let ct = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("application/octet-stream")
                .to_string();
            let bytes = resp.body_mut().read_to_vec().map_err(|e| e.to_string())?;
            Ok(Resource { url: url.clone(), bytes, content_type: ct })
        }
        other => Err(format!("unsupported scheme: {}", other)),
    }
}

pub fn fetch_text(url: &Url) -> Result<String, String> {
    let r = fetch(url)?;
    Ok(String::from_utf8_lossy(&r.bytes).into_owned())
}

pub struct Response {
    pub status: u16,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// General request for `fetch()`/XHR: any method, non-2xx statuses are returned, not errors.
pub fn request(method: &str, url: &Url, headers: &[(String, String)], body: &[u8]) -> Result<Response, String> {
    let start = Instant::now();
    let mut url = url.clone();
    if url.scheme() == "http" && !is_local_host(&url) && UPGRADE.with(|u| *u.borrow()) {
        let _ = url.set_scheme("https");
    }
    let result = request_inner(method, &url, headers, body);
    match &result {
        Ok(r) => record(&url, r.status.to_string(), r.body.len(), start),
        Err(e) => record(&url, format!("ERR {}", e.chars().take(40).collect::<String>()), 0, start),
    }
    result
}

fn request_inner(method: &str, url: &Url, headers: &[(String, String)], body: &[u8]) -> Result<Response, String> {
    match url.scheme() {
        "http" | "https" => {
            ensure_tls();
            let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
            let mut b = ureq::http::Request::builder().method(method).uri(url.as_str()).header("User-Agent", user_agent());
            for (k, v) in headers {
                b = b.header(k.as_str(), v.as_str());
            }
            let req = b.body(body.to_vec()).map_err(|e| e.to_string())?;
            let mut resp = agent.run(req).map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            let hs = resp.headers().iter().filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().to_string(), v.to_string()))).collect();
            let body = resp.body_mut().read_to_vec().map_err(|e| e.to_string())?;
            Ok(Response { status, url: url.to_string(), headers: hs, body })
        }
        _ => {
            let r = fetch_raw(url)?;
            Ok(Response { status: 200, url: url.to_string(), headers: vec![("content-type".into(), r.content_type)], body: r.bytes })
        }
    }
}
