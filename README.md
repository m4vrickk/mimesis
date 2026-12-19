# Mimesis

A browser **engine** written from scratch in Rust: no Chromium, no WebKit, no Gecko, no webview.
Not a browser UI. It loads a page, runs its scripts, lays it out and paints it to a PNG.

```
cargo run --release -- examples/hello.html -o out.png
cargo run --release -- about:compat -o compat.png
cargo run --release -- "5 km to mi"        # omnibox: calculator / conversion / search
cargo run --release -- https://example.com --net-log --dump-layout
```

## What is implemented

| Stage | Status |
|---|---|
| Networking | `http(s)` (ureq + rustls, https-first), `file:`, `data:`, `view-source:`, `about:`; subresources: stylesheets, `@import`, scripts, images |
| HTML parser | Tokenizer + tree builder: implied html/head/body, void and raw-text elements, implied end tags, entities. Not the full HTML5 algorithm (no adoption agency, no foster parenting) |
| CSS | Parser, selectors (combinators, attributes, `:not`, `:nth-child`, ...), specificity, cascade with `!important`, inheritance, `var()`, `calc()`, `@media`, shorthands |
| DOM | Arena tree; querySelector, innerHTML, attributes, events |
| Layout | Block flow with margin collapsing, inline formatting and line breaking, flexbox (wrap, grow/shrink, align, justify, gap), relative/absolute/fixed positioning, replaced elements, list markers. **Missing:** grid, tables (approximated with flex), floats, transforms |
| Text | HarfBuzz shaping via rustybuzz, glyph rasterization via fontdue, decorations. **Missing:** bidi, vertical text, per-script font fallback |
| Paint | Display list, z-order, clipping, rounded rects and borders, opacity, images, background images. Software rasterizer |
| JavaScript | Boa engine + DOM bridge (`src/prelude.js`): Document/Element/Text, events, timers, promises, `console`, `location`, `localStorage`, style proxy |
| React | **React 18 runs** (hooks, effects, state updates): see `examples/react` |

## Not there yet (read before expecting Google Earth)

Google Earth and Street View need **WebGL/WebGPU**, **WebAssembly**, `fetch`/XHR/WebSocket, Web Workers, canvas, a JIT-class JS engine and a real compositor.
None of those exist here yet. Suggested order of attack toward that goal:

1. `fetch` + XHR + cookies (so SPAs can load data)
2. `<canvas>` 2D, then a software WebGL 1 on top of the existing rasterizer
3. WebAssembly (e.g. integrate `wasmi` or `wasmtime`)
4. Web Workers, `MessageChannel`, `requestAnimationFrame` loop with real frame pacing
5. CSS grid, tables, floats, transforms, then incremental layout
6. Interactive windowing (winit + a GPU surface) and input events

## Feature tracking

`FEATURES.md` / `about:compat` track a 199-item browser feature list with honest status (implemented / partial / planned).
Most of it is browser-product surface (tabs, profiles, sync) rather than engine work.
Source of truth: `src/features.txt`; regenerate the table with `mimesis --features-md > FEATURES.md`.

## Development

```
cargo test
```
