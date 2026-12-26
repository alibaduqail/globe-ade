# GitHub

Use an authenticated GitHub CLI (`gh`) and a GitHub.com origin. Open GitHub in a linked thread or select the action with ⌘K. Opening it from a new Git thread creates a worktree. Escape returns to the prompt and keeps the form, review and comment.

1. Commit and push through Changes, then review a draft PR or a regular PR. Check the destination, base, branch and commit. Back returns to the form. Only the final create button publishes.
2. For an open PR, check the published commit, checks and feedback. The panel refreshes after 30 seconds while visible. Refresh manually after an error. Open on GitHub shows the full history. The panel requests up to 100 checks, the last 100 PR comments, 100 reviews and 100 inline threads with up to 20 comments each.
3. Add to chat inserts editable feedback into the local draft. Long comments are excerpted at 8 KiB. Review comment opens a confirmation for posting a top-level PR comment. Only Post comment publishes.
4. With an open pull request, come back to the window or let a reply end. The thread's row says `#7 checks failed` or how else it stands, and the bar above the message has `bring-pull`, `bring-fix` after a failed check and `bring-settle` after a merge, in place of `bring-ask`. Without a network or a sign-in the last answer stays.
5. Run `cargo test --locked --lib github` for the fake CLI, repository identity checks, pushed head, changed PR rejection, feedback and confirmation views. Avoid publishing from test accounts without authorization.

Selectors include `github`, `github-panel`, `pr-refresh`, `pr-form`, `pr-draft`, `pr-create`, `pr-edit`, `pr-confirm`, `pr-open`, `pr-detail`, `pr-address-0`, `pr-comment`, `pr-comment-review` and `pr-error`.
