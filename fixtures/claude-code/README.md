# Claude Code session recordings

Real sessions with the Claude Code CLI, recorded on 2026-12-20 from version 2.1.353 with the `haiku` model. They are the ground truth for how globe talks to Claude Code. Build the core types and their tests against these files, not against memory of the protocol.

These are examples, not a contract. Every statement below is true of these files. None is a promise about other tools, other models, or a later CLI version. Parse leniently: keep unknown message types and unknown fields instead of failing on them.

Re-record with `scripts/record-claude-session.py fixtures/claude-code`. It spends a little of the signed-in account's usage, about two cents for all scenarios.

The scenarios under "Without an account" were recorded on 2026-12-25 from version 2.1.358. There the installed CLI talks to [`stand_in_api.py`](../../scripts/stand_in_api.py) on the same machine, which answers in place of the Anthropic API. Every line that the CLI wrote is real. The model's words, the errors and the limit's headers are made up, so these files show what the CLI does with them and not what the service sends.

## File format

One JSON object per line:

```json
{"t": 1847, "dir": "out", "msg": { ... }}
```

| `dir` | `msg` is |
|---|---|
| `out` | A line the CLI wrote to stdout. |
| `in` | A line the host wrote to the CLI's stdin. |
| `host` | Something the host did to the process: `{"action": "stdin_closed"}` or `{"action": "signal", "name": "SIGTERM"}`. |
| `end` | How the process ended: `exit_code`, `signal`, `killed_by_recorder`, and `stderr`. Always the last line. |

`t` is milliseconds since the process was started, as the host saw it. An `out` line is stamped when the host finished reading it and an `in` line when the host finished writing it. Two lines a few milliseconds apart may have crossed in the pipe, so do not read their order as cause and effect.

## Scenarios

| File | What happens |
|---|---|
| `text.jsonl` | One prompt, one streamed text reply. |
| `tool.jsonl` | The agent runs `Bash` and `Read` without asking, then answers. |
| `permission-allow.jsonl` | The agent asks to run a command that writes a file. The host waits 1.5 seconds, then allows it. |
| `permission-deny.jsonl` | The same request. The host denies it and the agent carries on. |
| `permission-interrupt.jsonl` | The same request. The host interrupts instead of answering. |
| `permission-auto.jsonl` | The same prompt with `--permission-mode auto`. The command runs and the host is never asked. Recorded on 2026-12-22 from version 2.1.356. |
| `permission-bypass.jsonl` | The same with `--permission-mode bypassPermissions`. Recorded on 2026-12-22 from version 2.1.356. |
| `ask-question.jsonl` | The agent asks the user a multiple-choice question. The host answers it. |
| `interrupt.jsonl` | The host interrupts a long text reply after 12 chunks. |
| `interrupt-then-continue.jsonl` | The same interrupt, then a second prompt in the same process. |
| `interrupt-tool.jsonl` | The host interrupts while a `sleep 20` command is running. |
| `two-turns.jsonl` | Two prompts in one process, the second sent after the first finished. |
| `queued-prompt.jsonl` | Two prompts in one process, the second sent while the first reply was streaming. |
| `kill-mid-turn.jsonl` | The host sends SIGTERM while a reply is streaming. |
| `resume-1.jsonl`, `resume-2.jsonl` | Two processes. The second starts with `--resume <session id>` and remembers the first. |
| `resume-missing.jsonl` | A process started with `--resume` and a session id that does not exist. |
| `models.jsonl` | The host asks which models the account can use, switches to one and asks what it would run at. It sends no prompt, so no session starts. Recorded on 2026-12-22 from version 2.1.356. |
| `plan.jsonl` | The agent runs with `--permission-mode plan`. The host declines the first plan with a remark, agrees to the second, and allows a command. |
| `plan-usage.jsonl` | The host asks how much of the user's plan is used, then sends a prompt. The figures are made up. Recorded on 2026-12-26 from version 2.1.358. |
| `session-rule-1.jsonl`, `session-rule-2.jsonl` | The host allows a command for the session with what the CLI suggests. The same command is not asked again, and a different one is. A redirect is asked again. The resumed process asks for the first command again. Recorded on 2026-12-24 from version 2.1.358. |
| `session-edits-1.jsonl`, `session-edits-2.jsonl` | The host allows a `Write` for the session. The next `Write` and an `rm` are not asked. The resumed process asks for a `Write` again. Recorded on 2026-12-24 from version 2.1.358. |

