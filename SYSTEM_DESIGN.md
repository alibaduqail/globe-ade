# System design: Globe

> **Status:** Living doc · **Owners:** the repository owner makes decisions. Agents keep the file current.
>
> Grounded in *Designing Data-Intensive Applications*, 2nd ed. (Kleppmann & Riccomini). `[Ch N]` points to the chapter to read when a section feels hard.

This is the architecture document for Globe. Every design choice lives here or is linked from here.

Globe is a local, single-user desktop app. Other devices of the same user reach it through a listener or through a small relay that can't read what it passes on (§13), so the template's questions about replication, sharding and request throughput mostly don't apply. The scaling questions that do apply are local. How many agents can run at once? How many threads and projects does one person keep? How large does one transcript grow?

When two goals conflict, use this order: agents and their work survive a crash, then the window stays responsive, then memory stays low, then new features.

This file does not cover terminals, Run commands or split views.

[Remote access and mobile clients](docs/remote-mobile-design.md) is a proposal for extending this design to iOS and Android. Its choices remain open until recorded here. These parts are built: phone access, with the phone app in `mobile/` (§13.1, D23 to D25), the agent host (§4.4, D38 and D39), and Globe Connect, which finds a person's devices for each other after one sign-in (§13.2, D59 to D61 and D66). So is the message board, with iPhone alerts and desktop setup for cloud assistants (§4.5, D62 to D65).

Most sections separate what the code does today, marked **Now**, from the planned design, marked **Target**. A target item stays a proposal until the decision log in §15 marks it accepted.

---

## How to use this file

- Read this file before you change thread storage, the agent runtime, the session model, the message board, worktrees, imports, or anything that runs off the UI thread.
- [CLAUDE.md](CLAUDE.md) holds the code rules and the tests that enforce them. This file holds the data model, the failure modes and the scaling plan. If the two disagree, fix the wrong one in the same change.
- Add a line to the decision log in §15 for every real choice. Don't delete old entries. Add a new entry that supersedes the old one.
- A section marked N/A keeps its one-line reason, because it shows that someone asked the question.

### Instructions for AI coding agents

- Read this file before you write code that touches `crates/globe-engine`, `crates/globe-host`, `globe_core::runtime`, `globe_core::session`, `globe_core::git` or `crates/globe/src/migration.rs`.
- Follow the choices here. Do not add a database, a new on-disk format, an async runtime or a new process model without a new decision log entry, and flag the change to the owner.
- Keep this file current. If your change makes a line here wrong, update the line in the same change.
- Respect the invariants in §5.4 and the concurrency rules in §9. If a task conflicts with them, stop and ask.
- Never change an on-disk format so that existing files fail to load. Follow §7.2.
- Treat a crash as data loss. Code that runs agents or writes files returns an error instead of panicking (§4.4).
- Back every scaling claim with a measurement that names the machine, the input and the run count, as §3 does.

---

## 1. Overview  `[Ch 1]`

**One-liner:** Globe is a native desktop app, written in Rust with GPUI, that runs and supervises Claude Code and Codex agents on a developer's own projects.

**Mission:** Give one developer a fast, calm place to run several coding agents at once. Each project gets its own space. Each Git thread gets its own worktree. The developer reviews what an agent changed before it lands.

**Goals**
- Keep agents and their work alive when Globe crashes. This goal comes first.
- Run several agents at once across several projects, and keep every transcript responsive while agents stream.
- Keep each thread's code changes in its own Git worktree, and let the user review them before a commit, merge or push.
- Never lose an acknowledged prompt or a streamed reply when a chat, space or window closes.
- Drive the existing agent CLIs through one agent-neutral session model, so that a new provider needs only a new adapter.
- Give each project a main agent that hands out the work and reports to the user, and a built-in message board where all agents and the user write.
- Keep Globe's own memory small, so that a machine's memory goes to the agents.
- Hold 60 displayed frames per second while agents stream.

**Non-goals**
- No agent loop of its own. Globe drives the Claude Code and Codex CLIs.
- No threads, code or settings in a cloud. Globe keeps its state on the machine where the agents run, and works without an account. Globe Connect is off until the user signs in, and its relay keeps only the list of the user's devices. The agents call their own model services.
- No multi-user or shared workspaces. The message board connects one user's agents. It is not a team chat between people.
- No security sandbox. A worktree separates changes. It does not contain a hostile agent.
- No copy of Arc's branding or exact visuals.

**Context diagram.** §4.4 has more on the two processes.

```
                  +----------------------- globe, the window ----------------------------+
[User] --input--> | UI thread (GPUI): Shell > Space > Chat > Live transcript view        |
                  |        | asks                  ^ told what changed                    |
                  |        v                       |                                      |
                  | Engine: a copy of every thread                                        |
                  | Background executor ------------------ git CLI --> [Project repo and worktrees]
                  |                     ------------------ ignore, notify -> [Project files]
                  |                     ------------------ sqlite3, read-only -> [T3, Claude Code, Codex state]
                  +--------|-----------------------^--------------------------------------+
                           v actions   Unix socket | events
                  +----------------------- globe host, no UI -----------------------------+
                  | Engine: every thread, each behind its own lock                        |
                  |        ^ updates, bounded at 1,024, one reader thread per agent       |
                  |        |                                                              |
                  | Runtime worker, one per live agent --- stdio ----> [claude CLI] ---------> Anthropic API
                  |                                        stdio ----> [codex app-server] ---> OpenAI API
                  | Archive worker, one per app ---------- files ----> [Data dir]         |
                  | Checkouts of threads ----------------- git CLI --> [worktrees]        |
                  | Phone listener on 127.0.0.1 <--------- tailscale serve <--- [Phones]  |
                  +-----------------------------------------------------------------------+
```

The data dir is `dirs::config_dir()` joined with `Globe ADE`. On macOS that is `~/Library/Application Support/Globe ADE`. On Linux it is `~/.config/Globe ADE`. It holds `spaces.json`, `threads/`, `worktrees/`, `phone/`, and `running/` and `host/` for the processes.

---

## 2. Requirements  `[Ch 2]`

### 2.1 Functional requirements

| # | As a… | I can… | Priority | Code |
|---|-------|--------|----------|------|
| F1 | developer | add a project folder as a space with a name, symbol, theme and default model | Must | `spaces.rs`, `shell/profile.rs` |
| F2 | developer | start a thread, pick a provider and model, send prompts and watch the reply stream | Must | `chat.rs`, `thread.rs`, `live.rs`, `globe_core::runtime` |
| F3 | developer | answer a permission request or a question, or press **Stop** | Must | `chat/requests.rs`, `thread/requests.rs`, `Session::apply` |
| F4 | developer | run a thread in its own Git worktree, review its changes, then stage, commit, merge or push | Must | `globe_core::git`, `review.rs` |
| F5 | developer | quit, or close a space, and find every thread, prompt and partial reply when I reopen it | Must | `archive.rs`, `history.rs`, `Space::shutdown` |
| F6 | developer | switch providers in a thread and pass context through an explicit, editable handoff | Should | `history::Source`, `model_picker.rs` |
| F7 | developer | pin, rename and settle threads, and find unsent new threads at the top of the sidebar | Should | `chat.rs`, `thread.rs`, `shell/threads.rs` |
| F8 | developer | see a map of how a project's files reference each other | Should | `index.rs`, `graph.rs` |
| F9 | developer | import chats and projects from T3 Code, Claude Code and Codex without overwriting my local copies | Should | `migration.rs`, `discovery.rs` |
| F10 | developer | delete a thread and its worktree | Should | Target only, see §13 |
| F11 | developer | search what was said across all threads | Could | `shell/recall.rs`, `live/find.rs` |
| F12 | developer | tell one main agent for each project what I want, choose its model and those of its sub-agents, and follow all of it in Main Chat | Must | Built, see §4.5 |
| F13 | agent | take a task from the main agent, post on the board, and reach the user by name | Must | Built, see §4.5 |
| F14 | developer | get an alert on my phone when an agent needs me, or for every status update, and answer it there | Must | Built for iPhone, see §4.5. Not yet tried with Apple’s push service |
| F15 | developer | give a seat to an assistant that runs on its maker's servers | Should | Built for ChatGPT dots and Grok Bot, see §4.5 |

### 2.2 Nonfunctional requirements

The scale target is about 10 times a heavy user today: 1,500 threads, 5 GB of transcripts, 50 spaces, a largest thread of 50 MB and 10 agents running at once. §3 shows where these numbers come from.

| Quality | Target | Now |
|---|---|---|
| **Crash safety** | A window crash stops no agent and loses no event. A crash of the agent host loses at most 2 s of the text the host received. The next host ends leftover agents before any thread resumes. | Met, and tested with fake agents (§4.4). A crash of the host still interrupts every turn, and the next host ends the agents it left before any thread loads. |
| **Memory** | Globe's own processes stay under 300 MB with 10 agents running. An idle agent holds no process. | One GPUI experiment used 70 MiB for one stream. The finished app is unmeasured. |
| **Frame rate** | 60 displayed frames per second on a 60 Hz display while the visible chat streams 1,000 chunks per second and up to 10 other agents stream | The GPUI experiments measured 60 displayed frames per second at 1,000 and 10,000 chunks per second for one stream (2026-12-19, M2 MacBook Air, one run each). Several streams at once are untested. |
| **UI thread work per save** | Under 1 ms, whatever the thread length | A save shares the turns with the archive worker instead of copying them. It takes 0.02 ms of UI thread time for a 38 MB thread (§3). |
| **Startup to a usable sidebar** | Under 500 ms, whatever the total transcript size | A space reads only the `meta.json` of its threads, 15 to 44 ms for 320 real ones. Starting the window adds a few hundred ms (§3). |
| **Open a thread** | p95 under 300 ms for a 50 MB thread | Read when it is first shown. Opening a 38 MB thread then takes 58 to 62 ms of UI thread time (Apple M2, release build, three runs on 2026-12-25 while the machine was busy). |
| **Durability** | No loss of acknowledged prompts or finished turns. At most 2 s of streamed text lost on a crash or power loss. | Partly met. A window crash loses nothing. For a crash of the host, a save is asked for 1.5 s after the first unsaved text, also when the agent then goes quiet, and adds only what is new. A checkpoint (prompt queued or sent, turn started, request opened, turn finished, process exited) queues a save at once. A save waits only behind other archive jobs, which are file work. Text that an agent writes after the host crashes never reaches Globe's transcript. |
| **Disk writes while streaming** | Proportional to the bytes streamed | Met. A save appends the new events (§3). |
| **Concurrent agents** | 10 running at once without UI slowdown. An idle agent holds no process. | A chat keeps its CLI process until the process exits, the chat is settled, or the host ends. There is no limit. |
| **Availability** | Globe works offline, except for the agents' own model calls. | Met. |
| **Maintainability** | One developer and agents maintain it. Every code rule has a test in CI. `globe-core` builds and tests without GPUI. | Met. See the code rules in CLAUDE.md. |
| **Security and privacy** | Single user. Transcripts stay local. Agent output and repository content are untrusted. | Transcripts are unencrypted. See §13. |

---

## 3. Back-of-envelope estimates  `[Ch 2]`

Globe has no usage data yet. When these numbers were taken, on 2026-12-21, there were no Globe threads to measure. The estimates below use one developer's Claude Code transcripts as a stand-in for a heavy user, plus a benchmark of Globe's own snapshot code.

| Quantity | Estimate | Working |
|---|---|---|
| Threads per heavy user | about 130 now, 1,500 at the target | 134 Claude Code sessions from one developer, counted on 2026-12-21. |
| Transcript size per thread | p50 0.9 MB, p90 5.1 MB, p99 36 MB, max 46 MB | File sizes of the same 134 sessions. These are raw CLI logs, which repeat envelope fields on every line. Globe's snapshot stores less per message, so treat these sizes as upper bounds. |
| Total transcript bytes | about 410 MB now, 5 GB at the target | Sum of the same 134 files. |
| Snapshot cost, 38 MB thread | serialize 37 ms, write and fsync 24 to 32 ms, parse 39 ms | Measured on an Apple M3 Pro with a release build, median of 7 runs, in two runs. The benchmark built a `Session` with `Session::import_exchange` and timed `serde_json::to_vec`, a write with `sync_all`, and `serde_json::from_slice`. The session held text only. Real sessions hold many small JSON values for tool input, so real parse costs are higher. |
| Snapshot cost, 5 MB thread | serialize 5 ms, write and fsync 8 to 10 ms, parse 5 ms | Same benchmark. |
| UI thread work per save, 38 MB thread | 0.02 ms, down from 3.6 ms when each save cloned the text | Thread CPU time of `Thread::save` on an Apple M2 with a release build, median of 5 saves, middle of 3 runs, on 2026-12-22. The thread had 600 turns of text. |
| Disk writes while one large thread streams | the new text and about 60 bytes per chunk, with a new snapshot each time the log outgrows the last one | Before the log, every save rewrote the transcript: about 19 MB/s for a 38 MB thread. |
| Archive worker load | 1.2 ms of CPU time per save of a 38 MB thread, down from 42 to 49 ms | Median of 5 saves of one new prompt on an Apple M2 with a release build, in two alternating runs of each build on 2026-12-24, while the machine did other work. The save took 10 to 12 ms from asking to done, down from 66 to 81 ms, and most of that is the sync. |
| Listing threads at startup | 15 to 44 ms for 320 real threads in 28 projects | Reads only `meta.json`. Measured on an Apple M2 with the test profile, two runs on 2026-12-25. Reading every transcript, as before, takes at least 5 s and 5 GB at the target scale. |
| Memory per agent process | 160 to 200 MB resident | Two `claude` processes on one Mac, sampled once with `ps` on 2026-12-21. This is a sample, not a profile. |
| Ten idle agents | about 2 GB resident | 10 times 200 MB. Inferred. |
| Memory of an agent host with no UI | 1.6 MiB with no agents, 4.6 MiB with 10, 12.4 MiB with 50 | Measured on an Apple M3 Pro with a release build, one run each. The test process used `globe_core::runtime` to supervise fake agents that only sleep. It held no transcripts, so a real host uses more. |
| Message board | about 200 KB per day, 73 MB per year | 10 agents, 20 posts each per day, 1 KB per post. Assumed, not measured. |
| Worktree disk | one full working copy per Git thread, plus any build output the agent creates | `git::create` adds worktrees. No code removes them. |
| Project graph | at most 320 files drawn, from a list of up to 100,000 | Constants in `index.rs` and `files.rs`. The graph shares the list with Files, `@` and the command bar (D35). |
| Stream rate | 10,000 chunks per second at peak | The GPUI experiment. The UI applies updates in batches of up to 2,048. |

**Verdict:** One machine is enough at the target scale. The limits come from the storage design and the process lifecycle, not from hardware.

1. A save adds only what is new (§4.3, item 2). Before that, its cost grew with thread length.
2. A list reads no transcript (§4.3, item 1). Before that, startup parsed all of them and kept them in memory. An opened one still stays in memory.
3. Globe never reclaims agent processes or worktrees.

§4.3 removes the last one too, without a database or a new dependency.

**Where the memory goes.** Rust keeps Globe's own share small. It does not change the agents' share, because each agent is a separate CLI process that Globe doesn't write. With 10 agents, the CLIs use about 2 GB and Globe uses a small fraction of that. Ending idle agents (§4.3, item 3) saves more memory than any change to Globe's own code.

---

## 4. Architecture  `[Ch 1]`

### 4.1 Components

