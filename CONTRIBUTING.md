# Contributing

Thanks for helping. Small, focused pull requests are easiest to review.

## Setup

- Rust 1.91+
- Ubuntu fonts: `sudo apt-get install fonts-dejavu-core fonts-liberation`

```sh
cargo test --all-targets          # same as CI
cargo build --features desktop    # also checked by CI
```

## Where to change things

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Workflow

1. For large changes, open an issue first.
2. Branch from `main`.
3. Add a regression test next to the code (`#[cfg(test)]`). For rendering bugs, include a minimal HTML snippet.
4. If feature status changed, edit `src/app/features.txt`, then run
   `cargo run -- --features-md > FEATURES.md`.
5. If the UI changed, run `cargo run --example ui_shot -- docs/images` and check the images.
   The README's `mobile.png` is a composite of the `phone*.png` shots; commit only the composite.
6. Open a pull request and fill in the template.

## Guidelines

- The engine stays independent: no browser engines or webviews.
- `engine/` should not depend on `app/` or `platform/`.
- Explain why a new dependency is needed.
- Document limitations honestly.

## License

Contributions are licensed under [AGPL-3.0](LICENSE), like the rest of the project.