### Without an account

| File | What happens |
|---|---|
| `usage-limit.jsonl` | The service refuses the prompt because the subscription's five-hour limit is reached. |
| `api-error.jsonl` | The service calls the request invalid. |
| `signed-out.jsonl` | The CLI has no sign-in. |
| `pictures.jsonl` | A prompt with two pictures and words, then one with a picture alone. The stand-in for the API names a color only if a picture reached it. Claude Code passed both prompts on. |
| `retry.jsonl` | The service is overloaded for the first three tries, and then answers. |
| `refused-request.jsonl` | The agent asks to run a command. The host answers with an error, as for a request that it doesn't know. |
| `subagent.jsonl` | The agent starts a subagent and waits for it. The subagent asks to run a command. |
| `background-agents.jsonl` | The agent starts two subagents and ends its turn. The second one asks to run a command and gets its answer only after the first one has ended and the agent has reported on it. |
| `background-command.jsonl` | The agent starts a command in the background and ends its turn. The command ends, and the CLI starts a turn by itself. |
| `background-interrupt.jsonl` | The same. The host interrupts the turn that the CLI started. |
| `background-prompt.jsonl` | The same. The host sends a prompt just as the CLI starts that turn. |
| `background-stop.jsonl` | The agent leaves a subagent, which waits for an answer, and a command. The host interrupts, then stops the command. |

## How the CLI was started

```sh
claude --print --model haiku --setting-sources user --safe-mode --strict-mcp-config \
  --input-format stream-json --output-format stream-json \
  --include-partial-messages --verbose
```

`models` adds `--no-session-persistence`. Scenarios in which the host answers a request, and the two that name a permission mode, add `--permission-prompt-tool stdio`. That flag changes what the session offers. With it, `init` lists 30 tools instead of 25. The extra ones are `AskUserQuestion`, `EnterPlanMode`, `ExitPlanMode`, `SendToProject` and `SendToProjectContext`.

The scenarios without an account add `--permission-prompt-tool stdio --permission-mode manual`. They run with an empty settings folder and `TZ=UTC`.

`--setting-sources user` keeps out the project's own `.claude/settings.json`, which can name a command and a server that the CLI would use without asking. Recordings made up to 2026-12-25 ran without it, in folders that have no such file.

`--safe-mode` and `--strict-mcp-config` turn off the user's plugins, skills, hooks, and MCP servers. A normal session in a real project will have more tools and may emit messages these files do not contain.

## What the recordings show

### The process

- One process holds one session and takes many turns. The host writes a `user` line to stdin for each prompt and closes stdin to end the process.
- The process ended 0.3 to 0.5 seconds after stdin closed.
- The `end` line records the exit code: 0 when the last turn succeeded, 1 when the last turn was interrupted or startup failed, 143 after SIGTERM.
- A process that is killed emits no `result` for the open turn. In `kill-mid-turn.jsonl`, 14 more stream events arrived after the signal, then the output ended. A turn can therefore end without a `result`.
- A resumed process reports the same `session_id` as the one it resumed, and its `result_index` starts again at 0.
- Resuming a session that does not exist emits a single `result` with `subtype: "error_during_execution"`, `startup_failure_reason: "resume_target_not_found"` and the reason in `errors`. There is no `init`. The same reason is written to stderr and the exit code is 1.

### Messages the CLI emits

| `type` | `subtype` or event | Meaning |
|---|---|---|
| `system` | `init` | Session facts: `session_id`, `cwd`, `model`, `tools`, `permissionMode`, `capabilities`. |
| `system` | `status` | `status: "requesting"` when a model request starts. |
| `system` | `thinking_tokens` | A running estimate of thinking tokens. |
| `stream_event` | `message_start`, `content_block_start`, `content_block_delta`, `content_block_stop`, `message_delta`, `message_stop` | The model's reply as it streams. |
| `assistant` | | A content block as a full message snapshot. |
| `user` | | A tool result, or a note that the user interrupted. |
| `control_request` | `can_use_tool` | The CLI asks the host to approve a tool call or answer a question. |
| `control_cancel_request` | | The CLI withdraws a request it sent. |
| `control_response` | `success` | The CLI's answer to a host request such as an interrupt. |
| `rate_limit_event` | | The account's rate-limit state. |
| `result` | `success`, `error_during_execution` | The end of a turn. |

