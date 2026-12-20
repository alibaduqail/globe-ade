<img src="assets/icon.svg" width="64" height="64" alt="">

# globe ADE

An app for running and supervising coding agents. Native on macOS, written in Rust with [GPUI](https://github.com/zed-industries/gpui).

It is at the scaffold stage. The window opens and nothing else works yet.

## Develop

You need macOS on Apple Silicon, the Xcode Command Line Tools, and [rustup](https://rustup.rs). `rust-toolchain.toml` selects the compiler.

```sh
cargo run                                      # start the app
cargo test                                     # headless view tests
cargo fmt --all --check                        # formatting
cargo clippy --all-targets -- -D warnings      # lints
scripts/screenshot.sh "$PWD/.verify/globe/window.png"   # picture of the real window
```

The first build takes about five minutes.

## Layout

- `crates/globe/` is the app.
- `scripts/` holds helpers for checking the real window.
- `experiments/` holds throwaway prototypes. Nothing there ships.

Created in [T3 Code](https://t3.codes).
