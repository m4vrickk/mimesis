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

/// Responses kept so that a relayout (zoom) does not download the page again.
const CACHE_MAX: usize = 16 << 20;

type Cache = std::collections::HashMap<(String, bool), (Url, Vec<u8>, String)>;

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::new());
    static PREFER_CACHE: RefCell<bool> = const { RefCell::new(false) };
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
/// While on, `fetch` and `fetch_document` answer from earlier responses when they can.
pub fn set_prefer_cache(on: bool) {
    PREFER_CACHE.with(|p| *p.borrow_mut() = on);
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
    load(url, false)
}

/// Only local documents may pull in local files; a web or `data:` page never reads the disk.
pub fn may_access(document: &Url, target: &Url) -> bool {
    target.scheme() != "file" || document.scheme() == "file"
}

/// `fetch` on behalf of a document: its images, stylesheets and scripts.
pub fn fetch_for(document: &Url, url: &Url) -> Result<Resource, String> {
    if !may_access(document, url) {
        return Err(format!("{}: local files are not available to this page", url));
    }
    fetch(url)
}

pub fn fetch_text_for(document: &Url, url: &Url) -> Result<String, String> {
    fetch_for(document, url).map(|r| String::from_utf8_lossy(&r.bytes).into_owned())
}

/// Load a top-level page: sends and stores cookies. Returns the final URL and the text.
pub fn fetch_document(url: &Url) -> Result<(Url, String), String> {
    let r = load(url, true)?;
    Ok((r.url, String::from_utf8_lossy(&r.bytes).into_owned()))
}

fn load(url: &Url, navigation: bool) -> Result<Resource, String> {
    if !matches!(url.scheme(), "http" | "https") {
        return load_network(url, navigation);
    }
    let key = (url.to_string(), navigation);
    if PREFER_CACHE.with(|p| *p.borrow()) {
        if let Some((url, bytes, content_type)) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
            return Ok(Resource { url, bytes, content_type });
        }
    }
    let r = load_network(url, navigation)?;
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.remove(&key);
        if r.bytes.len() <= CACHE_MAX / 4 {
            if c.values().map(|v| v.1.len()).sum::<usize>() + r.bytes.len() > CACHE_MAX {
                c.clear();
            }
            c.insert(key, (r.url.clone(), r.bytes.clone(), r.content_type.clone()));
        }
    });
    Ok(r)
}

fn load_network(url: &Url, navigation: bool) -> Result<Resource, String> {
    let start = Instant::now();
    let upgrade = url.scheme() == "http" && !is_local_host(url) && UPGRADE.with(|u| *u.borrow());
    if upgrade {
        let mut https = url.clone();
        if https.set_scheme("https").is_ok() {
            if let Ok(r) = fetch_inner(&https, start, navigation) {
                return Ok(r);
            }
        }
    }
    fetch_inner(url, start, navigation)
}