- `init` is emitted at the start of every turn, not once per process. The 29 turns that started have 29 `init` lines.
- `uuid` and `session_id` are on most lines but not all. Lines the host writes have neither, and neither do `control_request`, `control_response` and `control_cancel_request`. A control line is tied to its exchange by `request_id`.
- No line carries a sequence number. `result_index` numbers results within one process and says nothing about the lines between them. globe must number events itself as it reads them.

### Streaming

- Every `stream_event` carries `api_message_id`. Only the three block events carry `event.index`. `message_start`, `message_delta` and `message_stop` do not.
- Delta kinds seen: `text_delta`, `input_json_delta`, `thinking_delta`, `signature_delta`. Block kinds seen: `text`, `tool_use`, `thinking`.
- A tool call's input streams as fragments of JSON text in `input_json_delta.partial_json`. A fragment can split a string anywhere, including in the middle of a file path.
- One model message with several blocks produces several `assistant` lines with the same `message.id`, one per block.
- In every case here, the `assistant` line for a block arrives just before that block's `content_block_stop`.
- Joining a block's deltas reproduces its `assistant` snapshot. This held for all 54 blocks in these files. The one thinking block has empty visible thinking, so joining real thinking text is not tested.
- Pace in `text.jsonl`: 24 chunks in 0.47 seconds, about 51 chunks per second and 13.5 characters per chunk.

### Tools

- A tool call is a `tool_use` block with `id`, `name` and `input`.
- Its result comes back as a `user` line whose content is a `tool_result` block with the matching `tool_use_id`.
- `is_error` on a `tool_result` is sometimes absent. It is missing on the successful `Read` result.
- The same line may carry `tool_use_result`. Treat it as optional and of unknown shape. It was an object for a successful call (`stdout`, `stderr` and `interrupted` for `Bash`, a `file` object for `Read`), a plain string for a denied or interrupted call, and absent on interruption notes.
- `Read`, a read-only `Bash` command, and `sleep 20` ran without a permission request.

### Requests to the host

- The request is a `control_request` with `request.subtype: "can_use_tool"`. All 11 requests here have `tool_name`, `display_name`, `input` and `tool_use_id`. All but the question also have `description` and `permission_suggestions`, and the four for a command that redirects output have `blocked_path`. Treat every field beyond the first four as optional.
- The request arrives around the end of the tool call's block. The model's message then finishes at once: `message_delta` and `message_stop` follow within 2 milliseconds, before the host has answered.
- While the host decides, the CLI emits nothing. In `permission-allow.jsonl` there is a silent gap of 1.5 seconds between the request and the answer.
- `--permission-mode` decides what is asked. `init` reports the mode as `permissionMode`: `auto` and `bypassPermissions` by the same name, and `default` when the flag is `manual` or absent. `claude --help` lists `manual` and not `default`.
- To allow, the host writes:
  ```json
  {"type": "control_response", "response": {"subtype": "success", "request_id": "<from the request>", "response": {"behavior": "allow", "updatedInput": { ... }}}}
  ```
- To deny, the inner response is `{"behavior": "deny", "message": "<reason>"}`. The agent receives a `tool_result` with `is_error: true` and the reason as its content. The turn still ends in `result` with `subtype: "success"`, and the denial is listed in `permission_denials`.
- The tool result's `tool_result_meta` records the decision: `accept` after an allow, `reject` after a deny.
- A question to the user uses the same request, with `tool_name: "AskUserQuestion"`, `requires_user_interaction: true`, and the questions and their options in `input`. The host answers with `allow` and an `updatedInput` that repeats the input and adds `answers`, a map from each question's text to the chosen option's label.

- The host can also answer with `{"subtype": "error", "request_id": "<from the request>", "error": "<why>"}`. The tool call then fails with that text and the agent goes on. The CLI answers a request that it doesn't know in the same form.

### Allowing for the session

- A request may carry `permission_suggestions`. To accept them, the host adds `updatedPermissions` to the allow answer, a list of the same objects.
- Three kinds were seen. `addRules` has `rules`, each a `toolName` and a `ruleContent`, and a `behavior`. `addDirectories` has `directories`. `setMode` has a `mode`, here `acceptEdits`.
- Each has a `destination`. The CLI suggests `localSettings` for a `Bash` rule, which writes a file into the project. The host sends `session` instead. With `session`, neither scenario left a `.claude` folder in the project.
- The rule for `python3 -c "print(6 * 7)"` stopped the next request for that command and not one for `print(6 * 8)`.
- `date > first.txt` came with `blocked_path`, a rule for the command and `addDirectories`. All of it was sent and the same command was asked again. The rule allows the command and nothing offered allows writing the file.
- `setMode` `acceptEdits` changes the session's mode. The CLI says so in a `system` `status` line with `permissionMode`, and the next `init` reports `acceptEdits`. `rm second.txt` then ran unasked, although no `Write` was involved.
- Neither a rule nor the mode outlived its process. `--resume` with `--permission-mode manual` asked again.

