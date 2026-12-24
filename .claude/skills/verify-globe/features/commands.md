# Space commands

Open Run. Setup, Build and Launch each take a shell command. Run executes the visible draft using a noninteractive login shell (zsh on macOS, bash on Linux) in the displayed thread folder. Output keeps the last 64 KiB. Use Terminal for interactive tools. Escape returns to the prompt and keeps what is in the fields.

Save shares the commands and environment overrides across this space's threads. Run saves the commands too, but never the overrides, which can hold a key. It saves nothing when another thread saved something since this one loaded them. Overrides use one literal KEY=VALUE per line and apply only to commands. Globe stores settings locally in plain text. Keep credentials out of these fields.

1. Set `PORT=4321`, run `echo "$PORT"; pwd` and check the log. Try a long command and Stop.
2. Save, open a new thread in this space, then compare with another space. Return to a thread with unsaved edits after changing settings elsewhere and verify Reload or Overwrite.
3. Run `cargo test --locked -p globe --lib -- environment::tests runner::tests commands_persist`.

Selectors include `run`, `run-panel`, `run-setup-input`, `run-build-input`, `run-launch-input`, `run-variables`, `run-save`, `run-reload`, `run-error`, `run-setup`, `run-build`, `run-launch`, `run-stop` and `run-log`.
