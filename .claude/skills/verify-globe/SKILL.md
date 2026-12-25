---
name: verify-globe
description: Drive the globe desktop app (a native GPUI app for macOS and Linux) to prove a change works. Use after changing anything a user can see or do in the app, before saying the work is done.
---

# Verify globe

globe is a native app for macOS and Linux, drawn with GPUI. It has no browser, no dev server and no debug port. There are three ways to drive it. Use the first and one of the others for anything visible. The first works on both systems, and the scripts of the others only on macOS. A fourth way opens it for the owner.

## Launch

Nothing stays running between checks. Each check builds and starts what it needs.

- First build takes about five minutes. Later builds take seconds.
- Before any `cargo` command in a fresh shell, run `. "$HOME/.cargo/env"`.

## Doctor

Run these first when anything looks off. None of them changes anything.

```sh
cargo --version            # must print the version in rust-toolchain.toml
pgrep -fl target/debug/globe || echo "no stray app"
```

A stray app from an earlier run can be mistaken for the one under test. Quit it by its process id before you continue.

## Drive

### 1. Headless view tests

`#[gpui::test]` opens a view in a test window that never appears on screen. Use it for layout, input and state.

```sh
cargo test
```

- Mark an element with `.debug_selector(|| "name".into())` and read its position with `cx.debug_bounds("name")`.
- Resize with `cx.simulate_resize(size(px(w), px(h)))`, then `cx.run_until_parked()`.
- Selectors in use are listed in `features/`.
- In a test module, import names one by one. `use super::*` or `use gpui::*` pulls in `gpui::test` and the build fails with "recursion limit reached while expanding `#[test]`".

### 2. Pictures drawn off screen

```sh
scripts/film.sh .verify/globe/film 200,1200,2900,3400
```

This plays a scripted turn through a real chat view with the real fonts and renderer, and saves a picture for each time in milliseconds. No window opens. It draws one scene, which `crates/globe/src/live/film.rs` describes. `FILM_GRAIN`, `FILM_THEME`, `FILM_WIDTH`, `FILM_HEIGHT` and `FILM_STILL=true` change it, and `FILM_TEXT` takes the reply from a Markdown file. macOS only.

### 3. The real window

```sh
scripts/screenshot.sh "$PWD/.verify/globe/<name>.png"
```

This builds the app, starts it, saves a picture of its window and quits the copy it started. Then open the picture and look at it.

- It needs Screen Recording permission for the terminal that runs it.
- The window shows on the owner's screen for about two seconds. Keep launches few.
- There is no way yet to click or type in the real window from a script. Prove interaction with a headless test and appearance with a screenshot. Say so in your report when a claim rests on only one of the two.

### 4. Open it for the owner

```sh
scripts/open.sh
```

Use this when the owner asks to open or try the app. An app started from your own shell closes when your turn ends. This one stays, and the script prints the branch and commit it was built from. Repeat that line to the owner, because several branches are often in progress.

- It stops if Globe is already open. Ask the owner to quit that copy. Never end it for them, because agents may be running in it.
- To try it without the owner's threads, set `HOME` to a temporary folder and `CARGO_HOME` and `RUSTUP_HOME` to the real ones.

## Evidence

- Save screenshots under `.verify/globe/`. That folder is ignored by git and survives cleanup.
- A passing headless test proves layout and state. It does not prove what was drawn. The headless text system once drew no glyphs at all while every test passed.
- A picture from `scripts/film.sh` proves what the chat view draws. It does not prove that the app shows it, or how the motion feels.
- A screenshot proves what was drawn at one moment. It does not prove behavior.
- Say how the owner reaches the change from a launched app with their own project. Scroll motion once shipped only in a sample page, and the owner never saw it.
- For frame-rate claims, check that the window was visible and focused for the whole run. A covered window stops drawing and the numbers mean nothing.

## Cleanup

`scripts/screenshot.sh` quits the app it started, by process id. Never quit by name. Leave `.verify/` in place.

## Helpers

- `scripts/open.sh` is described above.
- `scripts/screenshot.sh <out.png>` is described above.
- `scripts/film.sh <out-dir> [ms,ms,…]` is described above.
- `scripts/window-id.swift <pid>` prints the id of that process's window, waiting up to ten seconds. The screenshot script calls it.
