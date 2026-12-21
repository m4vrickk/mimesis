//! Cookies and Web Storage, shared by the network and script threads.
//! In memory until `init` points it at a profile directory.

use cookie_store::{CookieStore, RawCookie};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use url::Url;

/// Per-origin Web Storage limit, in bytes of keys plus values.
const QUOTA: usize = 5 * 1024 * 1024;
const MAX_COOKIE: usize = 4096;

type Area = BTreeMap<String, String>;

#[derive(Default)]
struct Store {
    dir: Option<PathBuf>,
    cookies: CookieStore,
    local: HashMap<String, Area>,
    session: HashMap<String, Area>,
    cookies_dirty: bool,
    local_dirty: bool,
}

fn store() -> MutexGuard<'static, Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Load the data saved in `dir` and persist later changes there.
pub fn init(dir: &Path) {
    let cookies = std::fs::File::open(dir.join("cookies.json"))
        .ok()
        .and_then(|f| CookieStore::load_json(std::io::BufReader::new(f)).ok())
        .unwrap_or_default();
    let local = std::fs::read(dir.join("localstorage.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    *store() = Store { dir: Some(dir.to_path_buf()), cookies, local, ..Default::default() };
}

/// Write pending changes. Session cookies and `sessionStorage` are never written.
pub fn flush() {
    let mut s = store();
    let Some(dir) = s.dir.clone() else { return };
    if s.cookies_dirty {
        let mut out = vec![];
        if s.cookies.save_json(&mut out).is_ok() && write_private(&dir.join("cookies.json"), &out).is_ok() {
            s.cookies_dirty = false;
        }
    }
    if s.local_dirty {
        if let Ok(out) = serde_json::to_vec(&s.local) {
            if write_private(&dir.join("localstorage.json"), &out).is_ok() {
                s.local_dirty = false;
            }
        }
    }
}

/// Atomic replace, readable by the owner only.
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(&tmp)?.write_all(data)?;
    std::fs::rename(tmp, path)
}

/// Forget all cookies and Web Storage.
pub fn clear_all() {
    {
        let mut s = store();
        s.cookies = CookieStore::default();
        s.local.clear();
        s.session.clear();
        s.cookies_dirty = true;
        s.local_dirty = true;
    }
    flush();
}

fn is_web(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// Store one `Set-Cookie` value. `from_script` marks a `document.cookie` write.
pub fn set_cookie(url: &Url, header: &str, from_script: bool) {
    if !is_web(url) || header.len() > MAX_COOKIE {
        return;
    }
    let Ok(c) = RawCookie::parse(header.to_string()) else { return };
    let secure = c.secure() == Some(true);
    if secure && url.scheme() != "https" {
        return;
    }
    if c.name().starts_with("__Secure-") && !secure {
        return;
    }
    if c.name().starts_with("__Host-") && !(secure && c.domain().is_none() && c.path() == Some("/")) {
        return;
    }
    // No cookies for a whole public suffix such as `co.uk` or `github.io`.
    if let Some(d) = c.domain() {
        let d = d.trim_start_matches('.').to_ascii_lowercase();
        if url.host_str() != Some(d.as_str()) && psl::domain_str(&d).is_none() {
            return;
        }
    }
    let mut s = store();
    if from_script && (c.http_only() == Some(true) || s.cookies.matches(url).iter().any(|o| o.name() == c.name() && o.http_only() == Some(true))) {
        return;
    }
    // An error here means the cookie is invalid for this URL (or already expired).
    let _ = s.cookies.insert_raw(&c, url);
    s.cookies_dirty = true;
}

/// The `Cookie` request header, or with `for_script` the value of `document.cookie`.
pub fn cookie_header(url: &Url, for_script: bool) -> String {
    if !is_web(url) {
        return String::new();
    }
    let s = store();
    let mut found = s.cookies.matches(url);
    found.retain(|c| !(for_script && c.http_only() == Some(true)));
    // longer paths first, as browsers send them
    found.sort_by_key(|c| std::cmp::Reverse(c.path().map_or(0, str::len)));
    found.iter().map(|c| format!("{}={}", c.name(), c.value())).collect::<Vec<_>>().join("; ")
}

fn area<'a>(s: &'a mut Store, url: &Url, session: bool) -> &'a mut Area {
    // Non-web pages (file:, data:) get a throwaway area that is never saved.
    let map = if session || !is_web(url) { &mut s.session } else { &mut s.local };
    let key = if is_web(url) { url.origin().ascii_serialization() } else { url.to_string() };
    map.entry(key).or_default()
}

pub fn get_item(url: &Url, session: bool, key: &str) -> Option<String> {
    area(&mut store(), url, session).get(key).cloned()
}

pub fn keys(url: &Url, session: bool) -> Vec<String> {
    area(&mut store(), url, session).keys().cloned().collect()
}

/// Returns false when the write would exceed the quota.
pub fn set_item(url: &Url, session: bool, key: &str, value: &str) -> bool {
    let mut s = store();
    let a = area(&mut s, url, session);
    let used: usize = a.iter().filter(|(k, _)| *k != key).map(|(k, v)| k.len() + v.len()).sum();
    if used + key.len() + value.len() > QUOTA {
        return false;
    }
    a.insert(key.into(), value.into());
    s.local_dirty |= !session;
    true
}

pub fn remove_item(url: &Url, session: bool, key: &str) {
    let mut s = store();
    area(&mut s, url, session).remove(key);
    s.local_dirty |= !session;
}

pub fn clear_area(url: &Url, session: bool) {
    let mut s = store();
    area(&mut s, url, session).clear();
    s.local_dirty |= !session;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn cookie_rules() {
        let a = u("https://app.rules.co.uk/x");
        set_cookie(&a, "evil=1; Domain=co.uk", false);
        set_cookie(&a, "sid=s; HttpOnly; Secure; Path=/", false);
        set_cookie(&a, "sid=overwritten; Path=/", true);
        set_cookie(&a, "theme=dark", true);
        assert_eq!(cookie_header(&a, true), "theme=dark");
        assert!(cookie_header(&a, false).contains("sid=s"));
        assert!(!cookie_header(&a, false).contains("evil"));
        assert_eq!(cookie_header(&u("http://app.rules.co.uk/x"), false), "theme=dark");
        assert_eq!(cookie_header(&u("https://other.co.uk/"), false), "");
    }

    // One test owns `init`, which replaces the process-wide store.
    #[test]
    fn persists_across_restarts() {
        let dir = std::env::temp_dir().join(format!("mimi-storage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        init(&dir);
        let a = u("https://persist.example/");
        set_cookie(&a, "keep=1; Max-Age=3600", false);
        set_cookie(&a, "temp=1", false);
        assert!(set_item(&a, false, "k", "v"));
        assert!(set_item(&a, true, "s", "v"));
        assert!(!set_item(&a, false, "big", &"x".repeat(QUOTA)));
        flush();
        init(&dir);
        assert_eq!(cookie_header(&a, false), "keep=1");
        assert_eq!(get_item(&a, false, "k").as_deref(), Some("v"));
        assert_eq!(get_item(&a, true, "s"), None);
        clear_all();
        init(&dir);
        assert_eq!(cookie_header(&a, false), "");
        assert_eq!(get_item(&a, false, "k"), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
