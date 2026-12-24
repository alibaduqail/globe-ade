# Thread terminal

Click Terminal or press Control and backtick. For a new Git thread, opening a tool creates the linked worktree using the branch shown in the chat. Choose a different base before opening a tool if needed. Escape goes to the program in the terminal and does not leave it. Existing conversations without a linked worktree use the project folder.

1. Run `pwd` and `export MARKER=one`. Go back to Chat, change spaces and return.
2. Open Terminal again. Check `echo "$MARKER"` prints one. A different thread has its own shell.
3. Exit the shell and check that Restart opens a fresh shell. End closes the pane and releases the shell. Archiving a thread also releases its tools.

Use `cargo test --locked -p globe --lib terminal`. Selectors include `terminal`, `tool-back`, `terminal-pane`, `terminal-restart`, `terminal-end`, `terminal-error` and `terminal-exited`.
