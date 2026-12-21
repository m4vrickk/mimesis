# Changelog

## Unreleased

### Added
- Cookies (including `document.cookie`) and persistent `localStorage`, per profile.
- Clear cookies and site storage from `about:site-data`.
- Interactive pages: scripts stay alive and receive clicks, taps and typing.
- Android `GameActivity` shell with the system keyboard.
- CSS grid approximation, gradients, box shadows and `::before` / `::after`.
- SVG images and CSS mask icons.
- Contributor docs, issue forms and security policy.

### Changed
- Lower memory use: fonts load once per process, on first use.
- Smaller release builds (LTO, one codegen unit, stripped symbols).
- Source grouped into `engine/`, `js/`, `app/` and `platform/`.
- Minimum Rust version declared as 1.91.
