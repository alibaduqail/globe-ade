# Globe remote protocol, version 1

This is what a phone app needs to talk to Globe. You don't need to read any Rust.

- The Rust types are in `crates/globe-protocol`.
- Whole exchanges are in `fixtures/remote-protocol/`. [Examples](#examples) lists them.
- The tests read every JSON block on this page, so the examples match the types.

The computer that runs Globe is the **host**. The phone app is the **app**.

## Connect

The app opens one WebSocket to the host:

```text
wss://<computer>.<tailnet>.ts.net[:port]/ws
```

The app uses `wss` only. It never falls back to an unencrypted address. Each text message is one JSON object. There are no binary messages.

The host speaks first:

```json
{"type":"hello","protocol":{"min":1,"max":1},"host":{"id":"host-7f3a9c","name":"Studio computer"},"globe":"0.1.0","features":["organize","changes"]}
```

`hello` holds nothing secret. Before the app sends anything, it does these checks:

1. If the app is paired, `host.id` must equal the id it saved at pairing. If it differs, close. Send nothing.
2. The app's versions must overlap `protocol`. If they don't, close and say which side to update. See [Versions](#versions).

`features` lists optional parts that this host has. Show an optional part only if it is listed. An older Globe lists none. Ignore names that you don't know.

| Feature | What it adds |
| --- | --- |
| `organize` | [Organize a thread and its queue](#organize) from afar |
| `changes` | [Read what an agent changed](#read-changes) in its worktree |
| `board` | [The message boards](#the-message-board) of the spaces |

The host can send an `error` in place of `hello`, for example `too_many_connections`.

## Pair

The user turns on Phone access on the computer. Globe shows a QR code with this link:

```text
https://<computer>.<tailnet>.ts.net[:port]/pair#code=ABCD2345EFGH
```

The code is in the fragment, after `#`. It is never in the query. Browsers don't send a fragment to a server, so the code stays out of address logs. The app takes the host and port from the link and connects to `/ws`.

The user can also type the address and the code. A code has 12 characters from `23456789ABCDEFGHJKLMNPQRSTUVWXYZ`. It has no `0`, `1`, `I` or `O`. Make typed letters uppercase, remove spaces and dashes, and check the length and characters before you send. It works once and expires after 5 minutes.

After `hello`, show `host.name` and let the user confirm. Then send `pair`. `name` is what the computer's device list calls this phone, up to 64 characters.

```json
{"id":"00000000-0000-4000-8000-000000000001","op":"pair","protocol":1,"code":"ABCD2345EFGH","name":"Test phone"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000001","result":{"kind":"paired","device":"device-1","key":"example-device-key-not-real"}}
```

Save `host.id`, `device` and `key`. Keep the key in the phone's protected storage. The connection is now signed in.

## Sign in

On each later connection, the first message is `sign_in`.

```json
{"id":"00000000-0000-4000-8000-000000000002","op":"sign_in","protocol":1,"device":"device-1","key":"example-device-key-not-real"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000002","result":{"kind":"done"}}
```

Until `pair` or `sign_in` has worked, every other operation gets `not_signed_in`. A device stays paired while it is used. After 30 days without use it must pair again.

`unpair` removes this device from the host. The host then closes the connection.

```json
{"id":"00000000-0000-4000-8000-000000000003","op":"unpair"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000003","result":{"kind":"done"}}
```

## Messages

The app sends `{"id": ..., "op": ..., ...}`. `id` is a UUID that the app makes. Use a new one for each message, except when you retry a change. See [Retries](#retries).

The host sends an object with a `type`:

| `type` | What it is |
| --- | --- |
| `hello` | First message of a connection |
| `reply` | Answer to the message with the same `id`. It has `result` or `error` |
| `error` | A problem with the connection, not with one message. The host closes after it |
| `list`, `put_space`, `remove_space`, `put_thread`, `remove_thread` | Pushes of a thread list watch |
| `early_status`, `snapshot`, `changes`, `status` | Pushes of a thread watch |
| `boards`, `put_board`, `remove_board` | Pushes of a board watch |
| `posts`, `put_post` | Pushes of a post watch |

A push has `watch`, which is the `id` of the message that opened the watch. The host sends the reply to that message before the first push. Match replies by `id`. Don't depend on their order.

## Operations

| `op` | What it does | `result.kind` |
| --- | --- | --- |
| `pair` | Pair this phone | `paired` |
| `sign_in` | Sign in with the saved key | `done` |
| `unpair` | Remove this phone | `done` |
| `watch_threads` | Spaces and threads, then changes | `done` |
| `watch_thread` | One thread, then changes | `done` |
| `unwatch` | End a watch | `done` |
| `load_earlier` | Older turns of a thread | `earlier_turns` |
| `list_models` | Models that the accounts offer | `models` |
| `start_thread` | New thread with its first prompt | `thread_started` |
| `send_prompt` | Prompt to a thread | `started` or `queued` |
| `answer` | Answer an open request | `done` |
| `stop` | Stop one turn | `done` |
| `mark_read` | Clear the unread mark | `done` |
| `resume_queue` | Let a paused queue go on. Needs `organize` | `done` |
| `remove_queued` | Take a waiting prompt out. Needs `organize` | `done` |
| `rename` | Give a thread a new title. Needs `organize` | `done` |
| `set_pinned` | Pin or unpin. Needs `organize` | `done` |
| `set_settled` | Settle or reopen. Needs `organize` | `done` |
| `set_archived` | Legacy request. Use `set_settled` | Refused with `failed` |
| `start_fresh` | Go on without a lost session. Needs `organize` | `done` |
| `list_changes` | The files an agent changed. Needs `changes` | `change_list` |
| `read_change` | The diff of one of them. Needs `changes` | `change_diff` |
| `watch_boards` | Every message board, then changes. Needs `board` | `done` |
| `watch_posts` | The posts of one place, then changes. Needs `board` | `done` |
| `load_earlier_posts` | Older posts of a place. Needs `board` | `earlier_posts` |
| `post` | Write on a board. Needs `board` | `done` |
| `choose` | Answer a question of a board. Needs `board` | `done` |
| `set_username` | What agents call the user. Needs `board` | `done` |
| `outcome` | What became of an earlier change | `outcome` |
| `ping` | Keep the connection alive | `done` |

### watch_threads

```json
{"id":"00000000-0000-4000-8000-000000000010","op":"watch_threads"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000010","result":{"kind":"done"}}
{"type":"list","watch":"00000000-0000-4000-8000-000000000010","spaces":[{"id":"space-1","name":"paper-planes","symbol":"PP","colors":["#ffaf8c","#bba6ff"],"model":{"provider":"claude","id":"opus"}}],"threads":[{"id":"thread-1","space":"space-1","title":"Add a dark mode toggle","branch":"globe/add-a-dark-mode","state":"done","pinned":false,"settled":false,"archived":false,"unread":true,"needs_attention":false,"active_ms":1798000000000}]}
```

### watch_thread

```json
{"id":"00000000-0000-4000-8000-000000000011","op":"watch_thread","thread":"thread-1"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000011","result":{"kind":"done"}}
{"type":"snapshot","watch":"00000000-0000-4000-8000-000000000011","cursor":{"run":"run-b41e","seq":10},"turns":[{"id":"1","prompt":"Where is the theme set?","state":"completed","items":[{"id":"1","kind":"text","text":"The theme is set in `theme.rs`.","state":"done"}]}],"earlier":false}
{"type":"status","watch":"00000000-0000-4000-8000-000000000011","status":{"state":"done","queue":{"paused":false,"prompts":[]},"requests":[],"settings":{"model":{"provider":"claude","id":"opus"},"effort":"high","permissions":"manual"},"unread":false}}
```

Send `after` with your cursor to get only what you missed. See [Catching up](#catching-up).

```json
{"id":"00000000-0000-4000-8000-000000000012","op":"watch_thread","thread":"thread-1","after":{"run":"run-b41e","seq":10}}
```

### unwatch

```json
{"id":"00000000-0000-4000-8000-000000000013","op":"unwatch","watch":"00000000-0000-4000-8000-000000000011"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000013","result":{"kind":"done"}}
```

A closed connection ends all its watches. A disconnect never stops a turn.

### load_earlier

`before` is the oldest turn you hold. The reply has the [page](#pages) of turns before it. Put them in front. `earlier` says whether there are more.

```json
{"id":"00000000-0000-4000-8000-000000000014","op":"load_earlier","thread":"thread-1","before":"2"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000014","result":{"kind":"earlier_turns","turns":[{"id":"1","prompt":"Where is the theme set?","state":"completed","items":[]}],"earlier":false}}
```

### list_models

```json
{"id":"00000000-0000-4000-8000-000000000015","op":"list_models"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000015","result":{"kind":"models","groups":[{"name":"Claude","state":"ready","models":[{"model":{"provider":"claude","id":"opus"},"name":"Opus","efforts":["low","medium","high"],"effort_if_unset":"high","older":false}]},{"name":"Codex","state":"failed","reason":"Not installed on the computer where the agents run. Set it up there under Settings → Accounts.","models":[]}]}}
```

A group's `state` is `loading`, `ready` or `failed`. A failed group has a `reason`.

A model reference has `provider`, `id` and `backend`. Send it back as you got it. `efforts` lists levels from weakest to strongest. It is empty if the model has no effort setting. `effort_if_unset` is the level that runs when you send none. Show that level by name. Never show the word "Default". Mark `older` models apart.

### start_thread

Only spaces that Globe already has can be used. A new thread in a Git project gets its own worktree.

```json
{"id":"00000000-0000-4000-8000-000000000016","op":"start_thread","space":"space-1","text":"Sketch a paper plane in SVG.","settings":{"model":{"provider":"claude","id":"sonnet"},"effort":"medium","permissions":"manual"}}
{"type":"reply","id":"00000000-0000-4000-8000-000000000016","result":{"kind":"thread_started","thread":"thread-4"}}
```

Start on `manual`. Ask the user to confirm once more before `bypass`. The space's `model` is what a new thread starts with. After a thread's first prompt, only the person at the computer can change its permissions.

| `permissions` | Label | Meaning |
| --- | --- | --- |
| `manual` | Manual | The user answers each request, except what they allowed for the session |
| `auto` | Auto | The provider's own reviewer answers |
| `bypass` | Full access | Nothing is asked, even outside the project folder |

The computer has two more choices, which show as `manual` here. On **Plan first** the agent sends its plan as a request, and to allow it lets the work begin. On **Allow edits** it doesn't ask before it changes files in its folder. A prompt with `manual` goes to such a thread and leaves its choice alone.

### send_prompt

`settings` is what the prompt runs with. `seen` is what the thread showed when the user pressed send. If the thread's settings are no longer equal to `seen`, the host replies `settings_changed` and sends nothing to the agent. `effort` can be left out.

On a thread with a turn, `settings.permissions` must be the permissions the thread shows, which are `status.settings.permissions`. The app can't raise, lower or otherwise change them. A prompt that asks for other permissions gets `settings_changed`, also when `seen` matches. On a thread with no turn yet, `settings` can still set them.

```json
{"id":"00000000-0000-4000-8000-000000000017","op":"send_prompt","thread":"thread-1","text":"Add a toggle for it.","settings":{"model":{"provider":"claude","id":"opus"},"effort":"medium","permissions":"manual"},"seen":{"model":{"provider":"claude","id":"opus"},"effort":"high","permissions":"manual"}}
{"type":"reply","id":"00000000-0000-4000-8000-000000000017","result":{"kind":"started"}}
```

If a turn is running, the prompt waits in the queue:

```json
{"type":"reply","id":"00000000-0000-4000-8000-000000000017","result":{"kind":"queued"}}
```

Keep the user's text until you see a turn whose `prompt_id` is this `id`.

### answer

`request` is the exact id from `status.requests`. The first valid answer counts, from the phone or the computer.

Allow a permission request once:

```json
{"id":"00000000-0000-4000-8000-000000000018","op":"answer","thread":"thread-1","request":"request-1","answer":{"kind":"allow"}}
{"type":"reply","id":"00000000-0000-4000-8000-000000000018","result":{"kind":"done"}}
```

Deny, with or without a message about what to do instead:

```json
{"id":"00000000-0000-4000-8000-000000000019","op":"answer","thread":"thread-1","request":"request-1","answer":{"kind":"deny","message":"Run only the theme tests."}}
{"type":"reply","id":"00000000-0000-4000-8000-000000000019","result":{"kind":"done"}}
```

If someone else answered first, or the agent withdrew the request:

```json
{"type":"reply","id":"00000000-0000-4000-8000-000000000019","error":{"code":"request_closed","message":"That request was already answered or withdrawn."}}
```

Answer questions. `choices` has one list per question, in order. Send one option label unless `multi_select` is true. When `allow_custom_answer` is true, you can send a single nonblank string in place of a label.

```json
{"id":"00000000-0000-4000-8000-000000000020","op":"answer","thread":"thread-1","request":"request-2","answer":{"kind":"choices","choices":[["Blue"],["Settings","Toolbar"]]}}
```

### stop

`turn` is the running turn that the user sees. If it has ended, the reply is `turn_ended` and nothing else happens. A late Stop can't end the next turn. Stop also pauses the queue, so that nothing waiting starts on its own. It also takes back a time at which the queue was to go on. It goes on with `resume_queue` unless it has a time to continue. Only the computer running the thread can continue it early.

```json
{"id":"00000000-0000-4000-8000-000000000021","op":"stop","thread":"thread-1","turn":"2"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000021","result":{"kind":"done"}}
```

### mark_read

Send it when the user has seen the thread. The computer then counts it as read too.

```json
{"id":"00000000-0000-4000-8000-000000000022","op":"mark_read","thread":"thread-1"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000022","result":{"kind":"done"}}
```

### Organize

These seven work only on a host that lists `organize`.

`resume_queue` lets a paused queue go on. `entry` is the `entry` of the first prompt in `status.queue`. If another prompt is first by now, the reply is `not_found` and nothing starts. A queue that is not paused stays as it is, and the reply is `done`. A queue that has a scheduled time stays as it is and replies `failed`.

```json
{"id":"00000000-0000-4000-8000-000000000030","op":"resume_queue","thread":"thread-1","entry":"entry-1"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000030","result":{"kind":"done"}}
```

`settings_changed` means that the thread no longer has the model, effort or permissions that the prompt was written for. Offer to take the prompt back.

`remove_queued` takes one prompt out, wherever it waits. If it has left the queue, the reply is `not_found`. If it is on its way to the agent, the reply is `busy`.

```json
{"id":"00000000-0000-4000-8000-000000000031","op":"remove_queued","thread":"thread-1","entry":"entry-2"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000031","result":{"kind":"done"}}
```

To let the user edit a prompt, save its text on the phone first. Then send `remove_queued`. After `done`, put the text into the composer. No operation returns the text. The app shows it already, and a lost reply can't lose it.

`rename` sets the title. The host removes spaces at both ends.

```json
{"id":"00000000-0000-4000-8000-000000000032","op":"rename","thread":"thread-1","title":"Find the theme"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000032","result":{"kind":"done"}}
```

The next two say what you want, so sending one twice does no harm. If the thread is that way already, the reply is `done`.

```json
{"id":"00000000-0000-4000-8000-000000000033","op":"set_pinned","thread":"thread-1","pinned":true}
{"id":"00000000-0000-4000-8000-000000000034","op":"set_settled","thread":"thread-1","settled":true}
```

| Operation | Refused when |
| --- | --- |
| `set_pinned` | The thread is settled: `failed` |
| `set_settled` | The thread is empty: `failed`. The agent works: `busy` |

An older client can still send `set_archived`. The host refuses it with `failed` and directs the client to Settle.

`start_fresh` is for a thread whose `status` has `lost_session`. The agent can no longer resume that session, so every prompt fails. Tell the user that the agent won't remember the conversation, and ask first. Send the value of `lost_session` as `turn`. If the thread has moved on, the reply is `failed`.

```json
{"id":"00000000-0000-4000-8000-000000000036","op":"start_fresh","thread":"thread-1","turn":"2"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000036","result":{"kind":"done"}}
```

### Read changes

These two work only on a host that lists `changes`. They only read. Nothing here stages, commits, pushes or discards.

`list_changes` returns what Git finds in the thread's worktree.

```json
{"id":"00000000-0000-4000-8000-000000000037","op":"list_changes","thread":"thread-1"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000037","result":{"kind":"change_list","files":[{"id":"82b363d7-f907-5334-a442-9c4b1c6b8c81","path":"src/theme.rs","area":"working","kind":"modified","added":1,"removed":1},{"id":"50fe6ce2-7611-51d6-9989-d96beef9a341","path":"icons/moon.png","area":"working","kind":"added","binary":true}],"total":2}}
```

| Field of a file | Meaning |
| --- | --- |
| `id` | Send it with `read_change`. Treat it as opaque |
| `path` | A name to show, relative to the worktree. What can't be shown in it is replaced, so two files can look the same |
| `from` | What a renamed file was called before, to show. Otherwise absent |
| `area` | `working`: not staged. `staged`: ready to commit. `committed`: in the thread's own commits. One file can be in all three |
| `kind` | `added`, `modified`, `deleted`, `renamed`, `type_changed` or `conflicted` |
| `added`, `removed` | Lines. Absent if nobody counted them, as for a binary file or a new file over 1 MiB |
| `binary` | True for a binary file. Otherwise absent |

`files` has at most 500 entries. `total` says how many there are, so say when some are missing.

`read_change` returns the diff of one file of the list, as unified diff text. The app sends the `id` and never a path.

```json
{"id":"00000000-0000-4000-8000-000000000038","op":"read_change","thread":"thread-1","change":"82b363d7-f907-5334-a442-9c4b1c6b8c81"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000038","result":{"kind":"change_diff","diff":"diff --git a/src/theme.rs b/src/theme.rs\n--- a/src/theme.rs\n+++ b/src/theme.rs\n@@ -1,3 +1,3 @@\n pub fn theme() -> Theme {\n-    Theme::Light\n+    saved_theme().unwrap_or(Theme::Light)\n }\n","cut":true}}
```

- `cut` is true when the diff goes on. It then ends after a whole line within 256 KiB. Say so.
- `binary` is true for a binary file, and `diff` is empty.
- `diff` can be empty for a new file with nothing in it. It can also have only a header, as when only the file's mode changed.
- Text that is not UTF-8 is replaced.

If the change is gone, or is of another kind by now, the reply is `not_found`. Ask for the list again. `failed` has a reason to show. A thread without a worktree works in the project's own folder and always gets `failed`.

The host makes one list or diff of a connection after the other, and answers in that order. It replies `busy` to a fifth that waits, or when it makes three already for all connections.

Git runs on the computer for these two. The commands that look at files don't get the repository's own settings, only a checked copy of the few that a right answer needs. So no program, hook or filter that the repository names runs, and Git fetches nothing. A filter in the user's own Git settings, such as Git LFS, still runs. Git may take 20 seconds and 1 GiB of memory. Past that the reply is `failed`.

### The message board

These need `board` in the host's `features`. A space with a team of agents has a board: `#main-chat`, where the user talks to the main agent, and one place for each task. The host works out what to show. Never add up posts into a board yourself.

| Operation | Fields |
| --- | --- |
| `watch_boards` | None |
| `watch_posts` | `space`, and `task` for the posts of a task. Without `task` it is `#main-chat` |
| `load_earlier_posts` | `space`, `task`, and `before`, the `id` of the oldest post you hold |
| `post` | `space`, `task`, `text` at most 16 KiB, and optional `reply` naming an existing post |
| `react` | `space`, `post`, `emoji` and `on`. The emoji is one of 👍 ✅ ❤️ 😂 🎉 👎 |
| `pin_post` | `space`, `post` and `on` |
| `remove_post` | `space` and `post`, a post the user wrote |
| `choose` | `space`, `question`, which is the `id` of the question, and `choice`, a place in its `options` that counts from 0 |
| `set_username` | `username`. Empty to go without one |

```json
{"id":"00000000-0000-4000-8000-000000000040","op":"watch_boards"}
{"id":"00000000-0000-4000-8000-000000000041","op":"watch_posts","space":"space-1","task":5}
{"id":"00000000-0000-4000-8000-000000000042","op":"load_earlier_posts","space":"space-1","before":14}
{"type":"reply","id":"00000000-0000-4000-8000-000000000042","result":{"kind":"earlier_posts","posts":[],"earlier":false}}
{"id":"00000000-0000-4000-8000-000000000043","op":"post","space":"space-1","task":5,"text":"Yes, please."}
{"id":"00000000-0000-4000-8000-000000000044","op":"choose","space":"space-1","question":12,"choice":0}
{"id":"00000000-0000-4000-8000-000000000045","op":"set_username","username":"sam"}
```

`post`, `react`, `pin_post`, `remove_post` and `choose` keep their `id` with the entry that they make, also after a restart. So after a lost connection send the same message again. A repeat changes nothing and gets `done`. `outcome` doesn't know the operations of a board.

- Send post marks and the `reply` field only if the computer offers `board_actions` in `hello.features`. A phone can still read and write regular posts on earlier computers.
- `post` gets `not_found` if there is no such board or task, and `failed` if the task is closed.
- `choose` gets `request_closed` if somebody answered first or the question no longer counts.
- `set_username` gets `failed` if the name isn't 1 to 32 of `a` to `z`, `0` to `9`, `-` and `_`, or if an agent on some board has it. `message` says which. There is one name for the whole computer, and the window there uses the same.

See [Boards](#boards) for what the watches push.

### outcome

`of` is the `id` of an earlier change. The result holds the first reply to it, as `result` or `error`.

```json
{"id":"00000000-0000-4000-8000-000000000023","op":"outcome","of":"00000000-0000-4000-8000-000000000017"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000023","result":{"kind":"outcome","result":{"kind":"started"}}}
```

The `error` in a result can be `outcome_unknown` too. The host saved the prompt's `id` and stopped before the agent confirmed the prompt, so it may have run. The host gives the same answer from then on. Show it as unknown and keep its `id`.

If the host has no record of it, the reply is the error `outcome_unknown`:

```json
{"type":"reply","id":"00000000-0000-4000-8000-000000000023","error":{"code":"outcome_unknown","message":"Globe can't tell whether that happened. Check the thread before you try again."}}
```

### ping

```json
{"id":"00000000-0000-4000-8000-000000000024","op":"ping"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000024","result":{"kind":"done"}}
```

Send one every 5 seconds. If nothing arrives for 15 seconds, the connection is lost. The host drops an app that is silent for 15 seconds.

## The thread list

`watch_threads` first pushes `list`, which holds every space, and every thread. It replaces what the app had. After that the host pushes single changes. Each replaces one entry by `id`, or removes it.

```json
{"type":"put_space","watch":"00000000-0000-4000-8000-000000000010","space":{"id":"space-2","name":"tides","symbol":"☾","colors":["#7df2d5","#81caff"],"model":{"provider":"codex","id":"gpt-codex"}}}
{"type":"put_thread","watch":"00000000-0000-4000-8000-000000000010","thread":{"id":"thread-2","space":"space-2","title":"Chart the spring tides","state":"waiting","pinned":false,"settled":false,"archived":false,"unread":false,"needs_attention":true,"active_ms":1798000100000}}
{"type":"remove_thread","watch":"00000000-0000-4000-8000-000000000010","thread":"thread-2"}
{"type":"remove_space","watch":"00000000-0000-4000-8000-000000000010","space":"space-2"}
```

A space has `id`, `name`, `symbol`, the two `colors` of its gradient, and `model`. Spaces and threads never carry a folder path. A list of changes has paths inside the worktree. Tool input and request input come from the agent and can name files.

A thread has:

| Field | Meaning |
| --- | --- |
| `id`, `space`, `title` | Which thread, in which space |
| `branch` | Git branch, if there is one |
| `state` | See below |
| `pinned`, `settled` | As on the computer |
| `archived` | Always false. Earlier versions of Globe could archive a thread, and apps need the field |
| `unread` | A turn ended and nobody has looked |
| `needs_attention` | The agent waits for an answer |
| `active_ms` | Last activity, in milliseconds since 1970. Zero if unknown |

Show threads that need attention first, then running ones, then the rest by `active_ms`. Group settled threads and threads archived by an earlier host under Settled. The host leaves out empty new threads, as the computer's sidebar does.

The states use the same words as the computer:

| `state` | Show |
| --- | --- |
| `preparing` | The text in `step`, such as "Making the copy…" |
| `running` | Running |
| `waiting` | Waiting |
| `stopping` | Stopping |
| `error` | Error |
| `failed` | Failed |
| `stopped` | Stopped |
| `done` | Done |
| `draft` | Draft |
| `new` | New |

## One thread

A thread watch pushes:

- `snapshot` has the latest [page](#pages) of turns, and `earlier` says whether there are more. It replaces everything you hold for the thread, including older turns you loaded.
- `changes` has small changes to apply in order. One message can cover many events.
- `status` has everything else. Each one replaces the last.
- `early_status` is the same as `status`, and comes ahead of the transcript when a watch opens on an open request. On a slow link the user can answer before the rest is in. What it says about turns and the queue is newer than the turns you hold, so don't take the thread as caught up, or as read, until `status` follows. An app that doesn't know it can ignore it.

### Pages

A page ends at 20 turns or at 64 KiB of turns, whichever comes first. It always has at least the newest turn, so one large turn can make it larger. In a turn that is over 64 KiB on its own, older tool calls keep only 256 bytes of `input` and of `output`. `earlier` is true when older turns were left out.

The host gives each message 10 seconds to go out, and one more second for each 32 KiB of it.

### Turns

A turn has `id`, `prompt`, `prompt_id`, `pictures`, `state` and `items`. `prompt` is absent for a turn that the agent started itself. `prompt_id` is present if a phone sent the prompt. `pictures` is how many pictures the user at the computer added to the prompt. It is absent without any, and a prompt that has some can be empty. The pictures themselves stay on the computer, and a phone can't add any.

| Turn `state` | Meaning |
| --- | --- |
| `queued` | Not started |
| `running` | The agent works |
| `stopping` | Running, and asked to stop |
| `completed` | Done |
| `failed` | Ended with errors, listed in `errors` |
| `interrupted` | Stopped by the user |
| `abandoned` | The agent's process ended first |

### Items

An item has `id` and `kind`. Text is Markdown.

| `kind` | Fields |
| --- | --- |
| `text`, `thinking` | `text`, and `state`: `streaming`, `done` or `aborted` |
| `tool` | `name`, a short `input`, and `state` |

A tool `state` is `running`, `done`, `failed` or `aborted`. `done` and `failed` also have `output` and `shortened`. When `shortened` is true, the host cut the output, so mark it.

The host sends at most 4 KiB of `input` and of `output`. A cut `input` ends with `…`. A cut `output` keeps its start and its end, with `…` between them. `input` is a short summary: the command or the file names when the call has them. It is empty while the agent is still writing the call. The `input` of an open request is different: it is exact.

### Changes

| `change` | How to apply it |
| --- | --- |
| `put_turn` | `turn` has the turn's fields without `items`. Replace the fields of the turn with that `id` and keep its items. If there is none, add it last with no items |
| `put_item` | In the turn named by `turn`, replace the item with `item.id`, or add it last |
| `append` | Add `text` to the end of the named text or thinking item |

Ignore `put_item` and `append` for a turn or item that you don't hold.

```json
{"type":"changes","watch":"00000000-0000-4000-8000-000000000011","cursor":{"run":"run-b41e","seq":14},"changes":[{"change":"put_turn","turn":{"id":"2","prompt":"Add a toggle for it.","prompt_id":"00000000-0000-4000-8000-000000000017","state":"running"}},{"change":"put_item","turn":"2","item":{"id":"2","kind":"text","text":"I'll add ","state":"streaming"}},{"change":"append","turn":"2","item":"2","text":"the toggle."},{"change":"put_item","turn":"2","item":{"id":"3","kind":"tool","name":"Bash","input":"cargo test","state":"done","output":"test result: ok. 12 passed","shortened":true}}]}
```

### Status

| Field | Meaning |
| --- | --- |
| `state` | The thread's state, as in the list, with `step` while preparing |
| `error` | Text to show, if something went wrong |
| `queue` | Waiting `prompts`, each with `text` and an optional count of its `pictures`, and `paused`. A paused queue waits for the user to resume it. A queue that has a scheduled time is shown as queued. |
| `requests` | Open requests, oldest first |
| `settings` | The model, effort and permissions the thread shows now, which the next prompt runs with. Send them as `seen` |
| `running_permissions` | Present only while a reply runs with other permissions than `settings.permissions`, because the person at the computer changed them during it |
| `desktop_mode`, `running_desktop_mode` | Optional display details for `manual` in the next prompt and running reply respectively. Show `plan` as **Plan first** and `edits` as **Allow edits**. Keep these fields out of `settings` and `seen`. |
| `allowed_for_session` | Present, and `true`, only while the running agent holds something the person at the computer allowed for the session, or the thread is on **Allow edits** |
| `unread` | Nobody has looked at the last reply |
| `lost_session` | The turn whose session the agent can't resume, if there is one. See [`start_fresh`](#organize) |

A queued prompt has:

| Field | Meaning |
| --- | --- |
| `text` | What it says |
| `id` | The `id` of the `send_prompt` that sent it. Absent if it was written on the computer |
| `entry` | Its name for as long as it waits, also after Globe restarts. Every prompt has one if the host lists `organize`. Send it with `resume_queue` and `remove_queued`. It is never the `id` |

When `running_permissions` is present, show it as the running reply's and `settings.permissions` as the next prompt's. Never show a reply that runs on `bypass` as anything else.

While `allowed_for_session` is `true`, say that some steps run without asking, whatever `settings.permissions` shows. The phone isn't told what was allowed, and no message can allow it or take it back. An `answer` of kind `allow` is for its one request, also when the computer offers more for it.

A request has `id`, `kind` and `deny_text`.

- `kind` `permission` has `tool`, `input` and sometimes `description`. `input` is the exact input, never shortened. Show all of it, with the project and thread.
- `kind` `question` has `questions`. Each has `text`, sometimes `header`, `options` with a `label` and sometimes a `description`, and `multi_select`. The optional `allow_custom_answer` defaults to false. If true, show a text field even when `options` is empty.
- `deny_text` `sent` means the agent gets your denial message with the denial. `queued` means it becomes the next prompt. Label the button to match: "Deny and send" or "Deny and queue".

```json
{"type":"status","watch":"00000000-0000-4000-8000-000000000011","status":{"state":"waiting","queue":{"paused":false,"prompts":[{"id":"00000000-0000-4000-8000-000000000017","entry":"entry-1","text":"Then update the docs."}]},"requests":[{"id":"request-1","deny_text":"sent","kind":"permission","tool":"Bash","input":{"command":"cargo test","description":"Run the tests"},"description":"Run the tests"},{"id":"request-2","deny_text":"sent","kind":"question","questions":[{"text":"Which color should the toggle use?","header":"Color","options":[{"label":"Blue","description":"Matches the links"},{"label":"Green"}],"multi_select":false}]}],"settings":{"model":{"provider":"claude","id":"opus"},"effort":"high","permissions":"manual"},"unread":false}}
```

Text from an agent or a file is never an approval. Only the user's tap sends `answer`.

## Boards

`watch_boards` first pushes `boards` with every board, which replaces what the app had. After that `put_board` brings one board whole each time that it changes, and `remove_board` takes one away. A change of the username brings `boards` again.

```json
{"type":"boards","watch":"00000000-0000-4000-8000-000000000040","username":"sam","boards":[{"space":"space-1","username":"sam","paused":false,"main":{"state":"running","thread":"thread-1","by":{"kind":"main","name":"Claude Orchestrator","provider":"claude","model":"claude-opus-5-6"}},"questions":[{"id":12,"by":{"kind":"main","name":"Claude Orchestrator","provider":"claude","model":"claude-opus-5-6"},"text":"Which color should the toggle have?","options":["Violet","Blue"],"at_ms":1798000012000}],"mentions":[{"id":11,"task":5,"by":{"kind":"task","name":"Codex PR tester","provider":"codex","model":"gpt-6.1-terra"},"text":"@sam Should the test cover the setting of the system too?","at_ms":1798000011000}],"tasks":[{"id":4,"name":"builder","seat":"builder","title":"Add a dark mode toggle","state":"working","running":true,"thread":"thread-2","branch":"globe/add-a-dark-mode","needs_attention":false,"by":{"kind":"task","name":"Claude builder","provider":"claude","model":"claude-sonnet-5-6"},"replies":0}]}]}
{"type":"remove_board","watch":"00000000-0000-4000-8000-000000000040","space":"space-1"}
```

The `username` beside `boards` is the one that is saved. It is absent until the user chose one, and empty if they chose to go without. So an app can ask for it once, also when there is no board.

A board has:

| Field | Meaning |
| --- | --- |
| `space` | Its space. There is one board for each space that has a team, and none for the others |
| `username` | What agents write after `@` to reach the user. Empty without one |
| `paused` | No agent gets a prompt until the user writes something or answers Globe's question |
| `main` | The main agent. `state` is `idle`, `running`, or `waiting` when its own thread waits for a permission or an answer. `thread` is absent before its first turn |
| `questions` | The open ones, oldest first. Only these can be answered |
| `mentions` | The posts that mention the user and that they didn't answer: they wrote nothing in that place since. Oldest first. `task` is absent in `#main-chat`. Which of them the user has seen is each device's own to remember |
| `tasks` | All open ones and the last 30 closed ones, by `id` |

The text of a question or a mention is at most 2 KiB here and then ends with "…". The post with the same `id` has all of it. A board shows the latest 50 of each.

| Field of a task | Meaning |
| --- | --- |
| `id`, `title` | Its number, and what it is about |
| `name`, `seat` | What agents call the one that has it, and the seat of the team that it is for |
| `state` | `assigned`, `working`, `ready` for review, `blocked`, `done` or `dropped` |
| `running` | Its agent is in a turn |
| `thread`, `branch` | Its agent's thread and Git branch, once there are any |
| `needs_attention` | Its thread waits for a permission or an answer. Open the thread to give one with `answer` |
| `replies` | How many posts it has, without what its agent was told |

`by` says who is talking, or who has a task. `kind` is `user`, `globe`, `main` or `task`, and `name` is what to show. An agent also has `provider`, and `model` unless its program picks one. The `provider` of a cloud assistant is `chatgpt` or `grok`, and it has no `model`. In a post they are what the agent ran as then, so an old post keeps its author when the team changes. In `main` and in a task they are what the agent runs as now, or will run as before its first turn. A name comes from the user or an agent. Show it as plain text.

### Posts

`watch_posts` first pushes `posts`, the latest page of that place, oldest first. After that `put_post` adds a post, or replaces the one with that `id`. A page ends at 50 posts or at 64 KiB of posts, whichever comes first, and always has at least one. `earlier` is true when there are older ones.

```json
{"type":"posts","watch":"00000000-0000-4000-8000-000000000041","posts":[{"id":5,"at_ms":1798000005000,"by":{"kind":"main","name":"Claude Orchestrator","provider":"claude","model":"claude-opus-5-6"},"kind":"task","task":5,"title":"Test the toggle","text":"Test the toggle with both settings of the system.","removed":false}],"earlier":false}
{"type":"put_post","watch":"00000000-0000-4000-8000-000000000041","post":{"id":13,"at_ms":1798000013000,"by":{"kind":"user","name":"sam"},"post_id":"00000000-0000-4000-8000-000000000043","kind":"text","text":"Yes, please.","removed":false}}
```

Every post has `id`, `at_ms`, `by`, `kind`, `text`, which is Markdown, and `removed`. The user removed that one, and its `text` is empty.

| `kind` | Fields and meaning |
| --- | --- |
| `text` | Somebody wrote it. `post_id` is the `id` of the `post` that brought it, if a phone did. Keep the user's text until you see it. It is absent in every other post |
| `question` | `options`, and `choice` once it is answered. Offer the options only while the question is in the board's `questions`. Without `choice` and not there, the user went on without an answer |
| `answer` | The user chose. `question`, `choice`, and `text`, which is what that option says |
| `task` | A task was given. `task` is its number, `title` what it is about, and `text` what its agent was told. It is in `#main-chat` and is also the first post of the task |
| `state` | A task moved on. `state` as in a task, and `text`, which can be empty |
| `note` | Something that happened, in Globe's words |

The main channel includes assignments, reports, reviews and thread posts that mention somebody. When a mention has `in_main: true`, the user can see it in either place.

A post can have `details`. Omitted flags are false and omitted lists are empty. Older apps can ignore this object.

| Field | Meaning |
| --- | --- |
| `task`, `to` | The post's task and the agent a task update addresses |
| `for_you` | The post mentions or asks the user |
| `pinned`, `reactions` | The user's pin and current reactions |
| `seen` | The names of agents who received or read this user or main-agent post |
| `names` | The recognized mentions in the Markdown, each with its `handle` including @ and display `name` |
| `reply` | The quoted post's `id`, optional destination `task`, `by`, short `text` and `removed` flag |

Treat a `kind` or a `state` that you don't know as a note.

## Catching up

A cursor is `{"run": ..., "seq": ...}`. Treat it as opaque. `run` changes each time Globe starts, so an old cursor can't point at new events.

1. Save the thread and its cursor together, in one step. Move the cursor only after you have applied a whole message.
2. After a reconnect, sign in and watch again. Send the cursor in `after`.
3. The host replies `done`. If a request is open it sends `early_status`. Then it sends exactly one of `changes` or `snapshot`, and then `status`. `changes` can be empty if you missed nothing.
4. A `snapshot` means the host can't replay from your cursor, or that a page is less to send than all you missed. Replace your copy.

The thread list has no cursor. Each watch starts with a full `list`.

The host never waits for a slow phone. It drops the connection, and the app catches up. It joins the changes of a streaming reply and sends them about ten times a second. A new `status` goes out at once, with the changes before it.

Reconnect like this:

- Watch the thread on screen before the thread list, which can be long.
- Try again after 0.25 seconds. Then wait from 1 second, with random spread, up to 15 seconds. After `too_many_connections`, go up to 300 seconds.
- Start over after 5 seconds connected.
- Allow 15 seconds to connect.
- Retry at once when the app comes to the front, or when the network returns or changes.
- While the phone says it is offline, still try every 30 seconds. It is often wrong.
- Back from more than 10 seconds in the background, check the connection with a ping and a 1.5 second limit. After more than 15 seconds the host has dropped it, so connect again at once.
- Don't retry a refused sign-in.

Cached threads can be shown offline. Mark them as old.

## Retries

The `id` of a change is also its idempotency id. Never use one `id` for two different changes. Never repeat a change without the user. After a reconnect, ask with `outcome` first, also for an answer or a Stop, then offer to retry. If the outcome is unknown, say so.

| Operation | Safe to send again |
| --- | --- |
| `watch_threads`, `watch_thread`, `unwatch`, `load_earlier`, `list_models`, `list_changes`, `read_change`, `ping`, `outcome` | Yes. They change nothing |
| `watch_boards`, `watch_posts`, `load_earlier_posts` | Yes. They change nothing |
| `post`, `react`, `pin_post`, `remove_post`, `choose` | Yes, with the same `id`, also after Globe restarts. It counts once, and the host replies `done` again |
| `set_username` | Yes. It says what you want |
| `sign_in`, `mark_read`, `unpair` | Yes |
| `send_prompt`, `start_thread` | Yes, with the same `id`. The prompt runs once, and the host returns the first reply. This holds after Globe restarts, because Globe saves the id with the turn |
| `answer` | Yes. Only the first valid answer counts. A later one gets `request_closed` |
| `stop` | Yes. It names a turn |
| `rename`, `set_pinned`, `set_settled` | Yes. They say what you want. Don't send an old one after someone else changed the thread |
| `resume_queue`, `remove_queued`, `start_fresh` | Yes. They name a prompt or a turn |
| `pair` | No. A code works once. If the reply is lost, show a new code |

A queued prompt is saved with its thread. After a restart the queue comes back paused or waits for a time the user gave it, `outcome` still returns `queued`, and the prompt keeps its `entry`. The same `id` never joins the queue twice. If the user removed the prompt before the restart, or Globe stopped before it could save it, `outcome` returns `outcome_unknown` and no turn has its `prompt_id`. Show it as not sent and offer to send it again.

The host keeps the results of the `organize` operations only while it runs. After a restart, `outcome` replies `outcome_unknown`. Look at the thread then: the list and `status` show what is true.

## Errors

An error has `code` and `message`. Act on `code`. Show `message` if you have nothing better. Treat an unknown code like any refusal and show its message.

`version_mismatch` also has `update`, which is `app` or `computer`.

| `code` | When | What the app does |
| --- | --- | --- |
| `invalid_message` | The host can't read the message, or a field is not allowed | Don't retry. This is a bug in the app |
| `too_large` | Message or prompt over the limit | Ask the user to shorten the text |
| `unknown_operation` | The host doesn't have this `op` | Ask the user to update Globe on the computer |
| `not_signed_in` | Anything before `pair` or `sign_in` | Sign in, then send it |
| `bad_code` | Wrong, used or expired code | Ask for a new code |
| `too_many_attempts` | Too many wrong codes | Stop trying. Ask the user to wait and show a new code |
| `device_removed` | The key no longer works: removed, unpaired or unused for 30 days | Delete the key and cached threads. Offer to pair |
| `version_mismatch` | Versions don't overlap | Say which side to update. Don't retry |
| `not_found` | No such space, thread, request, change, board or task, or a queued prompt that has left the queue | Refresh the list |
| `archived` | The thread is archived. Only a computer with an earlier version says so | Say it can be restored on the computer |
| `settings_changed` | `seen` no longer matches | Show the new settings and let the user send again |
| `request_closed` | Someone answered first, or the agent withdrew it | Say the answer did not count |
| `turn_ended` | The turn to stop has ended | Nothing to do |
| `provider_missing` | The agent's program is not on the computer | Say so |
| `could_not_save` | Globe could not save | Keep the text and let the user retry |
| `busy` | The thread can't do that right now, as while it stops | Keep the text and let the user retry |
| `outcome_unknown` | No record of that change | Say the result is unknown. Let the user check the thread |
| `too_many_connections` | The host has no room | Retry later with backoff |
| `failed` | Globe tried and could not. `message` says why | Show the message |

The `message` of `failed` comes from Globe on the computer. Like tool input, it can name files.

A host sends `busy` also for a connection that already holds 16 watches, or has 32 changes waiting for a result. For `list_changes` and `read_change`, see [Read changes](#read-changes).

Two errors can come without a request, as `type` `error`:

```json
{"type":"error","error":{"code":"device_removed","message":"This phone is no longer paired. Pair it again."}}
{"type":"error","error":{"code":"too_many_connections","message":"Too many devices are connected. Close one and try again."}}
```

A message that the host can't name, because it is not JSON, has no usable `id` or is too large, gets the same kind of `error`.

A removed phone that is connected gets `device_removed` at once, and the host closes the connection.

## Versions

`hello.protocol` gives the oldest and newest version the host speaks. The app picks the highest version both speak and sends it as `protocol` in `pair` or `sign_in`. If there is none, the app says which side to update and sends no code or key. The host checks too:

```json
{"type":"reply","id":"00000000-0000-4000-8000-000000000025","error":{"code":"version_mismatch","update":"computer","message":"Update Globe on your computer."}}
```

These changes keep the version number:

- A new field. Both sides ignore fields they don't know.
- A new push `type` or a new `change` kind. The app ignores the ones it doesn't know.
- A new error `code`.
- A new operation, listed in `hello.features`. The app uses it, or sends a new field, only if the host lists it.

Every other change needs a new version. That includes a new `state`, item `kind` or request `kind`, and a new `result` kind for an operation that exists already.

## Limits

The pairing code, device lifetime and ping times come from [T3 Code](https://github.com/pingdotgg/t3code) (MIT). The size limits are Globe's own.

| Limit | Value | Binds |
| --- | --- | --- |
| Pairing code | 12 characters, one use, 5 minutes | Host |
| Device access | 30 days since last use | Host |
| One message from the app | 1 MiB (1,048,576 bytes) | App. The host refuses more. Host messages can be larger |
| Prompt, or denial message | 200 KiB (204,800 bytes of UTF-8) | App |
| Device name | 64 characters | App |
| One post on a board | 16 KiB (16,384 bytes of UTF-8) | App |
| Username | 32 characters | App |
| Title of a thread | 120 characters on one line | App |
| Any id | 200 bytes | App |
| `seq` | 2^53 - 1 | Both |
| Ping | Every 5 seconds | App sends, host replies |
| Silence before a drop | 15 seconds | Both |
| Tool `input` or `output` | 4 KiB (4,096 bytes of UTF-8), or 256 bytes for older calls of a turn over 64 KiB | Host |
| Turns in a snapshot or a `load_earlier` reply | 20, or 64 KiB of turns, and always at least one | Host |
| Posts in one page | 50, or 64 KiB of posts, and always at least one | Host |
| Questions, and mentions, of one board | The latest 50, each up to 2 KiB of text | Host |
| Closed tasks of one board | 30 | Host |
| Wrong codes, over all connections | 5, then the code is dead | Host |
| Connections at once | 8 | Host |
| Watches of one connection | 16 | Host |
| Changes of one connection that wait for a result | 32 | Host |
| Files in one list of changes | 500 | Host |
| One diff | 256 KiB (262,144 bytes of UTF-8) | Host |
| Time for one list or diff | 20 seconds | Host |
| Lists and diffs at once | 1 for a connection, 3 for the host | Host |
| Lists and diffs one connection waits for | 4 | Host |
| Handshake and signing in, from the first byte | 10 seconds | Host |
| One message to the app | 10 seconds and 1 second for each 32 KiB to send, or the host drops the connection | Host |

## Never logged

Neither side writes these to a log, a crash report or an analytics service:

- Prompts and replies
- Tool input and output, including request input
- Changed files and their diffs
- Posts, questions and answers of a board
- Pairing codes and device keys
- Raw Tailscale output

The key never appears in an address. The host stores only a hash of it.

## Examples

Each file in `fixtures/remote-protocol/` is one exchange. Each line is `{"from": "app" or "host", "message": ...}`. A second `hello` in a file starts a new connection. All content is invented.

| File | What it shows |
| --- | --- |
| `pair` | Pair, then watch the list |
| `pair-wrong-code` | A wrong code, then too many attempts |
| `sign-in` | Sign in and ping |
| `unpair` | Remove this phone |
| `version-mismatch` | A newer app meets an older computer |
| `thread-list` | The list with updates, mark as read, unwatch |
| `stream-reply` | Open a thread, send a prompt, watch the reply arrive |
| `load-earlier` | Load older turns |
| `start-thread` | List models and start a thread |
| `permission-allowed` | Open a thread that waits for an answer, and allow the request |
| `permission-denied` | Deny with a message |
| `permission-closed` | The computer answered first |
| `question-answered` | Answer two questions |
| `allowed-for-session` | The computer allows the request for the session, and the app is told only that something runs without asking |
| `permissions-changed` | The computer changes the permissions during a reply, and the app can't change them back |
| `prompt-queued` | A prompt waits, then runs |
| `paused-queue` | Take a prompt out of a paused queue, then resume it |
| `organize` | Rename, pin, settle and reopen |
| `start-fresh` | Go on after a session is lost |
| `changes` | List what an agent changed, and read three files |
| `stop` | Stop a turn, then a late Stop |
| `settings-changed` | A prompt with outdated settings |
| `reconnect-changes` | Catch up from a cursor |
| `reconnect-snapshot` | Globe restarted, so a new snapshot |
| `repeated-prompt` | The same prompt id twice, one turn |
| `outcome` | Ask what became of a change |
| `removed-device` | The computer removes the phone |
| `boards` | The boards with updates, then another username |
| `board-posts` | Open `#main-chat`, load older posts, open a task |
| `board-post` | Write in a task |
| `board-post-actions` | Reply to a post, react, pin, and remove it |
| `board-repeated-post` | The same post twice, one entry |
| `board-choice` | Answer a question |
| `board-choice-late` | The computer answered first |
