//! Mimesis browser engine and the Mimi browser built on it.

pub mod app;
pub mod engine;
pub mod js;
pub mod net;
pub mod platform;
pub mod storage;

// Flat paths (`mimesis::page`, `crate::dom`, ...) stay valid.
pub use app::{about, browser, features, inspect, omnibox, reader, ui};
pub use engine::{anim, css, dom, font, html, layout, page, paint, style};
#[cfg(any(feature = "desktop", feature = "android"))]
pub use platform::android_insets;
#[cfg(all(feature = "android", target_os = "android"))]
pub use platform::android_shell;
#[cfg(feature = "desktop")]
pub use platform::shell;