### Interrupt

The host writes `{"type": "control_request", "request_id": "<any>", "request": {"subtype": "interrupt"}}`. Use a different `request_id` for each request that is still open. The CLI answers with a `control_response` whose response is `{"still_queued": []}`. What follows depends on what the agent was doing.

| Interrupted while | What the CLI emits next | `result.terminal_reason` |
|---|---|---|
| Streaming text | The partial `assistant` block with `aborted: true`, `content_block_stop`, `message_delta` with a null `stop_reason`, `message_stop`, a `user` note `[Request interrupted by user]` | `aborted_streaming` |
| Waiting for the host's answer | `control_cancel_request` naming the open request, a `tool_result` with `is_error: true`, a `user` note `[Request interrupted by user for tool use]` | `aborted_tools` |
| Running a tool | A `tool_result` with `is_error: true` saying the call was stopped while running, the same `user` note | `aborted_tools` |

- In all three the turn ends with `result` of `subtype: "error_during_execution"` and `is_error: true`, with no `result` text.
- When the host interrupts instead of answering, `control_cancel_request` arrives before the interrupt's own `control_response`. After it, the host must not answer the withdrawn request.
- The process stays alive after an interrupt. In `interrupt-then-continue.jsonl` the next prompt works and its `result` has `result_index: 1`.

### Listing models

- The host can write a `control_request` with `subtype: "initialize"` or `"get_settings"` before any prompt. Both were answered within half a second.
- The `initialize` answer has `models`. Each has `value`, which `--model` takes, `resolvedModel`, `displayName`, `description` and, for most, `supportedEffortLevels`. Older versions have `overflow: true`.
- The first entry has the value `default`. It is what Claude Code recommends, which is not always what a session runs.
- `applied.model` in the `get_settings` answer is what a session runs without `--model`. It follows `--model` when that is given, as here, and the `model` in the user's settings otherwise.
- `applied.effort` is what that session runs without `--effort`. It depends on the model, so the host sends `set_model` with a `value` and asks for the settings again. This changes the process and not the user's settings file. It is `null` for a model without effort levels.
- Without `--safe-mode`, starting a process this way ran the user's `SessionStart` hooks.
- `initialize` also takes `appendSystemPrompt`. In 2.1.358 with `--safe-mode`, that text was at the end of the system prompt of each request, and the host can write the first prompt without waiting for the answer. No recording shows it, because it is only in what the CLI sends to the API. `hostile_repository.rs` checks it.

### Tokens, context and the plan

- `message_start` and `message_delta` carry the `usage` of one model request. The input is split over `input_tokens`, `cache_creation_input_tokens` and `cache_read_input_tokens`. Their sum and `output_tokens` are what the next request starts with. A `message_delta` can leave out the input.
- `result` has `model_usage_since_last_result`, by model and with the subagents. It is the only count of one turn. `modelUsage`, `usage` and `total_cost_usd` also hold earlier turns, and after `--resume` those of the earlier process.
- `contextWindow` in it is the most that a request to this model can hold. No earlier line says so.
- `rate_limit_event` comes during a turn on a subscription. `unifiedWindows` has the share used of each limit, of one, and `resetsAt` in seconds since 1970. Recordings made before 2026-12-26 leave them out.
- The host can ask with `subtype: "get_usage"`, after `initialize` and without a prompt. `rate_limits.limits` in the answer lists every limit, in percent. It is missing for an API key.
- `system` `compact_boundary` says that a summary took the place of the conversation, with its size in `compact_metadata.post_tokens`. No recording has one.
- With `skip_behaviors: true`, the answer came in 0.3 seconds. Without it, the CLI first reads every transcript on the computer, and no answer came within 45 seconds.

### A plan

