# Git worktrees and change review

Use a disposable Git repository with a first commit. Give it an uncommitted edit. For push checks, point `origin` at a temporary local bare repository.

## Create and reopen a thread

1. Open the project. A new thread proposes a branch named after it, such as `globe/fix-the-login-a400`. **Change branch…** lets you name it, choose a local base branch and create the worktree without sending a prompt.
2. The first prompt otherwise creates the branch from the current commit. The original checkout keeps uncommitted files, and the page of a new thread names them. A slow checkout has a **Stop**. A project without a commit is worked in directly. If you opened a subfolder, the agent starts in the matching subfolder of the worktree.
3. Click the thread’s name, then **Show in Finder** to locate the checkout. Edit a file there and verify the selected thread’s project graph follows that folder. Check that a second thread starts with its own copy of the committed file.
4. Settle and reopen the thread, then close and reopen the project. Check that the same thread retains its branch and changes. Globe keeps the worktree under `~/Library/Application Support/Globe ADE/worktrees/<thread-id>`. Removing a space or settling a thread leaves the checkout on disk.

Existing conversations created in the original folder still use it. Plain folders share files across threads. A thread follows its folder: switch or rename the branch there and the next prompt goes on, with the new name under the composer. A missing folder blocks the prompt and offers **Create it again**, which also brings back edits that weren’t committed, as they were after the last reply. Delete and rename a file before that to see that both hold. A folder of another repository blocks it too. Worktrees share Git metadata and do not restrict filesystem access.

## Add to project

When a reply has changed files, a bar above the composer counts them. **Review** opens Changes. **Add to project…** asks once, with an editable message, then commits and merges into the original folder. Edit a file in the original folder first, or switch its branch: it refuses, names the reason and changes nothing. Selectors are `bring-bar`, `bring-review`, `bring-ask`, `bring-text`, `bring-confirm`, `bring-cancel`, `bring-stop`, `bring-failed`, `bring-show` and `bring-close`. The question lists every file (`bring-files`), warns about one that usually holds passwords (`bring-secrets`) or that Git runs by itself (`bring-runs`, set `core.hooksPath` to `.husky` and have the thread write `.husky/pre-commit`), and says if commits of others come along (`bring-newer`). After a conflict, `bring-resolve` writes the request to the agent into the composer. **Undo** (`bring-undo`) puts the original folder back to the commit before, and the bar counts the files again. Commit something there first, and it refuses and says why. Edit one of the files first, and **Undo** stays beside the reason for another try. Revert the merge in the original folder with `git revert -m 1` and come back to Globe: the row counts the files again, and the bar has `bring-back`, which writes the request to the agent. Make the same edit in two threads and add one: the other says nothing any more. The sidebar row says how many files weren’t added, also for a thread that finished while no window was open, and the page of a new thread names it (`left-outside`). Run `cargo test --locked -p globe --lib a_threads_changes` and `cargo test --locked -p globe-core git::project`.

## Review changes

With the agent idle, open **Changes**. Select a file to preview its working, staged or committed diff. Added lines are blue and removed ones orange, changed words are marked, and hidden characters are written out on yellow. Committed changes are the thread's own, counted from where the branch last met its base. **Refresh** reloads edits made outside Globe.

Keys: ↑ ↓ or J K choose a file, S stages or unstages, Space scrolls, C goes to the message, / to the filter, ⌘↩ commits, Enter answers a question and Escape leaves. The message, the file and the place are kept.

- Stage and unstage files, one at a time or all. Edit a file after its diff was shown, then press S: it is refused. A filter appears above 12 files, and **Stage these** takes only the ones shown.
- Enter a message and select **Commit** with the number of staged files beside it, such as **Commit 3 files**.
- Send a second message that edits a file which the first one had changed too, then open **Changes**. `git-since` shows only the second edit, with no button that stages, throws away or commits, and `git-everything` goes back. A comment stays at its line in both. With one message there are no such buttons.
- Point at a line and choose **Comment** (`git-comment-on-0` for the first line). Enter and Escape close the field (`git-comment-field`) and keep the words, on a card below the line (`git-comment-1` for the first comment) with **Edit** and **Remove**. `git-comments` counts them. **Add all … to the message** (`git-comments-add`), or ⌘Enter in a field, puts the path, the number, the line and the words of each into the draft. Have the agent change such a line: the card moves above the text.
- A conflict comes first and can't be staged while it has markers.
- **Discard…** restores a tracked edit or deletion from the index after confirmation. Check that a newer edit invalidates the confirmation. A new file has **Delete…** instead.
- **Merge…** requires a clean thread and a clean original checkout on the selected base branch. Exercise both fast-forward and divergent histories. A conflict or a hook that refuses should leave the original checkout intact.
- **Push…** sends the reviewed commit to the thread branch on `origin` after confirmation. Test cancellation and rejection of a non-fast-forward update.

### In the project folder

Import a chat of a Git project, or open one that has a reply and no copy. **Changes** shows after the first prompt and lists what isn't committed in the folder, the user's own edits included. The line below says so. There is no **Merge…** and no **Push…**, and **Discard…** and **Delete…** say that it can be the user's own work.

## When Git refuses

The reason appears in red above the commit box. It keeps line breaks, opens at its end, and holds at most the last 40 lines. A URL is shown as `(URL hidden)`.

- A `pre-commit` hook that prints several lines and exits 1 shows what it printed, not just the first line.
- A branch name that already exists in **Change branch…** shows `fatal: a branch named '…' already exists`.
- Unstage everything outside Globe with `git reset`, then **Commit**: it says that nothing is staged.
- Push to the thread branch from a second clone, commit in Globe, then **Push…**: it says that origin has commits the branch doesn’t, and names the `git pull --rebase` command to run in **Terminal**.
- A `pre-receive` hook on the bare remote shows its `remote:` lines. It isn't reported as missing commits.

## Offline checks

| Command | Coverage |
|---|---|
| `cargo test --locked -p globe-core git::` | Real temporary repositories, checkout identity, isolation, conflicts, file actions and local push |
| `cargo test --locked -p globe --lib chat::tests::worktrees` | Recorded CLI output, working directories, prompt cancellation, branch selection, history, and missing worktrees |
| `cargo test --locked -p globe --lib review::` | Native view controls, diffs, confirmations and both window sizes |

Setup selectors include `git-setup`, `git-branch-name`, `git-base-0`, `git-create`, `git-cancel-setup` and `git-recreate`. The current branch appears first. Review uses `git-changes`, `git-file-0`, `git-diff`, `git-line-0`, `git-comment-on-0`, `git-filter`, `git-stage`, `git-unstage`, `git-stage-all`, `git-unstage-all`, `git-stop`, `git-discard`, `git-commit-message`, `git-commit`, `git-merge`, `git-push`, `git-confirm`, `git-cancel`, `git-refresh` and `git-back`. `git-add` leads from there to the question of **Add to project…** and is there only while the project lacks something of the thread.