| Component | Responsibility | Tech | Why this |
|---|---|---|---|
| UI shell | Window, spaces, sidebar, settings, model picker, project graph view. **Phone access** in settings turns the listener on, shows the pairing code and removes phones (`shell/phone.rs`). | GPUI 0.3.0 and gpui-component 1.0.0, crate `globe` | GPUI held 60 frames per second where Tauri fell to between 30 and 52 (D2). |
| Transcript view | Turns a `Session` into bounded, virtualized blocks. Applies stream updates at most once per frame. A row can hold up to 256 lines or 12 KB while a table or list has no place to be cut. | `live.rs`, `live/chunks.rs` | In the Tauri prototype, re-rendering a whole growing message per chunk cost 25 times more. |
| Scroll motion | Lets the rows on screen trail the scroll on springs, and draws the map of the conversation beside them. | `flow.rs`, `live/drift.rs` | The list lays out its rows before it places the first one, so the motion uses the sizes of the same frame (D21). |
| Waiting globe | Shows the files that the agent opens on a small copy of the project graph, then lets the words of the reply sharpen. It draws once a second while another app is in front. | `live/reveal.rs`, `graph/small.rs` | It paints over the transcript, which lays out and owns the text as before (D22). |
| Session model | Agent-neutral reducer over `Event`s. Numbers each event with `Seq` and derives the status. | `globe_core::session` | State changes in one place, independent of the provider, and tests run without GPUI. |
| Provider adapters | Translate CLI messages into `Event`s, and `Command`s into CLI messages | `globe_core::claude` for stream JSON, `globe_core::runtime::codex` for app-server JSON-RPC | Wire formats stay behind one boundary. Recorded fixtures are the ground truth. |
| Agent runtime | One OS thread and one child process group per live agent. Orders writes and reads, and enforces **Stop**. | `globe_core::runtime` | A process monitor runs apart from the message queue, so **Stop** works even when output is blocked. |
| Engine | Owns every thread, the model lists and the list of spaces, and is the only one that asks for a thread to be saved. Applies agent output on its own threads. Serves the window and, through the same types, other clients: watches, and changes that carry an id. A window can also hold copies of the threads of an engine in another process, through the link (§4.4). | crate `globe-engine`, `engine.rs` | A busy window holds up no agent, and two clients can't save over each other. |
| Phone listener | The network edge for a phone: a WebSocket server on 127.0.0.1, pairing and the list of paired phones. Speaks `globe-protocol` and decides nothing about threads. Nothing listens until the user turns **Phone access** on. | crate `globe-remote` | One thread accepts and each connection has its own, so a slow phone holds up only itself. `async-tungstenite` on `async-io` adds no async runtime. |
| Tailscale publisher | Has `tailscale serve` bring phones to the listener, and takes that down again (§13.1) | The `tailscale` program, in `globe_remote::Tailscale` | Tailscale carries and encrypts the way, so Globe manages no certificate and runs no server on the internet (D24, D25). |
| Globe Connect | Keeps this device's keys and its checked copy of the device list, joins, and carries sealed channels over the relay (§13.2) | crate `globe-connect`, run by the host in `globe_host::connect` | The keys and the list decide who gets in. The relay only carries. |
| Other computers | One engine for each of the user's other computers. It holds copies of the threads there and speaks the remote protocol, as the phone does. Their spaces are in the window's own list. | crate `globe-client`, `engine/far.rs`, `shell/elsewhere.rs` | The window draws them with the code it has, and the agents, threads and folders stay where they are (D60). See [docs/other-computers.md](docs/other-computers.md). |
| Relay | Finds the devices of one account for each other and passes sealed bytes between them. Keeps the device list and nothing about threads. | A Cloudflare Worker with Durable Objects, in `relay/` | Nothing to look after, and it sleeps while nobody uses it (D52). |
| Always-on server | The host without a window, for a Linux machine that never sleeps | crate `globe-server` | Agents go on while every laptop is closed (D61). See [docs/server.md](docs/server.md). |
| Archive worker | One thread in the host that loads and saves thread records, in FIFO order. The window has one that only reads. | `archive.rs`, `history.rs` | File work stays off the UI thread. A checkout has a thread of its own, because it can take minutes. One writer means saves never race each other. |
| Primary store, the system of record | Thread records, the project list and preferences | JSON files in the data dir | No dependency, readable by people, atomic replace. |
| Git | One worktree per thread, plus changes, commit, merge and push | The `git` CLI with no prompts and a process-group kill, in `globe_core::git`. It has 90 s, or an hour and a **Stop** for a checkout, commit, merge and push. | Uses the user's own Git configuration and credentials. |
| Derived data | File list, project graph, sidebar list, transcript blocks | `files/folder.rs` holds one list for each folder, with a `notify` watcher that runs only while a view draws it. `index.rs` makes the graph. All in memory. | Globe can rebuild each one from files and sessions at any time. |
| Imports | Read other apps' history once, when the user asks | `/usr/bin/sqlite3` in read-only mode, and JSON lines, in `migration.rs` | A one-time read doesn't justify an SQLite dependency (D8). |
| Programs | Finds the CLIs, Git and the user's tools, and builds the PATH for all of them | `globe_core::login_shell` | An app opened from the Dock starts with a short PATH (D32). |
| External services | Claude Code CLI, Codex CLI, their model APIs and their accounts | Child processes | Globe has no agent loop of its own (D3). Its own sign-in finds devices (D59). |
| Agent host | Runs the agents, writes every thread file, runs phone access and Globe Connect, keeps the message boards, and notifies while no window is open. Has no UI. | The same `globe` binary, started as `globe host`, crate `globe-host` | A crash in the window can't reach it (§4.4). |
| Message board, without its screens | One main agent, its tasks and all posts of a project | An append-only log in the host, and MCP tools for the agents | Works the same for Claude Code and Codex (§4.5). |

### 4.2 Key questions

- **System of record vs derived data.** Three systems of record each own different facts.
  - Globe's data dir owns what the user saw and chose: transcripts as displayed, titles, pins, which threads are settled, unsent text, model choices, the worktree for each thread and the project list.
  - The provider owns the agent's own context. Globe stores only the provider's session id in `Source.session` and resumes with it. If the provider has lost that session, Globe keeps the old id and does not start a fresh session on its own. With Claude the turn fails, as the fixture `resume-missing.jsonl` shows. With Codex no turn starts (§8). A failed resume says so and offers **Start fresh**, which clears the id (§8). After that, the user can pass context with the explicit handoff.
  - Git owns the code. Globe never copies file contents into its store.

  The project graph, the transcript blocks in `Live` and the sidebar list are derived. A future search index would be derived too. Globe must be able to rebuild each of them from the systems of record.
- **Operational vs analytical.** Operational only. Each `Session` counts its own diagnostics. Globe has no analytics or telemetry.
- **Cloud services vs self-hosted.** Local only, by design. See the non-goals.
- **Monolith vs services.** One binary. `globe-core`, `globe-engine` and `globe-remote` have no GPUI and no UI. `globe-engine` holds every thread, its rules and the engine that owns them. `globe-remote` lets a phone reach the engine. `globe` is the app. The binary runs as two processes, a window and an agent host. The reason for the split is crash isolation, not scale.

### 4.3 Target architecture for scale

Four changes remove the limits from §3. §4.4 moved the agents and the archive worker out of the window's process. Each change ships on its own and ends with a test that proves it.

1. **Thread store v2: metadata apart from the transcript, and transcripts loaded on open. Built.** Each thread has a folder. A small `meta.json` holds the title, whether it is settled, pin, draft, queue, model, effort, permissions, sources, worktree, origin and `updated_ms`, with an outline of the transcript: how many turns it has and how the last one ended. A list reads only the `meta.json` files, so its cost doesn't depend on how long the transcripts are. `Record::outline` stands in for the transcript until it is read, and a save of such a record writes only `meta.json`.
   - A chat reads its transcript when it is first shown. The thread on screen at launch comes with its transcript, so that the first frame shows it.
   - The transcript is read on a thread of its own, because the archive worker may be busy. Reading changes nothing on disk, so it needs no turn.
   - A prompt to a thread that isn't open yet, as from a phone, waits in `Preparation::Opening` until it is.
   - If a transcript can't be read, the thread shows why, takes no prompt and is never saved over.
   - Transcripts stay in memory once read. Unload them only after a measurement shows memory pressure.
2. **Append-only event log with compaction. Built.** `Session` folds numbered events (§5.1), so Globe stores the events and not only the result. The thread keeps the events since its last save and sends them to the archive worker with a cheap copy of its record. The worker adds them to `events.jsonl`, one `{"seq": n, "event": ...}` object per line. When the log would grow longer than the snapshot, and longer than 64 KiB, the worker writes a new `snapshot.json` from the record instead and ends the log. Load reads the snapshot and replays each event whose `seq` is at or above the snapshot's next sequence number, so every crash point converges (§8).
   - One row per event, and rows are never merged. `Session::apply` numbers each event it applies, so a merged row would leave `next_seq` too low, and a crash before the log ends would then replay text twice (§8).
   - A save falls back to a whole snapshot whenever the log can't be continued: after a failed save, after a log that couldn't be read in full, when a file is not as long as Globe left it, and when the events it was given don't follow the last one on disk. So a missed event costs one large write and never a wrong transcript.
   - `meta.json` is ready before the transcript changes and put in place after it, so only a rename comes between a turn and what goes with it, such as the queue it left. Streamed text doesn't change it, so those saves write only the log.
   - Streamed text waits 1.5 s before its save is asked for, and a checkpoint is saved at once.
   - Each row adds about 60 bytes to its chunk of text. Snapshots add at most about twice the log's bytes.
   - A checkout runs on a thread of its own, so a slow one delays no save.
3. **Agent process lifecycle.** End an agent's CLI process after 10 minutes idle, when the session status is `Idle` and no request is open. The next prompt resumes the provider session with the saved id, the same way `Record::resume` resumes after a restart. Show the count of running agents in the sidebar. Add a hard limit only if 10 running agents measurably slow the UI.
4. **Worktree lifecycle.** Add a **Remove checkout** action for settled or merged threads. It runs `git worktree remove`, which refuses a dirty tree, then `git worktree prune`. Never remove a worktree that has unmerged commits or uncommitted changes without the user's confirmation. Git alone doesn't keep that promise. `git worktree remove` deletes ignored files, such as a `.env` or a local database, and commits that are on no branch, both without a word. `git branch -d` deletes a branch that was only pushed, and refuses one that was squash-merged. So the action must check for itself first, name what is nowhere else and leave alone a folder that Globe didn't make. Nothing is removed by itself, on settling or on a timer. The data dir lock is built: the agent host holds it (§4.4).

Not planned: a database, an async runtime or a plugin system for providers. §6 names the condition that would justify SQLite.

```
Engine, in the host                       Archive worker, in the host            Data dir
Thread.record_event -> Session::apply -> Seq
   | events since the last flush ------> Append(thread, events) ------------> threads/v2/<project>/<thread>/events.jsonl
   | metadata changes ------------------> Meta(thread, meta) ----------------> .../meta.json      atomic replace
   |                                      Compact(thread), log > snapshot ---> .../snapshot.json  atomic replace, then truncate the log
Sidebar <------------------------------- List(project): meta.json files only
Opened chat <--------------------------- Load(thread): snapshot.json, then replay events.jsonl
```

### 4.4 Crash safety

No design can promise that an app never crashes. This one makes crashes rare, and makes sure that a crash of the window costs no agent work.

**Why two processes.** In GPUI 0.3.0 for macOS, the callbacks that draw the window and handle input are `extern "C"` functions, such as `display_layer`, `step` and `handle_view_event`. A Rust panic inside one of them aborts the whole process. While the window and the agents shared one, a drawing bug took down every agent's supervisor at once.

Three tests on 2026-12-21 started a real Claude agent through `globe_core::runtime`, then aborted the process that ran it in the middle of a turn. The CLI was version 2.1.354.

| The agent's task | How long the agent ran after the crash | What happened |
|---|---|---|
| Write a long reply | 17.9 s | It finished the reply. The full text is in Claude's own log and not in Globe's. |
| Create a file | 6.4 s | The permission request failed with "Stream closed". No file was written. |
| Run shell commands | 6.7 s | Two commands that need no permission ran after the crash. The commands that need it failed. |

So a crash of what runs the agents cuts off all of them, and each one goes on without supervision until its turn ends or the next host starts. Codex was not tested this way.

**What the next host does.** The process that runs the agents keeps a file in `running/` in the data dir and holds an advisory lock on it. The file lists the process id and start time of each agent. The system drops the lock however the process ends, and a stop in good order deletes the file. So a file without a lock belongs to a host that crashed, or to a Globe from before the host. `Worker::start` ends each agent on it that is still the same process, with its process group, before it reads any thread. The agents of a process that still runs are left alone. Three gaps remain:
- An agent that started in the last few milliseconds before the crash may not be listed.
- If the agent has ended by itself, what it left running in the background goes on, because nothing proves any more that the group is ours.
- Terminals and Run commands are not listed. They belong to the window and end with it.

A signal that asks a process to end, such as `kill` or a logout, ends it in good order. The window closes as its close button does, and leaves the host to its rules below. The host saves, stops its agents and ends. A second signal ends either at once.

**Two processes from one binary.**

```
globe (window)                  <data>/host/globe.sock              globe host <data>
copies of threads  <---- events, state, phone status ----  Engine -> one thread per agent -> [claude] [codex]
                   ----- actions, pictures, spaces ----->  archive -> threads/v2/
lock window.lock                                           lock <data>/lock, host.log, running/<id>.agents
                                                           phone listener on 127.0.0.1 <- tailscale serve <- phones
```

- **The host owns everything that must survive.** It runs the agents, writes the thread files, and keeps open permission requests. The board will live there too. The window only displays state and sends commands.
- **The window can crash and come back.** The host keeps running. The reopened window lists the threads from their files itself, so its first frame waits for nobody. It says which transcripts it has and how many events each holds, and the host sends whole each one that differs. A pending permission request is still there to answer. Unsent text is lost only if it was typed in the last second.
- **An agent never waits for the window.** The host applies each event whether or not the window reads it. If the window falls behind or stops reading, the host drops the connection, and the window links again and catches up.
- **The host is small on purpose.** It has no GPUI, no graphics driver and no unsafe code of its own. Each agent runs on its own thread, so a panic in one adapter ends only that agent, and the host records `ProcessExited` for it.
- **If the host crashes, the next host cleans up before anything resumes.** It ends the agents on the list, as above. Only then can a thread resume. Nothing supervises an agent between the crash and the next host start. In that gap an agent can keep running commands that need no permission, as the tests above show, and Globe records none of it. The window reloads its open threads from the log, because it may have shown text that the old host never saved. Interrupted threads say **Cut off**, and the next prompt resumes them. Agents don't restart on their own, because a repeated step can cost money or repeat an action.
- **Quit still means stop.** When the user quits with an agent at work, phone access on or Globe Connect on, Globe asks first, then stops the agents and the host. The question also offers to close only the window, which is what the close button does. The work then goes on.
- **A bad thread can't cause a crash loop.** After a window or a host that didn't end in good order, Globe opens without the last thread and says in the sidebar what stopped.

**How they talk.** The window starts `globe host` (crate `globe-host`) and links to it. `Engine::serve` serves one window over any Unix stream. `Engine::linked` makes a window's engine, whose threads are copies, and `Engine::connect` links it. The window's code uses the same `Engine` and `ThreadHandle` either way.

- **Transcripts on demand:** a copy holds only the outline of a transcript until its chat is shown or something happens in the thread. The host then reads it, once, and sends it whole. The thread on screen at launch is the exception: the window reads that one itself.
- **Down:** for each thread the window holds, the session events in order, then what else changed: the record's other fields, and the state that no file holds. A copy applies events through `Session::apply`, as the original does.
- **Up:** each change as an `Action`. One whose result the caller reads waits for the answer, at most 2 s, and what it changed is in the copy by then. One the copy can answer itself, such as a draft, changes the copy at once and doesn't wait, and what the engine said before it read the change doesn't undo it. A round trip took 25 µs at the median in a debug build.
- **The host itself:** what a window asks of it, and what it says, are `globe_host::Ask` and `Say`. Phone access and notifications go that way. Each window says as it links whether the user wants to be told once it is gone, and whether the computer may go to sleep while agents work. `globe_host::awake` holds it with a program of the system (D51).
- **Pictures:** the window makes a picture ready and hands the file over, and the host saves it in the thread's folder. A file name that leads anywhere else is refused.
- **One build.** The first lines compare a build id that the caller passes. A different one is refused by name, so the format needs no compatibility rules.
- **Limits:** each line has a size limit for its kind, and the queue to the window holds 4,096 lines. A damaged line ends the link and nothing else.
- **A lost link:** the engine lets go of what only a window holds, and agents, queues and open requests stay. The copies stay on screen, refuse changes and say why. After a restart of the engine, each thread that had events from the old one is replaced whole.
- **Other clients talk to the engine that owns the threads.** A window's engine turns their changes away, so the phone listener and all Tailscale work (`globe_host::phone`) and Globe Connect (`globe_host::connect`) run in the host. One thread does that work in order, so taking the handler down comes last. The settings page shows what each reports.
- **One host per data folder.** It holds an exclusive lock on `lock`. A window holds `window.lock`, so a second one says that Globe is already open. Builds from before the host know neither lock.
- **The socket** is `host/globe.sock` with mode 0600 in a folder of mode 0700. A path too long for a Unix socket gets one in `/tmp/globe-<uid>/`, which must be a folder of this user's. Both ends refuse a peer of another user.
- **Detached.** The host makes a session of its own first thing, with no pipes to the window. So it asks the user's login shell for its PATH (D32) by itself.
- **Life.** A window that closes takes a host with it that has nothing to do. What waits for an answer or runs in the background counts as something to do. So does a thread that continues later (D47), and one that couldn't be saved, which the host tries again every 30 seconds. After a crash, or with no window, the host ends 10 minutes after the last work. With phone access or Globe Connect on it stays until the user stops it.
- **The window** shows its first frame without waiting. It starts a new host when one dies, and stops after three deaths in a minute.
- **Another build** asks the old host to end: no new prompts, running turns finish, then it exits. The new window can't answer a request there or stop a background command, so once nothing else is left, those are stopped. The sidebar says so. Queued prompts are saved and wait in a paused queue. An open window whose own program was replaced can't start a host of its build any more. It says so and asks to be opened again.

