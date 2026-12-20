<img src="assets/icon.svg" width="64" height="64" alt="">

# globe ADE

An app for running and supervising coding agents. Native on macOS, written in Rust with [GPUI](https://github.com/zed-industries/gpui).

Globe opens a read-only example conversation and a graph of the current project. Live agent sessions are still under development.

## Project spaces

Use **+ Project** to open one or more folders. Swipe horizontally, click the colored dots or use the arrows at the bottom of the sidebar to switch spaces. Vertical scrolling stays in the transcript. Each space keeps its own reading position and camera while Globe is running.

Click **Project graph** to expand the globe. Slide two fingers anywhere over the graph to rotate it in any direction. Flick and lift to let it coast. Click to stop, or pause before lifting for a precise adjustment. Click-drag still works. Swipe over the sidebar to switch spaces while the graph is open. Reduce Motion keeps rotation direct and disables coasting.

Hover over a file to see its path and connections. Bright lines show detected references, and faint ones show folder membership. The active folder is watched for edits by any tool. Returning to another space refreshes its graph.

The graph is a visual preview. It follows common local references in Rust, Python, JavaScript, TypeScript, stylesheets, HTML, Markdown and Cargo manifests. It can miss aliases and unusual syntax. It skips ignored files and common build outputs, examines up to 20,000 entries and shows up to 320 files, reading the first 128 KiB of each supported file. Dense views sample background links.

## Settings

Click **Settings** or press **⌘,**. Press **Esc** or click **Done** to return to your workspace.

- **Appearance** previews the active space’s gradient and dither. Turn the dial’s rim or drag its face up and down to adjust the texture from 0 to 100%. Release to save, or press Esc during a drag to cancel. Arrow keys adjust by one point and Shift plus an arrow adjusts by ten. Double-click to reset just the dial to 50%. **Reset theme** restores all defaults for that space.
- **Spaces** lets you add a folder, switch the active space or remove its shortcut. Project files stay on disk. Globe stores the paths, themes and active space in `~/Library/Application Support/Globe ADE/spaces.json`.
- **AI subscriptions** checks [Claude Code](https://code.claude.com/docs/en/authentication) and [Codex](https://developers.openai.com/codex/auth/) on this Mac. An existing sign-in applies across spaces. For a signed-out tool, **Sign in** starts that tool’s own browser flow. Use **Refresh** after signing in elsewhere.

Globe looks for the CLIs in `/opt/homebrew/bin`, `/usr/local/bin` and `~/.local/bin`. It reads sign-in status on demand and keeps credentials out of its settings file. A sign-in confirms the tool’s local status. It does not verify billing, quota or model access.

## Transcript

Scroll slowly to read, or flick to see messages connect to the map on the right. Drag the map to skim, or choose a prompt in the sidebar to jump to it. The × button returns to the empty window. The **Event name migration** entry reopens the example.

Flow combines Silk's spring motion with Weave's colored map. macOS Reduce Motion keeps the map and turns off the springs, threads and animated jumps.

## Develop

You need macOS on Apple Silicon, the Xcode Command Line Tools, and [rustup](https://rustup.rs). `rust-toolchain.toml` selects the compiler.

```sh
cargo run                                      # start the app
cargo run -- /path/to/project                  # open a folder as a space
cargo test                                     # headless view tests
cargo fmt --all --check                        # formatting
cargo clippy --all-targets -- -D warnings      # lints
scripts/screenshot.sh "$PWD/.verify/globe/window.png"   # picture of the real window
```

The first build takes about five minutes.

## Layout

- `crates/globe/` is the app.
- `crates/globe-core/` is the session model, with no UI in it.
- `fixtures/claude-code/` holds recorded Claude Code sessions that the model is tested against.
- `scripts/` holds helpers for checking the real window.
- `experiments/` holds throwaway prototypes. Nothing there ships.

Created in [T3 Code](https://t3.codes).
