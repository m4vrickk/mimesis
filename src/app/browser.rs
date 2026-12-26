//! Browser state: tabs, history, bookmarks, sessions, profiles, per-site settings.
//! Pure logic (no UI, no engine), so it is unit-testable and shared by every shell.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::layout::Rect;
use crate::omnibox;
use crate::page::WordRect;

pub const START_PAGE: &str = "about:home";

// ---------------------------------------------------------------------------
// Escaping for the line-based storage format
// ---------------------------------------------------------------------------

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "")
}

fn unesc(s: &str) -> String {
    let mut o = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('t') => o.push('\t'),
                Some('n') => o.push('\n'),
                Some(x) => o.push(x),
                None => {}
            }
        } else {
            o.push(c);
        }
    }
    o
}

fn fields(line: &str) -> Vec<String> {
    line.split('\t').map(unesc).collect()
}

fn row(cols: &[&str]) -> String {
    cols.iter().map(|c| esc(c)).collect::<Vec<_>>().join("\t")
}

// ---------------------------------------------------------------------------
// URL normalisation (used for duplicate detection)
// ---------------------------------------------------------------------------

pub fn normalize_url(u: &str) -> String {
    let cleaned = omnibox::clean_url(u);
    match url::Url::parse(&cleaned) {
        Ok(mut p) => {
            p.set_fragment(None);
            let mut s = p.to_string();
            if s.ends_with('/') && p.path() == "/" && p.query().is_none() {
                s.pop();
            }
            s.to_ascii_lowercase_host()
        }
        Err(_) => cleaned.trim().to_string(),
    }
}

trait LowerHost {
    fn to_ascii_lowercase_host(self) -> String;
}
impl LowerHost for String {
    // `url` already lowercases the host; kept as a seam for future normalisation rules.
    fn to_ascii_lowercase_host(self) -> String {
        self
    }
}

pub fn host_of(u: &str) -> String {
    url::Url::parse(u).ok().and_then(|p| p.host_str().map(|h| h.trim_start_matches("www.").to_string())).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Tabs
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub id: u64,
    pub history: Vec<String>,
    pub index: usize,
    pub title: String,
    pub scroll: f32,
    pub loading: bool,
    pub reader: bool,
    pub pinned: bool,
}

