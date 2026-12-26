//! Address-bar logic: URL vs search vs calculator vs unit conversion,
//! keyword shortcuts, custom search providers and tracking-parameter cleanup.

use url::Url;

pub struct Provider {
    pub keyword: &'static str,
    pub name: &'static str,
    /// `%s` is replaced with the percent-encoded query.
    pub template: &'static str,
}

pub const PROVIDERS: &[Provider] = &[
    Provider { keyword: "ddg", name: "DuckDuckGo (HTML)", template: "https://html.duckduckgo.com/html/?q=%s" },
    Provider { keyword: "g", name: "Google", template: "https://www.google.com/search?q=%s" },
    Provider { keyword: "w", name: "Wikipedia", template: "https://en.wikipedia.org/w/index.php?search=%s" },
    Provider { keyword: "gh", name: "GitHub", template: "https://github.com/search?q=%s" },
    Provider { keyword: "mdn", name: "MDN", template: "https://developer.mozilla.org/en-US/search?q=%s" },
    Provider { keyword: "yt", name: "YouTube", template: "https://www.youtube.com/results?search_query=%s" },
    Provider { keyword: "maps", name: "OpenStreetMap", template: "https://www.openstreetmap.org/search?query=%s" },
];
pub const DEFAULT_PROVIDER: &str = "ddg";

#[derive(Debug, PartialEq)]
pub enum Resolved {
    Url(String),
    Calc(String),
    Convert(String),
    Search { provider: &'static str, url: String },
}

fn encode(q: &str) -> String {
    let mut o = String::new();
    for b in q.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{:02X}", b)),
        }
    }
    o
}

pub fn search_url(keyword: &str, query: &str) -> Option<String> {
    PROVIDERS.iter().find(|p| p.keyword == keyword).map(|p| p.template.replace("%s", &encode(query)))
}

pub fn resolve(input: &str) -> Resolved {
    resolve_with(input, DEFAULT_PROVIDER)
}

/// Like `resolve`, searching with the provider the user picked.
pub fn resolve_with(input: &str, default: &str) -> Resolved {
    let t = input.trim();
    if t.contains("://") || t.starts_with("about:") || t.starts_with("view-source:") || t.starts_with("data:") || t.starts_with("file:") {
        return Resolved::Url(t.to_string());
    }
    if let Some(u) = file_url(t) {
        return Resolved::Url(u);
    }
    if let Some((kw, rest)) = t.split_once(' ') {
        if let Some(u) = search_url(kw, rest.trim()) {
            let p = PROVIDERS.iter().find(|p| p.keyword == kw).unwrap();
            return Resolved::Search { provider: p.name, url: u };
        }
    }
    if !t.contains(' ') && (t.starts_with("localhost") || (t.contains('.') && !t.ends_with('.') && t.chars().any(|c| c.is_alphabetic()))) {
        let scheme = if t.starts_with("localhost") || t.starts_with("127.") { "http" } else { "https" };
        return Resolved::Url(format!("{}://{}", scheme, t));
    }
    if let Some(v) = convert(t) {
        return Resolved::Convert(v);
    }
    if let Some(v) = calc(t) {
        return Resolved::Calc(format_num(v));
    }
    let p = PROVIDERS.iter().find(|p| p.keyword == default).unwrap_or(&PROVIDERS[0]);
    Resolved::Search { provider: p.name, url: p.template.replace("%s", &encode(t)) }
}

/// Absolute filesystem paths (unix `/x/y`, Windows `C:\\x` or `C:/x`) become file:// URLs.
fn file_url(t: &str) -> Option<String> {
    let b = t.as_bytes();
    let windows = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/');
    if windows {
        let p = t.replace('\\', "/");
        return Url::parse(&format!("file:///{}", p)).ok().map(|u| u.to_string());
    }
    if t.starts_with('/') && (!t.contains(' ') || std::path::Path::new(t).exists()) {
        return Url::from_file_path(t).ok().map(|u| u.to_string());
    }
    None
}

fn format_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{:.8}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

