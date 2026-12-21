# Split views

Use Split on another sidebar thread to open it on the right. Each pane can show its chat, changes, terminal or files. Swap exchanges sides. Close split keeps the left thread. Choosing a thread normally exits the split. Each space remembers its open panes while you switch spaces.

To pair a tool with its own chat, open the tool and choose Split. Expand gives the tool the full pane again. Chat hides the tool. On narrow windows, scroll sideways across panes or hide the sidebar with ⌘S.

Run `cargo test --locked -p globe --lib shell::tests::split`. Selectors include `split-thread-1`, `split-left`, `split-right`, `close-split`, `swap-panes` and `tool-split`.