impl Tab {
    pub fn url(&self) -> &str {
        self.history.get(self.index).map(|s| s.as_str()).unwrap_or(START_PAGE)
    }
    pub fn can_back(&self) -> bool {
        self.index > 0
    }
    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.history.len()
    }
    pub fn display_title(&self) -> String {
        if self.title.trim().is_empty() {
            let u = self.url();
            let h = host_of(u);
            if h.is_empty() { u.to_string() } else { h }
        } else {
            self.title.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClosedTab {
    pub history: Vec<String>,
    pub index: usize,
    pub title: String,
}

// ---------------------------------------------------------------------------
// History, bookmarks, site settings
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub visits: u32,
    pub last_visit: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SiteSettings {
    pub zoom: f32,
    pub user_agent: Option<String>,
    pub reader: bool,
    /// permission name ("geolocation", "notifications", ...) -> allowed
    pub permissions: BTreeMap<String, bool>,
}

impl Default for SiteSettings {
    fn default() -> Self {
        SiteSettings { zoom: 1.0, user_agent: None, reader: false, permissions: BTreeMap::new() }
    }
}

// ---------------------------------------------------------------------------
// Browser
// ---------------------------------------------------------------------------

pub struct Browser {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub closed: Vec<ClosedTab>,
    pub history: Vec<HistoryEntry>,
    pub bookmarks: Vec<Bookmark>,
    pub sites: BTreeMap<String, SiteSettings>,
    pub start_page: String,
    /// Keyword of the search provider used for typed queries.
    pub search: String,
    next_id: u64,
    clock: u64,
}

impl Default for Browser {
    fn default() -> Self {
        Self::new()
    }
}

impl Browser {
    pub fn new() -> Browser {
        let mut b = Browser { tabs: vec![], active: 0, closed: vec![], history: vec![], bookmarks: vec![], sites: BTreeMap::new(), start_page: START_PAGE.into(), search: crate::omnibox::DEFAULT_PROVIDER.into(), next_id: 1, clock: 0 };
        b.new_tab(None);
        b
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }
    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    pub fn new_tab(&mut self, url: Option<&str>) -> usize {
        let u = url.map(|s| s.to_string()).unwrap_or_else(|| self.start_page.clone());
        let t = Tab { id: self.next_id, history: vec![u], index: 0, title: String::new(), scroll: 0.0, loading: false, reader: false, pinned: false };
        self.next_id += 1;
        self.tabs.push(t);
        self.active = self.tabs.len() - 1;
        self.active
    }

    /// Open `url` in a new tab, or switch to an existing tab showing the same page.
    pub fn open_or_switch(&mut self, url: &str) -> usize {
        let n = normalize_url(url);
        if let Some(i) = self.tabs.iter().position(|t| normalize_url(t.url()) == n) {
            self.active = i;
            return i;
        }
        self.new_tab(Some(url))
    }

    pub fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        let t = self.tabs.remove(i);
        if t.url() != START_PAGE || t.history.len() > 1 {
            self.closed.push(ClosedTab { history: t.history, index: t.index, title: t.title });
            if self.closed.len() > 25 {
                self.closed.remove(0);
            }
        }
        if self.tabs.is_empty() {
            self.new_tab(None);
        } else if self.active > i || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
        }
    }

    pub fn reopen_closed(&mut self) -> bool {
        let Some(c) = self.closed.pop() else { return false };
        let t = Tab { id: self.next_id, history: c.history, index: c.index, title: c.title, scroll: 0.0, loading: false, reader: false, pinned: false };
        self.next_id += 1;
        self.tabs.push(t);
        self.active = self.tabs.len() - 1;
        true
    }

    pub fn activate(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.active = i;
        }
    }

    pub fn next_tab(&mut self) {
        self.active = (self.active + 1) % self.tabs.len();
    }
    pub fn prev_tab(&mut self) {
        self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
    }

    /// Navigate the active tab, dropping forward history.
    pub fn navigate(&mut self, url: &str) {
        let t = self.tab_mut();
        if t.url() == url {
            return;
        }
        t.history.truncate(t.index + 1);
        t.history.push(url.to_string());
        t.index = t.history.len() - 1;
        t.scroll = 0.0;
    }

    /// Replace the current entry (used after the app resolves a search or redirect to its final URL).
    pub fn replace_current(&mut self, url: &str) {
        let t = self.tab_mut();
        if t.index < t.history.len() {
            t.history[t.index] = url.to_string();
        }
    }

    pub fn back(&mut self) -> bool {
        let t = self.tab_mut();
        if t.can_back() {
            t.index -= 1;
            t.scroll = 0.0;
            true
        } else {
            false
        }
    }

    pub fn forward(&mut self) -> bool {
        let t = self.tab_mut();
        if t.can_forward() {
            t.index += 1;
            t.scroll = 0.0;
            true
        } else {
            false
        }
    }

    // ---- history ----

    pub fn record_visit(&mut self, url: &str, title: &str) {
        if url.starts_with("about:") && url != "about:home" && false {
            return;
        }
        let now = self.tick();
        if let Some(e) = self.history.iter_mut().find(|e| e.url == url) {
            e.visits += 1;
            e.last_visit = now;
            if !title.is_empty() {
                e.title = title.to_string();
            }
        } else {
            self.history.push(HistoryEntry { url: url.to_string(), title: title.to_string(), visits: 1, last_visit: now });
        }
        let t = self.tab_mut();
        if !title.is_empty() {
            t.title = title.to_string();
        }
    }

    /// Token search over title + url, ranked by match quality, then frequency and recency.
    pub fn search_history(&self, query: &str, limit: usize) -> Vec<&HistoryEntry> {
        let toks: Vec<String> = query.to_ascii_lowercase().split_whitespace().map(|s| s.to_string()).collect();
        if toks.is_empty() {
            let mut all: Vec<&HistoryEntry> = self.history.iter().collect();
            all.sort_by(|a, b| b.last_visit.cmp(&a.last_visit));
            all.truncate(limit);
            return all;
        }
        let mut scored: Vec<(f32, &HistoryEntry)> = self
            .history
            .iter()
            .filter_map(|e| {
                let (t, u) = (e.title.to_ascii_lowercase(), e.url.to_ascii_lowercase());
                let mut score = 0.0;
                for tok in &toks {
                    if t.starts_with(tok.as_str()) {
                        score += 3.0;
                    } else if t.contains(tok.as_str()) {
                        score += 2.0;
                    } else if u.contains(tok.as_str()) {
                        score += 1.0;
                    } else {
                        return None;
                    }
                }
                Some((score + (e.visits as f32).ln_1p() * 0.5 + e.last_visit as f32 * 0.0001, e))
            })
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        scored.into_iter().take(limit).map(|(_, e)| e).collect()
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    // ---- tabs search / duplicates ----

    pub fn search_tabs(&self, query: &str) -> Vec<usize> {
        let q = query.to_ascii_lowercase();
        self.tabs.iter().enumerate().filter(|(_, t)| t.title.to_ascii_lowercase().contains(&q) || t.url().to_ascii_lowercase().contains(&q)).map(|(i, _)| i).collect()
    }

    /// Pairs (first, duplicate) of tabs showing the same normalised URL.
    pub fn duplicate_tabs(&self) -> Vec<(usize, usize)> {
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        let mut dups = vec![];
        for (i, t) in self.tabs.iter().enumerate() {
            let n = normalize_url(t.url());
            if let Some(&first) = seen.get(&n) {
                dups.push((first, i));
            } else {
                seen.insert(n, i);
            }
        }
        dups
    }

    pub fn close_duplicates(&mut self) -> usize {
        let mut dups: Vec<usize> = self.duplicate_tabs().into_iter().map(|(_, d)| d).collect();
        dups.sort_unstable_by(|a, b| b.cmp(a));
        let n = dups.len();
        for d in dups {
            self.close_tab(d);
        }
        n
    }

    // ---- bookmarks ----

    pub fn is_bookmarked(&self, url: &str) -> bool {
        let n = normalize_url(url);
        self.bookmarks.iter().any(|b| normalize_url(&b.url) == n)
    }

    /// Adds a bookmark; returns false (and merges tags) if the normalised URL already exists.
    pub fn add_bookmark(&mut self, url: &str, title: &str, tags: &[&str]) -> bool {
        let n = normalize_url(url);
        if let Some(b) = self.bookmarks.iter_mut().find(|b| normalize_url(&b.url) == n) {
            for t in tags {
                let t = t.trim().to_ascii_lowercase();
                if !t.is_empty() && !b.tags.contains(&t) {
                    b.tags.push(t);
                }
            }
            return false;
        }
        let mut tg: Vec<String> = vec![];
        for t in tags {
            let t = t.trim().to_ascii_lowercase();
            if !t.is_empty() && !tg.contains(&t) {
                tg.push(t);
            }
        }
        self.bookmarks.push(Bookmark { url: url.to_string(), title: title.to_string(), tags: tg });
        true
    }

    pub fn remove_bookmark(&mut self, url: &str) {
        let n = normalize_url(url);
        self.bookmarks.retain(|b| normalize_url(&b.url) != n);
    }

    pub fn toggle_bookmark(&mut self, url: &str, title: &str) -> bool {
        if self.is_bookmarked(url) {
            self.remove_bookmark(url);
            false
        } else {
            self.add_bookmark(url, title, &[]);
            true
        }
    }

    pub fn tag_bookmark(&mut self, url: &str, tag: &str) {
        let n = normalize_url(url);
        let tag = tag.trim().to_ascii_lowercase();
        if let Some(b) = self.bookmarks.iter_mut().find(|b| normalize_url(&b.url) == n) {
            if !tag.is_empty() && !b.tags.contains(&tag) {
                b.tags.push(tag);
            }
        }
    }

    /// `tag:rust` filters by tag; other tokens match title, url or tags.
    pub fn search_bookmarks(&self, query: &str) -> Vec<&Bookmark> {
        let toks: Vec<String> = query.to_ascii_lowercase().split_whitespace().map(|s| s.to_string()).collect();
        self.bookmarks
            .iter()
            .filter(|b| {
                toks.iter().all(|t| {
                    if let Some(tag) = t.strip_prefix("tag:") {
                        b.tags.iter().any(|x| x == tag)
                    } else {
                        b.title.to_ascii_lowercase().contains(t.as_str()) || b.url.to_ascii_lowercase().contains(t.as_str()) || b.tags.iter().any(|x| x.contains(t.as_str()))
                    }
                })
            })
            .collect()
    }

    /// Removes duplicate bookmarks (by normalised URL), merging tags. Returns how many were removed.
    pub fn dedupe_bookmarks(&mut self) -> usize {
        let before = self.bookmarks.len();
        let old = std::mem::take(&mut self.bookmarks);
        for b in old {
            let tags: Vec<&str> = b.tags.iter().map(|s| s.as_str()).collect();
            self.add_bookmark(&b.url, &b.title, &tags);
        }
        before - self.bookmarks.len()
    }

    // ---- per-site settings ----

    pub fn site(&self, host: &str) -> SiteSettings {
        self.sites.get(host).cloned().unwrap_or_default()
    }

    pub fn site_mut(&mut self, host: &str) -> &mut SiteSettings {
        self.sites.entry(host.to_string()).or_default()
    }

    pub fn set_permission(&mut self, host: &str, name: &str, allowed: bool) {
        self.site_mut(host).permissions.insert(name.to_string(), allowed);
    }

    /// `None` = not decided yet (ask).
    pub fn permission(&self, host: &str, name: &str) -> Option<bool> {
        self.sites.get(host).and_then(|s| s.permissions.get(name).copied())
    }

    // ---- session / export ----

    pub fn session_text(&self) -> String {
        let mut o = String::from("mimi-session 1\n");
        o.push_str(&format!("active\t{}\n", self.active));
        for t in &self.tabs {
            let hist = t.history.iter().map(|h| esc(h)).collect::<Vec<_>>().join("\u{1f}");
            o.push_str(&format!("tab\t{}\t{}\t{}\t{}\t{}\n", t.index, t.pinned as u8, esc(&t.title), t.reader as u8, hist));
        }
        o
    }

    pub fn restore_session(&mut self, text: &str) -> bool {
        let mut lines = text.lines();
        if lines.next() != Some("mimi-session 1") {
            return false;
        }
        let mut tabs = vec![];
        let mut active = 0;
        for l in lines {
            let f: Vec<&str> = l.splitn(6, '\t').collect();
            match f.first().copied() {
                Some("active") if f.len() >= 2 => active = f[1].parse().unwrap_or(0),
                Some("tab") if f.len() == 6 => {
                    let history: Vec<String> = f[5].split('\u{1f}').map(unesc).filter(|s| !s.is_empty()).collect();
                    if history.is_empty() {
                        continue;
                    }
                    let index = f[1].parse::<usize>().unwrap_or(0).min(history.len() - 1);
                    tabs.push(Tab { id: self.next_id + tabs.len() as u64, history, index, title: unesc(f[3]), scroll: 0.0, loading: false, reader: f[4] == "1", pinned: f[2] == "1" });
                }
                _ => {}
            }
        }
        if tabs.is_empty() {
            return false;
        }
        self.next_id += tabs.len() as u64;
        self.tabs = tabs;
        self.active = active.min(self.tabs.len() - 1);
        true
    }

    /// Markdown list of open tabs ("Tab Session Export").
    pub fn export_tabs_markdown(&self) -> String {
        let mut o = String::from("# Open tabs\n\n");
        for t in &self.tabs {
            o.push_str(&format!("- [{}]({})\n", t.display_title().replace(['[', ']'], ""), t.url()));
        }
        o
    }

    /// Everything user-owned in one text bundle ("Browser Data Import/Export").
    pub fn export_all(&self) -> String {
        let mut o = String::from("mimi-export 1\n");
        o.push_str(&format!("start\t{}\n", esc(&self.start_page)));
        o.push_str(&format!("search\t{}\n", esc(&self.search)));
        for b in &self.bookmarks {
            o.push_str(&format!("bookmark\t{}\n", row(&[&b.url, &b.title, &b.tags.join(",")])));
        }
        for h in &self.history {
            o.push_str(&format!("history\t{}\n", row(&[&h.url, &h.title, &h.visits.to_string(), &h.last_visit.to_string()])));
        }
        for (host, s) in &self.sites {
            let perms = s.permissions.iter().map(|(k, v)| format!("{}={}", k, *v as u8)).collect::<Vec<_>>().join(",");
            o.push_str(&format!("site\t{}\n", row(&[host, &s.zoom.to_string(), s.user_agent.as_deref().unwrap_or(""), &(s.reader as u8).to_string(), &perms])));
        }
        o
    }

    pub fn import_all(&mut self, text: &str) -> bool {
        let mut lines = text.lines();
        if lines.next() != Some("mimi-export 1") {
            return false;
        }
        for l in lines {
            let Some((kind, rest)) = l.split_once('\t') else { continue };
            let f = fields(rest);
            match (kind, f.len()) {
                ("start", 1) => self.start_page = f[0].clone(),
                ("search", 1) => self.search = f[0].clone(),
                ("bookmark", 3) => {
                    let tags: Vec<&str> = f[2].split(',').collect();
                    self.add_bookmark(&f[0], &f[1], &tags);
                }
                ("history", 4) => {
                    if !self.history.iter().any(|h| h.url == f[0]) {
                        self.history.push(HistoryEntry { url: f[0].clone(), title: f[1].clone(), visits: f[2].parse().unwrap_or(1), last_visit: f[3].parse().unwrap_or(0) });
                    }
                }
                ("site", 5) => {
                    let s = self.site_mut(&f[0]);
                    s.zoom = f[1].parse().unwrap_or(1.0);
                    s.user_agent = if f[2].is_empty() { None } else { Some(f[2].clone()) };
                    s.reader = f[3] == "1";
                    for p in f[4].split(',').filter(|p| !p.is_empty()) {
                        if let Some((k, v)) = p.split_once('=') {
                            s.permissions.insert(k.to_string(), v == "1");
                        }
                    }
                }
                _ => {}
            }
        }
        self.clock = self.history.iter().map(|h| h.last_visit).max().unwrap_or(0);
        true
    }
}