- **On a server** the host is `globe-server run`, without a window. It stays even when idle. It reads its own spaces from `spaces.json` and serves the server commands over its local socket. See [Globe on a server](docs/server.md).

**Not built:** **Resume all**. Imports are still written by the window. A tool process whose agent leader has already exited is not found by the next host.

**Rules for code in the host**
- Return an error instead of calling `unwrap`, `expect`, `panic!` or an unchecked index. Deny the matching Clippy lints in the host's modules.
- Put a limit on every queue, line, file and wait that input controls.
- Handle input from CLIs, files and agents as if it were damaged.

**How to prove it.** With fake agents:

1. Kill the window with `SIGKILL` while 10 agents stream. Every agent finishes, and the reopened window shows every event exactly once.
2. Kill the host with `SIGKILL` while 10 agents stream. After a restart, no old agent process remains when the first thread resumes, every thread loads, and each loses at most 2 s of the text the host received. This test does not claim that agents stop while the host is down.
3. Make one adapter panic. The other nine agents continue.
4. Before each release, run 10 agents for 8 hours. The window and the host stay up, and their memory stays flat.

Tests 1 to 3 run in CI, from `crates/globe-host/tests/host.rs`, along with a phone that stays connected while the window is killed, quit and close, and a record whose process id now belongs to another program. Test 4 is `scripts/soak.sh 28800`, run by hand.

### 4.5 Message board and main agent

Each space has one main agent and one message board. The user talks to the main agent. It splits the work into tasks, gives each task to a sub-agent and reports back. Everybody writes to the same board, so the user never has to open a sub-agent's thread to know what it is doing.

**Words**
- **Main agent:** the one thread of a space that can hand out tasks. It runs on the provider, model and effort that the user picked for it.
- **Seat:** a sub-agent the user defined for the space: a name, a provider, a model, an effort and permissions.
- **Label:** what an agent goes by on the screen and in alerts: its provider and the name the user gave it, like "Claude Orchestrator" or "Codex PR tester". Agents use the same words as a handle, `codex-pr-tester`. The main agent's handle is always `main`. Each post keeps the label, logo and model of the agent that wrote it, from the `took` entry of that agent's turn, so a later change of the team never signs old posts with another name.
- **Task:** one piece of work for one seat, with a state. Globe starts a thread for each task, in a worktree of its own.
- **Post:** one message on the board. It belongs to `#main-chat` or to one task. A task and its posts are what the screen calls a thread.
- **Project memory:** a text that Globe gives to every new agent process of the space.
- **Username:** the name that agents write after `@` to reach the user. The user sets it at sign-up. The host keeps it, one for the whole computer.

**Who can do what.** The host checks each call against this table, whatever an agent was told.

| | Main agent | Sub-agent | Other thread of the space | User |
|---|---|---|---|---|
| Read the board | Yes | Yes | No | Yes |
| Post | Anywhere | In its own task | No | Anywhere |
| Give, send back, finish or drop a task | Yes | No | No | Drop |
| Report a task as ready or blocked | No | Its own | No | No |
| Ask the user a question with buttons | Yes | No | No | No |
| Add a note to the project memory | Yes | No | Yes | Yes |
| Rewrite the project memory | Yes | No | No | Yes |

A sub-agent never gives work to another. It can mention one, and the other reads that when it next reads the board, but the mention starts no turn.

Sub-agents post a short opening update and share findings, plan changes, commits, pushes and pull request links in their own words. The main agent answers by name. Each task report includes its result so the user can read it in Main Chat. When the main agent continues its chat, its prompt lists the current seats and what they run on. Editing the team starts no turn.

**A task's states**

```
assigned --> working --> ready --> done
    ^           |  ^        |
    |           v  |        |
    |        blocked        |
    +------ sent back <-----+          any open state --> dropped
```

A task waits in `assigned` until the space has a free place. The user sets how many tasks run at once.

**The tools.** Each agent process loads one MCP server, `globe board <socket>`. It is a pipe: the host sends the tools that this agent may use, and runs each call.

| Tool | For | What it does |
|---|---|---|
| `board_read(task?, after?)` | Main, sub-agents | Without arguments, the open tasks and what is new since the last read. Otherwise the posts of one task. At most 20 posts. |
| `board_post(text, task?, reply?)` | Main, sub-agents | Adds a post. A reply names an existing post and appears with a short quote when an agent reads it. |
| `task_assign(seat, title, text)` | Main | Makes a task for a seat. |
| `task_review(task, verdict, text)` | Main | `done`, `send_back` or `drop`. |
| `ask_user(text, options)` | Main | Asks the user. The answer comes as the next prompt. |
| `task_report(state, text)` | Sub-agents | `ready` or `blocked`, for its own task. |
| `remember(note)` | Main, other threads | Adds a note to the project memory. |
| `memory_save(text)` | Main | Replaces the project memory. |

**When Globe starts a turn.** A turn that the board starts says so in its first line, so the transcript shows who asked.

| What happened | Who gets a prompt |
|---|---|
| The user writes in `#main-chat`, or answers a question | The main agent |
| The user writes in a task | The sub-agent that has it. The main agent reads it later. |
| The main agent gives a task, and there is room | A new thread for the seat |
| The main agent sends a task back or posts in it | The sub-agent that has it |
| A sub-agent reports `ready` or `blocked`, or mentions the main agent | The main agent |
| A sub-agent's turn ends, fails or is stopped while its task is `working` | The main agent, with a post by Globe that says so |

What arrives while the main agent works waits, and one prompt brings all of it, up to 20 posts and about 32 KB. Each prompt goes out through `Engine::start_thread` or `Engine::send_prompt`, with a change id made from the space and the number of the board entry. So a host that crashes and starts again sends no prompt twice. The last text of a turn that the user started goes to `#main-chat` by itself. A turn that the board started posts only what the agent posts.

**How the host runs it.** One thread, `boards`, owns every board. Windows and agents write to its queue, and it wakes when a thread changes. Each time, it compares what each board knows with what the threads show, so it needs no event and finds what happened before a restart. It asks the engine to carry out a step and looks for the result later, so nothing in one space delays another.
- A board opens when a window names its team. It takes no step until the threads of its space are loaded, and none while the host is being replaced.
- A step is noted only once its prompt is in a saved turn. After a crash before that, the step comes again with the same change id, and the engine says whether it went out. A thread that was made but got no prompt gets it then.
- A crash can come after a prompt's id was saved and before its turn was. Nobody knows then whether the agent read it. Nothing is sent again: the posts stay unread, and the user or the main agent is told.
- A crash within about 2 s of a chat's first prompt can lose the provider's session id. The next prompt then starts a new session, which has to read its task with `board_read`.
- The main agent takes a new model or effort with its next prompt. New permissions in the team make a new main agent, which reads the board. You can also change the permissions in the agent's own thread, and then it keeps its conversation. A sub-agent stays on its provider.
- The host stays while a step is due or a turn runs. A prompt of the board never waits in a thread's own queue.
- A space that the user removes keeps its board on disk. Its agents get no more prompts, and it goes on when the space is back.

**How independent it is.** The user says it in words: "do it all", or "check with me before you widen the scope". The main agent keeps that in the project memory. Two limits hold whatever it says:
- After a number of its own turns in a row with no word from the user, 40 unless the user changes it, the board stops starting turns and asks the user whether to go on.
- Permissions come from the seat, and only the user sets them. **Full access** never asks, and is the only choice under which an agent may merge into the project's own branch or push without asking. On **Manual** and **Auto**, an agent is told to ask first, and Claude Code gets rules that ask before `git push`, `git -C … push`, `git -c … push` and `gh pr merge`. The rules stop a mistake. They can't stop an agent that hides the command: `sh -c 'git push'` got past them.
- A Full access sub-agent may push its own branch and open a pull request when the task says to. The main agent follows its rule about asking the user before it delegates a push. The project's own branch is the main agent's responsibility.

**Project memory.** It is one Markdown file of at most 16 KB. Every agent process of the space gets it in its instructions, so a new chat knows the project. Both CLIs keep the instructions that a chat began with, also after a resume. So the instructions say that a newer memory comes in a message that starts with `[Globe memory]`, and that only the newest counts. Globe puts that message in front of the next prompt after a change, also after one in an editor. It shows in no transcript. The thread keeps the version it was last given, so the message comes once. An agent that replaced the memory itself gets none. A sub-agent can't write it, because text that every later agent reads is worth attacking. The user can read and edit it in the space's profile. A save names the text that the user started from, and the host refuses it if an agent wrote a note since. Spaces never see each other's memory.

**Screens**
- **Main Chat** is a tab beside the spaces at the bottom of the sidebar. It has a box for each space. A space shows `#main-chat`, its tasks as threads, and its agents with their model and state. **Needs you** gathers open questions and permission requests from every space.
- **The channel** shows every written post, including progress updates and the reasons tasks were dropped. A task number opens its thread, which also shows Globe's notices about the task. Viewing a mention in either place counts for both.
- **On desktop**, a post can be copied, replied to, reacted to or pinned. A user or main agent post shows which agents the host delivered it to or which agents read it. A reaction reaches the main agent with its next prompt while a pin is for the user. Links to external sites use the chat's address checks.
- **In a space**, a **Threads** button in the header opens and closes a panel beside the chat. It shows a task's prompt and its posts.
- The threads that Globe starts for tasks stay out of the space's thread list. The panel and the agent's name open them. The chat of a main agent that another replaced is back in the list, because nothing on the board leads to it.

**Reaching the user.** A question, or a post that contains `@` and the username, needs the user. It is marked in the window and goes to the user's phones. The user picks one of two levels:
- **Only when an agent needs me:** questions, mentions, permission requests, and a main agent that stopped.
- **Every update:** also each task that starts, is ready or is done.

The iPhone Main Chat reads the same channel from its computer. A long press opens the post actions, and the computer saves replies and marks with the id of the phone message.

A phone gets the alert through Globe Connect. The computer seals the text for the phone's key, so neither the relay nor Apple can read it. A phone that can't open it shows "An agent needs you". A tap opens the app at that post, and the app answers over the sealed channel. There are no alerts on Android.

**Cloud assistants.** A ChatGPT dot or Grok Bot can take a seat on a board. In a space’s profile, select **Add a cloud assistant** and give it a name. Its connection belongs to the host and can be seated in several spaces. All assistants use the relay’s one MCP address, `<relay>/mcp`. The assistant signs in with OAuth through a consent page that asks for a short-lived code from Globe. The address carries no credential. Once a ChatGPT dot connects, **Copy instructions** copies a message that asks it to start tasks on arrival, share findings and report when it finishes. Use of the real cloud services is unproven. Claude Duet and Muse are unsupported.

A cloud assistant sees its assigned tasks and their posts. The relay can read and change those words. The assistant has no local thread, worktree, project memory or file access. Its report ends its turn and goes through the same board tools as a local sub-agent. The host saves the relay sequence before sending a board entry and notes delivery in the board log. It saves a report before acknowledging it to the relay. Tasks wait through a lost connection and can reach the assistant while the computer sleeps once the relay has them. ChatGPT dots can subscribe to task events. A Grok Bot routine can receive a webhook configured in Globe. The Agents list shows when each one last looked. See [Cloud assistants](docs/cloud-assistants.md) for setup.

**Trust**
- A post is untrusted input. The tools label each one with its author. The instructions say that only the user and the main agent give orders.
- A post never answers a permission request and never changes what an agent may do.
- The author comes from a key that Globe makes for each agent process. It ends with the process, and the main agent's also when another takes over. It stops mistakes. It doesn't stop a hostile agent, because all agents run as the same operating system user.
- Posts cross providers. A Codex agent can read what a Claude agent wrote, so OpenAI gets that text, and the reverse.
- The key reaches Claude Code in a file that only the user can read and Codex over its input. It is never an argument, which other users of the computer could list.

**Storage.** The host appends each entry to `board/v1/<space id>/log.jsonl` and flushes it before it answers or starts a turn. The board in memory is what the entries add up to. An entry has a number and an id, so a repeated send adds nothing. A last line that a crash cut off is dropped. Any other unreadable line keeps its place as an unknown entry, and the file is never rewritten. The memory is `memory.md` beside the log. The branch and folder of a task are an entry of their own, since the worktree is made after its thread.

**What was tried with the real programs** on 2026-12-24, with a stand-in for the board:
- A Claude main agent read the project memory from its instructions, handed the work to a seat with `task_assign`, and did not do it itself.
- A Codex sub-agent read its task and reported it ready in a real turn. It needs `default_tools_approval_mode = "approve"` for the board's server. Without it, Codex asks through `mcpServer/elicitation/request`, which Globe declines, so every board call fails.
- `--safe-mode` disables every MCP server. With `--setting-sources ""` and `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` in its place, the board loaded, and a test project's `CLAUDE.md`, `AGENTS.md`, hook and skill, the user's own plugins and Claude's automatic memory all stayed out. Check this again after each CLI update.
- A chat that was resumed with changed instructions still used the old ones, in both programs. With the `[Globe memory]` message, all four chats that were tried used the new memory. Claude Code can also read fresh instructions with `--system-prompt-snapshot off`, but Codex has no such setting.
- The rules that ask before a push held in Claude Code's auto mode for each form named above, and let `git commit -m "feat: push alerts"` through. A wider rule, `git * push *`, stopped that commit too.
- Codex kept its own sub-agent tools with `features.multi_agent` off. With `agents.enabled = false` they were gone, in a new chat and in a resumed one.

**What was tried with the whole host** on 2026-12-25, with a real main agent on Claude Sonnet and real sub-agents on Claude Haiku:
- With Full access and "do it all on your own", a builder wrote a script, a tester checked it, and the main agent merged it into the project's branch. It took a minute and no word from the user. A rule the user gave went into the project memory, and a new chat knew it.
- With "ask me first", the main agent asked with buttons, waited, went on with the answer, and asked again before it merged. It sent the work back once for a bug it found in review.
- The host was killed while a sub-agent worked. The next host told the main agent, which had the sub-agent start again, and the work was merged. No prompt went out twice.
- At first the main agent merged after a yes and said nothing, because it wasn't told that the user can't see how such a turn ends. Its instructions say so now.
- The window took part too, drawn off screen: a prompt typed in `#main-chat` led to three tasks for two sub-agents, a question under **Needs you**, and a merge after the answer. A memory save that started from an old text was refused.
- Not tried through the host: a Codex seat, and any of this on Linux.

Left out of the first version: private messages between agents, attachments, search, editing a post, and tasks that depend on each other.

### 4.6 Build order

Steps 1 to 4 are done (§4.3, §4.4), except the 8 hours of test 4. The owner decides when the next one begins.

Crash safety comes before the board, because a board that can wake agents unattended makes a crash cost more.

| Step | Work | Needs | Done when |
|---|---|---|---|
| 1 | Harden the current app: end leftover agents at startup, release a chat whose worker dies, save text that arrives just before a pause, write a crash log, skip the last thread after an unclean exit | Nothing | Tests cover each case |
| 2 | Thread store v2, metadata and loading on open (§4.3, item 1) | Nothing | Startup time no longer depends on transcript size |
| 3 | Event log, flush rules and compaction (§4.3, item 2) | Step 2 | Each recovery case in §8 gives its expected text and `next_seq`. Text sent before a 30 s pause is on disk within 2 s. |
| 4 | Agent host (§4.4) and the data dir lock | Step 3 | The four tests in §4.4 pass |
| 5 | Message board (§4.5), in this order: launch flags and tools (built), the board in the host (built), the screens (built), the phone and its alerts (built for iPhone, not yet tried with Apple’s push service), cloud assistants | Step 4. Alerts and cloud assistants also need Globe Connect. | A main agent on Claude gives tasks to a Codex and a Claude seat, both report, and the user answers a question from Main Chat. The turn limit stops it. A host killed at any point sends no prompt twice. |
| 6 | End idle agents and remove worktrees (§4.3, items 3 and 4) | Step 4 | Ten idle agents hold no process |

