# Space profiles and model selection

Click the space name and choose **Edit this space…**, or click the selected icon at the bottom of the sidebar. Give the project a name, symbol and default model. Leave the name blank to use the folder name. **Settings → Spaces** also lets you reorder projects. Theme colors remain under **Appearance**. Account sign-ins apply across spaces.

Swipe sideways over the sidebar, use **Control+Tab** and **Control+Shift+Tab**, or press **Command+1** through **Command+9**. Check that the sidebar moves while the content frame stays in place. **Pin** keeps a thread at the top of its own space. The active space and each project's last selected saved thread should return after reopening.

## Check model routing

1. Pick Codex as one space's default and Claude Code as another's. Open two chats in the first space and override one using the model button beside Send. Check that the other chat keeps its default.
2. Search by provider, model name or model ID. A custom ID requires choosing the provider. Use **Use space default** to reset a choice. Provider availability and access depend on the local CLI and account.
3. On a completed thread, switch providers. **Insert last exchange** puts up to 8 KiB of the last request and visible reply into the editable draft. It omits tool output and thinking. Nothing is sent until Send. Switching back after a turn should also start a fresh provider session.
4. Check that the original messages keep their author labels and the worktree path stays the same. Check that changing only the model on the same provider resumes that session.

## Verification

- `cargo test --locked -p globe --lib shell::profile::` exercises profiles, shortcuts, pins, reordering and the switcher.
- `cargo test --locked -p globe --lib model_picker::` covers the picker, offline fallback and search.
- `cargo test --locked -p globe --lib provider_change_keeps` drives the composer with scripted CLIs and a real temporary worktree.
- `cargo test --locked -p globe-core --test codex` checks model routing, streaming, approvals, stop, failure and resume.
- `cargo test --locked -p globe --lib installed_codex_lists_visible_models -- --ignored` requests model metadata from the installed CLI without submitting a prompt.

Profile selectors include `profile`, `profile-name`, `profile-symbol-0`, `profile-model`, `profile-save` and `profile-cancel`. Composer selectors include `choose-model`, `model-picker`, `model-search`, `model-inherit`, `model-claude`, `model-codex`, `model-cancel` and `handoff`.