// ---------------------------------------------------------------------------
// Profiles (separate data directories)
// ---------------------------------------------------------------------------

pub fn default_data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("MIMI_DATA_DIR") {
        return d.into();
    }
    if let Ok(a) = std::env::var("APPDATA") {
        return Path::new(&a).join("Mimi");
    }
    if let Ok(h) = std::env::var("HOME") {
        return Path::new(&h).join(".mimi");
    }
    PathBuf::from(".mimi")
}

pub struct Profile {
    pub name: String,
    pub dir: PathBuf,
}

impl Profile {
    pub fn open(base: &Path, name: &str) -> Profile {
        let safe: String = name.chars().filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_').collect();
        let safe = if safe.is_empty() { "default".to_string() } else { safe };
        let dir = base.join("profiles").join(&safe);
        let _ = std::fs::create_dir_all(&dir);
        Profile { name: safe, dir }
    }

    pub fn list(base: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(base.join("profiles")).map(|rd| rd.flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    pub fn save(&self, b: &Browser) -> std::io::Result<()> {
        std::fs::write(self.dir.join("session.txt"), b.session_text())?;
        std::fs::write(self.dir.join("data.txt"), b.export_all())
    }

    pub fn load(&self) -> Browser {
        let mut b = Browser::new();
        if let Ok(t) = std::fs::read_to_string(self.dir.join("data.txt")) {
            b.import_all(&t);
        }
        if let Ok(t) = std::fs::read_to_string(self.dir.join("session.txt")) {
            b.restore_session(&t);
        }
        b
    }
}

// ---------------------------------------------------------------------------
// Find in page
// ---------------------------------------------------------------------------

/// Find `query` (case-insensitive) in the page's words; returns one rect per matching word,
/// including phrases that span several words.
pub fn find_in_page(words: &[WordRect], query: &str) -> Vec<Rect> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return vec![];
    }
    // Build a haystack and map byte offsets back to words.
    let mut hay = String::new();
    let mut spans: Vec<(usize, usize, usize)> = vec![]; // (start, end, word index)
    for (i, w) in words.iter().enumerate() {
        let t = w.text.to_ascii_lowercase();
        let start = hay.len();
        hay.push_str(&t);
        spans.push((start, hay.len(), i));
        hay.push(' ');
    }
    let mut hit = vec![false; words.len()];
    let mut from = 0;
    while let Some(pos) = hay[from..].find(&q) {
        let s = from + pos;
        let e = s + q.len();
        for &(ws, we, wi) in &spans {
            if ws < e && we > s {
                hit[wi] = true;
            }
        }
        from = s + q.len().max(1);
        if from >= hay.len() {
            break;
        }
    }
    words.iter().enumerate().filter(|(i, _)| hit[*i]).map(|(_, w)| w.rect).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_history_and_reopen() {
        let mut b = Browser::new();
        b.navigate("https://a.test/");
        b.navigate("https://b.test/");
        assert!(b.back());
        assert_eq!(b.tab().url(), "https://a.test/");
        b.navigate("https://c.test/"); // drops forward entry
        assert!(!b.tab().can_forward());
        b.new_tab(Some("https://x.test/"));
        b.close_tab(1);
        assert_eq!(b.tabs.len(), 1);
        assert!(b.reopen_closed());
        assert_eq!(b.tab().url(), "https://x.test/");
        assert!(!b.reopen_closed());
    }

