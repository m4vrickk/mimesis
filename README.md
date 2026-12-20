# Mimesis engine and Mimi browser

**Mimesis** is a browser engine written from scratch in Rust: no Chromium, WebKit, Gecko or webview.
**Mimi** is a small browser app on top of it for Windows and Android (and Linux/macOS for development).
The app's tabs, toolbar and menus are drawn by the engine's own rasterizer, so one UI codebase serves every platform.

```
cargo run --release --features desktop --bin mimi          # the browser app
cargo run --release -- examples/hello.html -o out.png      # render a page to PNG
cargo run --release -- "5 km to mi"                        # omnibox from the CLI
cargo test                                                 # 34+ tests, including headless UI tests
cargo run --example ui_shot -- .                           # headless screenshots of the app UI
```

## Getting the apps

CI (`.github/workflows/build.yml`) builds both on every push:

- **Windows:** artifact `Mimi-windows` (`Mimi.exe`, single file).
- **Android:** artifact `Mimi-android` (`Mimi.apk`, debug-signed, sideload it). Built with `cargo-apk`.

The Windows and Android pipelines have **not been run yet**: the sandbox this was written in has neither toolchain.
The engine, the app logic and the desktop shell compile and are tested on Linux; expect to fix small build-system issues on the first CI run.

## Using Mimi

| Shortcut | Action |
|---|---|
| Ctrl+T / Ctrl+W / Ctrl+Shift+T | new tab / close tab / reopen closed tab |
| Ctrl+L | focus address bar (type a URL, a search, `12*(3+4)` or `5 km to mi`) |
| Ctrl+F | find in page (Enter / Shift+Enter: next / previous) |
| Ctrl+D | bookmark |
| Ctrl+B / Ctrl+H | bookmarks / history pages |
| Ctrl + / - / 0 | per-site zoom |
| Alt+Left / Alt+Right, F5 | back / forward, reload |
| Ctrl+Tab | next tab |

Search shortcuts: `g`, `ddg`, `w`, `gh`, `mdn`, `yt`, `maps` followed by a query. Profiles: `mimi --profile work`.
Touch: drag to scroll, tap to follow links.
Data lives in `%APPDATA%\Mimi` (Windows), `~/.mimi` (Linux/macOS) or the app's private storage (Android).

## What the engine implements

| Stage | Status |
|---|---|
| Networking | `http(s)` (rustls with ring, https-first), `file:`, `data:`, `view-source:`, `about:`; stylesheets, `@import`, scripts, images; `fetch` and `XMLHttpRequest` |
| HTML | Tokenizer + tree builder (implied tags, void/raw-text elements, entities). Not the full HTML5 algorithm |
| CSS | Selectors, specificity, cascade, `!important`, inheritance, `var()`, `calc()`, `@media`, shorthands, DPI scaling |
| Layout | Block flow with margin collapsing, inline layout and line breaking, flexbox, relative/absolute/fixed positioning, images, list markers. **Missing:** grid, real tables, floats, transforms |
| Text | HarfBuzz shaping (rustybuzz), fontdue rasterization, decorations. **Missing:** bidi, vertical text, per-script fallback |
| Paint | Display list, z-order, clipping, rounded rects, opacity, images, software raster |
| JavaScript | Boa engine + DOM bridge. React 18 renders (hooks, effects, state) |

## Honest limits

- **Pages are static after load.** Scripts run once at load (plus timers, promises, `fetch`). Clicking, typing into forms and scrolling are not dispatched to the page's JavaScript yet, so React apps render but do not respond to input.
- **Google Earth / Street View will not load.** They need WebGL/WebGPU, WebAssembly, Web Workers, canvas and a much faster JS engine. None exist here yet.
- **Android text entry** goes through winit's NativeActivity, whose soft-keyboard support is limited. Hardware keyboards work; a proper IME bridge (GameActivity or Kotlin glue) is the next step there.
- The window shell was compiled but not run (no display in the dev sandbox); the app logic behind it is tested headlessly.
- Live HTTP(S) fetching was not exercised (the dev sandbox blocks outside hosts).
- No cookies, caching, HTTP/2, service workers, extensions or sync.

## Roadmap toward real-world sites

1. Persistent JS context + event dispatch (click, input, scroll), `<form>` controls, `localStorage` persistence, cookies
2. CSS grid, tables, floats, transforms; incremental layout
3. `<canvas>` 2D, then software WebGL 1; WebAssembly (e.g. wasmi); Web Workers
4. GPU presentation and compositing; faster JS (JIT-class engine)

## Feature tracking

`FEATURES.md` and `about:compat` track a 199-item feature list with honest status
(38 implemented, 28 partial, 133 planned). Source of truth: `src/features.txt`;
regenerate with `mimesis --features-md > FEATURES.md`.

## Layout of the code

`dom` `html` `css` `style` `layout` `font` `paint` `page` (engine) ·
`js` + `prelude.js` (JavaScript) · `net` · `omnibox` `reader` `about` `features` (browser features) ·
`browser` (tabs/history/bookmarks/sessions/profiles, pure logic) · `ui` (app chrome) · `shell` (winit/softbuffer).


## What changed in this update

- **Interactive pages.** Scripts now stay alive after load. Clicks, taps and typing are delivered to the page
  (`click`, `input`, `submit`, bubbling to `document`/`window`), so JS-driven buttons, menus and search boxes
  work; GET forms submit. Text fields in pages open the keyboard. (`js::start_session`, `js::JsHandle`.)
- **Android uses the real system keyboard.** The Android shell is now `GameActivity` + `android-activity`
  (`src/android_shell.rs`, `android/`): Gboard swipe typing, autocorrect, voice and emoji work because the
  focused field is mirrored into a genuine `InputConnection`. The drawn keyboard is desktop-only now.
- **UI.** Loading bar, compact address display, default shortcut tiles, fling scrolling on Android,
  focused page fields scroll above the keyboard, exact keyboard/system-bar insets (API 30+ `WindowInsets.Type`).
- **Android build** is `cargo ndk` (builds `libmimesis.so`) + Gradle (`android/`), see `.github/workflows/build.yml`.

Not done: video playback / YouTube (needs Media Source Extensions, a video decoder and a much faster JS engine).
