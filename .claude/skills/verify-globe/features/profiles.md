# Space profiles and model selection

Click the space name and choose **Edit space…**, or click the selected icon at the bottom of the sidebar, or press ⇧⌘E. Give the project a name, symbol and model for new threads. Leave the name blank to use the folder name. **Settings → Spaces** also lets you reorder projects. Theme colors remain under **Appearance**. Account sign-ins apply across spaces. The team and the project memory below them are in [board.md](board.md).

Swipe sideways over the sidebar, use **Control+Tab** and **Control+Shift+Tab**, or press **Command+1** through **Command+9**. Check that the sidebar moves while the content frame stays in place. **Pin** keeps a thread at the top of its own space. The active space and each project's last selected saved thread should return after reopening.

## Check model routing

1. Pick Codex as one space's default and Claude Code as another's. Open two chats in the first space and override one using the model button beside Send. Check that the other chat keeps its default.
2. Click the model button to open the panel above it. Every family has one row, and its versions run from newest to oldest. Click a version, or click the family's name for its newest one. Up and Down move between families, Left and Right between versions. Enter picks the highlighted model and closes. A choice applies at once and the panel stays open. Escape or a click outside closes it and chooses nothing more.
3. Search by provider, name, version or ID. "opus 5" finds 5.6 and 5 but not 4.8. An ID that nothing lists offers one **Use “…” with** row per provider, and none is highlighted until you move to it.
4. Set the effort on the upright slider. Click a level, drag up and down, or press Tab and use Up and Down. The fill rises to the current level, and its top edge breaks up into pixels unless the slider is full. Switch to a model with other levels and check that the slider is divided again at the same height and the level still applies or falls back. A model without levels says so. The panel in a space profile has no slider.
5. The slider belongs to the highlighted model, which is what Enter picks. Type part of another model's name: the slider shows its levels. Press Tab, Down, Enter and check that the button names that model at that level. Setting a level there chooses the model, and Tab then Escape chooses nothing. Then open the panel, move the pointer across other rows to the slider and set a level: the model must not change. Enter after Tab alone, with nothing searched, leaves the model as it was.
6. The name on the button must be the model that runs. With nothing chosen, that is the model the CLI itself is set to use: `model` in Claude Code's user settings, or `model` in Codex's `config.toml`. No label says “Default” or “Inherit”. The version chip, both sliders and the send button take the colour of the active space.
7. On a completed thread, switch providers. **Insert last exchange** puts up to 8 KiB of the last request and visible reply into the editable draft. It omits tool output and thinking. Nothing is sent until Send. Switching back after a turn should also start a fresh provider session.
8. Check that the original messages keep their author labels and the worktree path stays the same. Check that changing only the model on the same provider resumes that session.

## Check project instructions

1. Open a project with a `CLAUDE.md`. Above the composer Globe asks whether to follow it. **Read CLAUDE.md** opens the file. **Follow** and **Don’t follow** close the question in every thread of that space, and it doesn't come back after a restart.
2. After **Follow**, a new thread says that the agent follows the file. Put an odd rule in it, such as a word to end each reply with, and check that a reply keeps to it. With Claude Code this also counts from the next message of an old thread. With Codex it counts for new threads.
3. In **Edit space…**, **Project instructions** shows the answer. **Cancel** must not change it.
4. `cargo test --locked -p globe-core --test hostile_repository -- --ignored` checks with both installed CLIs that the text arrives and that nothing else of the project runs.

## Check what new threads start on

1. In **Edit space…**, choose **Plan first** under **They start on** and save. The button beside the model says so in the empty thread, in the next new thread and after a restart. Threads that have begun keep theirs, and so does an empty thread for which you chose something else.
2. Choose a Codex model there. **Plan first** goes away and **Manual** is chosen, because Codex can't plan first. Back on Claude Code, it is **Plan first** again.
3. **Full access** isn't offered. Make the window 720×500 and check that the choice fits beside the model.

## Verification

- `cargo test --locked -p globe --lib shell::profile::` exercises profiles, shortcuts, pins, reordering and the switcher.
- `cargo test --locked -p globe --lib model` covers the panel, the slider, search and the lists behind them.
- `cargo test --locked -p globe --lib provider_change_keeps` drives the composer with scripted CLIs and a real temporary worktree.
- `cargo test --locked -p globe-core --test codex` checks model routing, streaming, approvals, stop, failure and resume.
- `cargo test --locked -p globe --lib installed_clis -- --ignored --nocapture` prints the models each installed CLI lists, the effort each would run at, and which one is set. It sends no prompt.

Selectors of the question are `instructions-bar`, `instructions-read`, `instructions-yes`, `instructions-no` and `instructions-note`. Profile selectors include `profile`, `profile-name`, `profile-symbol-0`, `profile-model`, `profile-Plan`, `profile-Manual`, `profile-Auto`, `profile-instructions`, `profile-save` and `profile-cancel`. Panel selectors include `choose-model`, `model-picker`, `model-search`, `model-current`, `model-note`, `effort`, `effort-slider`, `effort-none` and `handoff`. A version is `model-<id>`, such as `model-opus`, a level is `effort-<level>`, such as `effort-xhigh`, and a typed ID is `model-typed-claude` or `model-typed-codex`. Tests use the sample lists in `models/tests.rs`.
