# Other computers in the window

The window shows threads of another computer as if they ran here. It speaks the [remote protocol](remote-protocol.md), as the phone app does. The agents, the saved threads and the folders stay on the other computer.

## Who owns what

| Part | Owns | Never does |
| --- | --- | --- |
| `globe_client::Client` | One connection: `hello`, sign-in, pings, retries, watches with their cursors, and the result of each change | Reads a clock, opens a socket, keeps a chat |
| `engine/far.rs`, on a thread of its own | The `Client`, the channel to it, the file of unsent text | Holds a thread's lock while it waits |
| `ThreadHandle` of a far engine | The one copy of a thread, in the same `Record` and `Session` that the window draws | Starts an agent, saves a thread, touches a folder |
| The window | What is on screen, and a `Look` at each thread it shows | Waits for the network |

One far engine stands for one computer. The window holds one beside its own `Engine`.

```rust
let engine = Engine::far(Computer { id, name, auth, dial, folder });
```

- `id` names the computer here and stays the same. `folder` is where unsent text is saved.
- `dial` opens one connection and returns at once with a `Carrier`: a channel of text out and one of text in. When either closes, the connection is over. A sealed channel of Globe Connect fits, and so does a WebSocket.
- `auth` is `Channel` when the carrier has proved who is at both ends, and otherwise the key from pairing.

## The way there through the host

The host has the keys of [Globe Connect](globe-connect.md) and the device list. The window reads neither. It asks its host to open a computer, and gets a `Carrier` for it:

```rust
let dial = globe_host::dial(data, build, device); // `device` is the id in `Status::devices`
Engine::far(Computer { auth: Auth::Channel, dial: Box::new(dial), .. });
```

- Each dial is a connection of its own to the host's socket, which only the same user can open. The host checks that the window is of the same build. A host that is off, busy or older closes it, and the computer then can't be reached.
- Each text has its length in front, in 4 bytes with the big end first. The first one names the build and the device. A window's link begins with `{` and this begins with a zero byte, so that the host can tell them apart. Text to the other computer is at most 1 MiB, and text from there at most 16 MiB. From the host, the length `0xFFFFFFFF` holds no text and only says that a long one is still arriving. Any other length above that ends it before anything is held.
- The host opens the channel and passes text on. It keeps at most the next text of each way. A window that doesn't read makes the other computer wait.
- It ends at once when either end closes, when the host stops, when Globe Connect is switched off, and when this computer leaves or either of the two is removed.
- It is not a window of the host's engine. Another window can link meanwhile, and it doesn't keep a host that has nothing else to do.

## What a copy is

- **Its id** is made here, from the computer's `id` and the thread's id there. So a computer can't name a thread of another one, and no text of its choice is used as an id.
- **Its project** is a path below `/dev/null`, made the same way from the space. No system can open or create it. The protocol sends no folder, and `Thread::workspace` has none for a far thread, so there is nothing to make a `Checked` from.
- **Its list entry** (title, branch, state, marks) comes from the thread list. It is there for every thread.
- **Its turns** come from a watch. There is one only while somebody holds a `Look` from `ThreadHandle::look`. When the last one is dropped, the copy stays, with its cursor. The next look gets only what was missed.
- **Its state** is what the computer says. Only "on its way" is known here first.
- `ThreadHandle::current` says whether the copy is what the computer shows now. `Engine::reach` says whether the computer is there.

A new thread exists only here until its first prompt goes out. The reply names the thread there, and the same `ThreadHandle` becomes its copy. While that reply is awaited, a thread that appears in the same space is held back, so that one thread never shows twice.

The [message board](../SYSTEM_DESIGN.md) of a space stays on its computer. **Main Chat** lists the spaces of this computer only, and a thread there has no **Threads** panel. A request that waits there still shows under **Needs you**.

## What becomes of each action

`ThreadHandle::desk` answers at once from the copy. `ThreadHandle::allows` asks the same table, so that the window hides what would be refused.

| `Action` | For a far thread |
| --- | --- |
| `Submit` | `start_thread` for a new thread, otherwise `send_prompt` |
| `Enqueue` | `send_prompt`. The computer queues it while a turn runs |
| `Stop` | `stop`, with the running turn of the copy |
| `Answer` | `answer`, with the request of the copy |
| `MarkRead` | On the copy at once, and `mark_read` |
| `SetModel`, `SetEffort`, `SetDefault` | On the copy, for the next prompt. The computer hears of them with it |
| `ChangePermissionsAtTheComputer` | On a new thread only, and none that only Claude Code has. The first prompt fixes them |
| `KeepDraft`, `SaveIfDirty`, `Save` | Kept in the file of unsent text |
| `Hold`, `ClearError`, `Report`, `FailFolder` | On the copy only |
| `LookForRepository`, `OpenTranscript`, `Remember`, `Discard`, `SettleIfIdle`, `HoldQueued(None)` | Nothing. The answer is `Done::No` |
| `TogglePin`, `ToggleSettled` | `set_pinned` or `set_settled`, with the opposite of what the copy shows |
| `Rename` | `rename` |
| `ResumeQueue`, `RemoveQueued` | `resume_queue` or `remove_queued`, with the name of the first prompt |
| `HoldQueued(Some(n))` | `remove_queued`. The text comes back through `News::returned`, not in the answer |
| `StartFresh` | `start_fresh`, with the turn whose session is lost. The number in the action is not used |
| `OpenFolder`, `CreateWorktree`, `RecreateFolder`, `SetInstructions`, `StartOn`, `AllowForSessionAtTheComputer`, `AskAgain`, `GoOnAt`, `Stay`, `UseSelection`, `RewriteQueued`, `NoteOutside`, `NotePull`, `CountOutside` | Refused with `Refusal::Elsewhere` |

