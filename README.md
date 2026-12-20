<img src="assets/icon.svg" width="64" height="64" alt="">

# globe ADE

An app for running and supervising coding agents. Native on macOS, written in Rust with [GPUI](https://github.com/zed-industries/gpui).

New Git threads run in separate worktrees. Older conversations and folders without Git still use the original files. Check the folder and branch before sending a prompt.

## Git worktrees

**New thread** proposes a branch based on the current commit. Send a prompt to create the worktree, or choose **Set up…** to name the branch and pick a different local base. Uncommitted edits stay in your original folder. A worktree separates edits but does not restrict what an agent can access.

When the agent is idle, choose **Changes** to review diffs, stage files and commit. **Discard…** restores a tracked edit from the index. **Push…** publishes the thread branch to `origin`. **Merge…** brings the reviewed commit into the original checkout when both folders are clean and the base branch is checked out. Globe asks for confirmation before discarding, pushing or merging.

Use **Finder** to locate the checkout. Archiving preserves it under `~/Library/Application Support/Globe ADE/worktrees/`. The project graph follows the selected thread.

## Claude Code threads

1. Open a folder with **+ Project** and check **Settings → AI subscriptions** for Claude Code. Codex currently supports sign-in checks only.
2. Choose **New thread** or press **⌘N**. **Enter** sends the prompt and **Shift+Enter** adds a line. Sending uses the local Claude CLI’s account and default model.
3. Read the streamed reply or expand a tool to inspect its input and output. Scrolling up pauses automatic scrolling. **Latest** jumps back to the reply.
4. When Claude asks for permission, review the input and choose **Allow once** or **Deny**. For a question, select the requested options and click **Answer**. Claude can run some tools without asking. **Stop** interrupts the turn and leaves any changes already made on disk.

Switching threads or spaces leaves work running. The sidebar shows which threads need attention. Use **Rename** to change a title or **Archive** to move an idle thread out of the list. Open **Archived** and click **Restore** to continue it.

Globe saves prompts, replies and tool details as private, unencrypted JSON files under `~/Library/Application Support/Globe ADE/threads/v1/`. These files can contain sensitive project data. Unsent drafts last only while the space stays open. Quitting Globe or removing a space stops its processes. Reopening the same folder loads the most recently saved unarchived thread. The next prompt resumes the session using Claude’s own history. If that history is missing, the saved transcript remains readable and you can start a new thread.

Globe uses the CLI’s `--safe-mode` and `--strict-mcp-config` flags to disable plugins, hooks and MCP servers. It sends an interrupt on Stop and terminates an unresponsive process group after five seconds. A single CLI message must fit within 16 MiB. Links and images in agent replies are inactive, and Markdown formatting can break across very long blocks.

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

## Example transcript

Scroll slowly to read, or flick to see messages connect to the map on the right. Drag the map to skim, or choose a prompt in the sidebar to jump to it. The × button returns to the selected thread. The **Event name migration** entry reopens the example.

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

The first build takes about five minutes. The regular tests use recorded CLI exchanges. To exercise a real Write approval and resume in a temporary project, run `cargo test -p globe --lib real_claude_approval_and_resume -- --ignored`. This sends two prompts using the signed-in Claude account.

### CI checks

Pull requests and pushes to `main` run the tests, formatting and lint checks above. They also build the macOS release binary and check dependencies. The vulnerability scan runs daily as well.

```sh
cargo build --release --locked
cargo audit
cargo deny --locked check licenses
```

The [dependency workflow](.github/workflows/dependencies.yml) pins the versions of `cargo-audit` and `cargo-deny`. The audit fails on known vulnerabilities and reports unmaintained crates as warnings. [The license policy](deny.toml) covers runtime, build and development dependencies. Review the license before updating a version-specific allowance.

## Layout

- `crates/globe/` is the app.
- `crates/globe-core/` holds the session model and Claude Code runtime, with no UI in it.
- `fixtures/claude-code/` holds recorded Claude Code sessions that the model is tested against.
- `scripts/` holds helpers for checking the real window.
- `experiments/` holds throwaway prototypes. Nothing there ships.

Created in [T3 Code](https://t3.codes).
