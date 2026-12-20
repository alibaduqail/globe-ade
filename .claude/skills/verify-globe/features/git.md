# Git worktrees and change review

Use a disposable Git repository with a first commit. Give it an uncommitted edit. For push checks, point `origin` at a temporary local bare repository.

## Create and reopen a thread

1. Open the project. A new thread proposes a unique `globe/` branch. **Set up…** lets you name it, choose a local base branch and create the worktree without sending a prompt.
2. The first prompt otherwise creates the branch from the current commit. The original checkout keeps uncommitted files. If you opened a subfolder, the agent starts in the matching subfolder of the worktree.
3. Click **Finder** to locate the checkout. Edit a file there and verify the selected thread’s project graph follows that folder. Check that a second thread starts with its own copy of the committed file.
4. Archive, restore and reopen the project. Check that the same thread retains its branch and changes. Globe keeps the worktree under `~/Library/Application Support/Globe ADE/worktrees/<thread-id>`. Removing a space or archiving a thread leaves the checkout on disk.

Existing conversations created in the original folder still use it. Plain folders share files across threads. A missing or mismatched linked checkout blocks the next prompt. Worktrees share Git metadata and do not restrict filesystem access.

## Review changes

With the agent idle, open **Changes**. Select a file to preview its working, staged or committed diff. Committed changes are relative to the starting commit. **Refresh** reloads edits made outside Globe.

- Stage and unstage files. Enter a message and select **Commit staged**.
- **Discard…** restores a tracked edit or deletion from the index after confirmation. Check that a newer edit invalidates the confirmation. Untracked files cannot be discarded here.
- **Merge…** requires a clean thread and a clean original checkout on the selected base branch. Exercise both fast-forward and divergent histories. A conflict should leave the original checkout intact.
- **Push…** sends the reviewed commit to the thread branch on `origin` after confirmation. Test cancellation and rejection of a non-fast-forward update.

## Offline checks

| Command | Coverage |
|---|---|
| `cargo test --locked -p globe-core git::` | Real temporary repositories, checkout identity, isolation, conflicts, file actions and local push |
| `cargo test --locked -p globe --lib chat::tests::worktrees` | Recorded CLI output, working directories, prompt cancellation, branch selection, history, and missing worktrees |
| `cargo test --locked -p globe --lib review::` | Native view controls, diffs, confirmations and both window sizes |

Setup selectors include `git-setup`, `git-branch-name`, `git-base-0`, `git-create` and `git-cancel-setup`. The current branch appears first. Review uses `git-changes`, `git-file-0`, `git-diff`, `git-stage`, `git-unstage`, `git-discard`, `git-commit-message`, `git-commit`, `git-merge`, `git-push`, `git-confirm`, `git-cancel`, `git-refresh` and `git-back`.