// ---------------------------------------------------------------------------
// Calculator
// ---------------------------------------------------------------------------

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> P<'a> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i] == b' ' {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }
    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        while let Some(c) = self.peek() {
            if c == b'+' || c == b'-' {
                self.i += 1;
                let r = self.term()?;
                v = if c == b'+' { v + r } else { v - r };
            } else {
                break;
            }
        }
        Some(v)
    }
    fn term(&mut self) -> Option<f64> {
        let mut v = self.power()?;
        while let Some(c) = self.peek() {
            match c {
                b'*' | b'x' => {
                    self.i += 1;
                    v *= self.power()?;
                }
                b'/' => {
                    self.i += 1;
                    let r = self.power()?;
                    if r == 0.0 {
                        return None;
                    }
                    v /= r;
                }
                b'%' => {
                    self.i += 1;
                    let r = self.power()?;
                    if r == 0.0 {
                        return None;
                    }
                    v %= r;
                }
                _ => break,
            }
        }
        Some(v)
    }
    fn power(&mut self) -> Option<f64> {
        let b = self.unary()?;
        if self.peek() == Some(b'^') {
            self.i += 1;
            let e = self.power()?;
            return Some(b.powf(e));
        }
        Some(b)
    }
    fn unary(&mut self) -> Option<f64> {
        match self.peek()? {
            b'-' => {
                self.i += 1;
                Some(-self.unary()?)
            }
            b'+' => {
                self.i += 1;
                self.unary()
            }
            b'(' => {
                self.i += 1;
                let v = self.expr()?;
                if self.peek()? != b')' {
                    return None;
                }
                self.i += 1;
                Some(v)
            }
            c if c.is_ascii_digit() || c == b'.' => {
                let st = self.i;
                while self.i < self.s.len() && (self.s[self.i].is_ascii_digit() || self.s[self.i] == b'.') {
                    self.i += 1;
                }
                std::str::from_utf8(&self.s[st..self.i]).ok()?.parse().ok()
            }
            _ => None,
        }
    }
}

/// Evaluate an arithmetic expression. Requires at least one operator so that a bare number is not "calculated".
pub fn calc(input: &str) -> Option<f64> {
    let t = input.trim().trim_end_matches('=').trim();
    // the parser recurses on every `(`, `-` and `^`
    if t.is_empty() || t.len() > 256 || !t.bytes().any(|c| matches!(c, b'+' | b'-' | b'*' | b'/' | b'^' | b'%' | b'x' | b'(')) {
        return None;
    }
    if !t.bytes().all(|c| c.is_ascii_digit() || b" .+-*/^%()x".contains(&c)) {
        return None;
    }
    let mut p = P { s: t.as_bytes(), i: 0 };
    let v = p.expr()?;
    p.ws();
    if p.i != p.s.len() || !v.is_finite() {
        return None;
    }
    Some(v)
}

// ---------------------------------------------------------------------------
// Unit conversion
// ---------------------------------------------------------------------------

/// (names, category, factor to base unit)
const UNITS: &[(&[&str], &str, f64)] = &[
    (&["mm", "millimeter", "millimeters"], "length", 0.001),
    (&["cm", "centimeter", "centimeters"], "length", 0.01),
    (&["m", "meter", "meters", "metre", "metres"], "length", 1.0),
    (&["km", "kilometer", "kilometers"], "length", 1000.0),
    (&["in", "inch", "inches"], "length", 0.0254),
    (&["ft", "foot", "feet"], "length", 0.3048),
    (&["yd", "yard", "yards"], "length", 0.9144),
    (&["mi", "mile", "miles"], "length", 1609.344),
    (&["mg", "milligram", "milligrams"], "mass", 0.000001),
    (&["g", "gram", "grams"], "mass", 0.001),
    (&["kg", "kilogram", "kilograms"], "mass", 1.0),
    (&["oz", "ounce", "ounces"], "mass", 0.028349523125),
    (&["lb", "lbs", "pound", "pounds"], "mass", 0.45359237),
    (&["ml", "milliliter", "milliliters"], "volume", 0.001),
    (&["l", "liter", "liters", "litre", "litres"], "volume", 1.0),
    (&["gal", "gallon", "gallons"], "volume", 3.785411784),
    (&["cup", "cups"], "volume", 0.2365882365),
    (&["b", "byte", "bytes"], "data", 1.0),
    (&["kb"], "data", 1e3),
    (&["mb"], "data", 1e6),
    (&["gb"], "data", 1e9),
    (&["tb"], "data", 1e12),
    (&["kib"], "data", 1024.0),
    (&["mib"], "data", 1048576.0),
    (&["gib"], "data", 1073741824.0),
];

fn unit(name: &str) -> Option<(&'static str, f64, &'static str)> {
    let n = name.to_ascii_lowercase();
    UNITS.iter().find(|(names, _, _)| names.contains(&n.as_str())).map(|(names, cat, f)| (*cat, *f, names[0]))
}

fn temp_to_c(v: f64, u: &str) -> Option<f64> {
    match u {
        "c" | "celsius" => Some(v),
        "f" | "fahrenheit" => Some((v - 32.0) * 5.0 / 9.0),
        "k" | "kelvin" => Some(v - 273.15),
        _ => None,
    }
}

