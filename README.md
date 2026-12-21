<div align="center">

# Mimesis + Mimi

**A browser engine written from scratch in Rust, and a small browser built on it.**<br>
No Chromium, WebKit, Gecko or webview.

[![build](https://github.com/m4vrickk/mimesis/actions/workflows/build.yml/badge.svg)](https://github.com/m4vrickk/mimesis/actions/workflows/build.yml)
![rust 1.91+](https://img.shields.io/badge/rust-1.91%2B-orange?logo=rust)
[![license AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0-blue)](LICENSE)

[Quick start](#quick-start) · [Features](#what-works) · [Architecture](docs/ARCHITECTURE.md) · [Contributing](CONTRIBUTING.md)

<img src="docs/images/desktop.png" alt="Mimi on desktop with tabs and find in page" width="850">

<img src="docs/images/mobile.png" alt="Mimi phone layout: new tab, page, menu, tab switcher" width="850">

<sub>Headless renders made by the engine itself (<code>cargo run --example ui_shot -- docs/images</code>).</sub>

</div>

## How it works

```mermaid
flowchart LR
    N[net] --> H[html] --> D[dom] --> S[css + style] --> L[layout] --> P[paint] --> O[pixels]
    J[js: Boa + DOM bridge] <--> D
```

The browser's tabs, toolbar and menus are drawn by the same rasterizer, so one UI codebase serves every platform.

## Quick start

You need **Rust 1.91+** and system fonts (on Ubuntu: `fonts-dejavu-core fonts-liberation`).

```sh
git clone https://github.com/m4vrickk/mimesis.git && cd mimesis

cargo run --release --features desktop --bin mimi          # browser app
cargo run --release -- examples/hello.html -o out.png      # page to PNG
cargo run --release -- "5 km to mi"                        # omnibox in the terminal
cargo test                                                 # test suite
```

**Android:** open the latest [build run](https://github.com/m4vrickk/mimesis/actions/workflows/build.yml), download the `Mimi-android` artifact (debug-signed `Mimi.apk`, arm64) and sideload it.

**Windows, Linux, macOS:** build from source. CI tests on Linux only.

## What works

| Area | Supported | Missing or limited |
|---|---|---|
| Networking | HTTP(S), `file:`, `data:`, `view-source:`, `about:`, `fetch`, XHR | Caching, HTTP/2, CORS. Cookies go only with page visits and same-origin script requests |
| HTML | Own tokenizer and tree builder | Not the full HTML5 algorithm |
| CSS | Cascade, `var()`, `calc()`, `@media`, `@supports`, nesting, gradients, shadows | Transforms |
| Layout | Block, inline, flexbox, positioning, basic floats | Grid is approximated; no real tables |
| Text | HarfBuzz shaping (rustybuzz), fontdue rasterizer | Bidi, vertical text |
| JavaScript | Boa engine, DOM events, forms; React 18 renders | No JIT, WebAssembly, workers, canvas or WebGL |
| Storage | Bookmarks, history, sessions, profiles, cookies, `localStorage` | Stored unencrypted; `sessionStorage` is shared between tabs; no IndexedDB |

Complex sites such as Google Earth or YouTube playback will not work.
The per-feature list is in [FEATURES.md](FEATURES.md) (also at `about:compat`).

## Using Mimi

| Shortcut | Action |
|---|---|
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | New / close / reopen tab |
| `Ctrl+Tab` | Next tab |
| `Ctrl+L` | Address bar: URL, search, `12*(3+4)`, `5 km to mi` |
| `Ctrl+F` | Find in page (`Enter` / `Shift+Enter`) |
| `Ctrl+D` / `Ctrl+B` / `Ctrl+H` | Bookmark / bookmarks / history |
| `Ctrl` `+` / `-` / `0` | Per-site zoom |
| `Alt+←` / `Alt+→`, `F5` | Back / forward, reload |

- **Search shortcuts:** `g`, `ddg`, `w`, `gh`, `mdn`, `yt`, `maps`, then your query.
- **Profiles:** `mimi --profile work`
- **Data:** `%APPDATA%\Mimi` (Windows), `~/.mimi` (Linux/macOS), app storage (Android).

## Project layout

```
src/
├── engine/     html, css, style, layout, paint, fonts, page
├── js/         Boa integration and JavaScript preludes
├── app/        browser state, UI, omnibox, reader, about: pages
├── platform/   desktop and Android shells
├── net.rs      networking
└── main.rs     mimesis CLI  (bin/mimi.rs: the app)
android/        Gradle project (GameActivity)
examples/       sample pages and screenshot tool
docs/           architecture notes and images
```

## Roadmap

- [ ] CORS, `SameSite` cookies and IndexedDB
- [ ] Real grid and table layout, transforms, incremental layout
- [ ] `<canvas>` 2D, then WebGL 1, WebAssembly and Web Workers
- [ ] GPU compositing and a faster JavaScript engine

## License

[GNU AGPL v3](LICENSE).