- With `--permission-mode plan`, the agent writes its plan to a file in the `plans` folder of the settings, without a request, and calls `ExitPlanMode`. That call has no input of its own. The CLI adds `plan`, the file's text, and `planFilePath`.
- The request for it has no `permission_suggestions`. To allow it is to agree. The CLI then says `permissionMode: "default"` in a `system` `status` line and goes on in the same turn.
- An `updatedPermissions` with `setMode` and `acceptEdits` makes it go on in that mode instead. That was tried and isn't recorded.
- `--permission-mode acceptEdits` from the start writes files in the folder without a request. `mv`, `git init` and a file beside the folder still sent one, and so did a file in the memory folder with an `ask` rule for it. That was tried with version 2.1.358 and Haiku, and isn't recorded.
- A denial's `message` is what the agent reads as the user's remark. It stays in plan mode.
- An agent that wrote no plan sends the request with an empty input. To allow it still ends the planning. That was tried with version 2.1.358 and isn't recorded.
- While it plans, commands go to the CLI's own reviewer, and nobody is asked. That is so on every mode in which the agent begins to plan. `"useAutoModeDuringPlan": false` in the settings makes it ask. Its suggestions then have `setMode` `acceptEdits`, which would end the planning.
- With Haiku chosen, the recording shows Sonnet as the model that plans.

### The user's own setup

Seen in 2.1.358 with an empty account and a throwaway home folder. `hostile_repository.rs` checks the first two.

- With `--setting-sources user` alone, the user's skills, commands, agents, rules, `CLAUDE.md`, hooks and MCP servers load, and nothing of the project's.
- With `--strict-mcp-config` and `--settings '{"disableAllHooks":true}'` as well, the texts still load and no program starts.
- The `initialize` answer has `commands`, each with `name`, `description`, `argumentHint` and, for the CLI's own, `builtin: true`.
- A prompt that starts with `/name` runs that command or skill. A session that began in safe mode knows them once it is resumed without it.
- `/compact` ends with an empty `result`. Before that come `system` `compact_boundary`, with `trigger` and `post_tokens`, and `user` lines whose `content` is a plain text.
- `system` `hook_started` and `hook_response` come before `init`.

### A prompt sent during a turn

- A second prompt written while a reply is streaming does not join the open turn. The first reply finishes and gets its `result`. Then the second prompt runs as its own turn, with its own `init` and a `result` with `result_index: 1`.

### The end of a turn

- A turn that the process survives ends with exactly one `result`. It carries `subtype`, `is_error`, `terminal_reason`, `stop_reason`, `num_turns`, `result_index`, `total_cost_usd`, `usage` and `duration_ms`. A success also has the final text in `result`, equal to the last text block.

### Subagents

- The `Agent` tool runs in the background unless its input has `run_in_background: false`.
- Every line about a subagent has `parent_tool_use_id`, the id of the `Agent` call that started it. On all other lines that field is null or missing. Its permission requests don't have the field, and carry `agent_id` instead.
- A subagent's blocks come as whole `assistant` lines. None of them streamed.
- With one that the agent waited for, its prompt came as a `user` line, its calls came, and its text did not. The text is in the result of the `Agent` call.

### Work in the background

- `system` `background_tasks_changed` lists everything that runs, each time something starts or ends. The list is empty when nothing does. `task_started` follows and says in `tool_use_id` which call started it. A subagent that the agent waits for has a `task_started` with `is_backgrounded: false`, and is not in the list.
- The call that started it gets a result at once. For a subagent, `tool_use_result.isAsync` is true and the text is addressed to the model.
- When it ends, `task_notification` has `tool_use_id`, a `status` and a `summary`. The status was `completed`, `failed` or `stopped`. The summary of a subagent that completed is its last text.
- The `result` of the main turn comes while the rest goes on. A permission request that a subagent has open stays open: there is no `control_cancel_request`, and an answer sent later works.
- After the end of a background task the CLI starts a turn by itself. Its `init` differs in nothing from that of a prompted turn. Its `result` has `origin: {"kind": "task-notification"}`, and the `result` of a prompted turn has no `origin`.
- So a host that writes a prompt just before such an `init` can't tell which turn began. In `background-prompt.jsonl` the prompt's own turn is the one after.
- An `interrupt` in such a turn ends it, and its `result` still has the `origin`.
- An `interrupt` with no turn open ends every subagent. The requests they had open are withdrawn, `control_response` follows, and there is no `result` and no turn after it. Commands go on.
- `{"subtype": "stop_task", "task_id": "<from the list>"}` ends one task. For a command that was all. A subagent that was ended this way made the CLI start a turn, in a test that is not recorded here.

### When the service refuses

