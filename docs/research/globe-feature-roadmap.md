# What to build after Git isolation

Globe ADE · December 20, 2026 · [Implementation reviewed at 1fd5f95](https://github.com/alibaduqail/globe-ade/commit/1fd5f956041a63e450af30bdcc70cd054d8d7a0a)

**Build a cross-project inbox first. Then let users compare two threads on the globe.** The inbox answers “Who needs me?” The comparison answers “Can I combine these changes?” Both use information Globe already collects. The order is a product recommendation. The linked sources establish precedents, not market demand.

## A concrete reason to compare threads

The Git work and separate app-icon edits in this checkout both touched `crates/globe/src/lib.rs` and `crates/globe/src/shell.rs`. In a temporary directory I reconstructed the icon-only additions against `4ffaf92`, then compared them with the Git version at `1fd5f95`. [Git's three-way file merge](https://git-scm.com/docs/git-merge-file) returned zero conflicts for each file. Both results matched the combined working files byte for byte. Changing the same watcher field on both sides produced one conflict as a control.

This was a file-level experiment on two Rust files. It establishes why shared paths alone make poor conflict warnings. It says nothing about whether both changes compile or work together.

## Core features, in suggested order

| Priority | What to build | First useful version and acceptance test | Precedent |
|---|---|---|---|
| 1 | **Inbox across spaces** | Count open permissions and questions across projects. Jump to the oldest from the keyboard. Show the project, branch and exact action. A withdrawn request must disappear even while switching windows. | [Claude Code agent view](https://code.claude.com/docs/en/agent-view) groups sessions by the attention they need. |
| 2 | **Review feedback and follow-ups** | Annotate two diff hunks and collect both notes into one editable prompt. If the agent is working, queue it once. On Stop, failure or patch drift, return the message for review. | [Claude Desktop](https://code.claude.com/docs/en/desktop#review-changes-with-diff-view) supports batched comments. [Zed](https://zed.dev/docs/ai/agent-panel#queueing-messages) supports editable queues. |
| 3 | **Run and verify** | Save project commands for setup, test and start. Run on demand in the chosen worktree. Keep exit status, output and revision beside the thread. Mark results stale if inputs change. Give two simultaneous dev servers separate ports. | [Codex local environments](https://developers.openai.com/codex/app/local-environments/) and [Conductor scripts](https://www.conductor.build/docs/reference/scripts) cover setup and workspace actions. [T3 Code](https://t3.codes/docs/terminal) adds persistent terminal history. |
| 4 | **Find and recover work** | Make a command bar search project, title and branch, including archived threads. Recover unsent drafts locally with explicit opt-in. Show retained worktrees, dirty state and disk use. Keep archive and deletion separate. | [Zed thread search](https://zed.dev/docs/ai/parallel-agents#threads-history), [VS Code drafts](https://code.visualstudio.com/docs/agents/run/agents-window#_save-and-resume-drafts) and [Git worktree management](https://git-scm.com/docs/git-worktree). |
| 5 | **Codex alongside Claude Code** | Implement a second provider against the [Codex app-server interface](https://developers.openai.com/codex/app-server/). Record approval, interrupt, resume and failure exchanges first. Run one thread per provider in the same project and verify that actions reach only their intended checkout. | Globe currently [checks sign-in](../../crates/globe/src/accounts.rs) and [launches Claude](../../crates/globe/src/chat.rs). Sign-in alone does not execute Codex. |
| 6 | **PR and CI follow-through** | After a push, offer a draft PR and track checks for the exact revision. A new push must invalidate an older green result. Surface failed steps directly in the inbox. | [GitHub's status-check rules](https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/troubleshooting-required-status-checks) distinguish head checks and test-merge checks. |

The first three rows improve daily work in the existing Claude workflow. Move Codex up if running both providers is a prerequisite for using Globe daily. Start with explicit commands before adding a general terminal. Setup scripts can execute project code, and copying ignored files can move secrets between checkouts. Show the exact action and folder before enabling either.

## Features that give the globe a job

These are proposed combinations. I would test them against a flat view with the same information and keyboard controls.

### 1. Compare two threads on one map

Pin a second thread. Keep file positions fixed and mark each thread with a distinct shape and color. Click a shared path to open both patches side by side. Include a text list of every changed path, including off-map files.

| What the user sees | Evidence required |
|---|---|
| Both edited this file | Matching repository-relative paths in two worktree change sets. Include uncommitted changes. |
| Git found a conflict | A merge check on the two exact commits reported a conflict. Label dirty edits as excluded. Show a separate error if the check failed to run. |
| Combined checks failed | A named command failed on the combined revision. Show which checks ran and the log. |
| Untested | No current verification exists. A clean text merge alone cannot turn this green. |

[GitButler](https://docs.gitbutler.com/overview) reports upstream conflicts per branch. [Palantír](https://web.engr.oregonstate.edu/~sarmaa/wp-content/uploads/2020/08/05928359.pdf) studied early conflict detection in human teams. Globe could use the same general idea for parallel agent threads. [Git merge-tree](https://git-scm.com/docs/git-merge-tree) can test committed tips without changing either working tree or index.

**Try first.** Two agents edit different lines in one file, then make incompatible edits. A reviewer should identify the conflicting pair without opening either transcript. Next, test the proposed merge order against the current base in a disposable checkout, following the principle behind [GitHub merge queues](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/managing-a-merge-queue).

### 2. Find the unchanged file between two edits

Select a producer and consumer. Show the unchanged schema, type or configuration file they both reference. Hide folder membership lines. Open the source beside the two patches and ask the owning thread to check whether that contract still holds.

[Visual Studio Code Maps](https://learn.microsoft.com/en-us/visualstudio/modeling/map-dependencies-across-your-solutions?view=visualstudio) supports dependency exploration. Globe can start with [its index](../../crates/globe/src/index.rs), but the [renderer](../../crates/globe/src/graph.rs) combines link directions. Keep the original references for this query. Test with a deliberately missed schema edit and a control where the shared file needs no change.

### 3. Replay a task by what changed

Scrub the conversation to a turn and jump between the tool event, file and patch. Distinguish “agent requested access,” “tool succeeded” and “file changed on disk.” A shell command can change several files, and a developer can edit the same worktree. Preserve unknown attribution.

Globe's [session model](../../crates/globe-core/src/session.rs) and [recordings](../../fixtures/claude-code/README.md) already distinguish calls, responses and outcomes. They do not capture a full per-turn diff. Record bounded snapshots at turn boundaries before claiming historical accuracy. [Claude's checkpointing limits](https://code.claude.com/docs/en/checkpointing) illustrate why tool events alone are incomplete.

### 4. Resume a review where you stopped

Pin the camera, selected file, hunk and open question. After switching tasks, reopen that view and highlight only changes since the last review. Invalidate reviewed status on changed content. A renamed file should lead to a visible match or an explicit missing-file state.

[GitHub](https://docs.github.com/en/pull-requests/how-tos/review-pull-requests/reviewing-proposed-changes-in-a-pull-request) tracks viewed files. [Microsoft's Code Thumbnails](https://www.microsoft.com/en-us/research/publication/code-thumbnails-using-spatial-memory-to-navigate-source-code/) explored spatial landmarks for navigation. Measure time to recover the next review action after an interruption. Neither source proves a rotating desktop globe is faster.

### 5. Suggest the missing companion change

For a changed file, show up to three unchanged files that often changed alongside it. Give counts and links to the actual commits. Exclude bulk formatting, vendor updates and generated output. Suppress weak suggestions on small histories. [ROSE](https://users.ece.utexas.edu/~perry/education/382v-s08/papers/zimmermann.pdf) studied history-based recommendations. Test Globe by hiding a known companion file in a past patch and counting irrelevant suggestions.

## A demo worth building

Start two threads in one repository. One asks for permission while the other finishes. Jump to the request, compare both branches on the globe, inspect a shared file, send a hunk-specific correction, and run the combined checks before merging. The original checkout should stay unchanged until the user explicitly merges.

Keep the file list authoritative. Globe currently maps up to 320 files, examines at most 20,000 entries and reads up to 128 KiB per supported source file. The graph can help people find where to look. It cannot certify coverage.