fn temp_from_c(c: f64, u: &str) -> Option<f64> {
    match u {
        "c" | "celsius" => Some(c),
        "f" | "fahrenheit" => Some(c * 9.0 / 5.0 + 32.0),
        "k" | "kelvin" => Some(c + 273.15),
        _ => None,
    }
}

/// "5 km to mi", "100 f in c", "2 gb to mib"
pub fn convert(input: &str) -> Option<String> {
    let lower = input.trim().to_ascii_lowercase();
    let (lhs, to) = lower.split_once(" to ").or_else(|| lower.split_once(" in "))?;
    let lhs = lhs.trim();
    let split = lhs.find(|c: char| c.is_alphabetic())?;
    let value: f64 = lhs[..split].trim().parse().ok()?;
    let from = lhs[split..].trim();
    let to = to.trim();
    if let (Some(c), true) = (temp_to_c(value, from), temp_from_c(0.0, to).is_some()) {
        let out = temp_from_c(c, to)?;
        return Some(format!("{} {} = {} {}", format_num(value), from, format_num((out * 100.0).round() / 100.0), to));
    }
    let (c1, f1, _) = unit(from)?;
    let (c2, f2, _) = unit(to)?;
    if c1 != c2 {
        return None;
    }
    let out = value * f1 / f2;
    let rounded = if out.abs() >= 1.0 { (out * 1e6).round() / 1e6 } else { out };
    Some(format!("{} {} = {} {}", format_num(value), from, format_num(rounded), to))
}

// ---------------------------------------------------------------------------
// URL cleaner
// ---------------------------------------------------------------------------

fn is_tracking_param(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    k.starts_with("utm_") || matches!(k.as_str(), "fbclid" | "gclid" | "dclid" | "msclkid" | "mc_cid" | "mc_eid" | "igshid" | "yclid" | "_ga" | "_gl" | "ref_src" | "ref_url" | "spm" | "vero_id" | "mkt_tok")
}

pub fn clean_url(input: &str) -> String {
    let Ok(mut u) = Url::parse(input) else { return input.to_string() };
    let kept: Vec<(String, String)> = u.query_pairs().filter(|(k, _)| !is_tracking_param(k)).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    if kept.is_empty() {
        u.set_query(None);
    } else {
        u.query_pairs_mut().clear().extend_pairs(kept.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    }
    u.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator() {
        assert_eq!(calc(&format!("{}1", "(".repeat(100_000))), None);
        assert_eq!(calc("2 + 3 * 4"), Some(14.0));
        assert_eq!(calc("(2+3)*4"), Some(20.0));
        assert_eq!(calc("2^3^2"), Some(512.0));
        assert_eq!(calc("-5 + 2"), Some(-3.0));
        assert_eq!(calc("10 / 0"), None);
        assert_eq!(calc("42"), None);
        assert_eq!(calc("rust"), None);
    }

    #[test]
    fn conversions() {
        assert_eq!(convert("5 km to mi").unwrap(), "5 km = 3.106856 mi");
        assert_eq!(convert("212 f to c").unwrap(), "212 f = 100 c");
        assert_eq!(convert("1 gib in mib").unwrap(), "1 gib = 1024 mib");
        assert!(convert("5 km to kg").is_none());
    }

    #[test]
    fn resolution() {
        assert_eq!(resolve("example.com"), Resolved::Url("https://example.com".into()));
        assert_eq!(resolve("localhost:3000"), Resolved::Url("http://localhost:3000".into()));
        assert_eq!(resolve("3*7"), Resolved::Calc("21".into()));
        assert!(matches!(resolve("gh rust lang"), Resolved::Search { provider: "GitHub", .. }));
        assert!(matches!(resolve("how do tabs work"), Resolved::Search { provider: "DuckDuckGo (HTML)", .. }));
        assert!(matches!(resolve("10 kg to lb"), Resolved::Convert(_)));
    }

    #[test]
    fn file_paths_are_not_hostnames() {
        assert!(matches!(resolve("/definitely not/a path"), Resolved::Search { .. }));
        assert_eq!(resolve("/home/u/a.html"), Resolved::Url("file:///home/u/a.html".into()));
        assert_eq!(resolve("C:\\Users\\me\\a.html"), Resolved::Url("file:///C:/Users/me/a.html".into()));
        assert_eq!(resolve("D:/x/y.html"), Resolved::Url("file:///D:/x/y.html".into()));
    }

    #[test]
    fn url_cleaning() {
        assert_eq!(clean_url("https://a.com/p?id=3&utm_source=x&fbclid=abc"), "https://a.com/p?id=3");
        assert_eq!(clean_url("https://a.com/p?utm_medium=x"), "https://a.com/p");
    }
}
