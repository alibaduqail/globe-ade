# Command bar

Press ⌘K or click the sidebar shortcut next to New thread. Search for a project, thread, action or file. Use the arrow keys, Tab and Enter, click a result or press Escape to return to the previous control.

Spaces and threads are searchable across projects, with the open project first. Threads show their state and age, and typing “needs you” lists the ones that wait. All pages of Settings are there. File results and tool actions use the focused chat in a split, and so do Choose model, Pin or Unpin thread, Rename thread, Settle or Reopen thread, and Back to chat. Each shows only when it would do something: an empty new thread has nothing to pin or settle, and Back to chat needs an open tool or the graph. A new Git thread creates its checkout before opening a file. If a file only exists in the original folder, the isolated preview can report that it is missing.

Run `cargo test --locked -p globe --lib -- command_bar commands_can palette::tests`. Selectors include `command-bar`, `palette`, `palette-search`, `palette-cancel`, `palette-results`, `palette-empty` and `dismiss-commands`.

## Find in all threads

Press ⇧⌘F, choose it in the command bar, or press Enter in the command bar when nothing matches. Type words from a prompt or a reply. Each thread has a row with its name, then up to three places. The line at the bottom says how many threads are read and whether one couldn't be. Enter opens the thread at the place with its own search open. No thread's transcript opens before that.

Run `cargo test --locked -p globe --lib -- recall`. Selectors include `recall`, `recall-search`, `recall-results`, `recall-<row>`, `recall-empty`, `recall-cancel`, `dismiss-recall`, `palette-elsewhere` and `palette-said`.

Search for two words that are in different messages of a thread, and for one of its name with one of a message: the thread is listed last, with a line for each. Open a result, press ⇧⌘F again, and see the same words selected and the same row chosen. Type in ⌘K, then press ⇧⌘F or **Find “…” in all threads**: the words come along.