The five rows from `TogglePin` to `StartFresh` need a computer whose `hello` lists `organize`, and a thread that is there already. Otherwise they are refused with `Refusal::Elsewhere` too, and `allows` says so. Ask `allows` again after `Far::Reach`, because the Globe there may have been updated. The copy changes when the computer says that it did. If it refuses, `Thread::error` has the reason. A queue that has moved on is no error.

`OpenFolder` stands for the terminal, the files and the run commands, which all need a folder.

`Submit` answers `Done::Yes`, which means "on its way". The thread then says "Sending…". What follows comes as news:

| Result | The window sees |
| --- | --- |
| Started or queued | `Notice::Sent` with the text, so the composer clears if it still has the same words |
| Refused | The reason in `Thread::error`. The composer still has the text |
| Nobody can tell | An error that says so. Sending the same text again uses the same id, so that it can't run twice |
| No connection | Refused at once. Nothing waits to be sent later |

## What an agent changed

The window can read the changes of a far thread. It can't stage, commit, push or discard them.

```rust
if thread.shows_changes() {
    let list = thread.list_changes(); // both return at once
    let diff = thread.read_change(id); // `id` of a file in the list
}
```

- Each returns a channel that brings one answer: the list, the diff, or an `Error` whose `message` can be shown. It closes without one only when the engine shuts down.
- `shows_changes` is false for a new thread and for a computer whose `hello` doesn't list `changes`. Ask it again after `Far::Reach`.
- A connection that ends first is an answer too: "... can't be reached." Nothing is asked again by itself.
- Nobody has to look at the thread for it. The types are in `engine::changes`, and the [protocol](remote-protocol.md#read-changes) says what the fields mean.
- The host answers a phone with the same two functions on its own threads. There they run Git on an OS thread of their own, for at most 20 seconds, never under a thread's lock.

## In the window

A space of another computer is a `Space` like the others, in the same list, the same switcher and with the same shortcuts. `Space::computer` says which computer it is on, and is `None` for this one. `crates/globe/src/shell/elsewhere.rs` keeps the computers, `computer.rs` says how one is doing, and `chat/elsewhere.rs` is what a chat does differently.

- **Which computers.** Those of Globe Connect that are a computer or a server, except this one. They come and go with `Status::devices`. Without Globe Connect there is no far engine and no thread for one. Two with the same name become "Studio" and "Studio (2)".
- **Where they are.** The spaces of this computer come first, then those of each other one. The list of spaces has a heading for each computer once there is more than one. The sidebar has the computer's name below that of the space, and the title of a chat says "paper-planes on Studio".
- **Opening.** The window opens with the spaces of this computer and never waits. The others come in below and take neither the screen nor the keyboard. It never opens on a space of another computer by itself. **Find in all threads** looks through the threads of this computer, because no copy here has all of another one.
- **A computer that can't be reached** keeps its spaces and what was read. One line above the composer and in the list says why, that Globe tries again, and has **Try again now**. A prompt stays in the composer. Send and Stop are dim, and the marks of its threads neither move nor glow, because nobody here knows whether they are still so. Send still says why nothing goes out. After a new start of Globe, its spaces come back once it answers, and until then the list of spaces has a line for it. While Globe Connect is off here, the line says that instead.
- **A computer that was removed** goes at once. A thread with unsent text stays until that text is gone, so that it can be copied.
- **What is remembered here.** `elsewhere` in `spaces.json` has the last thread and the groups of each space. A computer that is off loses none of it. Name, symbol and colors are those of the other computer, and are changed there.
- **Quitting** counts only the agents of this computer. The others go on.
- **What to show** comes from `ThreadHandle::allows` and `shows_changes`, asked while drawing. A computer that comes and goes has its chats drawn again, so the buttons are those of the Globe that answers now.
- **Notifications.** A server has no screen, so this window shows a notification when a thread there needs you, fails or finishes, as it does for its own threads. Another computer shows its own.
- **Changes.** **Changes** in the title bar and **Review changes** in the command list open the same screen as for a thread here (`review.rs`), but only to read. It has the files, a diff, Back and Refresh, also while the agent works. A row can be chosen before the last answer is here, and only the answer to the last question counts. The screen says when the list or a diff was cut, when a file is binary, when a change or the thread is gone, and when the computer is busy, too old or out of reach. What was read stays. Once the computer is back, what is missing is asked for again. Characters that hide or turn text are written out, such as `\u{202e}`.
- **A long paste stays text.** On this computer it becomes a file, but the agent there couldn't read one from here. A prompt over 200 KiB is refused, and the text stays.
- **No comments on lines.** **Comment** in **Changes** is only offered for a thread of this computer.
- **Permissions.** A window on another computer can choose **Manual**, **Auto** or **Full access** for the first prompt and allow a request once. **Plan first** and **Allow edits** are only offered on the computer itself. It shows a running reply's permissions and whether the agent has a session allowance. Only a window on the computer that runs the agent can change permissions after the first prompt, grant a session allowance or choose whether a project supplies instructions.
- **A lost session** has **Start fresh** above the composer, as here. The computer says only that a session is lost, so nothing else about sessions is offered.
- **A queue** has its buttons. After **Edit** the text comes when the computer has let go of the prompt. It lands below what is typed, and never answers an open request.

The window has an `Engine` for this computer and one for each other. Code that needs "the engine" has to say which:

| For | Uses |
| --- | --- |
| Saving, the spaces that other devices see, imports, settling, the graph, quitting | This computer's only |
| Models and their defaults | `computer::catalog`, that of the space's computer |
| News of threads | One feed for each engine |
| Finding a space or a thread | The computer's name in place of the folder |
| Closing | The far engines first, so that unsent text is saved |

### Looking at it

This opens a window with two more computers over the real relay, all in temporary folders and with scripts for agents. It draws off screen and saves a picture of each step. It works on macOS only and takes about 15 seconds:

```sh
(cd relay && pnpm install --frozen-lockfile)
ELSEWHERE_PICTURES=/tmp/globe-elsewhere \
    cargo test --locked -p globe --lib over_the_relay -- --ignored --nocapture
```

`scripts/perf.sh stream` compares a reply that streams from another computer (`stream_frame_elsewhere`) with one from here (`stream_frame_new`).

## A prompt is never sent twice

1. The far engine saves the prompt with its id, then sends it. If the save fails, nothing goes out.
2. A connection that ends before the reply leaves the result open. After the next sign-in the client asks `outcome`. It never repeats a prompt by itself.
3. A queued prompt stays in the file until a turn has its id, or until it has left the queue there. A restart there keeps the queue, but it waits until somebody resumes it. If the computer has no record of the prompt, nobody can tell, and its text comes back.
4. A window that closes in between reads the file at the next start and asks then.

A prompt taken back with `HoldQueued(Some(n))` is saved in the same file before `remove_queued` goes out. The next sign-in, or the next start, asks what became of it. If nobody can tell, the text comes back all the same. Then it may be in the queue too, and the thread's error says to look.

Text that comes back without a composer that has it is the thread's `draft`, and `News::returned` tells an open chat.

## What it never trusts

- One message is at most 16 MiB. A message that is larger, can't be read or doesn't follow what came before ends the connection, or starts the watch over. It never ends the window.
- The client counts what each open thread was sent. Past 64 MiB it asks for a new snapshot, which replaces the copy. Past 256 MiB for all, it lets go of the copies that nobody looks at, oldest first.
- At most 1,000 spaces and 20,000 threads.
- One message has at most 50,000 turns and items, or changes to them, and one that has more ends the connection. A thread that was sent more than 100,000 of them starts over from a new snapshot. Text that grows adds none. The window waits for the lock while they are taken in, so nothing there may look through all of them for each one.
- Of a queue, the open requests, the models and their efforts, it takes the first 1,000.
- Names, titles and branches lose control characters and marks that change the direction of text, and are cut at 200 characters. An error is cut at 2,000. The path of a changed file is cut at 4,096.
- A list of changes ends after 500 files and a diff after 256 KiB, whatever that computer sends.
- Request input stays exact, because the user decides on it.
- A model from there is checked by the same rule as one typed here. It never reaches a program on this computer.

## What is lost on the way

- The input of a tool is a short text, not the input itself, so the window can't show an edit as a diff. Tool output is cut at 4 KiB.
- Steps of a worktree have Globe's own words. A step that this version doesn't know shows as "Preparing…".
- The agent's name for a session, the answering model of each turn and "declined" on a tool call are not sent.
- Turns come in pages of 20. `ThreadHandle::load_earlier` puts the page before in front, so positions of turns change.
- After a restart of the window, a thread that was started from it has the id that every other copy gets, not the one it began with. So it is not opened again as the last one, and it leaves its group.
