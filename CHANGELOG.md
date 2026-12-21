# Changelog

## Unreleased

### Added
- Zoom levels with instant preview, a menu zoom control and Ctrl+wheel.
- Chrome-style menu, security icon and stop button.
- Cookies (including `document.cookie`) and persistent `localStorage`, per profile.
- Clear cookies and site storage from `about:site-data`.
- Interactive pages: scripts stay alive and receive clicks, taps and typing.
- Android `GameActivity` shell with the system keyboard.
- CSS grid approximation, gradients, box shadows and `::before` / `::after`.
- SVG images and CSS mask icons.
- Contributor docs, issue forms and security policy.

### Fixed
- Zoom now applies to local and built-in pages, keeps your place and does not re-download the page.
- Pages no longer stop painting after one screen when `html` or `body` sets `overflow`.
- Long pages are no longer cut off at 16,384 pixels in the app.

### Changed
- Lower memory use: fonts load once per process, on first use.
- Smaller release builds (LTO, one codegen unit, stripped symbols).
- Source grouped into `engine/`, `js/`, `app/` and `platform/`.
- Minimum Rust version declared as 1.91.
