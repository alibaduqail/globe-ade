# globe ADE

An agentic development environment: an app for running and supervising coding agents, in the vein of [T3 Code](https://t3.codes), with the visual language of the Arc browser.

[SYSTEM_DESIGN.md](SYSTEM_DESIGN.md) is the architecture document. Read it before you change storage, the agent runtime, the message board or how processes are split.

## Working assumptions

These are assumptions the owner can overturn, not settled decisions. Build on them, and settle a doubt by prototype instead of by asking.

- Built from scratch as a native desktop app in Rust. GPUI draws the interface. The owner chose it over Tauri on 2026-12-19, and the evidence is under "Why GPUI" below.
- It runs on macOS and Linux. CI tests both, so a change has to work on each.
- The app drives existing coding agents, Claude Code and Codex, behind an interface that other agents can implement later. It has no agent loop of its own.
- It is single-user, with no accounts, cloud, or sync of its own. globe keeps its state on the local machine. The agents it drives still call their own remote model services.
- Each task gets its own git worktree. A worktree separates changes. It is not a security sandbox.
- It borrows Arc's organizing ideas (spaces, pinned items, split view, a command bar) and its feel. It does not copy Arc's branding or exact visuals.
- Treat every push as public. Keep secrets, personal details and real chat text out of commits, fixtures and screenshots. The owner plans an MIT license. Adding it is the owner's call.

The feature set is undecided.

## What the Tauri prototype showed

A throwaway prototype on 2026-12-19 measured a Tauri shell on an M2 MacBook Air with a 60 Hz display. An independent review checked it the same day.

- Shown: with updates applied once per frame and only visible rows in the page, the shell kept 60 animation frames per second while receiving 10,000 short text chunks per second.
- Not shown: that Tauri is fast enough for the finished app. The fake stream broke into a new paragraph every 57 words, which kept the costly re-render small. One long unbroken paragraph cost about 25 times more render work. No code blocks, diffs, or terminal output were tested.
- Not shown: frames the screen actually displayed, or behavior at 120 Hz.

Rules that follow:

- Apply stream updates to the view at most once per frame.
- Never re-render a whole growing message for each chunk. Render it in bounded blocks.
- Long lists need virtualization that measures real row heights and re-measures on resize. The prototype guessed heights and clipped text.
- Give every stream event a session id and a sequence number, so a transcript can be checked against what was sent.
- Each session is cancelled, completed, or failed on its own. The prototype used one global switch.
- Treat agent output and repository content as untrusted.

## Why GPUI

GPUI is the native Rust UI framework from Zed. An experiment on 2026-12-19 built the same shell in GPUI 0.3.0 and ran both under the same stream. It is on the local branch `experiment/gpui-shell`, under `experiments/gpui-shell/`.

- GPUI kept 60 displayed frames per second in every run, including 10,000 chunks per second into one unbroken paragraph on a busy machine.
- Tauri kept 60 on a quiet machine and fell to between 30 and 52 while scrolling when the machine was busy.
- At 1,000 chunks per second GPUI used about 15% of a core and 70 MiB. Tauri and its helper processes used about 59% and 209 MiB.
- The Tauri side ran the prototype's flawed renderer, so the gap on the hardest stream overstates what a fixed renderer would show.
- GPUI is pre-1.0, so its API will change.
- GPUI builds here without full Xcode, using the `runtime_shaders` and `font-kit` features of `gpui_platform`.

A second experiment the same day measured what the text-heavy parts cost on GPUI. It is on the local branch `experiment/gpui-transcript`, under `experiments/gpui-transcript/`. It rendered one realistic agent reply: markdown, a 413-line Rust block, a 200-line diff, and coloured terminal output.

- `gpui-component` 1.0.0 (Apache-2.0, pins `gpui =0.3.0`) supplied markdown layout, syntax highlighting, drag selection across blocks, and a multi-line text input that handles input-method composition.
- `gpui-rio` 0.1.0 (Apache-2.0) supplied a working terminal on a real PTY.
- Hand-built: incremental highlighting so a growing code block is not re-highlighted per chunk, colouring for diff and terminal blocks, and a fix for a copy bug in the library. About 690 lines of Rust in all.
- Streaming the reply held 60 displayed frames per second at 100 and at 1,000 chunks per second, using about 20% of a core. One run each.
- Its estimate, a judgment and not a measurement: 2 to 4 more developer-weeks than a WebView for the transcript and composer, plus 1 to 3 weeks to harden the terminal.
- Not tested: accessibility with VoiceOver, physical input-method typing, full-screen terminal programs, arbitrary markdown, several sessions at once.
- Never copy code from Zed's own crates. They are GPL. GPUI itself is Apache-2.0.

Tauri stays the fallback if GPUI's young libraries force a fork, or if accessibility cannot be met.

## Commands

Run `. "$HOME/.cargo/env"` first in a fresh shell.

- `cargo run` starts the app, which starts `globe host`. `HOME=<temporary folder>` keeps both away from your own threads.
- `scripts/soak.sh <seconds>` runs ten fake agents through the host and prints the memory of both processes.
- `cargo test --locked` runs the headless views, session model and CLI simulations. `cargo test --locked -p globe-core` runs the model and runtime tests without GPUI.
- `cargo fmt --all --check` and `cargo clippy --all-targets --locked -- -D warnings` must pass before work is called done.
- `scripts/perf.sh` prints the UI thread cost of startup, streaming, the waiting globe, saving, frames and the project graph. Compare two commits on the same machine, in alternating runs. `scripts/perf-launch.sh` times the real window.
- `scripts/film.sh <out-dir> [ms,ms,…]` draws a scripted turn of a chat off screen and saves pictures of it, without opening a window.
- `scripts/screenshot.sh "$PWD/.verify/globe/<name>.png"` saves a picture of the real window.
- `scripts/open.sh` opens the app for the owner to try, and leaves it open. Use it whenever they ask to see the app.

Use the `verify-globe` skill in `.claude/skills/` to prove any change a user can see.

## Talking to Claude Code

`fixtures/claude-code/` holds real recorded sessions with the Claude Code CLI, and its `README.md` lists what they show: the messages, the permission exchange, interrupt, and resume. Design and test against those files. Do not write protocol code from memory.

Re-record with `scripts/record-claude-session.py fixtures/claude-code` after a CLI update, and read the diff.

## Talking to Codex

Globe drives [Codex app-server](https://developers.openai.com/codex/app-server/) over stdio. Check the installed CLI with `codex app-server generate-json-schema --out <temporary-directory>` when updating the adapter. Keep execution messages in `globe_core::runtime::codex` and model discovery in `globe-engine/src/models.rs`. Run `cargo test --locked -p globe-core --test codex` against the scripted app server.

Space profiles supply defaults. The composer owns the selection for its chat. Only resume a provider session when the last turn belongs to that provider and backend. Changing providers keeps the worktree and local transcript. Earlier conversation text enters a new provider's prompt only through an explicit, editable handoff. [Profile checks](.claude/skills/verify-globe/features/profiles.md) cover this boundary.

## Code rules

The [CI workflow](.github/workflows/ci.yml) runs the tests below with `cargo test --locked`. Rows marked for review still need human or agent judgment.

| Rule | Enforcement |
|---|---|
| Upgrade GPUI deliberately. Keep `runtime_shaders` for builds without full Xcode and `font-kit` for text. | [Workspace dependency pins and features](Cargo.toml), locked builds and [native window checks](.claude/skills/verify-globe/SKILL.md). Review the rendered text. |
| Import GPUI test names individually. | The Rust test build catches the recursion error when a glob import shadows the test macro. |
| Write a shortcut once, as `secondary-`, for Command on macOS and Control on Linux. | [shortcuts.rs](crates/globe/src/shell/shortcuts.rs) binds them and reads their labels back. [Source rules](crates/globe-core/tests/source_rules.rs) reject `cmd-` and `⌘` elsewhere. A [shell test](crates/globe/src/shell/tests.rs) runs the app as Linux on any system. |
| Write a fake CLI or Git hook in a test with `globe_testing::script`. | Linux can refuse to run a script that a test wrote itself, and macOS never does. The [helper](crates/globe-testing/src/lib.rs) makes the script read-only, so editing it in place fails everywhere. [Source rules](crates/globe-core/tests/source_rules.rs) reject making one executable by hand. |
| Name the real value in a label. Never write "Default" or "space default". | [Source rules](crates/globe-core/tests/source_rules.rs) reject both. `models::name` gives the name of a model. |
| Run `scripts/check.sh` before work is called done, and merge only when CI's `linux` check is green. | CI runs the same script. Nothing stops a red merge until the owner protects `main` on GitHub. macOS jobs can be cancelled when GitHub has no runner, so `linux` is the check to wait for. |
| Keep unsafe Rust out of the workspace. | The workspace lint forbids `unsafe_code`. |
| Keep experiments out of the app and GPUI out of `globe-core` and `globe-engine`. | Review imports and check `cargo tree --locked -p globe-core`. A [test](crates/globe-engine/tests/no_gpui.rs) reads the tree of `globe-engine`. |
| Export from `globe-core` and `globe-engine` only what the app or the listener for the phone app calls. To add a parameter, change the function instead of adding a second one. | [callers.rs](crates/globe-core/tests/callers.rs) names each export that no crate uses outside tests. Helpers for tests go behind the `test-support` feature. |
| Docs say what the code does. They never cite a pull request number or the current commit of `main`. | [docs.rs](crates/globe-core/tests/docs.rs) names the file and line. Review statements about platforms and features. |
| Build a feature into real chats and spaces. Never add a sample or demo page. | `lib.rs` exports only `run`, so Clippy fails on code the app can't reach. A demo page would hide that code. Review how the owner gets to the feature. |
| After a merge, every control that either side showed must still be there and work. | [Reply tests](crates/globe/src/chat/tests/replies.rs) press the round button and [worktree tests](crates/globe/src/chat/tests/worktrees.rs) look for the running step. Review other views against both parents. |
| Keep Claude Code wire fields in `globe_core::claude`. Use session types elsewhere. | Review the boundary. [Recording tests](crates/globe-core/tests/recordings.rs) check decoding and encoding against saved exchanges. |
| A window linked to an engine changes a thread only with an `Action`, and holds only what the engine sent. | `Thread::live` and `Record::same_head` name every field, so a new one doesn't compile until it says how it crosses. [Link tests](crates/globe-engine/tests/link.rs) run every action on a thread and on a copy, and compare the two after each. `scripts/check.sh` also runs the desktop’s tests over a link, with `GLOBE_TEST_LINKED=1`. |
| Nothing that the other end of the link sends may panic the engine or hold up an agent. | [link.rs](crates/globe-engine/src/engine/link.rs), [serve.rs](crates/globe-engine/src/engine/serve.rs) and [window.rs](crates/globe-engine/src/engine/window.rs) deny `unwrap`, `expect`, `panic` and unchecked indexes. The link tests send damaged lines and stop reading. |
| Closing or crashing the window stops no agent. Only the host writes thread files, and one host holds a data folder. A host never signals a process whose start time doesn't match its record. | [Host tests](crates/globe-host/tests/host.rs) run real processes: kill the window, kill the host, panic one adapter, close and quit. [globe-host](crates/globe-host/src/lib.rs) denies `unwrap`, `expect`, `panic` and unchecked indexes. |
| A test never reaches the real `tailscale`, port 8790 or the data folder of the installed app. | With `test-support`, [`Options`](crates/globe-host/src/host.rs) takes a stand-in and any free port. Review each new test that starts a host. |
| Change sessions through `Session::apply`. Add events for new facts and derive status from turns, requests and process state. | Private fields, `Session::status` and [scenario tests](crates/globe-core/tests/scenarios.rs). |
| Answer only the displayed, still-open request. | `Event::request_expiry` drives the runtime and session. [Runtime tests](crates/globe-core/tests/runtime.rs) cover buffered withdrawals and turn endings. [Button tests](crates/globe/src/chat/tests.rs) replace a request mid-click. |
| A click acts only on what was under the pointer when the mouse button went down. | Clippy rejects a bare `on_click`. [press.rs](crates/globe/src/press.rs) makes every button say what it acts on, and a position in a list doesn't compile. Its [tests](crates/globe/src/press/tests.rs) replace a button mid-click. Review each use of `Fixed`, which claims that nothing on screen changes what the button does. |
| Start a process only in a folder that was just checked, and leave none running in a folder its thread has left. | Everything that starts one takes a [git::Checked](crates/globe-core/src/git.rs), which only `Workspace::check` makes and nothing can copy. `Record::worktree` is private, so a thread changes folder through [Thread::move_to](crates/globe-engine/src/thread/checkout.rs), which drops its agent and tells the chat to close its tools. [Worktree tests](crates/globe/src/chat/tests/worktrees.rs) switch branches between launches and move a chat with a terminal open. |
| Send a prompt only to the model, provider and effort selected when it was submitted, and only under the permissions selected then. | [Submission](crates/globe-engine/src/thread/submission.rs) travels through the worktree check and keeps its fields private. `confirm` compares it with the thread before giving up the prompt. [Composer tests](crates/globe/src/chat/tests/composer.rs) change space defaults while direct and queued messages are pending. |
| Streamed text must not redraw the sidebar, and the sidebar must never be stale. | `Chat` keeps its accessors private, so the shell reads [`Chat::summary`](crates/globe/src/chat.rs) and redraws when it changes. Review any new public accessor. A row whose height differs from `Space::row_height` fails every test that draws it. [Pane tests](crates/globe/src/shell/pane/tests.rs) check both. |
| What sharpens or flies over a reply must never change its text, its layout at rest, or what can be copied. Text nobody saw arrive shows at once. | [Reveal](crates/globe/src/live/reveal.rs) only paints over the transcript. [Its tests](crates/globe/src/live/reveal_tests.rs) cover saved, hidden and corrected text, Reduce Motion, and that drawing stops. Look at `scripts/film.sh` pictures. |
| A saved thread costs nothing until it is opened. | `Chat::with_default` takes no GPUI context, so it can't create or observe anything. `Shell::chat` also runs for every saved thread. Put what an open chat needs in `Shown` in [chat.rs](crates/globe/src/chat.rs). [Cost tests](crates/globe/src/shell/tests/cost.rs) count the views, the disk lookups and the chats that hear of a new model list. |
| A change off screen draws nothing, and a list builds only the rows in view. | [Cost tests](crates/globe/src/shell/tests/cost.rs) count draws and rows through [work.rs](crates/globe/src/work.rs). Add a case for each new way that threads, models or settings change in the background. Don't assert times. `Live::held` breaks the rule for selected text and has no test. |
| Drawing doesn't read the disk. A chat looks for its repository once, when it is first shown, and again when the user returns to it. | [clippy.toml](clippy.toml) rejects a direct lookup and says what to use, and the [cost tests](crates/globe/src/shell/tests/cost.rs) count the rest. Review other file and process calls outside `cx.background_spawn`. |
| A saved file that Globe can’t read in full is never saved over, and one bad project doesn’t take the others. | [Settings::open](crates/globe/src/spaces.rs) copies the file first or blocks the save. Its tests and the [sidebar tests](crates/globe/src/shell/unread/tests.rs) damage real files. Do the same for a new saved file. |
| Reimporting a chat through another app must preserve the local copy. | [Migration tests](crates/globe/src/migration.rs) check both import orders, project and provider boundaries, and saved session IDs after Start fresh. |
| A damaged source record must leave unrelated chats available. | [T3 tests](crates/globe/src/migration/t3.rs) isolate project settings and malformed chat data. [Codex tests](crates/globe/src/migration/native/tests.rs) load a healthy chat beside a damaged one. |
| Save files so that only their owner can read them and a crash keeps the old version. | [clippy.toml](clippy.toml) rejects the standard library’s ways to create a file and names [saved_file::prepare](crates/globe-engine/src/saved_file.rs). Tests in [spaces.rs](crates/globe/src/spaces.rs) and [history.rs](crates/globe-engine/src/history.rs) check the permissions and a failed save. |
| Leave the app open and in front when the owner asks to try it. | [scripts/open.sh](scripts/open.sh) lets macOS start it without the agent’s own variables, fails if no window stays up, and refuses to open a second copy over the same threads. Review that it was used. |
| Keep GPUI and tokio out of `globe-remote`. | A [test](crates/globe-remote/tests/tree.rs) reads its dependency tree. |
| Install no logger. The WebSocket library logs whole messages, keys included. | [Source rules](crates/globe-core/tests/source_rules.rs) reject setting one. |
| A phone gets nothing before it pairs or signs in, and nothing after it is removed. | [Access tests](crates/globe-remote/tests/access.rs) act as a phone, a web page and a slow client. Review each new message the listener carries out. |
| The listener does what [docs/remote-protocol.md](docs/remote-protocol.md) and its examples say. | [Example tests](crates/globe-remote/tests/examples.rs) replay every file in `fixtures/remote-protocol/` against it. Run `pnpm check` in `mobile/` when one changes. |
| Never change a Tailscale handler that isn't ours, and never open Funnel. | [Tailscale tests](crates/globe-remote/tests/tailscale.rs) run a [stand-in](crates/globe-remote/tests/fake-tailscale.sh) with someone else's handler and with Funnel on. Review each new `tailscale` command. |
| Phone access is off until turned on, and leaves no handler behind when it is switched off or the host ends. One thread does all Tailscale work. | [Page tests](crates/globe/src/shell/phone/tests.rs) pair a phone on a real socket, remove it, switch off, quit and repair after a crash. [Host tests](crates/globe-host/tests/host.rs) keep a phone connected while the window is killed. |
| Change a thread only through its [`ThreadHandle`](crates/globe-engine/src/engine.rs), and never wait for an agent, Git, the disk or a watcher while it is locked. | The engine carries out on its own threads what a thread asks for. [Engine tests](crates/globe-engine/tests/engine.rs) leave a watcher unread while an agent streams. Review new code under the lock. |
| Another client's change runs once for each id, and a prompt's id is saved before the prompt goes out. | [remote.rs](crates/globe-engine/src/engine/remote.rs) keeps the first result. [Engine tests](crates/globe-engine/tests/engine.rs) send an id twice, before and after a restart. |
| Only the `boards` thread of the host touches a board, and it never waits for an agent, a worktree or a window. | [board.rs](crates/globe-host/src/board.rs) asks the engine for a step and looks for the result later. A [board test](crates/globe-host/tests/board.rs) hangs a program in one space and works on in another. |
| Note a board's step only once its prompt is in a saved turn, and send no prompt twice. | [Board tests](crates/globe-host/tests/board.rs) kill the host at each point between a step, its result and the note of it. Add a `point` for each new thing between them. |
| An agent's key works for its own process and role only. It is never an argument and never logged. | [Kits](crates/globe-host/src/board/kits.rs) makes a new one for each process. A [board test](crates/globe-host/tests/board.rs) calls the tools with old, made-up and too weak keys. |
| What the [`Outfit`](crates/globe-engine/src/thread/outfit.rs) does runs with a thread locked. It may not lock a thread, read the disk or wait. | The comment on lock order in [engine.rs](crates/globe-engine/src/engine.rs) says why. Review each change to `Kits`. |
| A changed project memory reaches each chat once, and shows in no transcript. | The version is saved with the thread when the turn starts. A [board test](crates/globe-host/tests/board.rs) changes it while a chat is open, while its program is gone, and through the agent itself. |
| Every alert for the user's devices passes `Keeper::alert`. | Review new alerts in [board.rs](crates/globe-host/src/board.rs). A [board test](crates/globe-host/tests/board.rs) counts one for each permission request. |
| Preserve acknowledged prompts and partial replies when a project or window closes. | `Engine::shutdown` drains each thread before the archive worker finishes. [Shell tests](crates/globe/src/shell/tests.rs) reopen removed spaces and check window close and app quit. |
| Detect CLI exit and honor Stop even when output is blocked or inherited. | The process monitor in [runtime.rs](crates/globe-core/src/runtime.rs) runs independently of the message queue. [Runtime tests](crates/globe-core/tests/runtime.rs) hold pipes open and pause the reader. [Run tests](crates/globe/src/runner.rs) close a command with blocked output. |
| Preserve CLI results when a child holds stdout or stderr open. | [process::capture](crates/globe-core/src/process.rs) checks for exit before draining the final buffered bytes. [Clippy](clippy.toml) rejects `Command::output`, and [source rules](crates/globe-core/tests/source_rules.rs) reject taking the pipe by hand. [Account](crates/globe/src/accounts.rs) and [Git command](crates/globe-core/src/git/command.rs) tests leave inherited pipes open. |

## Workflow

This repository uses [pstack](https://github.com/cursor/plugins/tree/main/pstack), Lauren Tan's skill suite. `.claude/settings.json` enables it as `pstack@cursor-plugins`.

- Start any non-trivial task with `/pstack:poteto-mode`. It picks a playbook and runs the other pstack skills as the steps need them.
- pstack skills use Cursor names. Before following one, read `docs/harness/claude-code.md` in the installed plugin folder. It maps each Cursor name to Claude Code.
- `/pstack:poteto-help` says which skill or playbook fits a task.
