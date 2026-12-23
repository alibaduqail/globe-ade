# Space profiles and model selection

Click the space name and choose **Edit this space…**, or click the selected icon at the bottom of the sidebar. Give the project a name, symbol and model for new threads. Leave the name blank to use the folder name. **Settings → Spaces** also lets you reorder projects. Theme colors remain under **Appearance**. Account sign-ins apply across spaces.

Swipe sideways over the sidebar, use **Control+Tab** and **Control+Shift+Tab**, or press **Command+1** through **Command+9**. Check that the sidebar moves while the content frame stays in place. **Pin** keeps a thread at the top of its own space. The active space and each project's last selected saved thread should return after reopening.

## Check model routing

1. Pick Codex as one space's default and Claude Code as another's. Open two chats in the first space and override one using the model button beside Send. Check that the other chat keeps its default.
2. Click the model button to open the panel above it. Every family has one row, and its versions run from newest to oldest. Click a version, or click the family's name for its newest one. Up and Down move between families, Left and Right between versions. Enter picks and closes. A choice applies at once and the panel stays open. Escape or a click outside closes it.
3. Search by provider, name, version or ID. "opus 5" finds 5.6 and 5 but not 4.8. An ID that nothing lists offers one **Use “…” with** row per provider, and none is highlighted until you move to it.
4. Set the effort on the upright slider. Click a level, drag up and down, or press Tab and use Up and Down. The fill rises to the current level and uncovers more of the space’s gradient. Switch to a model with other levels and check that the slider is divided again at the same height and the level still applies or falls back. A model without levels says so. The panel in a space profile has no slider.
5. The name on the button must be the model that runs. With nothing chosen, that is the model the CLI itself is set to use: `model` in Claude Code's user settings, or `model` in Codex's `config.toml`. No label says “Default” or “Inherit”. The selected version and the slider’s fill show the gradient and grain of the active space. The small slider on the button and the send button take its bright colour. Change the space’s colours or its grain under **Appearance** and check that they follow.
6. On a completed thread, switch providers. **Insert last exchange** puts up to 8 KiB of the last request and visible reply into the editable draft. It omits tool output and thinking. Nothing is sent until Send. Switching back after a turn should also start a fresh provider session.
7. Check that the original messages keep their author labels and the worktree path stays the same. Check that changing only the model on the same provider resumes that session.

## Verification

- `cargo test --locked -p globe --lib shell::profile::` exercises profiles, shortcuts, pins, reordering and the switcher.
- `cargo test --locked -p globe --lib model` covers the panel, the slider, search and the lists behind them.
- `cargo test --locked -p globe --lib provider_change_keeps` drives the composer with scripted CLIs and a real temporary worktree.
- `cargo test --locked -p globe-core --test codex` checks model routing, streaming, approvals, stop, failure and resume.
- `cargo test --locked -p globe --lib installed_clis -- --ignored --nocapture` prints the models each installed CLI lists, the effort each would run at, and which one is set. It sends no prompt.

Profile selectors include `profile`, `profile-name`, `profile-symbol-0`, `profile-model`, `profile-save` and `profile-cancel`. Panel selectors include `choose-model`, `model-picker`, `model-search`, `model-current`, `model-note`, `effort`, `effort-slider`, `effort-none` and `handoff`. A version is `model-<id>`, such as `model-opus`, a level is `effort-<level>`, such as `effort-xhigh`, and a typed ID is `model-typed-claude` or `model-typed-codex`. Tests use the sample lists in `models/tests.rs`.