fn fetch_inner(url: &Url, start: Instant, navigation: bool) -> Result<Resource, String> {
    let r = if navigation && matches!(url.scheme(), "http" | "https") { http_get(url, true) } else { fetch_raw(url) };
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
        "http" | "https" => http_get(url, false),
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
pub fn request(method: &str, url: &Url, headers: &[(String, String)], body: &[u8], page: &Url) -> Result<Response, String> {
    if !may_access(page, url) {
        return Err("local files are not available to this page".into());
    }
    let start = Instant::now();
    let mut url = url.clone();
    if url.scheme() == "http" && !is_local_host(&url) && UPGRADE.with(|u| *u.borrow()) {
        let _ = url.set_scheme("https");
    }
    let result = request_inner(method, &url, headers, body, page);
    match &result {
        Ok(r) => record(&url, r.status.to_string(), r.body.len(), start),
        Err(e) => record(&url, format!("ERR {}", e.chars().take(40).collect::<String>()), 0, start),
    }
    result
}

fn request_inner(method: &str, url: &Url, headers: &[(String, String)], body: &[u8], page: &Url) -> Result<Response, String> {
    match url.scheme() {
        // The engine does not enforce CORS, so cookies stay with the page's own origin.
        "http" | "https" => send(method, url, headers, body, Cookies::Origin(page.origin())),
        _ => {
            let r = fetch_raw(url)?;
            Ok(Response { status: 200, url: url.to_string(), headers: vec![("content-type".into(), r.content_type)], body: r.bytes })
        }
    }
}

enum Cookies {
    /// Subresources: none sent or stored.
    Never,
    /// Page navigation.
    Always,
    /// Script requests: only while every hop stays on this origin.
    Origin(url::Origin),
}

/// One HTTP exchange, following redirects so cookies are handled on every hop.
fn send(method: &str, url: &Url, headers: &[(String, String)], body: &[u8], mut cookies: Cookies) -> Result<Response, String> {
    ensure_tls();
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).max_redirects_will_error(false).build().into();
    let (mut url, mut method, mut body) = (url.clone(), method.to_string(), body.to_vec());
    let mut headers: Vec<(String, String)> = headers.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("cookie") && !k.eq_ignore_ascii_case("host")).cloned().collect();
    for _ in 0..=10 {
        if matches!(&cookies, Cookies::Origin(o) if *o != url.origin()) {
            cookies = Cookies::Never;
        }
        let with_cookies = !matches!(cookies, Cookies::Never);
        let mut b = ureq::http::Request::builder().method(method.as_str()).uri(url.as_str()).header("User-Agent", user_agent());
        for (k, v) in &headers {
            b = b.header(k.as_str(), v.as_str());
        }
        let jar = if with_cookies { crate::storage::cookie_header(&url, false) } else { String::new() };
        if !jar.is_empty() {
            b = b.header("Cookie", jar);
        }
        let req = b.body(body.clone()).map_err(|e| e.to_string())?;
        let mut resp = agent.run(req).map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        if with_cookies {
            for v in resp.headers().get_all("set-cookie") {
                if let Ok(v) = v.to_str() {
                    crate::storage::set_cookie(&url, v, false);
                }
            }
        }
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let next = resp.headers().get("location").and_then(|v| v.to_str().ok()).and_then(|l| url.join(l).ok());
            if let Some(next) = next {
                if !matches!(next.scheme(), "http" | "https") {
                    return Err("redirect to a non-web address".into());
                }
                if matches!(status, 301..=303) && method != "HEAD" {
                    method = "GET".into();
                    body.clear();
                    headers.retain(|(k, _)| !k.to_ascii_lowercase().starts_with("content-"));
                }
                if next.origin() != url.origin() {
                    headers.retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
                }
                url = next;
                continue;
            }
        }
        // never expose Set-Cookie (possibly HttpOnly) to scripts
        let hs = resp.headers().iter().filter(|(k, _)| k.as_str() != "set-cookie").filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().to_string(), v.to_string()))).collect();
        let body = resp.body_mut().read_to_vec().map_err(|e| e.to_string())?;
        return Ok(Response { status, url: url.to_string(), headers: hs, body });
    }
    Err("too many redirects".into())
}

/// GET for documents and subresources. The result carries the URL after redirects.
fn http_get(url: &Url, navigation: bool) -> Result<Resource, String> {
    let accept = [("Accept".to_string(), "text/html,application/xhtml+xml,*/*;q=0.8".to_string())];
    let r = send("GET", url, &accept, &[], if navigation { Cookies::Always } else { Cookies::Never })?;
    if r.status >= 400 {
        return Err(format!("{}: http status: {}", url, r.status));
    }
    let content_type = r.headers.iter().find(|(k, _)| k == "content-type").map_or_else(|| "application/octet-stream".into(), |(_, v)| v.clone());
    Ok(Resource { url: Url::parse(&r.url).map_err(|e| e.to_string())?, bytes: r.body, content_type })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    /// Replies to each request with the `Cookie` header it received.
    fn server() -> Url {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!("http://{}/", l.local_addr().unwrap())).unwrap();
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let lines: Vec<String> = BufReader::new(&c).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let got = lines.iter().find_map(|l| l.to_ascii_lowercase().strip_prefix("cookie: ").map(String::from)).unwrap_or_default();
                let head = if lines[0].contains(" /login ") { "302 Found\r\nLocation: /home\r\nSet-Cookie: sid=abc; HttpOnly" } else { "200 OK" };
                let _ = write!(c, "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", head, got.len(), got);
            }
        });
        base
    }

    #[test]
    fn cookies_over_http() {
        let base = server();
        let (url, body) = fetch_document(&base.join("login").unwrap()).unwrap();
        assert_eq!((url.path(), body.as_str()), ("/home", "sid=abc"));
        let echo = base.join("echo").unwrap();
        assert_eq!(request("GET", &echo, &[], &[], &base).unwrap().body, b"sid=abc");
        let other = Url::parse("https://elsewhere.example/").unwrap();
        assert!(request("GET", &echo, &[], &[], &other).unwrap().body.is_empty());
        assert_eq!(fetch_text(&echo).unwrap(), "");
    }

    #[test]
    fn only_local_documents_reach_local_files() {
        let path = std::env::temp_dir().join(format!("mimesis-local-{}.txt", std::process::id()));
        std::fs::write(&path, "secret").unwrap();
        let file = Url::from_file_path(&path).unwrap();
        for page in ["https://site.test/", "http://127.0.0.1/", "data:text/html,x", "about:blank"] {
            let page = Url::parse(page).unwrap();
            assert!(fetch_for(&page, &file).is_err(), "{page}");
            assert!(request("GET", &file, &[], &[], &page).is_err(), "{page}");
        }
        assert_eq!(fetch_text_for(&file, &file).unwrap(), "secret");
        assert_eq!(request("GET", &file, &[], &[], &file).unwrap().body, b"secret");
        let _ = std::fs::remove_file(path);
    }
}
