# Command bar

Press ⌘K or click the sidebar shortcut next to New thread. Search for a project, thread, action or file. Use the arrow keys, Tab and Enter, click a result or press Escape to return to the previous control.

Spaces and threads are searchable across projects, with the open project first. Threads show their state and age, and typing “needs you” lists the ones that wait. All pages of Settings are there. File results and tool actions use the focused chat in a split, and so do Choose model, Pin or Unpin thread, Rename thread, Archive or Restore thread, and Back to chat. Each shows only when it would do something: an empty new thread has nothing to pin or archive, and Back to chat needs an open tool or the graph. A new Git thread creates its checkout before opening a file. If a file only exists in the original folder, the isolated preview can report that it is missing.

Run `cargo test --locked -p globe --lib -- command_bar commands_can palette::tests`. Selectors include `command-bar`, `palette`, `palette-search`, `palette-cancel`, `palette-results`, `palette-empty` and `dismiss-commands`.
