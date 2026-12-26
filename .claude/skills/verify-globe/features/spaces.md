# Project spaces

Click the space name to open the list of every space. Type to filter it, press Enter to open the highlighted one, or choose **Add project…** or **Edit space…**. The list opens with the space on screen highlighted. Below it come the spaces with an agent at work or a reply to read, then the most recently used. Escape or a click on the page closes the list.

The row at the bottom shows as many spaces as fit, in their saved order: the active one, those with an agent at work or a reply to read, then the most recently used. **+N** opens the full list. Horizontal trackpad scrolling and **Control+Tab** move through that row. **Command+1** to **Command+9** follow the saved order of every space.

**Settings → Spaces** removes a space. It goes at once if it is idle, with **Undo** for ten seconds, and asks if an agent works there. Add the folder again: chats, name, colors and commands come back. Selectors are `undo-bar`, `undo`, `question`, `question-go` and `question-stay`. Run `cargo test --locked -p globe --lib -- shell::tests::leave shell::tests::safety`.

Open **Settings → Appearance** to change the two colors and dither. The graph button in the title bar opens and closes the project graph. A click on a file opens it in Files, and turning the globe opens none. In the graph, two-finger scrolling rotates the globe, and a flick starts a coast. Repeated flicks in one direction build up speed. Click, or rest two fingers, to brake. The key is under the globe. Files without links are squares. Swipe in the sidebar to switch spaces.

## Saved spaces that can't be read

A missing `spaces.json` is a first launch. Anything else that can't be read is not: no welcome screens appear, and the sidebar says what happened, opening itself if it was hidden. **Show in Finder** (**Show folder** on Linux) reveals the file. At 720×500 the notes scroll, and **New thread** and the thread list stay in sight. The off-screen test window can't reveal files, so press the button only in the real app.

Quit, then cut `spaces.json` in half in the data folder. After launch the sidebar says your saved spaces couldn't be read, and `spaces-unreadable-1.json` beside it holds the damaged file. Add a folder: its threads come back, and the copy stays. Next, restore the copy, give one project a value that doesn't exist (`"top": "Neon"`), and check that the others load and the note counts 1 project. Then `chmod 000 spaces.json`: the note says changes won't be saved, and the file is unchanged after adding a folder and quitting. Restore the mode afterwards.

`cargo test --locked -p globe --lib -- unread spaces::` covers all of this. Selectors are `unread-spaces` and `show-unread-spaces`.

## Import projects

On the first launch, check the Claude Code and Codex sign-in rows. Without a CLI each row has an install command, and the page notices an install by itself. Going on also works without signing in. Choose **New project…**, **Open folder…**, **Skip for now**, or select projects to migrate. A page then says how many chats came and what couldn't be read. Reopen the wizard from **globe → Welcome to Globe…**. It should preserve existing spaces. On the Projects step, Enter opens the folder picker while nothing is selected.

With neither CLI installed, the accounts page says that one of them has to be installed first, and each row has the command with **Copy** and a **How to install** link. Returning to the Globe window checks the missing and signed-out rows again, both there and in **Settings → Accounts**.

**Skip for now** starts in `~/GlobeProjects/Untitled`, which Globe makes at that moment. An empty thread there says so and has **Open a project folder…** and **New project…**. What was typed there moves into the project. Threads in a project don't show them. The Git checkbox of **New project…** appears only when Git is installed.

Open **Settings → Import projects** or press **Command+Shift+I** in the workspace. The project list includes explicit T3 Code and Codex desktop projects and visited folders with project files. A single chat in a repository still counts. Switch source filters to check that selections persist. Import reads all supported local histories for the selected folders.

**Select all** only selects projects in the current filter. Check **Other folders** for scratch sessions, generated worktrees, dated Codex chat folders, extra clones, and folders without recognizable project files. Select these individually. A folder you explicitly select stays selected when you switch filters.

**Options** controls chat history, pinned and archived chats, models, branch and worktree references, and project names. A chat that was archived in the other app arrives settled. Enable **Include existing spaces** to add missing chats to a space. Repeat imports keep existing Globe copies, and the last page counts what came and what couldn't be read. Globe copies text exchanges and available thread metadata. It skips credentials, permissions, attachments, and tool output.

Open a migrated chat. A resume notice means that sending a message will try the original provider session. **Start fresh** keeps the transcript and switches to a new session. **Insert last exchange** adds editable context to the draft. Verify that switching providers never sends history automatically.

## Verification

- `cargo test --locked -p globe --lib first_run` covers the install-first text, the checks on return to the window, and the scratch folder button. The off-screen driver can't switch windows, so only this test proves the return.
- `cargo test --locked -p globe --lib -- welcome_ import_projects imported_chat migration::` covers first launch, replay, temporary histories, deduplication, a linked worktree, and continuation with a scripted CLI.
- `cargo test --locked -p globe --lib installed_import_metadata -- --ignored --nocapture` reads local registries and transcripts and prints counts. It does not save chats or contact an agent.

- `cargo test --locked -p globe discovery` checks local project lists, generated folders, project markers, and clone detection with temporary repositories and registries.
- `cargo test --locked -p globe import_projects` checks selection, cancellation, missing folders, and saved spaces. Reopen the picker and verify that existing spaces no longer appear.
- `cargo test shell::` exercises the picker, theme controls, graph navigation and swipe routing. `cargo test spaces::` checks gesture momentum and the local settings file.
- `cargo test graph::` checks rotation, momentum, braking, hover and file arrivals. `cargo test index::` checks the supported file links. On a Mac, compare a fast diagonal flick to a slow pan, then hold still before lifting. Flick repeatedly in one direction and check that the globe speeds up without a hitch as each stroke lands. Check that resting fingers catch the spinning globe, that an opposing stroke reverses it, and that Reduce Motion disables the coast.
- `scripts/screenshot.sh "$PWD/.verify/globe/spaces.png"` captures the window. A capture while the background scan is starting may still show “Reading files…”.
- For a live check, use a temporary folder with two local modules. Add an import and a third file, verify that the counts change, then remove the temporary file. Headless shell tests use simulated folder selection and do not touch the owner's saved settings.

Selectors include `space-menu`, `finder`, `finder-0` and friends, `open-folder` and `profile` in the open list, `settings`, `space-0` and friends, `space-status-0`, `more-spaces`, `graph-toggle`, `graph`, `graph-key` and `back`. `cargo test --locked -p globe --lib shell::tests::sidebar` covers the list, the row and recency.
