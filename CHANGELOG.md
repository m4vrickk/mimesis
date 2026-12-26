# Changelog

## Unreleased

### Security
- Web and `data:` pages can no longer read local files (`fetch`, XHR, images, Canvas, stylesheets, scripts, SVG references) or open them with links and scripts.
- Web pages can no longer trigger the app's internal `mimi:` commands.
- Deeply nested HTML, CSS, `calc()`, calculator input and script-built trees no longer overflow the stack.
- `insertBefore` can no longer create a cycle in the DOM.

### Added
- New tab shortcuts show each site's icon.
- Grayscale theme, a Chrome-like phone toolbar, new tab page and tab grid, and a settings page.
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
- Links laid out as blocks, such as settings rows, respond to a tap anywhere on them.
- `history.back()` goes back instead of searching the web for "mimi:back".
- A background tab's script can no longer navigate the tab on screen.
- Zoom now applies to local and built-in pages, keeps your place and does not re-download the page.
- Pages no longer stop painting after one screen when `html` or `body` sets `overflow`.
- Long pages are no longer cut off at 16,384 pixels in the app.

### Changed
- Lower memory use: fonts load once per process, on first use.
- Smaller release builds (LTO, one codegen unit, stripped symbols).
- Source grouped into `engine/`, `js/`, `app/` and `platform/`.
- Minimum Rust version declared as 1.91.
