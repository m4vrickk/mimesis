# Architecture

```mermaid
flowchart TD
    platform[platform: desktop / Android shells] --> app[app: UI and browser state]
    app --> engine[engine: parse, style, layout, paint]
    app --> net[net]
    engine <--> js[js: Boa + DOM bridge]
    engine --> net
```

The arrows show the main flow, not a strictly enforced dependency graph.

| Path | Responsibility |
|---|---|
| `src/engine/page.rs` | Page loading and rendering pipeline |
| `src/engine/{html,dom}.rs` | Parsing and document tree |
| `src/engine/{css,style}.rs` | Stylesheets and cascade |
| `src/engine/{layout,paint,font}.rs` | Boxes, display list, text |
| `src/js/` | JavaScript runtime, DOM bridge, web API preludes |
| `src/app/browser.rs` | Tabs, history, bookmarks, sessions, profiles |
| `src/app/ui.rs` | Toolbar, menus, input handling |
| `src/platform/` | Windowing, system keyboard, insets |

`src/lib.rs` re-exports the modules at flat paths, so `crate::page` and `mimesis::page` work.
