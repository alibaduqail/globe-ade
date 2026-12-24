# Agent threads

Shift-Command-] and Shift-Command-[ (Ctrl+Shift on Linux) open the next and previous thread in sidebar order, through groups, skipping Settled and Archived, and wrap at the ends. The sidebar scrolls to show the row. The driver takes `key cmd-}` and `key cmd-{`, which is how a keyboard reports them. A draft's header shows the same name as its row, and Rename starts from it. Run `cargo test --locked -p globe --lib -- shell::tests::keyboard`.

Open a project, choose **New thread** and check the project path. New Git threads use [separate worktrees](git.md). Sending a prompt uses the [selected provider and model](profiles.md). Use a temporary project for live checks.

## Sidebar list

Drafts come first, then threads that wait on the user, then running, pinned and other threads. Settled and archived threads are folded at the bottom. Each state has its own icon: a question bubble, a turning orbit, a warning, a square for stopped and a pencil for a draft. A finished thread has none once its reply has been on screen. Until then it shows a green check. The orbit stands still with Reduce Motion.

Right-click a thread to split, pin, rename, settle or archive it without opening it.

### Drafts and empty threads

A new thread has no row until it holds unsent text. **New thread** is highlighted while an empty one is open. Type, and the row appears under **Drafts** with an orange line and the first words as its title. Clear the text and it goes. Change the model, effort or permissions of an empty thread, open another one, and check that nothing stays behind. A new thread with a name, a pin, a terminal or a run panel keeps its row without the orange line. One that only has a worktree moves to Settled when you leave it, because the folder can hold edits.

The text is saved a second after typing pauses, and when the space closes. Reopen the space and check that the composer has it, with the cursor at the end.

### Settled threads

Settle a thread with the header button, the right-click menu, the command bar or ⇧⌘S. The next thread opens, or an empty one when none is left. A settled thread keeps its composer, and a sent prompt or **Reopen** brings it back. Settling ends the idle agent process, takes the thread out of its group and leaves its terminal running.

Globe settles a thread a week after its last prompt or finished turn. It checks when a space loads, when another thread opens and once an hour. It skips the open thread, pins, groups, unread replies, unsent text, queued messages, terminals and run panels.

## Offline checks

- `cargo test -p globe-core --test runtime` checks the process and its input and output with local scripts.
- `cargo test -p globe --lib chat::` checks the composer, permission decisions, questions and Stop.
- `cargo test -p globe --lib live::` checks tool details, scrolling and streamed replies.
- `cargo test -p globe --lib shell::` checks thread selection, drafts, renaming and archiving. `shell::tests::lifecycle` covers what adds a thread to the sidebar and what settles it.
- `cargo test -p globe --lib history::` checks what a reopened project recovers.

## Live check

`cargo test -p globe --lib real_claude_approval_and_resume -- --ignored` sends two prompts using the signed-in account. It checks that a file appears only after approval and that the next process remembers the first turn.

## Selectors

| Area | Selectors |
|---|---|
| Sidebar | `new-thread`, `thread-0`, `thread-status-0`, `thread-menu`, `waiting-threads`, `running-threads`, `draft-threads`, `draft-line-0`, `pinned-threads`, `other-threads`, `settled`, `archived` |
| Thread | `rename`, `rename-save`, `rename-cancel`, `settle`, `settled-note`, `archive`, `composer`, `send`, `stop` |
| Request | `request`, `choice-0-0`, `allow`, `deny` |
| Reply | `live-transcript`, `live-answer`, `live-disclosure-2`, `live-detail`, `latest` |

Thread, choice and disclosure indices depend on the conversation. Restore uses the same selector as Archive, and Reopen the same as Settle. Answer uses the same selector as Allow once.
