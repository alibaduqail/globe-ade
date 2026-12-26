# Agent threads

⌥⌘↓ and ⌥⌘↑ (Ctrl+Page Down and Ctrl+Page Up on Linux) open the next and previous thread in sidebar order, through groups, skipping Settled, and wrap at the ends. The sidebar scrolls to show the row. Shift-Command-] and Shift-Command-[ do the same. A keyboard reports them as `cmd-}` and `cmd-{`. ⇧⌘A opens the next thread that needs you, in any project. A draft's header shows the same name as its row, and Rename starts from it. Run `cargo test --locked -p globe --lib -- shell::tests::keyboard`.

Open a project, choose **New thread** and check the project path. New Git threads use [separate worktrees](git.md). Sending a prompt uses the [selected provider and model](profiles.md). Use a temporary project for live checks.

## Sidebar list

Threads that wait on the user come first, then drafts, then running, pinned and other threads. Settled threads are folded at the bottom. Every row has a second line: what the agent asks, its step, why it failed, or its age and branch. A command or subagent that outlives the reply keeps the thread under Running, and the line above the composer names it and can stop it (`background-bar`, `stop-background`). Each state has its own icon: a question bubble, a turning orbit, a warning, a square for stopped and a pencil for a draft. A finished thread has none once its reply has been on screen. Until then it shows a green check. The orbit stands still with Reduce Motion.

Right-click a thread to split, pin, rename or settle it without opening it.

### New thread from an earlier prompt

In a Git project, send two prompts that each change a file. Right-click the second bubble (`live-prompt`) and choose **New thread from here**. A thread named after that prompt opens, with the first exchange, the second prompt in its composer and the file as it was after the first reply. Send something else and check that the agent knows the first exchange. The other thread, its files and its branch are unchanged. Until the first message, a line above the composer says where the thread came from (`begun-bar`, with `open-parent`), and nothing of how the other one ended shows in its row. After **Stopped** or an error, `branch-again` does the same as the menu. Add one of the two to the project: `bring-settle-others` settles the other, and **Undo** in the sidebar brings it back. **Use again** puts the prompt into the composer, before what you typed. A thread from before this feature has the entry greyed out, with the reason. `git gc --prune=now` in the project must not change any of this, and `git log --all` there must show nothing of it. Run `cargo test --locked -p globe-engine --test engine goes_on_from`, `cargo test --locked -p globe --lib the_menu_of_a_prompt` and `cargo test --locked -p globe-core --lib git::keep`.

### Drafts and empty threads

A new thread has no row until it holds unsent text. **New thread** is highlighted while an empty one is open. Type, and the row appears under **Drafts** with an orange line and the first words as its title. Clear the text and it goes. Change the model, effort or permissions of an empty thread, open another one, and check that nothing stays behind. A new thread with a name, a pin, a terminal or a run panel keeps its row without the orange line. One that only has a worktree moves to Settled when you leave it, because the folder can hold edits.

The text is saved a second after typing pauses, and when the space closes. Reopen the space and check that the composer has it, with the cursor at the end.

### Thread files that can't be read

Quit, cut the `meta.json` of one thread under `threads/v2/<project key>/` in half, and launch again. The sidebar of that space says how many threads couldn't be read and in which folder, with a button that shows it. The files stay where they are, and other spaces say nothing. Cut `snapshot.json` instead, and the thread is listed, but opening it says that the conversation can't be read, and a prompt goes nowhere. Cut `events.jsonl`, and the thread opens with everything before the cut. Selectors are `unread-threads` and `show-unread-threads`.

### Settled threads

Settle a thread from the menu that its name opens, the right-click menu, the command bar or ⇧⌘S. The next thread opens, or an empty one when none is left. A settled thread keeps its composer, and a sent prompt or **Reopen** brings it back. **Undo** in the sidebar, or ⌘Z with an empty composer, takes it back for ten seconds. Settling ends the idle agent process, takes the thread out of its group and leaves its terminal running.

A draft can be settled too. It keeps its text, loses its orange line, and any edit or **Reopen** brings it back. An empty new thread has nothing to settle. A thread that an earlier version archived opens under Settled.

Globe settles a thread a week after its last prompt or finished turn. It checks when a space loads, when another thread opens and once an hour. It skips the open thread, pins, groups, unread replies, replies that failed or were cut off, unsent text, queued messages, terminals and run panels.

### Order and queues in the sidebar

Let two threads finish with work of their own: they move under **To review** (`review-threads`), ⇧⌘A goes through them once nothing else waits, and after **Add to project** in one, `bring-next` opens the other. A thread whose work is in the project leaves that part.

Let three threads ask something, the lowest one first. Under **Needs you** it is on top, and ⇧⌘A opens it first. Queue a message behind a running reply: the row says **1 queued** before the step. Stop the reply, and it says **1 paused**, also after a restart. While the thread asks something, the question comes first.

## Permission requests and tool rows

A request shows the tool's input as text, never as JSON. A file inside the thread's folder is named from there. The title is a question, such as **Run this command?** or **Edit src/hours.ts?**, and the card says when a file would be replaced or a link leads out of the folder. An edit shows removed lines in orange and added lines in blue, a command keeps its line breaks, and every other field is listed by name, also ones Globe doesn't know. One-line fields come before long ones. Characters that don't show or that change the direction of text are written out, such as `\u{202e}`. A request with more out of view says **More below** until it is scrolled to the end, and **Allow once** reads **Read on** until then. An answered question stays in the transcript with its answer.

The steps between two pieces of a reply, which are its tool calls and thinking, share one line. While the agent is at them, the line names the step at hand, such as **Running** `cargo test`, with how many there are. Afterwards it counts them, such as **Ran 6 commands, read 2 files**, and a file counts once. It also says how many failed or were declined. Click it to see each step, and click a step to see its input and output. Thinking has a small globe for its icon. It turns in the colour of the space while the agent thinks, and stands still in grey afterwards, or always with Reduce Motion. One step alone shows itself, without a line above it. A step that was opened while it was alone stays in view when more follow. An open step shows the input as the request did. A call the user refused says **Declined**, also after a restart, and any other error says **Failed**.

## Links and code in a reply

Web and mail links show their address beside the pointer and open in the system. A link that hides its address asks first, with **Open link** and **Cancel**. A path opens in Files at its line. A swipe over a wide table scrolls the table. Run `cargo test --locked -p globe --lib live::`. Selectors are `link-asked`, `link-address`, `link-open` and `link-cancel`.

## Allow and Stop from the keyboard

⌘↩ (Ctrl+Enter on Linux) does what **Allow once** or **Answer** does, and the button shows the key. ⌘D (Ctrl+D) denies. Questions take 1 to 9, or ↑ ↓ and Space, while the composer is empty. The same rule holds for the mouse, so a double click answers one request. ⌘. (Ctrl+. on Linux) does what **Stop** does and leaves the composer's text. Both act on the focused pane. Neither acts on the chat while the command bar, a menu, the list of spaces, the model picker or Settings is open, or while a terminal has the keyboard. The allow key also leaves a press in any other text field alone, such as one in a tool split beside the chat. Escape doesn't stop a reply.

The allow key answers only a request that has been in view for half a second, so check that a press right after it appears, or right after another takes its place, does nothing. Holding the key answers one request. While a request says **More below**, each press scrolls less than a screen, and half a second after the end comes into view the next one allows. With nothing waiting, the key still sends or queues the composer's text.

## Allow for session

A request has **Allow for session** only when the agent offered something for it. The end of the card says what it allows. While the card says **More below**, the button is dimmed and does nothing. ⌘↩ still allows once. After the button is pressed one line above the composer says what is allowed until the agent restarts, with **Show** for the same list and **Ask again**. **Ask again** is dimmed during a reply. While a request card is open the reminder is hidden, so check the card at the smallest window, 640 by 480: the request shows first, and scrolling to the end brings the list and wakes the button. Settling, a change of permissions, and quitting all forget the grant. A new model or effort forgets it with the next prompt, and a change of permissions during a reply forgets it when the reply ends, also when it is changed back. Only the computer can give one. A paired phone’s header says **Some steps run without asking** meanwhile, and its Allow answers one request.

To check it live with Claude Code on Manual and Haiku, ask it to run `python3 -c "print(1)"`, choose **Allow for session**, and ask again: no request. A different command still asks. Press **Ask again** and repeat the first: it asks. Allow it again, choose Auto and then Manual again from the permissions button, and repeat: it asks. A command such as `date > out.txt` must have no third button.

## Offline checks

- `cargo test -p globe-core readable` checks what a request and a tool row say, and that no field is left out.
- `cargo test -p globe-core --test runtime` checks the process and its input and output with local scripts.
- `cargo test -p globe --lib chat::` checks the composer, permission decisions, questions and Stop.
- `cargo test -p globe-core --test grants` checks which of Claude Code’s suggestions are offered, what is sent back and how each reads. `--test codex` covers Codex, and `cargo test -p globe --lib allowed` the card and the thread. `cargo test -p globe-engine --test engine grant` checks what ends a grant and that a client’s allow stays once.
- `cargo test -p globe --lib answer_keys` checks both keys against a scripted Claude Code, with the test clock in place of waiting.
- `cargo test -p globe --lib live::` checks tool details, scrolling and streamed replies.
- `cargo test -p globe --lib shell::` checks thread selection, drafts, renaming and settling. `shell::tests::lifecycle` covers what adds a thread to the sidebar and what settles it.
- `cargo test -p globe --lib history::` checks what a reopened project recovers.

## Live check

`cargo test -p globe --lib real_claude_approval_and_resume -- --ignored` sends two prompts using the signed-in account. It checks that a file appears only after approval and that the next process remembers the first turn.

## Selectors

| Area | Selectors |
|---|---|
| Sidebar | `new-thread`, `thread-0`, `thread-status-0`, `thread-menu`, `waiting-threads`, `running-threads`, `draft-threads`, `draft-line-0`, `pinned-threads`, `other-threads`, `settled` |
| Thread | `thread-name`, `name-menu`, `pin`, `rename`, `rename-save`, `rename-cancel`, `settle`, `settled-note`, `composer`, `send`, `stop` |
| Request | `request`, `choice-0-0`, `allow`, `deny`, `allow-session`, `session-offer`, `allowed`, `ask-again`, `readable-file`, `readable-removed`, `readable-added`, `more-below` |
| Reply | `live-transcript`, `live-answer`, `live-steps-2`, `live-count`, `live-disclosure-3`, `live-summary`, `live-failed`, `live-declined`, `live-detail`, `latest` |

Thread, choice and disclosure indices depend on the conversation. `pin`, `rename`, `run`, `github`, `show-worktree`, `edit-folder` and `settle` are in the menu that `thread-name` opens, and `files` and `terminal` are icons beside it. Reopen uses the same selector as Settle. Answer uses the same selector as Allow once.