    #[test]
    fn closing_last_tab_leaves_a_start_tab() {
        let mut b = Browser::new();
        b.close_tab(0);
        assert_eq!(b.tabs.len(), 1);
        assert_eq!(b.tab().url(), START_PAGE);
    }

    #[test]
    fn duplicate_tab_detection() {
        let mut b = Browser::new();
        b.navigate("https://a.test/page");
        b.new_tab(Some("https://a.test/page?utm_source=x#top"));
        b.new_tab(Some("https://other.test/"));
        assert_eq!(b.duplicate_tabs(), vec![(0, 1)]);
        assert_eq!(b.open_or_switch("https://a.test/page"), 0);
        assert_eq!(b.close_duplicates(), 1);
        assert_eq!(b.tabs.len(), 2);
    }

    #[test]
    fn history_search_ranks() {
        let mut b = Browser::new();
        b.record_visit("https://rust-lang.org/", "Rust Programming Language");
        b.record_visit("https://example.com/rust", "Example");
        b.record_visit("https://rust-lang.org/", "Rust Programming Language");
        let r = b.search_history("rust", 5);
        assert_eq!(r[0].url, "https://rust-lang.org/");
        assert_eq!(r[0].visits, 2);
        assert_eq!(r.len(), 2);
        assert!(b.search_history("nomatch", 5).is_empty());
    }