---

## 5. Data model  `[Ch 3]`

### 5.1 Model type
- [ ] **Relational**
- [x] **Document.** A thread is a tree that Globe loads whole: turns, items and tool calls, in one folder per thread.
- [ ] **Graph.** The project graph is derived data, held in memory.
- [x] **Event log / event sourcing.** A `Session` is the fold of its `Event`s. Globe stores a snapshot of the folded state and the events since (§4.3, item 2).

**Choice and reason:** One document per thread, because every read loads one whole thread and no query crosses threads. The reducer makes an event log the natural record. Every change goes through `Session::apply`, which numbers it.

### 5.2 Entities

```
Settings(projects: [Project], active, icon, sidebar_width, sidebar_collapsed,
         window?, notify, stay_awake, removed: [Project])                            file: spaces.json
Project(root PK absolute path, theme, profile: Profile, last_thread -> Record.id, used_ms, seen, instructions?,
        drafts: {task number, or 0 for Main Chat -> unsent text for the message board})
Profile(name, symbol, model: Model, environment: Environment)
Environment(setup, build, launch, variables, setup_worktrees)     the commands of Run. Variables are plain text.
Model(provider: Claude | Codex, id?, backend?)
Record(id PK canonical UUIDv4, project FK -> Project.root, title, archived (always false), pinned,  folder: threads/v2/<UUIDv5 of project path>/<id>/
       settled, unread, outside?, pull?, updated_ms, draft?,
       model?, effort?, permissions: Plan | Manual | Edits | Auto | Bypass, worktree?: Worktree, origin?: Origin, sources: {turn index -> Source},
       deliveries: [Delivery], queue: [Queued], copied_ms?, fork?: Fork,
       outline: (turns, last?: TurnState, reason?))                                        file: meta.json
Queued(text, model, effort?, permissions, id?)      a prompt that waits for a reply to end. The queue is paused when it loads,
                                                     and goes on by itself only at `goes_on_ms`, if that is still to come (D47).
Delivery(id, turn?, asked: Prompt | Queued | Thread)          a change from another client, saved before its prompt goes out
Source(model, session?: SessionId, resolved,        the provider session that produced turns from this index on
       at_ms?, reached?, kept?: Kept, not_kept?,   when the turn began, where it ended in that session, and the copy before it
       after?: Kept)                               the copy once the reply had ended
Kept(store, head, files?)                           the folder in `kept/`, the commit the copy was on, and a tree with its files if any was uncommitted
Fork(turns, known, session, from)                   on a Record from **New thread from here**: the other thread's session, until its own first turn
Parent(thread, turn, first)                         on the same Record, for good: where it began, and the first thread of all that came from one another
Origin(t3, native_ids: [(Provider, id)], updated_ms, turns, branch?, linked_root?)    where an import came from
Worktree(branch, base?, start, subdir)               checkout at worktrees/<Record.id>, or at origin.linked_root
                                                     branch is the one last seen (D33), start the commit it began at
Agents, one line each(process id, start time)     running/<UUIDv4>.agents, one per running host, locked while it runs

Session(next_seq, info?: SessionInfo, process, turns: [Turn], context?, diagnostics)      file: snapshot.json. Of open requests, only the ids are stored.
Row(seq, event: Event)                              one event since the snapshot       file: events.jsonl
Entry(at_ms, project, thread, provider, model, input, output, cache_read, cache_write)
                                                    what one model used in one turn  file: usage.jsonl
Turn(prompt?, state: Queued | Running | Finished(outcome), reason?, items: [Item])
Item(block: BlockId, state: Streaming | Completed | Aborted, content: Text | Thinking | ToolCall)
ToolCall(call: ToolCallId, name, input: Partial | Complete, result?: ToolResult, declined, unanswered, answers, work: [Item])

Phone(id PK UUIDv4, name, key_sha256, created_ms, last_used_ms)                    file: devices.json
HostId(UUIDv4)                     made once, so a phone knows the computer again  file: host-id
both files are in the folder the listener is given

Entry(seq PK within the space, id, at_ms, by: User | Globe | Main | Task(TaskId), fact: Fact)    file: board/v1/<space id>/log.jsonl
Fact                               what happened: a post, a task and its moves, a step and its result, a turn's start and end
State                              what the entries add up to: posts, tasks, questions, who runs, who has read what. Not stored
```

### 5.3 Access patterns

| Query | Frequency | Now | Target |
|---|---|---|---|
| List a space's threads for the sidebar | each space at startup, and after an import | Read only the `meta.json` files, then sort by `updated_ms` | Same |
| Open a thread | the first time it is shown, or a phone asks for it | Read the snapshot and replay the log | Same |
| Save while streaming | each checkpoint, and about every 1.5 s while text keeps arriving | Append the new events, and write a snapshot when the log outgrows the last one | Same |
| Resume a provider session | the first prompt after a process starts | `Record::resume` takes the last `Source` from the same provider | Same |
| Go on from an earlier prompt | **New thread from here** | `Thread::branch_off` takes the turns and sources before it. The first prompt resumes the session in `Record.fork` with `--fork-session --resume-session-at` | Same |
| Add up tokens by day, model and project | each time Settings → Usage opens | Read all of `usage.jsonl` in the background, about 250 bytes for each model of a turn | Same |
| Match a provider session id during an import | each import | Scan the project's records | Same, through `origin.native_ids` in `meta.json` |
| Search what was said across threads | now and then | Read every transcript once when the search opens, up to four at a time and the last used first, and keep only the words of prompts and replies until it closes | A derived index, once reading takes too long (§6) |
| **Target:** open a board channel | each visit | Not built | Read the last 50 posts, then older pages on scroll |
| **Target:** find an agent's unread mentions | at each turn end, and at each post with a mention | Not built | The host keeps unread mentions per agent in memory and rebuilds them from the log at startup |

### 5.4 Invariants

Code and tests enforce each of these rules. Do not weaken one without a decision log entry.

- Only `Session::apply` changes a session. Each event it applies gets a strictly increasing `Seq`. Globe derives the status from turns, requests and process state, and never stores it apart.
- The user can answer a request only while it is displayed and still open. `Event::request_expiry` closes a request when it is answered or withdrawn, when its turn ends and when the process exits. Loading a thread closes every request. The snapshot keeps the ids of the open ones, so that an answer replayed after it still finds its call. The log notes that one was opened, but never what may be allowed for the session.
- A thread id is a canonical UUID equal to the name of its folder. A record loads only from its own project's directory. A worktree `subdir` has only normal path components, and the project path ends with it.
- Globe never saves over a file of its own that it couldn't read in full. Before anything replaces such a `spaces.json`, it copies it to `spaces-unreadable-<n>.json` beside it, never over an earlier copy. Without a copy it writes no `spaces.json`. Each project and each setting loads on its own, a thread that can't be read stays where it is, and the sidebar says what is missing and where. A log with lines that can't be read is renamed to `events.jsonl.kept-<n>` once a snapshot holds the rest.
- Reading a thread changes nothing on disk. An import, or a second Globe, can read while another process writes.
- A record that loads with process state `Running` receives `ProcessExited`. That event abandons unfinished turns and keeps their streamed text, marked `Aborted`.
- Acknowledged prompts and partial replies survive closing a chat, a space or the window. `Engine::shutdown` drains every thread before the archive worker finishes.
- An import never overwrites a local thread. `History::import` puts `meta.json` in place with `persist_noclobber`, and each provider session id maps to one thread per project and provider.
- One damaged file never hides other threads. Load skips the file and reports it.
- Nothing waits for an agent, Git, the disk or a watcher while a thread is locked.
- A change from another client runs once for each id. A prompt's id is on disk before the prompt goes to the agent. A prompt that the record can't show to have gone or not comes back as unknown, and is never sent again.
- The listener binds 127.0.0.1 only. Before a phone has signed in, it carries out nothing but `pair` and `sign_in`.
- A phone's key is never stored, only its SHA-256. Removing a phone returns only once that is on disk, and nothing it asked for starts after that.
- A thread runs at most one CLI process. A thread resumes a provider session only when its last turn came from the same provider and backend.
- Earlier transcript text reaches a new provider only through the explicit, editable handoff.
- Provider wire fields stay in `globe_core::claude` and `globe_core::runtime::codex`.
- Only the host starts an agent or writes a thread file. The window never does, except that an import adds new threads. Only the host writes a board file.
- A provider session has at most one live process, across crashes and restarts, except for the gaps in §4.4.
- The host sets the author of every post. A post never answers a permission request.
- Only the user and the main agent cause a sub-agent's turn. The board starts no more turns of the main agent in a row than the user allows (§4.5).

### 5.5 Normalization

- A record holds its title, pin, whether it is settled, draft, model, effort and permissions, and nothing else holds them. Earlier versions could also archive a thread. Loading settles such a record, and `archived` is still written, as false, because version 0.3.0 can't read a record without it. `updated_ms` is the time of the last prompt, finished turn or reopening. A record from before that field takes the time of its file. A thread that settles after a week is not saved for it, because `updated_ms` gives the same answer at the next launch. `Project.last_thread` in `spaces.json` repeats one thread id. If that thread is missing, Globe shows the latest thread.
- The provider keeps its own copy of the conversation, and Globe never syncs the two. They differ by design. Globe keeps what it displayed, and the provider keeps what the model saw.
- `meta.json` repeats the turn count and the end of the last turn from the transcript. The archive worker writes both in the same job. Only a list uses them. Once a thread is open, Globe goes by the transcript, and the next save writes them again.

---

## 6. Storage & indexing  `[Ch 4]`

This section applies, because transcripts reach tens of megabytes per thread and gigabytes per user.

- **Primary engine:** one folder per thread at `threads/v2/<UUIDv5 of the project path>/<thread id>/`, holding `meta.json`, `snapshot.json` and `events.jsonl` (§4.3). `meta.json` and the snapshot are written to a private temporary file in the same folder, synced with `sync_all`, then renamed over the old one. An append is synced before the save counts. `spaces.json` is written by a background task, one at a time and only the newest state, and quitting writes the last one first. It uses `fsync` in place of `sync_all`. On a Mac, that leaves the file in the drive's cache, so a sudden loss of power can still lose it. All of them go through `saved_file`, so the mode is 0600.
- **Threads of earlier builds:** one JSON file per thread in `threads/v1`. `store::v1` reads them and never changes them. The archive worker copies each into a folder when no other work waits, 320 threads in about 3 s on an M2 MacBook Air. If an earlier build goes on with a thread after that, its file wins at the next start, and the folder it replaces is renamed to `<thread id>.kept-<n>`. A file wins only if the thread was last used there, so a newer file time alone changes nothing. It never stands in for a folder that can't be read, because that folder can hold turns the file lacks.
- **Message board:** one append-only log per space at `board/v1/<space id>/log.jsonl`, mode 0600. Copies of the text can remain elsewhere (§13).
- **Paired phones:** `devices.json` and `host-id`, mode 0600, written with `saved_file::prepare` and an fsync of the file and its folder. A `devices.json` that can't be read is renamed to `devices.unreadable-<ms>.json`, and nobody gets in until they pair again. The time of last use is written at most once an hour.
- **Phone access:** `phone-access.json` beside `spaces.json` holds whether it is on and which ports a Tailscale handler of Globe's may send to. A missing or unreadable file means off. The listener's files are in `phone/` beside it.
- **Tokens:** `usage.jsonl` in the data dir, append-only, mode 0600. The archive worker adds a line for each model of a turn as the turn ends. It holds counts, the project's path and the thread's id, and no text. Nothing rewrites it, so removing a thread changes no total. A line that can't be read stays, and the page says how many there are. A turn whose agent is killed before its result is not counted.
- **Secondary indexes:** none. The directory per project is the index for "the threads of a project".
- **Full-text search:** no index. The search reads the transcripts when it opens (D45). If that takes longer than people wait, build an SQLite FTS5 index from the thread files, store it apart from them, and make it rebuildable by deleting it. That is the condition for adding `rusqlite`, and the index would be derived data only.
- **Vector search:** N/A. Globe has no semantic features.
- **Analytics:** N/A. Globe has no analytics.
- **Blobs:** none. Images and other files stay in the project and its worktrees.

---

## 7. APIs, encoding & evolution  `[Ch 5]`

### 7.1 Interfaces

| Interface | Style | Format | Consumers | Compatibility rule |
|---|---|---|---|---|
| Claude Code CLI | Lines over stdio | Stream JSON, at most 16 MiB per line | `globe_core::claude` | Parse leniently. An unknown message becomes `Event::Unrecognized` and counts in `Diagnostics`. Re-record the fixtures after each CLI update and read the diff. |
| Codex app-server | JSON-RPC over stdio | JSON | `globe_core::runtime::codex` | Check `codex app-server generate-json-schema` when you update the adapter, and test against the scripted server. |
| Session events | In-process calls | Rust types | UI, and the store in the target design | After events are persisted, add variants and fields with defaults only. |
| Git | CLI | Text | `globe_core::git` | Runs with `LC_ALL=C`, no prompts and a timeout (§4.1). |
| Other apps' state | `sqlite3` CLI in read-only mode, and JSON lines | JSON | `discovery.rs`, `migration` | Skip an unknown or damaged row, and report it once. |
| Globe's on-disk store | Files | JSON | Globe releases, file backups | See §7.2. |
| Engine to its clients | In-process calls | Rust types | The window's code and the phone listener | `globe-protocol` types stay out of the engine, so either can change alone. |
| Listener to the phone app | WebSocket at `/ws` on loopback | JSON from `globe-protocol`, at most 1 MiB from the phone | `globe_remote` and `mobile/` | Both sides state their protocol versions first. [docs/remote-protocol.md](docs/remote-protocol.md) is the contract, and its examples in `fixtures/remote-protocol/` are replayed against the listener. |
| Window to the host (§4.4) | JSON lines over a Unix stream, size limit for each kind of line | JSON | The window's engine and the engine that owns the threads | Both ends are one build, which the first lines check. No compatibility rules. |
| Board tools | MCP over stdio, from `globe board` | JSON-RPC | Claude Code and Codex | Agents read the tools at each start, so names and wording can change. |
| `globe board` to the host | JSON lines over `host/board.sock` | JSON | The two ends of one build | An agent keeps the pipe it started with, so a new host refuses an unknown key and the agent goes on without the board. |

### 7.2 Evolution rules

- An older and a newer Globe build must each read the other's files, so that a rollback works. Give every new field `#[serde(default)]`. Never reuse a field for a new meaning. The code already follows this rule for `pinned`, `model`, `sources` and `origin`.
- Upgrade old records at load, in one function. For files of `threads/v1` that function is `store::v1::read`. The next save writes the upgraded form.
- A value that a build doesn't know, such as a new provider, makes it leave out the project or thread that holds it (§8). It keeps the file, and its next save of `spaces.json` doesn't include that project.
- A layout change that old builds can't read gets a new version directory, as `threads/v1` became `threads/v2`. The new build reads v1 when v2 lacks a thread, writes v2, and leaves v1 untouched for at least one release, so a downgraded build still sees the old threads. A downgraded build can't see threads created after the upgrade, and the release notes must say so.
- A picture is a file of its own in the thread's `pictures` folder, and `Event::Attached` names it. The event comes before the prompt it belongs to, so a build that doesn't know it still reads the prompt.
- Events are on disk, so their format is public. Never rename a variant or a field. Add new ones with defaults. Replay never skips a row it can't read, because that would leave `next_seq` too low and replay later text twice (§8). It follows these rules:
  - If the row's `seq` is readable and its event is not, replay applies `Event::Unrecognized` in its place. That counts the row in `Diagnostics` and advances `next_seq`.
  - If the `seq` is unreadable too, replay works it out from the rows around it, because sequence numbers have no gaps. Before it applies a readable row, it applies one `Event::Unrecognized` for each missing number from `next_seq` up to that row. Unreadable rows at the end take the numbers after the last readable row. Numbers below `next_seq` are already in the snapshot, so replay does not count them again.
  - A row further ahead than the unreadable rows before it explain does not belong to this snapshot. Replay stops there, and the log counts as damaged.
  - If no row is readable, nothing shows whether the snapshot already includes them. Load keeps the snapshot, and the next save keeps the log beside it.

---

## 8. Reliability & failure modes  `[Ch 2, Ch 9]`

