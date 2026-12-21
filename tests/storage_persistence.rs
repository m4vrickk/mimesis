//! Runs as its own process because `init` replaces the process-wide store.

use mimesis::storage::*;
use url::Url;

#[test]
fn persists_across_restarts() {
    let dir = std::env::temp_dir().join(format!("mimi-storage-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    init(&dir);
    let a = Url::parse("https://persist.example/").unwrap();
    set_cookie(&a, "keep=1; Max-Age=3600", false);
    set_cookie(&a, "temp=1", false);
    assert!(set_item(&a, false, "k", "v"));
    assert!(set_item(&a, true, "s", "v"));
    assert!(!set_item(&a, false, "big", &"x".repeat(6 * 1024 * 1024)));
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
