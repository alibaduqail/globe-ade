# Agent threads

Open a project, choose **New thread** and check the project path. New Git threads use [separate worktrees](git.md). Sending a prompt uses the [selected provider and model](profiles.md). Use a temporary project for live checks.

## Sidebar list

Threads that wait on the user come first, then running, pinned and other threads. Each state has its own icon: a question bubble, a turning orbit, a warning, a square for stopped and a pencil for a draft. A finished thread has none once its reply has been on screen. Until then it shows a green check. The orbit stands still with Reduce Motion.

Right-click a thread to split, pin, rename or archive it without opening it.

## Offline checks

- `cargo test -p globe-core --test runtime` checks the process and its input and output with local scripts.
- `cargo test -p globe --lib chat::` checks the composer, permission decisions, questions and Stop.
- `cargo test -p globe --lib live::` checks tool details, scrolling and streamed replies.
- `cargo test -p globe --lib shell::` checks thread selection, drafts, renaming and archiving.
- `cargo test -p globe --lib history::` checks what a reopened project recovers.

## Live check

`cargo test -p globe --lib real_claude_approval_and_resume -- --ignored` sends two prompts using the signed-in account. It checks that a file appears only after approval and that the next process remembers the first turn.

## Selectors

| Area | Selectors |
|---|---|
| Sidebar | `new-thread`, `thread-0`, `thread-status-0`, `thread-menu`, `waiting-threads`, `running-threads`, `pinned-threads`, `other-threads`, `archived` |
| Thread | `rename`, `rename-save`, `rename-cancel`, `archive`, `composer`, `send`, `stop` |
| Request | `request`, `choice-0-0`, `allow`, `deny` |
| Reply | `live-transcript`, `live-answer`, `live-disclosure-2`, `live-detail`, `latest` |

Thread, choice and disclosure indices depend on the conversation. Restore uses the same selector as Archive. Answer uses the same selector as Allow once.
