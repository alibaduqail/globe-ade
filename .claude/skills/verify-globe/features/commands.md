# Space commands

Open **Run** in the menu under the thread's name. **Setup**, **Build** and **Launch** each take a shell command. Enter in a field, or its **Run** button, starts the visible draft in the thread's folder. Each command has a terminal and an output tab of its own, so a server doesn't block Build. Commands run in the user's own shell with what its start files export. Aliases and shell functions are not available. `$GLOBE_PROJECT` is the project's folder.

Output is live, in order and coloured, and keeps the last 20,000 lines. Select it, or use **Copy all**. The view stays where you scrolled, and **Go to end** follows again. While a command prints an address on this computer, **Open localhost:…** opens it. **Stop** does what Ctrl+C does. After five seconds, or on a second press, the command is killed. The thread's top line says **Launch running** or **Build failed** and opens Run. Escape returns to the prompt and keeps what is in the fields.

Save shares the commands and overrides across this space's threads. Running a command saves the commands too, but never the overrides, which can hold a key. It saves nothing when another thread saved something since this one loaded them. Overrides use one literal KEY=VALUE per line and are stored as plain text. The closed row shows their names, and **Edit** shows the values until Save, a move to another field or leaving the panel.

**Run Setup by itself in each new worktree** is off at first and runs only the saved command. When the worktree lacks the project's `.env`, a line offers to copy it in Setup.

1. Set `PORT=4321`, run `echo "$PORT"; pwd` and check the output. Start `python3 -m http.server 8123` in Launch, then run Build beside it.
2. Run `trap 'echo bye; exit' INT; sleep 60` and press Stop: it says bye. Run `trap '' INT TERM; sleep 60` and press Stop twice.
3. Save, open a new thread in this space, then compare with another space. Return to a thread with unsaved edits after changing settings elsewhere and verify Reload or Overwrite.
4. Run `cargo test --locked -p globe --lib -- environment::tests runner::tests commands_persist setup_runs`.

Selectors include `run`, `run-panel`, `run-setup-input`, `run-build-input`, `run-launch-input`, `run-setup`, `run-build`, `run-launch`, `run-setup-stop`, `run-launch-stop`, `run-launch-output`, `run-log`, `run-status`, `run-copy`, `run-end`, `run-open`, `run-dropped`, `run-edit`, `run-names`, `run-variables`, `run-setup-worktrees`, `run-lacks-env`, `run-copy-env`, `run-save`, `run-reload` and `run-error`.