    #[test]
    fn bookmarks_tag_dedupe_search() {
        let mut b = Browser::new();
        assert!(b.add_bookmark("https://a.test/x", "A", &["Dev"]));
        assert!(!b.add_bookmark("https://a.test/x?utm_source=n#frag", "A again", &["rust"]));
        assert_eq!(b.bookmarks.len(), 1);
        assert_eq!(b.bookmarks[0].tags, vec!["dev", "rust"]);
        b.bookmarks.push(Bookmark { url: "https://a.test/x".into(), title: "dup".into(), tags: vec!["extra".into()] });
        assert_eq!(b.dedupe_bookmarks(), 1);
        assert!(b.bookmarks[0].tags.contains(&"extra".to_string()));
        assert_eq!(b.search_bookmarks("tag:rust").len(), 1);
        assert_eq!(b.search_bookmarks("tag:none").len(), 0);
        assert!(!b.toggle_bookmark("https://a.test/x", "A"));
        assert!(b.bookmarks.is_empty());
    }

    #[test]
    fn session_and_export_roundtrip() {
        let mut b = Browser::new();
        b.navigate("https://a.test/");
        b.navigate("https://b.test/\ttab");
        b.new_tab(Some("https://c.test/"));
        b.tab_mut().pinned = true;
        b.add_bookmark("https://a.test/", "Title\twith tab", &["t1"]);
        b.record_visit("https://a.test/", "A");
        b.site_mut("a.test").zoom = 1.5;
        b.set_permission("a.test", "geolocation", true);

        let mut r = Browser::new();
        assert!(r.restore_session(&b.session_text()));
        assert_eq!(r.tabs.len(), 2);
        assert_eq!(r.tabs[0].history[2], "https://b.test/\ttab");
        assert!(r.tabs[1].pinned);
        assert_eq!(r.active, 1);

        assert!(r.import_all(&b.export_all()));
        assert_eq!(r.bookmarks[0].title, "Title\twith tab");
        assert_eq!(r.site("a.test").zoom, 1.5);
        assert_eq!(r.permission("a.test", "geolocation"), Some(true));
        assert_eq!(r.permission("a.test", "camera"), None);
        assert!(!r.restore_session("garbage"));
    }

    #[test]
    fn profiles_persist_on_disk() {
        let dir = std::env::temp_dir().join(format!("mimi-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = Profile::open(&dir, "work");
        let mut b = Browser::new();
        b.navigate("https://persist.test/");
        b.add_bookmark("https://persist.test/", "P", &[]);
        p.save(&b).unwrap();
        let other = Profile::open(&dir, "personal");
        assert_eq!(Profile::list(&dir), vec!["personal", "work"]);
        assert!(other.load().bookmarks.is_empty());
        let loaded = p.load();
        assert_eq!(loaded.tab().url(), "https://persist.test/");
        assert_eq!(loaded.bookmarks.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_phrases_across_words() {
        let w = |t: &str, x: f32| WordRect { rect: Rect { x, y: 0.0, w: 10.0, h: 10.0 }, text: t.into() };
        let words = vec![w("Hello", 0.0), w("brave", 20.0), w("new", 40.0), w("world", 60.0)];
        assert_eq!(find_in_page(&words, "BRAVE new").len(), 2);
        assert_eq!(find_in_page(&words, "o").len(), 2); // Hello, world
        assert!(find_in_page(&words, "zzz").is_empty());
        assert!(find_in_page(&words, "").is_empty());
    }
}
