# File explorer

Click the folder icon in a thread. Browse folders or search. `src/app.ts:42` goes to a line. **Add to chat** puts an editable relative path at the cursor of the draft. Nothing is sent automatically. Escape closes a file's search, then the file, then the file list, and ends in the prompt.

Files, `@`, the command bar and the project graph share one list. In a Git project it holds what Git tracks and new files that aren't ignored, dotfiles included. Elsewhere it leaves out environments, `node_modules` and build output. `.env` files stay hidden. It stops at 100,000 files and says so. It refreshes by itself while a view shows it, and an open file keeps its place.

Text shows up to 4 MiB, cut at a whole line with a yellow line that says so. PNG, JPEG, GIF and WebP show as pictures. Prose wraps, and **Wrap lines** does it for the rest. **Open in browser**, **Open**, **Open in <editor>** and **Show in Finder** hand a file to another program. Scripts, programs and unknown kinds are refused.

Run `cargo test --locked -p globe --lib -- files:: explorer open::`. Try filenames with spaces, binary files, a long UTF-8 file, and a link that points outside the working folder. The off-screen app only records what it would open.

Selectors include `files`, `explorer-search`, `explorer-row-0`, `explorer-up`, `explorer-empty`, `explorer-nothing`, `explorer-limit`, `explorer-error`, `explorer-note`, `explorer-preview`, `explorer-picture`, `explorer-back`, `explorer-refresh`, `explorer-attach`, `explorer-wrap`, `explorer-browser`, `explorer-open`, `explorer-edit`, `explorer-show` and `explorer-refused`.
