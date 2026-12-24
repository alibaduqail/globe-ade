# File explorer

Click Files in a thread. Browse folders or search by path. Open a file, then choose Add to chat. The draft receives an editable relative path at the cursor. Nothing is sent automatically. File contents stay in the checkout. Escape closes a file's search, then the file, then the file list, and ends in the prompt.

The list honors Git ignore rules, skips hidden entries, common build folders and symlinks, and stops at 20,000 files. Text previews show up to 128 KiB. Refresh after changing files outside Globe.

Run `cargo test --locked -p globe --lib -- files::tests explorer`. Try filenames with spaces, binary files, a long UTF-8 file, and a symlink pointing outside the working folder. Confirm an existing draft remains editable after adding a path.

Selectors include `files`, `explorer-search`, `explorer-row-0`, `explorer-up`, `explorer-empty`, `explorer-error`, `explorer-preview`, `explorer-back`, `explorer-refresh` and `explorer-attach`.