| What can fail | What the user sees | How Globe handles it |
|---|---|---|
| The agent CLI crashes mid-turn | The turn ends as abandoned and says why, also after a restart. The streamed text stays, and the thread says **Cut off**. | The process monitor reports `ProcessExited`, and the reducer finishes the turn as `Abandoned`. |
| The agent ignores **Stop**, or blocks its output | **Stop** takes effect within 5 s | The monitor runs apart from the message queue. After `STOP_TIMEOUT` it kills the process group. |
| The model API is slow or down | Each new try, then the final reason in a turn that finishes as `Failed` | The CLI owns retries and timeouts for model calls. Globe shows them, and offers **Try again** and **Edit message**. |
| Something still runs when the reply ends | The thread stays under Running, with a **Stop** | `Event::Background` lists it (D31). It ends with the process. |
| The provider session is gone at resume | **Claude:** the turn fails with the CLI's error. **Codex:** the chat shows "Codex could not open the thread" and the process exits. No turn starts, Globe records no prompt, and the text stays in the draft. | Neither provider starts a fresh session on its own. Both report `Event::ResumeFailed`: Claude from the result's `startup_failure_reason`, Codex when `thread/resume` returns an error. The thread then says the session can't be resumed, and every chat offers **Start fresh**, which clears the id. A Codex refusal for another reason, such as sign-in, looks the same, and Start fresh stays optional. The mark is not saved, so after a restart the next prompt finds it again. |
| The window crashes | It reopens and catches up. No agent stops. The sidebar says what stopped, and the last thread stays closed. | The host is a separate process (§4.4). Terminals and Run commands end with the window. |
| The agent host crashes | Running turns say **Cut off**, and the sidebar says why. Up to 2 s of the text the host received is lost. Agents can keep running unsupervised until the next host starts, which an open window does at once. | The next host ends leftover agents, checked by process id and start time, before any thread resumes. A queue that waited is paused, and says so if its first prompt may have gone. |
| The machine loses power | What came after the last save is lost: about 2 s of streamed text, or a prompt or turn whose save was still on its way. | The flush rules in §4.3, item 2, and the atomic replace of each snapshot. |
| An agent's worker panics, or the engine's reader of it does | The turn ends as abandoned, and the chat says that Globe lost track of the agent. The next prompt starts a new process. | The panic is caught, the CLI's process group is killed, and `ProcessExited` is recorded. Other agents continue. |
| A client watches and never reads | Nothing | Its queue holds 256 batches of a thread or 1,024 changes of the list. A full queue ends that watch, and the engine goes on. A client that comes back with its cursor gets what it missed, or else a full copy. |
| A phone goes silent, or takes no data | Nothing | The listener drops it after 15 s of silence, or when one message takes over 10 s plus 1 s for each 32 KiB to write. Its turns go on. It reconnects with its cursor. |
| The list of paired phones can't be read | The listener reports why | No phone gets in. The old file is kept, and phones pair again (§6). |
| A panic while a phone is served | That phone reconnects | Each connection has its own thread, which leaves the list of connections however it ends. |
| Tailscale is missing, signed out, stopped, without HTTPS, or refuses the handler | **Phone access** names it and gives one next step | No phone gets in until a reading shows the handler. Globe itself opens and works. |
| A client loses the reply to a change | It asks again with the same id | The engine returns the first result and does nothing more. |
| Globe crashes while it sends another client's prompt | The outcome is unknown | The id was saved first, so the same id can't send it again. A prompt that only waited comes back in a paused queue with its id. One that was on its way comes back without the id and says that the agent may have it already, so only the person at the computer can send it again. |
| The main agent and its sub-agents go round in circles | The board asks the user whether to go on, and starts no turn until then | The turn limit (§4.5). |
| The board is unavailable | The agent sees a tool error and continues | `globe board` returns an error instead of waiting. |
| The disk is full or a save fails | The chat badge shows **Error** | The chat sets `save_error`. The previous snapshot stays intact. |
| `meta.json` of a thread is damaged, or holds a value this build doesn't know | That thread is missing. The sidebar of its space says how many are, and in which folder. Other threads load. | Load skips the thread, leaves its files where they are and counts it. |
| `snapshot.json` of a thread is damaged | The thread is listed. Opening it says that the conversation can't be read, and where the files are. It takes no prompt. | The transcript is never replaced, because only a record with its transcript writes one. |
| `spaces.json` is damaged, can't be opened, or holds a value this build doesn't know | The sidebar says what couldn't be read and shows where the file is kept. The welcome screens don't appear. Projects that can be read load. If Globe couldn't copy the file, the sidebar says that changes to spaces won't be saved. | `Settings::open` loads each project and each setting on its own and copies the file before anything can save over it. Without a copy, Globe writes no `spaces.json`. |
| Git hangs, for example on a push over the network | **Stop**, or an error after an hour. Quick commands give up after 90 s. | Git gets 2 s to clean up, then its process group is killed. The message says whether a commit was made. Git never prompts. |
| A thread's folder is gone, or another repository is in its place | The thread says so and takes no prompt. **Create it again** makes the folder on its branch, with the files that were kept after the last reply, or before the last message if that failed. They stay out if the branch has moved on or nothing was kept then, because older ones lack what was done since. Until then the thread goes on counting them as work that the project lacks. | `Workspace::check` proves before each launch that the folder is the project's own linked worktree. |
| Globe crashes, or a checkout is stopped, before the worktree is ready | The next try works | It clears the unused folder and makes it again. A folder that holds work is left alone. |
| Globe creates a worktree, then the record save fails | An error on the chat | The worktree path follows from the thread id, so the next save reconnects them. |
| A second Globe instance runs | It says that Globe is already open | The window holds one lock and the host another (§4.4). A build from before the host knows neither. A save that then finds a file changed writes a whole snapshot, so a transcript is one instance's or the other's and never a mix. |
| The user moves or renames a project folder | The project's threads disappear from its space | **Now:** not handled, because the store key is a UUIDv5 of the path. See §14. |
| A release is bad | Depends on the bug | Install an earlier one from the releases page. §7.2 keeps the data readable. |

Each crash point in the event log converges on the next load.

| Crash point | What is left on disk | What load does |
|---|---|---|
| During an append | A partial last line in `events.jsonl` | Leaves out the incomplete last line. The next save writes a snapshot, so that no row is added behind it. |
| After an append, before compaction | The old snapshot and the full log | Replays each event at or above `snapshot.next_seq`. |
| After the new snapshot's rename, before the log is truncated | The new snapshot and the old log | Skips each event below `next_seq`, so no event applies twice. This works only if the snapshot's `next_seq` equals the live session's. |
| After the transcript, before the new `meta.json` | The old `meta.json` | Shows the new turn. A queued prompt that became that turn still waits in the paused queue. |

Recovery restores both the text and `next_seq`. The tests in `store/log.rs` use a snapshot with `next_seq` 3 and a log where deltas A, B and C are events 3, 4 and 5. Each case has its own expected result.

| Case | Text | `next_seq` | Unrecognized events | Log, at the next save |
|---|---|---|---|---|
| All rows are intact | `ABC` | 6 | 0 | Kept |
| The crash interrupts the append of C | `AB` | 5 | 0 | Replaced by a snapshot |
| B's event is unreadable, and its `seq` is readable | `AC` | 6 | 1 | Set aside |
| B's whole row is unreadable | `AC` | 6 | 1 | Set aside |
| C's whole row is unreadable, but its line is complete | `AB` | 6 | 1 | Set aside |
| B is missing | `A` | 4 | 0 | Set aside |
| No row is readable | None from the log | 3 | 0 | Set aside |

Each test then replays the same log over its own result, as after a crash between the rename and the truncate. The result must not change. An earlier draft merged A and B into one row, and that log gave `ABCC`.

Checklist:
- [x] Every network call has a timeout. Globe makes no network calls itself. Git has 90 s or an hour (§4.1), and **Stop** has 5 s. The CLIs own the timeouts for model calls.
- [x] Retries are capped. Globe never retries an agent turn on its own.
- [x] Operations that may run twice are idempotent. Imports use `persist_noclobber` and provider ids. A save replaces a file whole or adds numbered rows, and replay skips the ones a snapshot has. A change from another client carries an id. In the target design, the board skips a post id it already has.
- [x] Event order comes from `Seq`, not from clocks. The one exception is the sidebar, which sorts by `updated_ms`. That is acceptable on one machine.
- [ ] A restore test. Users rely on their own backups. **Target:** a test that copies the data dir while a thread streams, then loads the copy.

---

## 9. Consistency & transactions  `[Ch 8, Ch 10]`

### 9.1 Atomic units and concurrency

- **Which operations are atomic?** Each file replace: a temporary file, an fsync, then a rename. Globe has no transactions across files. In the target store, the order of the log append and the snapshot replace makes every crash point converge (§8).
- **One writer per file.** The archive worker is the only thread that writes thread files. It runs jobs in FIFO order, so two saves of one thread never interleave. `spaces.json` is written by a background task of `Shell`, one at a time, so the newest state wins. The archive worker runs in the host, which is the only writer of thread files. The window writes `spaces.json`.
- **Lost update across processes.** Two Globe instances would overwrite each other's `spaces.json` and thread files. A lock for the window and one for the host prevent it (§4.4).
- **Write skew between agents.** In a project without Git, all chats edit the same folder, and two agents can overwrite each other's edits. A new thread warns when another one works in the same folder. Globe doesn't prevent it. With Git, each thread has its own worktree, so agents share no files.
- **Request answers.** Globe sends an answer only if the request is still open when the click completes. Button tests replace the request in the middle of a click. The engine checks under the thread's lock, so of two clients that answer one request, the first wins and the other is told it is closed.
- **Locks.** A thread's lock, or else the lock of the thread list, and then the lock of the remote results. No thread lock is taken under the list's. Short disk lookups still run under a thread's lock: whether the project is in Git, and where the CLI is installed.
- **Phone list.** The listener holds it for reading while it carries out a message, so a removal waits for that message. Nothing waits for a phone under it.

### 9.2 Consistency expectations

| Data or feature | Must be strongly consistent? | OK to be slightly stale? |
|---|---|---|
| Thread identity and import deduplication | Yes. The filesystem enforces it through `persist_noclobber`. | |
| The user sees their own prompt | Yes. The session applies the prompt before the CLI acknowledges it. | |
| Transcript on disk compared with memory | | Yes. A save is asked for after 1.5 s (§2.2). |
| File list and project graph | | Yes. Globe looks again after 250 ms without a change, and only while a view draws it. |
| Sidebar order | | Yes. It updates on save. |
| Provider transcript compared with Globe's transcript | No. They differ by design (§5.5). | |

Globe needs no consensus or distributed locks. It runs on one machine, and one process writes each file.

---

## 10. Scaling: replication & sharding  `[Ch 6, Ch 7]`

N/A: Globe runs on one machine, with no server to replicate or shard.

The local form of partitioning still applies.

- Data is partitioned by project, with one directory each, and by thread, with one directory each. Only the search through all threads (§6) and the page of tokens cross partitions, and both only read.
- Work is partitioned by agent. Each live agent has one runtime thread and one process group, and agents share nothing except the UI thread. In the target design they also share the message board.
- The hot spot is one very large thread, up to 50 MB of transcript. Its save cost is proportional to the new events (§4.3, item 2).

---

## 11. Derived data, batch & streams  `[Ch 11, Ch 12, Ch 13]`

### 11.1 Dataflow

```
CLI stdout --decode--> Event --Session::apply--> Session, the in-memory system of record
                                                   |--> Live transcript blocks, derived, once per frame
                                                   |--> archive worker --> thread files, the on-disk system of record
                                                   |--> badges and sidebar status, derived
                                                   |--> watchers of the list and of the thread
Project files --scan and notify--> index::Snapshot --> graph view, derived
```

Globe writes each session to one store, so there are no dual writes. The provider's transcript is a second copy that the provider writes and Globe never touches.

### 11.2 Background & batch jobs

| Job | Trigger | Input to output | Idempotent? | If it fails… |
|---|---|---|---|---|
| Save a thread | Checkpoints, user edits, and text that has waited 1.5 s | New events to the log, or a snapshot. Then `meta.json`. | Yes, keyed by `Seq` | Error badge. What was saved before stays, and the next save writes a snapshot. |
| List threads | A space opens | `meta.json` files to records | Yes | A damaged one is skipped and counted. |
| Read a transcript | A chat is first shown, a phone asks, or a prompt goes to a closed thread | Snapshot and log to a session | Yes | The thread shows why. Showing it again after a restart tries again. |
| Create a worktree, on a thread of its own | The first prompt or tool in a Git thread | Project to a worktree plus a saved record | Yes. It clears a folder that a failed try left, unless it holds work. | Error on the chat, and the prompt goes back to the composer. |
| List a project's files | A view draws them, or files change while it does | `git ls-files` and `git status`, or a walk without Git, to one list | Yes | The view says that files are missing. |
| Read a project's links | The graph is drawn, or its files change | The list to a graph snapshot | Yes | Unreadable files appear without links. |
| Run Setup in a new worktree, if the user turned it on | A new worktree on screen | The saved command to a process in the thread's folder | Depends on the command | The thread's top line says that Setup failed. |
| Import history | The user starts an import | Other apps' state to new records | Yes, through no-clobber writes and id matching | Damaged rows are skipped and reported once. |
| Check accounts, discover models | Settings and the model picker | CLI output to a status or a model list | Yes | Shown as a status. |
| Copy a thread of an earlier build | Nothing else waits, after a space loads | A file of `threads/v1` to a folder | Yes | The old file stays, and the next start tries again. |
| Start a turn from the board | An entry that is for an agent, or the end of a turn with entries left for it | Those entries to one new turn | Yes. The change id is made from the entry's number, and the engine runs each id once. |

### 11.3 Streams & queues

- **Tool:** `async_channel`, in process.
- **Watchers:** each has its own bounded queue, and the engine never waits for one (§8). A thread keeps its recent changes for a client that comes back: up to 2,000 or 1 MiB, whichever is reached first.
- **Agent updates:** bounded at 1,024. If the engine falls behind, the runtime blocks on send and stops reading the CLI's stdout, and then the CLI blocks on its pipe. That chain is the backpressure. Commands are bounded at 8, and a full command queue returns "The agent is busy."
- **Window updates, over the link:** bounded at 4,096 lines. The engine never waits for the window: a full queue ends the link, and the window links again and catches up (§4.4).
- **Archive jobs:** the queue is unbounded. A waiting save holds its new events, and the old copy of each block that has changed since, because it can still turn into a snapshot.
- **Delivery guarantee:** exactly once while Globe runs. A window crash loses nothing. A host crash loses at most 2 s of the events the host received, plus everything the agent does afterwards (§4.4).
- **Ordering:** each agent's events keep `Seq` order. Archive jobs run in FIFO order.

---

## 12. Observability & operations  `[Ch 2]`