- The turn ends with a `result` of `subtype: "success"`, `is_error: true` and `terminal_reason: "api_error"`. It has no `errors`. The reason is in `result`, in words for the user.
- The same words come first as an `assistant` line with `is_api_error_message: true`. No `stream_event` precedes it. It is not a reply.
- `api_error_status` holds the HTTP status and `api_error_type` the kind of error. `api_error` was `usage_limit_reached` for the limit and `no_credential` without a sign-in, where no request was made and the status is null.
- A `rate_limit_event` precedes the refusal at a limit. `resetsAt` is in seconds since 1970. The words of the `result` name the same time in the time zone of the machine.
- Without a sign-in the words are "Not logged in · Please run /login". That command exists only in the CLI's own terminal view.
- The process stays alive and exits with 1 after stdin closes.
- `system` `ui_invalidate` starts each of these files. It carries nothing about the session.
- Before each new try the CLI writes `system` `api_retry` with `attempt`, `max_retries` (10), `retry_delay_ms`, `error_status` and `error`. For a status of 529 the `error` was `overloaded`. In tests that are not recorded here, a 401 gave `authentication_failed` and all ten tries took over three minutes, and a service that can't be reached gave `unknown` with a null status. Nothing else is written while the CLI waits.

## What this means for globe's model

Four things are separate and need separate state:

- **The session**, named by `session_id`. It outlives a process.
- **The process**, which can exit or be killed at any moment, with or without a `result`.
- **The turn**, which ends in success, in an error, in an interrupt, or with no `result` at all.
- **Open requests to the user**, which the host answers or the CLI withdraws.

## What these recordings do not cover

- Tools that run in parallel, a subagent that starts another one, and a subagent that is given more work after it ended.
- MCP tools, images, file attachments, hooks, and context compaction.
- What the real service sends with an error or at a limit, a warning before a limit, and a crash.
- A request to the host that is never answered and never interrupted.
- Several requests open at once, and a late answer to a withdrawn request.
- Changing the model in the middle of a session, or a mode other than `acceptEdits`.
- A model with long visible thinking, or a reply longer than a few hundred characters.
- Any model but `haiku`, and a session started with the user's normal settings.

## Risks

- `--permission-prompt-tool stdio` has no entry of its own in `claude --help`, which mentions the flag only under `--permission-prompts`. It worked on this version.
- The `control_request`, `control_response` and `control_cancel_request` lines are the channel Anthropic's Agent SDK uses to drive the CLI. The supported way to use that channel is the SDK, which exists for TypeScript and Python and not for Rust. globe speaks it directly, so a CLI update can break globe.
- Keep the wire types in one module, ignore what is unknown, and re-record after each CLI update and read the diff.

An independent review on 2026-12-20 reported that the prompt line, the allow and deny decisions, and interrupt are described in Anthropic's Agent SDK documentation, and that the exact request and response lines match the SDK's Python source. Those references were not rechecked when this file was written.

## Scrubbing

These files are committed, so the recorder removes what is personal before writing, and then refuses to write if a home path, an email address or a token prefix is left anywhere, including in text joined across stream chunks.

- Sessions run in `/tmp/globe-fixture/<scenario>`, so no path names a user. Paths are left as recorded, because a streamed tool call can split a path across chunks.
- Every UUID, message id, request id and tool id is renumbered in order of appearance. Equal ids stay equal within a scenario, including across the two resume files.
- Every timestamp is moved so the scenario starts at 2026-01-01T00:00:00Z. Gaps between timestamps are kept.
- In `init`, the lists `plugins`, `skills`, `slash_commands` and `terminal_slash_commands` are emptied, and `messaging_socket_path` is replaced.
- In the answers in `models.jsonl`, only `models`, `applied.model` and `applied.effort` are kept. The originals also hold the account and its settings.
- In `rate_limit_event`, `rate_limit_info` keeps only `status`, `rateLimitType` and `unifiedWindows` with made-up figures. The answer to `get_usage` keeps only its limits, with made-up figures too. Without an account it is kept whole, because its figures are made up.
- The ids of background tasks and their runs are renumbered too, and their times in milliseconds are moved. The user's number in the path of a task's output is 0.
- A thinking block's `signature` holds the model's thinking in encrypted form. It is replaced with the word `scrubbed`.
- In `result`, `credential_expires_at` is replaced with a fixed date.

Token counts and the cost of each turn are left as recorded. They describe these tiny sessions, not the account.
