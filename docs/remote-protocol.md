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
{"type":"hello","protocol":{"min":1,"max":1},"host":{"id":"host-7f3a9c","name":"Studio computer"},"globe":"0.1.0","features":["codex_account"]}
```

`hello` holds nothing secret. Before the app sends anything, it does these checks:

1. If the app is paired, `host.id` must equal the id it saved at pairing. If it differs, close. Send nothing.
2. The app's versions must overlap `protocol`. If they don't, close and say which side to update. See [Versions](#versions).

`features` lists optional parts that this host has. Show an optional feature only if it is listed. The optional `codex_account` feature enables Codex device authorization for a paired phone.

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
| `codex_account` | Check or authorize Codex if advertised | `codex_account` |
| `list_models` | Models that the accounts offer | `models` |
| `start_thread` | New thread with its first prompt | `thread_started` |
| `send_prompt` | Prompt to a thread | `started` or `queued` |
| `answer` | Answer an open request | `done` |
| `stop` | Stop one turn | `done` |
| `mark_read` | Clear the unread mark | `done` |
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

### codex_account

```json
{"id":"00000000-0000-4000-8000-000000000016","op":"codex_account","action":"poll"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000016","result":{"kind":"codex_account","state":"waiting","code":"ABCD-1234"}}
```

Only after pairing and when the host advertises `codex_account`. `action` is `status`, `login`, `poll` or `cancel`. The result has kind `codex_account` and state `checking`, `missing`, `signed_out`, `chatgpt`, `api_key`, `waiting`, `failed` or `busy`.

- Use `login` only on a user press. It starts Codex device authorization for a signed-out CLI. Never replay it after a disconnect.
- Use `poll` while checking or waiting, and `cancel` to stop.
- A waiting reply includes the short-lived `code`, only for the phone that started the login. Open https://auth.openai.com/codex/device on that phone.
- Credentials stay with Codex on the host. The computer shows which phone signed it in.
- After a login the computer asks Codex for its models again, which can take some seconds. Send `list_models` each time the user chooses a model.

### list_models

```json
{"id":"00000000-0000-4000-8000-000000000015","op":"list_models"}
{"type":"reply","id":"00000000-0000-4000-8000-000000000015","result":{"kind":"models","groups":[{"name":"Claude","state":"ready","models":[{"model":{"provider":"claude","id":"opus"},"name":"Opus","efforts":["low","medium","high"],"effort_if_unset":"high","older":false}]},{"name":"Codex","state":"failed","reason":"Not installed. Open Settings → Accounts.","models":[]}]}}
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
| `bypass` | Bypass permissions | Nothing is asked, even outside the project folder |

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

Answer questions. `choices` has one list of option labels for each question, in order. A question with `multi_select` false takes one label.

```json
{"id":"00000000-0000-4000-8000-000000000020","op":"answer","thread":"thread-1","request":"request-2","answer":{"kind":"choices","choices":[["Blue"],["Settings","Toolbar"]]}}
```

### stop

`turn` is the running turn that the user sees. If it has ended, the reply is `turn_ended` and nothing else happens. A late Stop can't end the next turn. Stop also pauses the queue, so that nothing waiting starts on its own. It also takes back a time at which the queue was to go on.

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

A space has `id`, `name`, `symbol`, the two `colors` of its gradient, and `model`. Spaces and threads never carry a folder path. Tool input and request input come from the agent and can name files.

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

Show threads that need attention first, then running ones, then the rest by `active_ms`. Keep settled and archived threads out of the main list. The host leaves out empty new threads, as the computer's sidebar does.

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
| `queue` | `prompts` that wait, each with `text` and the count of its `pictures`, and `paused`. A paused queue waits for the user on the computer, who can also have given it a time to go on by itself |
| `requests` | Open requests, oldest first |
| `settings` | The model, effort and permissions the thread shows now, which the next prompt runs with. Send them as `seen` |
| `running_permissions` | Present only while a reply runs with other permissions than `settings.permissions`, because the person at the computer changed them during it |
| `allowed_for_session` | Present, and `true`, only while the running agent holds something the person at the computer allowed for the session, or the thread is on **Allow edits** |
| `unread` | Nobody has looked at the last reply |

When `running_permissions` is present, show it as the running reply's and `settings.permissions` as the next prompt's. Never show a reply that runs on `bypass` as anything else.

While `allowed_for_session` is `true`, say that some steps run without asking, whatever `settings.permissions` shows. The phone isn't told what was allowed, and no message can allow it or take it back. An `answer` of kind `allow` is for its one request, also when the computer offers more for it.

A request has `id`, `kind` and `deny_text`.

- `kind` `permission` has `tool`, `input` and sometimes `description`. `input` is the exact input, never shortened. Show all of it, with the project and thread.
- `kind` `question` has `questions`. Each has `text`, sometimes `header`, `options` with a `label` and sometimes a `description`, and `multi_select`.
- `deny_text` `sent` means the agent gets your denial message with the denial. `queued` means it becomes the next prompt. Label the button to match: "Deny and send" or "Deny and queue".

```json
{"type":"status","watch":"00000000-0000-4000-8000-000000000011","status":{"state":"waiting","queue":{"paused":false,"prompts":[{"id":"00000000-0000-4000-8000-000000000017","text":"Then update the docs."}]},"requests":[{"id":"request-1","deny_text":"sent","kind":"permission","tool":"Bash","input":{"command":"cargo test","description":"Run the tests"},"description":"Run the tests"},{"id":"request-2","deny_text":"sent","kind":"question","questions":[{"text":"Which color should the toggle use?","header":"Color","options":[{"label":"Blue","description":"Matches the links"},{"label":"Green"}],"multi_select":false}]}],"settings":{"model":{"provider":"claude","id":"opus"},"effort":"high","permissions":"manual"},"unread":false}}
```

Text from an agent or a file is never an approval. Only the user's tap sends `answer`.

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
| `watch_threads`, `watch_thread`, `unwatch`, `load_earlier`, `list_models`, `ping`, `outcome` | Yes. They change nothing |
| `sign_in`, `mark_read`, `unpair` | Yes |
| `send_prompt`, `start_thread` | Yes, with the same `id`. The prompt runs once, and the host returns the first reply. This holds after Globe restarts, because Globe saves the id with the turn |
| `answer` | Yes. Only the first valid answer counts. A later one gets `request_closed` |
| `stop` | Yes. It names a turn |
| `pair` | No. A code works once. If the reply is lost, show a new code |

A queued prompt is saved with its thread. If Globe restarts before the prompt starts, the queue comes back paused, `outcome` still returns `queued`, and the prompt waits for the user at the computer, or for a time they gave it. The same `id` never joins the queue twice. If the user removed the prompt before the restart, or Globe stopped before it could save it, `outcome` returns `outcome_unknown` and no turn has its `prompt_id`. Show it as not sent and offer to send it again.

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
| `not_found` | No such space, thread or request | Refresh the list |
| `archived` | The thread is archived. Only a computer with an earlier version says so | Say it can be restored on the computer |
| `settings_changed` | `seen` no longer matches | Show the new settings and let the user send again |
| `request_closed` | Someone answered first, or the agent withdrew it | Say the answer did not count |
| `turn_ended` | The turn to stop has ended | Nothing to do |
| `provider_missing` | The agent's program is not on the computer | Say so |
| `could_not_save` | Globe could not save | Keep the text and let the user retry |
| `busy` | The thread takes no prompt right now, as while it stops | Keep the text and let the user retry |
| `outcome_unknown` | No record of that change | Say the result is unknown. Let the user check the thread |
| `too_many_connections` | The host has no room | Retry later with backoff |
| `failed` | Globe tried and could not. `message` says why | Show the message |

The `message` of `failed` comes from Globe on the computer. Like tool input, it can name files.

A host sends `busy` also for a connection that already holds 16 watches, or has 32 changes waiting for a result.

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

Every other change needs a new version. That includes a new `state`, item `kind`, request `kind` or `result` kind.

## Limits

The pairing code, device lifetime and ping times come from [T3 Code](https://github.com/pingdotgg/t3code) (MIT). The size limits are Globe's own.

| Limit | Value | Binds |
| --- | --- | --- |
| Pairing code | 12 characters, one use, 5 minutes | Host |
| Device access | 30 days since last use | Host |
| One message from the app | 1 MiB (1,048,576 bytes) | App. The host refuses more. Host messages can be larger |
| Prompt, or denial message | 200 KiB (204,800 bytes of UTF-8) | App |
| Device name | 64 characters | App |
| Any id | 200 bytes | App |
| `seq` | 2^53 - 1 | Both |
| Ping | Every 5 seconds | App sends, host replies |
| Silence before a drop | 15 seconds | Both |
| Tool `input` or `output` | 4 KiB (4,096 bytes of UTF-8), or 256 bytes for older calls of a turn over 64 KiB | Host |
| Turns in a snapshot or a `load_earlier` reply | 20, or 64 KiB of turns, and always at least one | Host |
| Wrong codes, over all connections | 5, then the code is dead | Host |
| Connections at once | 8 | Host |
| Watches of one connection | 16 | Host |
| Changes of one connection that wait for a result | 32 | Host |
| Handshake and signing in, from the first byte | 10 seconds | Host |
| One message to the app | 10 seconds and 1 second for each 32 KiB to send, or the host drops the connection | Host |

## Never logged

Neither side writes these to a log, a crash report or an analytics service:

- Prompts and replies
- Tool input and output, including request input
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
| `codex-account` | Look at the Codex account, then sign it in with a code |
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
| `stop` | Stop a turn, then a late Stop |
| `settings-changed` | A prompt with outdated settings |
| `reconnect-changes` | Catch up from a cursor |
| `reconnect-snapshot` | Globe restarted, so a new snapshot |
| `repeated-prompt` | The same prompt id twice, one turn |
| `outcome` | Ask what became of a change |
| `removed-device` | The computer removes the phone |