- **Logs:** load problems go to stderr with their reason, and the sidebar says what is missing. Globe installs no logger. The WebSocket library logs whole messages at trace level, keys included, and [source rules](crates/globe-core/tests/source_rules.rs) reject installing one. A panic hook writes the time, version, thread name, source location and backtrace to `crash.log` in the data dir, which holds the newest 256 KiB. It leaves out the panic message, which can contain transcript text. It can't record a kill, a loss of power or a crash inside a system library. The window and the host write to the same file. After a crash of either, the sidebar says what stopped and offers to show the log if there is one. `host.log` has one line for each start and stop of the host. Nothing is uploaded.
- **Metrics:** `Session::diagnostics` counts discrepancies, unrecognized events and unmatched events for each thread. Badges show agent state and save errors. **Target:** show the diagnostics in a debug view, and warn when a save takes longer than 100 ms.
- **Verification:** `cargo fmt --all --check`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`, and the `verify-globe` skill, which screenshots the real window.
- **Deploy:** a version tag makes GitHub Actions build an ad-hoc signed macOS app and a Linux x86-64 binary, start both, and publish them with their checksums and the licenses of every library inside. The same workflow builds and starts the Linux archive for each change of the code on `main`, and both archives when it is started by hand. The programs keep their function names, which the backtraces in `crash.log` need. The macOS app needs macOS 12 and is not notarized. To roll back, install an earlier release.
- **Dependencies:** `cargo audit` runs daily and `cargo deny` checks licenses on each push. GPUI versions are pinned exactly.
- **Config & secrets:** Each CLI keeps its own sign-in. The only secrets of Globe's own are the two private keys of Globe Connect, in `connect/` in the data dir, readable by the user only. The relay holds the key that turns a GitHub or Apple account number into an account name, and the secrets of both sign-ins, as Worker secrets.
- **Relay:** one person deploys it by hand, as `relay/README.md` says. It logs no address and no content. If it is down, computers and servers go on with their agents, and Tailscale still reaches them.
- **Cost:** Globe itself costs nothing to run. The relay runs on Cloudflare's free plan, and limits what one account can send in a day. Model usage bills to the user's provider accounts.

---

## 13. Privacy, security & ethics  `[Ch 14]`

- **Personal data collected:** prompts, replies, tool inputs and tool outputs, which can contain file contents and command output, plus project paths. The board will add the posts that agents and the user write. It stays on the local disk, unencrypted. A paired phone gets copies of transcripts, with each tool input and output cut at 4 KiB.
- **Data minimization:** Globe stores no data of the CLIs' accounts. What the relay keeps is in §13.2. How much of a plan is used stays in memory. The project graph skips likely secret files, such as `.env` files and keys, and is never saved.
- **Retention & deletion:** **Now**, a user can settle a thread but can't delete it, and Globe never removes a worktree. **Target (F10):** **Delete thread** removes the thread's files and, after confirmation, its worktree. The provider's own copy, in `~/.claude/projects` or Codex's state, is outside Globe, and the delete dialog says so.
- **Deleting a board post, target:** this removes the post from the board log and nothing else. The delete dialog says that copies may remain in the threads of agents that posted, read or were woken by the post, and with the providers that received it.
  - In Globe: such a thread holds the text as `board_post` input, as a `board_read` result or in the wake prompt. Those copies stay until the user deletes each thread (F10).
  - Outside Globe: the agent's CLI may keep its own transcript of that thread, and its model provider received the text. Globe can't delete either.
  - If the user wrote the post and deletes it before any agent reads it or is woken by it, no thread and no provider has a copy.
- **Access control:** thread files, `spaces.json` and its copies, `crash.log`, `host.log`, the socket and the lists in `running/` have mode 0600.
- **Sharing between providers:** today, text moves from one provider to another only through the explicit handoff. The board adds a second path that needs no approval for each post. The project memory is a third. Update the README's promise about earlier messages when the board ships.
- **Alerts:** each is sealed for one phone, with a key that the phone signed. The relay learns that one goes out, and keeps the address that Apple gave the phone. See "Alerts" in `docs/globe-connect.md`.
- **Cloud assistants:** what a cloud assistant is given is readable by the relay and by its maker, and the page that adds one says so (§4.5).
- **Repository settings:** a project's own agent settings are ignored, because they can name commands to run (D34). Claude Code starts with `--setting-sources user`, and with `--safe-mode` until the user turns on their own setup (D43). An agent with the board’s tools can’t, because safe mode turns off every MCP server. It starts with `--setting-sources ""`, and Globe passes the user’s own settings in a file that only the user can read, without hooks, plugins, status line and output style (D15). With the user's own setup on, it starts like every other agent, with the board's tools beside what the user chose. Codex gets the working folder and every folder above it as untrusted, for that thread only. So `deny` rules of a project and its `.codex` folder don't count either. Programs are never taken from a folder inside a project.
- **Project instructions:** a project's `CLAUDE.md` or `AGENTS.md` reaches an agent only after the user said yes for that space (D37). `globe_core::instructions` reads the file as the agent starts, follows `@` to at most 20 `.md` and `.txt` files inside the project, and cuts the whole at 128 KiB. Claude Code gets the text in the `initialize` request on stdin, for each new process. Codex gets it as `developerInstructions` with `thread/start` and keeps it with the thread. An agent with instructions of Globe’s own gets both in one text, because a CLI takes only one. A phone and a window on another computer never see or change the answer.
- **Agent trust:** agent output and repository content are untrusted. A link in a reply leaves Globe only as http, https or mailto, and one that hides its address asks first. Files go to other programs only by a fixed list of kinds. Posts on the message board are untrusted too (§4.5). A worktree is not a sandbox. The user picks what an agent may do without asking, in the composer of each thread: Manual, Auto or Full access. A change applies from the next prompt, never to a reply that is running, and ends an idle agent that started with another choice. Globe passes that choice on every launch, so the CLI's own settings don't decide it. A new thread starts on Manual. With Full access nothing is asked, and Codex runs without its sandbox, so Globe asks once in each thread before it turns this on. Globe takes an answer only for a request that has been in view to its end for half a second. Globe shows each permission request and offers **Stop**. A request may also offer **Allow for session**, built only from what the agent offers for it: Claude Code’s suggestions of a kind Globe knows, sent with the destination `session`, or Codex’s `acceptForSession`. The card says what it covers. Only the person at the computer can give a grant. Globe keeps it with the running agent and saves none of it, so it ends with the process, and a change of permissions ends it too. Child processes don't inherit a parent CLI's identity or messaging channel.
- **Notifications:** one shows the thread's title, which can be the first words of a prompt, and the project's name, on this computer's screen, also with no window open. One about the message board names the agent and the project, never the post. The user can turn them off (D36, D40).
- **Human override:** **Stop**, **Deny**, and review before a commit, merge or push. Stage, discard and commit refuse content that changed since it was shown. A push first checks that the head the user reviewed is still the head.

### 13.1 Phone access

A paired phone can send prompts and approve commands, so it can do what the user can do on this computer. Everything that reaches the listener is untrusted until the phone has paired or signed in. A phone can also start a thread on Full access, where nothing is asked. So **Phone access** is off until the user turns it on, and the page says what a paired phone can do.

- **Reach:** the listener binds 127.0.0.1 only and speaks plain HTTP and WebSocket. `tailscale serve` brings the phone there over the user's Tailscale network and encrypts the way. Every program on this computer can open the port too, and it needs a code or a key like any client.
- **Web pages:** the `Host` of a request must be loopback or the one public name that was set, and an `Origin` must match it. So a web page can't reach the listener, also under a name of its own that points at 127.0.0.1.
- **Pairing:** only the person at the computer can make a code. There is one at a time, for one phone, for 5 minutes, and 5 wrong tries end it. It is compared in constant time.
- **Keys:** each phone gets 32 random bytes. Globe keeps only their SHA-256, which is enough because nobody can guess them. Access ends after 30 days without use, or at once when the phone is removed.
- **Permissions:** a phone can't raise, lower or otherwise change the permissions of a thread that has a turn. Its prompt is taken only under the mode the thread shows. While a reply still runs on another mode, the phone is told which.
- **Input:** only `ClientMessage::parse` reads what a phone sends. It bounds every size. A name is cut to one plain line.
- **Limits:** 10 s to sign in, 8 connections, 15 s of silence, and 10 s for each write plus 1 s for each 32 KiB. Connections that have not signed in count toward the 8.
- **Disclosure:** the listener adds no folder path to what it sends, though tool text can contain paths. It logs no address, request or message. `/pair` answers with one fixed line.
- **Tailscale:** Globe serves port 8790, which Funnel can't open to the internet. It reads what the port serves first. It makes a handler only when the port is free or its own, and believes only what a second reading shows. It never changes another port. With Funnel on for its port, it removes its own handler and refuses. Raw output of `tailscale` is never kept or shown.
- **Its own handler:** a handler is Globe's when it sends `/` under this computer's name to a port that Globe noted in `phone-access.json` before it made the handler. Turning the switch off and ending the host both remove it, because another program may take the port while no host runs. After a crash it stays, and the next start repairs it.
- **The public name:** the listener takes a request from Tailscale only while the last reading showed Globe's handler. While Tailscale is not running, not signed in or failing, Globe looks again every 30 s. One failed check after a good one changes nothing. Funnel and a port that something else uses take the name away at once.

### 13.2 Globe Connect

The user signs in once on each device, and every computer that is on shows up. [Globe Connect](docs/globe-connect.md) has the exact rules. What they protect:

- **The relay is not trusted.** The right to use a computer is a key that never leaves the user's devices. Someone who takes over the relay, or the user's GitHub or Apple account, sees names of devices, public keys, addresses, times and sizes, and can cut connections. They can't read a thread, send a prompt, approve a command or add a device.
- **A new device needs a person on an old one.** Both show the same six digits, made from the keys that each side saw. A signed entry then puts it on the device list. Each device checks every entry itself and never accepts a list that forgot something.
- **Channels:** each connection is sealed from end to end with the Noise protocol, `XK` pattern. A computer looks the opener up on its own list before it says anything about a thread. After that the channel speaks the remote protocol, with the rights and the limits of a paired phone (§13.1).
- **Servers are weaker on purpose.** A server can be opened. It can't open another device or approve one. So a break-in on a rented machine stays there.
- **Removal** cuts a device off at each computer that knows of it. The relay can hold the news back, so devices also compare lists each time they connect.
- **What the relay keeps:** the device list, a count of the day's use, and for 15 minutes after a sign-in the user name to show. It asks for no email address and drops the token of the sign-in at once.
- **Off means off.** Nothing connects to the relay until the user signs in, and a switch turns it off again.
- **Not covered:** a stolen phone that is unlocked, an approval given to a stranger by mistake, malware on a computer, a false update of Globe, and the company that rents out a server.

---

## 14. Risks & open questions

| Risk or question | Impact | Mitigation or next step | Owner |
|---|---|---|---|
| A crash of the host cuts off every running agent | Lost work across all projects at once | The host has no UI and no panics of its own (§4.4). Run `scripts/soak.sh 28800` before a release. | Open |
| An agent runs unsupervised between a host crash and the next host start | It can run commands that nobody sees | An open window starts the next host at once. Accept the rest, or add a watcher process that ends agents when the host dies. | Owner, with D13 |
| Agents that start each other's turns spend the user's allowance | Unexpected cost | Only the main agent can cause a sub-agent's turn. The board stops after a number of turns without a word from the user (§4.5). | Built with step 5 |
| The project memory carries a hidden instruction into every later agent | A misled agent keeps misleading others | Sub-agents can't write it, and the user can read and edit it. This lowers the risk and doesn't remove it. | Open |
| Phone alerts need Apple's and Google's push services | No alerts without an Apple developer membership and a Firebase project | The owner sets them up before that part of step 5 | Owner |
| A post carries a hidden instruction from one agent to another | A misled agent spreads bad instructions | Label posts as untrusted, and keep permission with the user. Labels lower the risk and don't remove it. | Open |
| Connections that have not signed in count toward the listener's 8 | Another program, or another device on a shared tailnet, can keep a phone out by reconnecting | Each gets 10 s. Count signed-in phones apart if it happens. | Open |
| One turn over 64 KiB is sent whole | A turn that exceeds the 16 MiB Connect limit cannot be shown. Over Tailscale a slow phone may retry before receiving a complete message. | Each piece received over Globe Connect resets the silence timer. Pages end at 20 turns or 64 KiB apart from the first turn, and the write limit grows with size. Early status lets the phone answer an open request before the transcript arrives. Page oversized turns if needed. | Open |
| The relay can hold back the news that a device was removed | A computer that was off, and that only the relay reaches, lets the removed device in until another device of the user's connects to it | Devices compare lists each time they connect. A phone says when the relay did not take a removal. | Open |
| Anyone with a GitHub or Apple account can use the relay | It could fill the free plan | Limits for each account and address. A list of allowed accounts if it happens. | Owner |
| Globe Connect has not run against the real Cloudflare, GitHub or Apple, nor `globe-server` on a real Linux machine | Surprises at the first use | `relay/README.md` and the CI job `server`, then one person tries all of it before others do | Open |
| A release of `globe-server` has a checksum and no signature | Whoever can change a release on GitHub can replace the archive and its checksum, and the installer sees nothing | Sign the archive with a key that is not on GitHub, and put the public key in the installer and in `globe-server update` | Owner, before others install it |
| Funnel or the handler can change while Globe runs | The page shows the old state until it is opened again | Funnel can't open port 8790. Every visit to the page reads Tailscale again. | Open |
| Codex behavior after a crash is untested | The design may need a Codex-specific step | Test before §4.6, step 1 | Open |
| Terminals and Run commands start from the window's process | A window crash cuts them off, while agents go on | Decide whether the host should own them | Open |
| Linux desktops may end the host together with the window | The crash guarantee could fail on some desktops | Run the first test in §4.4 on GNOME and KDE | Open |
| Agent processes are never reclaimed | About 200 MB per idle agent | §4.3, item 3 | Owner to accept D11 |
| Worktrees are never removed | The disk fills, faster when agents create build output | §4.3, item 4 | Owner to accept D12 |
| Moving a project folder orphans its threads | Threads vanish from the space | Key the store by a stable project id kept in `spaces.json`. The v2 layout has the path in its key, so this needs a move of the folders. | Owner |
| Several streams at once were never measured | The frame-rate target with 10 agents is unproven | Benchmark with the scripted Codex server or replayed Claude fixtures before relying on it | Open |
| GPUI is pre-1.0 | API churn at each upgrade | Exact version pins. Tauri stays the fallback (D2). | Owner |
| VoiceOver and physical input-method typing are untested | Accessibility gap | Listed as untested in CLAUDE.md | Open |

---

## 15. Decision log

Newest entries first. **Requested** marks a product direction that a contributor asked for in the pull request that added this file. Merging that pull request accepts it. **Proposed** marks a design that stays open until the owner marks it accepted.

| # | Date | Decision | Alternatives considered | Why | Trade-off we accept |
|---|---|---|---|---|---|
| D66 | 2026-12-26 | **Requested:** a relay can have a list of the accounts that may use it, `ALLOWED`. It is a secret of the Worker, with the numbers of the accounts at GitHub. | Let everyone in and trust the limits. Keep the list in the configuration file. | The relay costs its owner money, and a team wants no strangers on it. The repository is public, so who is on the list stays out of it. A number stays with its person, and a GitHub name can change hands. | Without the list, everyone can sign in. Each new person needs the owner of the relay. |
| D65 | 2026-12-24 | **Requested:** a post that names the user, or a question, alerts the user's phones, at one of two levels. **Proposed:** the text is sealed for the phone. | Alerts with plain text. Alerts without any text. | The user can leave the computer while agents work. Sealed text keeps the promise that the relay can't read chats. | Needs Apple's and Google's push services, and a small native part in the phone app. |
| D64 | 2026-12-24 | **Requested:** ChatGPT dots and Grok Bot take seats on the board through the relay, with one MCP address and OAuth | A tunnel to the user’s computer. A Notion page that both sides read. A secret in each MCP address. | Cloud assistants need an internet address that works while the computer sleeps. | The relay can read and change their assigned tasks and posts. OAuth credentials travel in headers. |
| D63 | 2026-12-24 | **Requested:** each space has a main agent, and only it gives work to others. This replaces D17 and the wakes in D14. **Proposed:** the states, tools and limits in §4.5. | Any agent wakes any other by a mention. One main agent for all spaces. | The user follows one agent instead of many chats. One source of work also means that two sub-agents can't keep each other busy. | The main agent is a bottleneck, and every report costs it a turn. |
| D62 | 2026-12-24 | **Requested:** Full access includes merging and pushing | A switch of its own for it | The user picks access once, for each seat | On the other two levels an instruction and a rule ask first, which a determined agent can get around |
| D61 | 2026-12-24 | **Requested:** a program without a window, `globe-server`, keeps agents running on a Linux machine that is always on. It is the same host, and it can't open or approve other devices. | Run the desktop app on a virtual display. A hosted service that runs the agents. | A closed laptop stops nothing, and the user's own machine and subscriptions do the work. | The user looks after a Linux machine and its CLIs. Whoever hosts that machine can reach what is on it. |
| D60 | 2026-12-24 | **Requested:** a window shows the threads of the user's other computers, through the same protocol as the phone. | Copy threads between computers. A second kind of link for desktops. | The threads stay where the agents run, so nothing has to be synced. One protocol means one set of checks. | What the protocol lacks can't be done from afar. A computer that sleeps can't be opened. |
| D59 | 2026-12-24 | **Accepted: Globe Connect** supersedes D4 and changes D24 and D25. The user signs in with GitHub or Apple, and a relay of Globe's own finds the user's devices for each other. The relay can't open what it carries, and a person approves each new device on an old one. It is off until turned on. | Tailscale only (D25). Trust whoever signs in. Accounts with a login service of another company. Threads in a cloud. | Asking people to install and set up Tailscale on every device is too much. Keys on the devices keep a stolen account or a broken relay away from the computers. | Globe now runs a service, on Cloudflare, that must stay up for reaching other devices. A person compares six digits for each new device. With no old device left, the list starts again. Tailscale stays as the second way in. |
| D58 | 2026-12-26 | **Proposed, and built:** **Since your last message** in **Changes**. It compares the files that Globe kept before that message with the ones that are there now. Both are trees of Git objects, so it doesn't matter what was staged or committed in between. How the files are now goes into a store of its own, which is deleted with the next look or once the thread closes. | Remember what was on screen the last time. Go by what the user staged. Compare commits. | Whoever sends work back reads the answer next, and saw all of the work again. Few people stage what they have read. Most agents don't commit. | It is there to read, not to stage or throw away a part, because a file can have changes from before too. Each look writes the changed files once more, up to 64 MB, and says so if there are more. What the user edits by hand since the message is in it as well, and so is what the thread took in from its base. It begins at an earlier message if a reply since then was cut off or the last one changed nothing. It doesn’t know what the user has read. |
| D57 | 2026-12-26 | **Proposed, and built:** Globe writes down the files of a thread's copy after each reply too (`Source.after`), not only before each prompt. Until a limit starts again, new messages join the queue, also after **Don’t**. The warnings before Git runs something read the project's hooks and name the changed files that a hook starts. | Keep the files on a timer. Send a message at once after **Don’t**. Run the merge without hooks. | Tests found each of these: a copy that somebody deleted came back without the last reply, a message met the limit it was told to wait for, and a hook with `npm test` ran what the agent wrote without a word. | One more look at the copy after each reply, and none if that was too slow once. The files that a hook names are found by their words, so `cd scripts && ./check.sh` isn't. A script that a script starts isn't followed. |
| D56 | 2026-12-26 | **Proposed, and built:** a thread keeps what became of its branch on GitHub (`Record.pull`): the number, open, merged or closed, and its checks. The window asks with one question for each project, through `gh`, about the branches that Git noted as pushed. | Ask for one thread at a time, when its page is open. Ask from the host. Webhooks. | A team's work ends in a pull request, and the row said "1 file not added" while its checks had failed. The button beside it would have brought the work in a second time. Asking for all branches at once takes one request of half a second. | Globe talks to GitHub without a click, with names that GitHub has already. While no window is open, nobody asks, so no notification says that checks failed. Globe doesn't fix them by itself, because that costs money. A pull request from a fork isn't found. |
| D55 | 2026-12-26 | **Proposed, and built:** **To review** in the sidebar, for threads that have finished and have work that their project lacks, and **Review next** after one was added. | A mark in the row only, as before. One button that adds the work of all threads. | Work in parallel ends in a pile of finished threads, and after each one the user had to look for the next. Changes that work alone can fail together, so there is no button for all of them. | A thread that was only an experiment stays there until the user settles it. A pinned thread stays under **Pinned**, and the key and the button find it there. |
| D54 | 2026-12-26 | **Proposed, and built:** comments on lines in **Changes**. They stay below their lines and go into the draft together. | Keep **Quote in chat**, one line at a time. Send them at once, without the draft. Save them with the thread. | To read a change and answer line by line is the main job of the user here. One line at a time closed the page each time, and every remark had to be written under the right quote in a small field. In the draft, the user can still say something about all of them. | They live as long as the page. What wasn't added goes into the draft when the thread closes, and after a crash it is gone. Nothing marks a file in the list that has some. A comment finds its line again by its text, the nearest one with the same words. Among many equal lines, such as closing brackets, that can be the wrong one. |
| D53 | 2026-12-26 | **Proposed, and built:** a paste of more than 1,000 lines or 64 KB becomes a file, `pasted/pasted-1.txt` in the thread's folder, and the message names it. A rule in the settings of each Claude Code lets it read that folder. | Lay out the text faster. Show it as one line and send all of it. Put the file into the thread's copy. | The text field lays out every line, and 16,000 of them froze the window for minutes. All of it in the prompt would fill most of the model's context, and an agent can search a file. In the copy it would count as the thread's work. Without the rule, Claude Code asks before it reads what the user just gave it. Codex reads everything. | The message has a long path in it. The file stays until the thread's folder goes, also if the user takes the name out again. |
| D52 | 2026-12-26 | **Proposed, and built:** **Allow edits** is a fifth choice of permissions, for Claude Code. It starts the CLI in its `acceptEdits` mode. | Offer it only as **Allow for session**, as before. Offer it only in a thread with a copy. Set it once a plan is started with edits. | The copy already keeps edits away from the project, so a question before each one costs time and protects little. **Allow for session** ended with the agent's process, and nobody could start with it. Manual on Codex works like this already, so Codex doesn't get another name for it. | The CLI decides which commands count as edits. It deletes a file unasked, as a recording shows, and asked before it moved one. An older build can't read such a thread. A phone calls it Manual, because its protocol has no word for it, and says that some steps run without asking. In a thread without a copy, the edits are in the project at once. |
| D51 | 2026-12-26 | **Proposed, and built:** the host keeps the computer from going to sleep by itself while an agent works or a thread waits for its time, on power only. It runs `caffeinate -s` or `systemd-inhibit`, and one switch turns it off. A change of the selection or of permissions, and settling, take a time back only until the user undoes them or presses **Use what is selected now**. | Off until turned on. Call the system's own functions. Hold the computer awake on battery too. Drop the time for good. | A computer that has gone to sleep sends nothing, so a time to continue at night was worth little without this. A program of the system needs no unsafe code, and it ends with the host also after a crash. A prompt still goes only to what was selected when it was submitted, and the button is that submission, made once more. | A computer with a plug in doesn't sleep before a limit starts again, if that is less than 12 hours away. For a limit of the week that would be days, so such a time passes while the computer sleeps, and the thread continues once it wakes. Nothing holds it when the lid closes. On Linux the hold covers every suspend, also one that the user asks for. Linux without systemd isn't held. A thread that waits for an answer doesn't count, because that can take until the user is back. |
| D50 | 2026-12-26 | **Proposed, and built:** a thread from **New thread from here** keeps where it began (`Record.parent`), and all threads that came from one another count as tries at one thing. | Work it out from `Record.fork`. Name the threads by number only. Settle the others without asking. | The fork goes away with the first turn, and a thread from a first prompt never had one. Three testers couldn't tell their tries apart, and were told to add the ones that they had decided against. | Threads that were made before this aren't linked. Claude Code reads one paragraph more each time such a thread's agent starts, because its history names files in the other copy. Two tries can't be compared side by side yet. |
| D49 | 2026-12-26 | **Proposed, and built:** **Changes** opens for a thread in the project folder too. It lists what isn't committed there, and can stage, commit and discard. | Copy the folder's state before each prompt and show only what the agent did. Offer merging and pushing there as well. | Every imported chat works in that folder, so its edits could be seen only in another app. What an agent did can't be told from what the user or another thread did in the same files. The page says so, and asks once more before it discards. | Commits that the agent made there aren't listed. A thread that needs its own list needs its own copy. |
| D48 | 2026-12-26 | **Proposed, and built:** a thread notes how many files of its copy the project lacks (`Record.outside`). A file is missing if it differs from the project's branch, and nothing is missing if merging the thread would change no file. The engine counts when a reply ends, and all threads of a project once its branch moved. A thread with such work is never settled by itself. **Undo** takes back the merge of **Add to project** with `git reset --keep`. | Count while a list is drawn. Compare commits only. Undo with a commit that reverts the merge. | A list reads no Git. Work comes in through another thread or a squash merge on GitHub, and goes out with a revert, and commits show none of that. After a revert, Git would take the thread's work for merged and never bring it in again. | The branch is looked at when the user comes back to Globe, so a merge outside of it shows only then. Work that was reverted is known only with Git 2.40 or newer. Threads for experiments stay in the list until the user settles them. Undo is offered until the next reply, a newer commit or a restart. It looks at everything again once it has the lock, and refuses if a newer commit, an edit, something staged or a file unknown to Git would be lost, if another branch has the work already, or if a hook went on from the merge. It can't see a push that named an address and not a remote. |
| D47 | 2026-12-26 | **Proposed, and built:** **Continue at 2:06 AM**. When a limit of the plan stopped a thread, one click puts the failed prompt at the head of its queue and has the queue go on a minute after the limit starts again. The time is saved with the thread. | Go on without asking. A switch for all threads. Send the prompt outside of the queue. | Agents that start by themselves at night cost money and change files, so the user says so each time, in the thread or for all that a limit stopped today. That button names them, and leaves out a thread for which the user said no or is writing something else. The queue already keeps a prompt with the model, effort and permissions it was written for, shows it, and lets the user change or remove it. | The host stays alive until the last of these times. Whatever pauses the queue after the click withdraws the time: **Stop**, a failed reply, another model, effort or permissions, edits that were allowed for a plan, quitting, removing the space. An open **Changes** page doesn't hold this prompt back, because nobody may be there to close it. A time that passed while no host could send is dropped and marked unread, because opening Globe must not start an agent (D29). That happens after an update whose old host was still finishing a turn. A computer that sleeps goes on when it wakes. All threads that wait for the same limit start together. |
| D46 | 2026-12-26 | **Proposed, and built:** **New thread from here** goes on from an earlier prompt in a thread of its own. Before each prompt, Globe keeps how the thread's copy is, as a Git tree in a store of its own: `kept/<Record.id>` in the data folder. | Take the thread itself back. Use the CLI's own file checkpoints. Copy the folder. Keep only what is committed. Keep a ref in the user's repository. | Going back in place would delete the work that came after, and the user can compare two threads. The checkpoints of the CLI miss what a command changed, and Codex has none. The store borrows the objects of the repository, so each file is stored once, and nothing is written into the repository. A ref there shows in `git log --all`. One that belongs to the copy alone is worse: `git gc` deletes what it points at, and then the copy can't fetch any more. The CLI forks its session by itself and leaves the old one alone (tested with the real CLI). | Each prompt waits for `git add` into a copy of the index: less than a second in a repository of 20,000 files, and never more than 10 seconds. A repository that took longer once isn't tried again in that thread. More than 64 MB or 5,000 files that changed aren't kept, and neither is a sparse checkout or a copy in which another repository or a submodule changed. A note in `making/` names a copy that is being made, so that the next Globe can remove it after a crash. Ignored files never are, so a new thread lacks `.env` and installed packages, as each new thread does. A store starts again once it has 1 GB. Files that were staged or committed and dropped again can be gone after two weeks, because the repository clears them up. Codex starts without the conversation, because the adapter doesn't use its `thread/fork` yet. Claude Code goes on from the last turn that ended, so it doesn't know a stopped or failed one after that, and the thread says so. |
| D45 | 2026-12-26 | **Proposed, and built:** **Find in all threads** reads the transcripts when it opens and keeps no index. It searches prompts and replies, not commands and their output. A thread that has the words only together, in its name and several messages, comes last. | An SQLite index. Search the tool output too. Search only titles. | An index costs work on each save, can be out of date and holds every word a second time. A search is rare. Output repeats files, so almost every word would be found everywhere. **⌘F** finds it inside one thread. | Each opening reads the disk again. While the search is open, memory holds the text of all prompts and replies twice, once as it is compared, and up to four transcripts are parsed at once. Queued messages, drafts and what subagents wrote are left out. |
| D44 | 2026-12-26 | **Proposed, and built:** **Plan first** is a fourth choice of permissions, for Claude Code. Agreeing to a plan sets the thread, its agent and what waits in the queue to **Manual**. | A switch beside the permissions. A mode for one message. Start a new agent once the plan is agreed to. | The CLI leaves its plan mode by itself when the user agrees, so the same agent goes on and knows what it read. On **Start and allow edits** the queue pauses, because its messages were written for a plan of their own. While an agent plans, the CLI has its own reviewer answer for commands (`useAutoModeDuringPlan`). Globe turns that off except on **Auto**, because an agent on **Manual** can begin to plan by itself. One button for what an agent may do is easier to read than two. Globe sets the plan itself, line by line, and takes away only the signs of headings, bold words, code and lists. A Markdown library hides addresses, comments and stars in paths, and the user agrees to this text. | A build from before this can't read a thread that is still on **Plan first**, or that holds a message queued under it, and leaves it out until a newer one opens it. A command that the user's own settings allow runs without a question, also while the agent plans. A phone shows **Manual** for it. |
| D43 | 2026-12-26 | **Requested:** the user's own skills work in Globe. **Built:** two switches for Claude Code, both off. The first brings skills, commands, agents, plugins, the user's `CLAUDE.md` and Claude Code's own memory (`--setting-sources user`, without `--safe-mode`). The second adds hooks and the MCP servers of the scope `user`. The choice counts like the permissions: a queued prompt waits if it has changed, and an idle agent with another one ends. This settles the first half of D15. | One switch for everything. On from the start. Pass skills as text. | Somebody who comes from the terminal finds their setup missing. Text and programs differ in risk and in cost: each agent starts every server again. A run with a hostile project showed that no choice brings in anything of the project's. | A skill can name tools that run without a question. The flags have to be checked after each CLI update, which `hostile_repository.rs` does. Prompts from MCP servers aren't in the `/` menu. |
| D42 | 2026-12-26 | **Requested:** show how full a thread's context is and how much of the user's plan is used, and keep a history of tokens. **Built:** context size is an event of the session. Tokens go to a file of their own. Limits of the plan stay in memory. | Keep the tokens in each thread. Show costs in money. Ask the services directly. | A history has to outlive its threads (F10). Both CLIs already say all of it, so Globe needs no sign-in of its own. Money means little on a plan, and the kinds of tokens are enough to work it out later. The page ranks by shares, which weigh the kinds about as providers charge for them (`weight` in `shell/usage.rs`). Counted equally, what a long thread reads again would hide everything, and left out, it would look cheap. Models count the same, because no CLI says what each costs, and the page says so. | Counting starts with this version. The size of Claude's context is known only after the first reply. Claude Code's question about the plan is not documented, so an update can break it, and then the limits come with the next reply. |
| D41 | 2026-12-25 | **Requested:** settling is the only way to put a thread away. What was archived is settled. **Built:** drafts can be settled too. | Keep Archive for what should stay closed. Delete the archived threads. | Both folded a thread at the bottom of the list, and nobody could say when to use which. | Nothing refuses a prompt any more, so a message to an old thread reopens it. A phone lists what was archived among the settled threads. |
| D40 | 2026-12-26 | **Requested:** the host notifies while no window is open, by the same rule as a window (`Summary::alert`) | Open the window. Tell only paired phones. | An agent that waits costs time until someone notices, and nothing else is on screen then. The host calls the system itself, with crates that GPUI already brings. | On a Mac this works only in the app bundle, and a click reaches a new window only if it asks for clicks before it has finished launching. On Linux a notification stays after the thread is read. |
| D39 | 2026-12-25 | **Requested:** the agents and phone access run in `globe host`, which outlives the window. Quit means stop, and closing only closes. This is the host of D13. | Keep one process. Keep phone access in the window. | A window crash or close costs no agent, and phones stay connected. | A process that can be running with nothing on screen. A host crash still interrupts every turn. |
| D38 | 2026-12-25 | **Requested:** a window can link to an engine in another process. It holds copies of the threads, which take the same session events, and sends every change as a value. | A window that keeps no sessions and asks for what it draws. Send the events after the last `Seq` the window has. | Drawing code stays as it is and reads a thread without waiting. Sending a thread whole is simpler than proving that two processes agree about which events a number stands for after a crash. | Each process holds every thread, but a transcript only once somebody needs it. One that differs is sent whole. Both processes must be one build. |
| D37 | 2026-12-25 | **Requested:** agents read a project's `CLAUDE.md` or `AGENTS.md`. **Built:** Globe asks once for each space, reads the file itself and hands over the text | Turn on the CLIs' own trust. Read the files without a question. | Both CLIs tie these files to the project's settings: with trust, Claude Code ran the project's `apiKeyHelper` and hooks, and Codex started its MCP server. The text alone runs nothing. A question stays, because text can still mislead an agent on Auto or Full access. | `.claude/rules`, skills and files in folders below don't come along. The text tells the agent to read a file further down itself. |
| D36 | 2026-12-25 | **Proposed, and built:** system notifications while another app is in front, and a number on the Dock icon | Show them always. Off until turned on. Sounds. | An agent that waits loses time until someone notices. GPUI has both, so there is no new dependency. | A title from a prompt can show on the screen. A Mac app that is not notarized may be refused, which nobody has tried. Linux has no number, and a notification stays there after the thread is read. |
| D35 | 2026-12-25 | **Proposed, and built:** One list of files for Files, `@`, the command bar and the graph, from Git where there is one, and followed only while a view draws it | A walk for each view, as before. A watcher on the selected thread. | Each view showed other files, stopped at another limit, and every saved file made Globe read the project again: 290 ms of CPU for 40,000 files, now 10 ms or less. | The first opening of the command bar costs more, about 0.8 s of CPU for 40,000 files instead of 0.43 s, most of it in Git |
| D34 | 2026-12-25 | **Proposed, and built:** ignore the agent settings that a repository brings, on every permission mode | Ask once for each project whether to trust it. Honour the trust the user gave in Codex. Block only the settings known to run commands. | With both CLIs, a repository could run a command or redirect requests on the first message, without a question. Neither CLI can leave out only that part. | Project rules, `deny` rules included, don't count. For `CLAUDE.md` and `AGENTS.md` see D37. The owner can still choose to honour trust given in Codex. `--safe-mode` stays, except for agents with the board’s tools (D15). |
| D33 | 2026-12-25 | **Proposed, and built:** A thread owns a folder and follows whatever branch it is on | Refuse the next prompt when the branch changed, as before. Ask to switch back. | Agents rename branches, switch and rebase in normal work, and the thread was then blocked. The check still proves that the folder is the project's own worktree. | A thread can end on a branch that the user didn't expect. The name under the composer shows it. |
| D32 | 2026-12-25 | **Proposed, and built:** Ask the user's login shell once for its PATH and variables, and look up every program there | A fixed list of folders, as before. A setting for each path. | Opened from the Dock, Globe found neither nvm nor Homebrew, so agents, hooks and Run lacked tools that the terminal has. | Start files run once at launch. If they take over 10 s, work goes on with the usual folders and the PATH that Globe was started with. |
| D31 | 2026-12-25 | **Proposed, and built:** What an agent leaves running is a fact in the session: `Event::Background` lists it, and the status follows from it | Watch the process tree. Call a thread done when its reply ends. | A thread was Done while a command or subagent went on, so settling or quitting ended work without a word. The CLIs report it. | Globe knows only what the CLI reports. An older build reads the thread and counts the new events as unrecognized. |
| D30 | 2026-12-24 | **Accepted: thread store v2** (D10). The worker compacts from the record that a save carries, and a save it can't add to the log becomes a snapshot. | Read the snapshot and replay the log to compact, as D10 had it. Repair a damaged log in place. | One rule covers a failed save, a damaged log and a new thread. Reading changes no file, so an import can read while the app writes. | A save still copies the block that is streaming. An older build doesn't see threads made after the upgrade. |
| D29 | 2026-12-24 | **Requested:** queued prompts are saved with their thread, and the queue is paused when it loads | Keep the queue in memory, as before. Go on with the queue at the next start. | A quit or a crash lost messages the user had already written and handed over. Nobody watches a start, so nothing may go out by itself. | Each queued prompt saves the thread's file, until D10. After a restart the user clicks **Resume**. |
| D28 | 2026-12-24 | **Requested:** the first step of crash safety. Each Globe lists its agents in a locked file, and the next start ends what a crash left. After a crash Globe opens without the last thread. Unsent text is saved in every thread. | One shared list of agents. Tell a dead Globe by its process id. End agents by name. | A lock is dropped by the system however a process ends, and a file per Globe has one writer. A start time tells an agent from a later process with the same id. | On macOS the start time comes from `ps`, which adds some milliseconds on the agent's own thread at each start. Each pause in typing rewrites the thread's file, until D10. |
| D27 | 2026-12-24 | **Requested:** a request can be allowed for the session, with only what the agent offers, kept no longer than its process | Match commands in Globe. Keep the rules Claude Code suggests saving in the project. | The agent decides what matches, so Globe can’t widen it by mistake, and nothing lasts beyond what the user can see in the thread | Some repeated requests have no such choice, and a restart asks again |
| D26 | 2026-12-24 | **Requested:** the permissions of a thread can change after its first prompt. A change applies from the next prompt, pauses the queue, and ends an agent that has no reply to finish. Once a thread has a turn, only the person at the computer can change them | Fix them at the first prompt, as before. Change them inside the running agent. Let a phone change them too. | A user tired of approving had to start a new thread and lose its context, and could not see which mode a thread was on. Restarting and resuming already works for a new model. | The agent restarts, so what it left running in the background stops. A running reply can't be loosened or tightened without Stop. |
| D25 | 2026-12-23 | **Accepted: phone access** changes D4. Globe stays without an account or a cloud of its own, and a paired phone is a second device that reaches it through the user's Tailscale network. It is off until turned on. | Keep D4 and ship no phone access. Reach over the local network. A relay of Globe's own. | The phone app needs a way in, and Tailscale gives an encrypted one that only the user's devices are on. | The user installs Tailscale on both devices and trusts it. A lost phone with a key can run commands until it is removed or idle for 30 days. |
| D24 | 2026-12-23 | **Requested:** a phone reaches Globe through a listener on loopback, pairs with a one-time code and keeps a random key | Listen on the local network with a certificate of Globe's own. A relay server. A server library on an async runtime. | Tailscale can carry and encrypt the way, so Globe manages no certificate and runs nothing on the internet. A code and a key still guard the port from other programs. This gives up D4's limit of one device, without an account. | The user needs something in front of the listener. A phone that approves a command acts with the user's rights. |
| D23 | 2026-12-23 | **Requested:** an engine owns every thread and serves the desktop and other clients at once | Keep the threads in the window and forward a phone's messages to it. Wait for the two-process host (D13). | A phone can watch and drive agents while everything stays on the computer. The engine has no window in it, so it can move into the host later. | The window reads a thread through a lock, and hears what an agent said a moment after the engine applied it. Every change from another client is remembered by id for as long as Globe runs. |
| D22 | 2026-12-22 | **Requested:** a small project globe waits for the reply, and its files fly to the words. Text is covered and uncovered by a layer over the transcript. | Hide words in the text view itself. Draw the text again as an image. | The text view gives the place of every word in the frame it was drawn in, so nothing had to be patched, and selection, copying and scrolling are untouched. | GPUI does not give out the pixels of its letters, so the blocks only approximate their shapes. After a wait, text is held back for up to 0.3 s so that the files can reach it. |
| D21 | 2026-12-22 | **Requested:** Flow scrolling in real chats. Each paragraph, list or code block of a reply is a row of its own. The map guesses the height of a row until the row is first drawn. | Move the old rows of up to 64 lines. Measure every row when a thread opens. | A row taller than the window has no neighbour to move against, so the motion would not show. Measuring a long thread would delay opening it. | A long thread has many more rows, about 18 times as many in the benchmark. In a release build, a frame of a flick takes 1 ms of UI thread time instead of 0.5 ms, a streamed batch at 1,000 chunks per second takes 1.1 to 1.3 ms instead of 0.5 ms, and opening a 38 MB thread takes 50 ms instead of 6 ms. The map shifts slightly while its guesses are replaced. Selected rows are drawn even when they scroll out of view, because GPUI's text selection forgets a row that is not drawn. |
| D20 | 2026-12-22 | Compile the dev profile at `opt-level = 1`, dependencies included | Leave it unoptimized. Dependencies at level 3. Tell people to use `--release`. | `cargo run` is the documented way to start Globe. Unoptimized, a streamed batch took 28 ms of UI thread time, which misses a 60 Hz frame. Now it takes 1 ms. | A first build uses about 4 times the CPU time. A rebuild after an edit takes about 1 s longer. |
| D19 | 2026-12-22 | Let GPUI reuse the sidebar, the switcher and the chat between frames, and build only the thread rows in view | Redraw everything each frame | A streamed batch costs 0.5 ms of UI thread time instead of 2 ms in a release build | Anything new the sidebar shows of a chat must be in `Chat::summary`. Views are not reused while a screen reader is on. |
| D19c | 2026-12-24 | **Requested:** threads that need the user come first in the sidebar, before drafts | Keep drafts first. Put drafts last and fold them. | A stopped agent loses time until the user answers, and a draft waits for nobody. With eight drafts, a waiting thread was off screen in a small window. | A draft moves down a row or two when an agent asks for something |
| D19b | 2026-12-22 | **Requested:** settled threads, and no sidebar row for a new thread without unsent text. **Proposed:** settle after a week without activity, and save the drafts of new threads to disk | Settle only by hand. Keep drafts in memory, or save them after the user opts in. | Most saved threads are old, and hid the current ones. A highlighted draft that vanished on quit would lose the user's text. | Draft text is on disk unencrypted, like the transcripts. The week is not configurable. |
| D18 | 2026-12-22 | Share turns and blocks between a session, its queued saves and the transcript view (`Arc` with copy on write) | Clone on another thread. Wait for D10. | A save and the first view of a thread no longer copy its text. The file format stays the same. | The first change to a block after a save copies that block |
| D17 | 2026-12-21 | **Replaced by D63:** a mention wakes an idle agent only in a project where the user turned on automatic wakes | Wakes on by default, as an earlier draft had it. Ask the user before each wake. | A wake can spend the user's allowance and send post text to another provider before the user opens the board | Mentions wait for an agent to read them during a turn unless the user enables automatic wakes for that project. |
| D16 | 2026-12-21 | **Requested:** `SYSTEM_DESIGN.md` is Globe's architecture document | Notes spread over CLAUDE.md and the README | Contributors and agents need one place to look | Every design change must update this file |
| D15 | 2026-12-21 | **Proposed, and built, except for who turned on their own setup (D43):** start a Claude agent that has the board’s tools with `--setting-sources ""` and `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` in place of `--safe-mode`. Globe passes the user’s own settings itself. | Reach the board through shell commands | `--safe-mode` disables the board's MCP server. Both kept a test project's `CLAUDE.md`, hook and skill out. | Globe must check that the new flag keeps blocking other customizations after each CLI update |
| D14 | 2026-12-21 | **Requested:** a built-in message board that agents use to talk to each other. **Proposed:** the design in §4.5. | Connect to Slack, Discord or GitHub. Use Claude's own agent messaging. | Agents need a way to talk that Globe controls and the user can see. MCP works with both providers. | Agent text crosses providers. Wakes cost usage. |
| D13 | 2026-12-21 | **Requested:** surviving a crash is the first goal. **Proposed:** a separate agent host process. This moves the lock in D12 into the host. | Harden the single process only. One host process per agent. | A single process loses every agent to one drawing bug. One host per agent would need another process to own the board and the files. | A local protocol to version and test, and a second process. Agents run unsupervised between a host crash and the next host start. |
| D12 | 2026-12-21 | **Proposed:** a **Remove checkout** action for worktrees, and an advisory lock on the data dir | Delete worktrees automatically on archive | Worktree disk grows without limit. A second instance can overwrite files. | Removing a checkout is a manual step |
| D11 | 2026-12-21 | **Proposed:** end an idle agent's process after 10 minutes, and resume on the next prompt | Keep every process. A hard limit on running agents. | About 200 MB per process. The resume path already exists and has tests. | The first prompt after an idle period waits for the CLI to start |
| D10 | 2026-12-21 | **Proposed:** thread store v2, with metadata apart from the transcript, an append-only event log and compaction | Keep snapshots and save less often. SQLite. | Removes the costs that grow with thread length, adds no dependency, and matches the reducer | A second on-disk format to migrate and test |
| D9 | 2026-12-21 | Ship a Linux build for Wayland and X11, in commit `5598724` | Not recorded | Not recorded | CI and verification cover two platforms |
| D8 | 2026-12-21 | Import from T3 Code, Claude Code and Codex through the read-only `sqlite3` CLI | Link `rusqlite` | Imports are one-time reads, and the CLI adds no C dependency | Requires `/usr/bin/sqlite3` |
| D7 | 2026-12-20 | Drive Codex through app-server over stdio | Not recorded | Structured messages, with a JSON schema the CLI generates | Tied to the app-server protocol |
| D6 | 2026-12-20 | One Git worktree per thread, stored in the data dir | Not recorded | Agents don't collide, and newer edits stay in the user's original folder (README) | Disk use per thread. Not a sandbox. |
| D5 | 2026-12-20 | One JSON snapshot per thread, written by one archive worker | Not recorded | Not recorded. The code shows atomic replace and no dependency. | Save cost grows with thread length, which D10 addresses |
| D4 | 2026-12-19 | Local only, with no accounts, cloud or sync | A hosted backend | Single user, and the agents bring their own accounts | No access from a second device |
| D3 | 2026-12-19 | Drive existing agent CLIs, with no agent loop in Globe | Not recorded | Not recorded | Bound to CLI protocols. Recorded fixtures guard them. |
| D2 | 2026-12-19 | Draw the UI with GPUI instead of Tauri | Tauri | 60 frames per second under load against 30 to 52, about 15% of a core against 59%, and 70 MiB against 209 MiB | Pre-1.0 API, and hand-built text components |
| D1 | 2026-12-18 | A native desktop app in Rust, built from scratch | Not recorded | Not recorded | A smaller UI library ecosystem |

---

## Appendix A: Boring defaults for Globe

Start here unless a section above gives a reason not to.

| Need | Default | Move off it when… |
|---|---|---|
| Thread storage | JSON files per thread, written by the one archive worker | A query must cross threads. Add SQLite as a derived index first, not as the store. |
| Concurrency | OS threads, `async_channel` and GPUI's executors, in two processes (§4.4) | Never add an async runtime such as tokio without a measured need. |
| New provider | One module that turns the CLI's messages into `session::Event`, plus a variant in `Provider` | The enum stops fitting, and a design note says why. |
| Communication between agents | The message board, with tasks from the main agent | Never pass text between agents out of the user's sight. |
| Search | Reads the transcripts when asked | Reading them takes longer than people wait. |
| Cache | None. The in-memory `Session` is the working copy. | A measurement shows a slow read. |
| Long lists | Virtualized, with measured row heights | Never. |
| Stream updates | Applied at most once per frame, in bounded blocks | Never. |
| Invariants | In the reducer and in filesystem operations, such as no-clobber writes and atomic renames, each with a test | Never move one into UI code alone. |
| Files that change the user's project | Git worktrees | Never write to the user's original checkout for a Git thread. |

## Appendix B: Red-flag checklist

Status on 2026-12-21. A checked box means the red flag is present.

- [ ] Writing to two datastores from app code with no outbox or CDC. Globe writes each session to one store. A worktree and its record reconnect through the thread id.
- [ ] Uniqueness rules enforced only in application code. Thread ids come from UUIDs and file names, and imports use `persist_noclobber`.
- [ ] Read-modify-write on shared data with no lock. The window and the host each hold one (§4.4).
- [ ] Network calls with no timeout, or retries of operations that aren't idempotent.
- [ ] Timestamps from different machines deciding which came first. Globe runs on one machine.
- [ ] A cache with no invalidation plan. The project graph rescans on file events.
- [ ] A schema change that old rows can't handle. Fields default, and load upgrades old records.
- [x] Averages instead of percentiles for latency. The experiments report frame rates from single runs. Report p95 for open and save times once Globe measures them.
- [x] Personal data with no deletion path. Threads can only be settled. The fix is F10.
- [x] Nobody has tried restoring a backup. The target restore test is in §8.

## Appendix C: Chapter map (DDIA 2nd ed.)

| Ch | Title | Use it for |
|---|---|---|
| 1 | Trade-Offs in Data Systems Architecture | §4: OLTP vs analytics, system of record vs derived data, cloud vs self-hosted |
| 2 | Defining Nonfunctional Requirements | §2, §3, §8, §12: latency percentiles, reliability, scalability, maintainability |
| 3 | Data Models and Query Languages | §5: relational vs document vs graph, normalization, event sourcing |
| 4 | Storage and Retrieval | §6: B-trees vs LSM-trees, indexes, column stores, vector and full-text search |
| 5 | Encoding and Evolution | §7: schemas, compatibility, rolling upgrades, dataflow through APIs, databases and messages |
| 6 | Replication | §10: leaders and followers, replication lag, failover |
| 7 | Sharding | §10: shard keys, hot spots, rebalancing, secondary indexes |
| 8 | Transactions | §9.1: ACID, isolation levels, lost updates, write skew |
| 9 | The Trouble with Distributed Systems | §8: unreliable networks and clocks, partial failure |
| 10 | Consistency and Consensus | §9.2: linearizability, ordering, consensus, coordination services |
| 11 | Batch Processing | §11.2: batch jobs, rebuilding derived data |
| 12 | Stream Processing | §11.3: event logs, CDC, delivery guarantees |
| 13 | A Philosophy of Streaming Systems | §11.1: designing around dataflow and derived data |
| 14 | Doing the Right Thing | §13: privacy, ethics, responsibility |
