# Thread terminal

Click the terminal icon or press ⌘J, or Control and backtick. For a new Git thread, opening a tool creates the linked worktree using the branch shown in the chat. Choose a different base before opening a tool if needed. Escape goes to the program in the terminal and does not leave it. Existing conversations without a linked worktree use the project folder.

1. Run `pwd` and `export MARKER=one`. Go back to Chat, change spaces and return.
2. Open Terminal again. Check `echo "$MARKER"` prints one. A different thread has its own shell.
3. Print an address, hold Command (Control on Linux) and click it. The same key with +, − and 0 changes the text size. The wheel scrolls in `less`. On Linux, Ctrl with K, N, J and Q goes to the program, and with Shift to Globe.
4. Start `sleep 60`, then press End: Globe asks first, and so does Restart.
5. Exit the shell and check that Restart opens a fresh shell. End closes the pane and releases the shell. Settling a thread leaves its shell running.

Use `cargo test --locked -p globe --lib terminal`. Selectors include `terminal`, `tool-back`, `terminal-pane`, `terminal-restart`, `terminal-restart-anyway`, `terminal-end`, `terminal-end-anyway`, `terminal-keep`, `terminal-error` and `terminal-exited`.
