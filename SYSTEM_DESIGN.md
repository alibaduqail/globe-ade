# System design: Globe

> **Status:** Living doc · **Owners:** the repository owner makes decisions. Agents keep the file current.
>
> Grounded in *Designing Data-Intensive Applications*, 2nd ed. (Kleppmann & Riccomini). `[Ch N]` points to the chapter to read when a section feels hard.

This is the architecture document for Globe. Every design choice lives here or is linked from here.

Globe is a local, single-user desktop app. It has no server beyond a listener for the user's own phone (§13), so the template's questions about replication, sharding and request throughput mostly don't apply. The scaling questions that do apply are local. How many agents can run at once? How many threads and projects does one person keep? How large does one transcript grow?

When two goals conflict, use this order: agents and their work survive a crash, then the window stays responsive, then memory stays low, then new features.

This file does not cover terminals, Run commands or split views.

[Remote access and mobile clients](docs/remote-mobile-design.md) is a proposal for extending this design to iOS and Android. Its choices remain open until recorded here. Phone access is built: the listener in `crates/globe-remote`, its page in Settings and the phone app in `mobile/` (§4.1, §13.1, D23 to D25). The separate agent host is not.

Most sections separate what the code does today, marked **Now**, from the planned design, marked **Target**. A target item stays a proposal until the decision log in §15 marks it accepted.

---

## How to use this file

- Read this file before you change thread storage, the agent runtime, the session model, the message board, worktrees, imports, or anything that runs off the UI thread.
- [CLAUDE.md](CLAUDE.md) holds the code rules and the tests that enforce them. This file holds the data model, the failure modes and the scaling plan. If the two disagree, fix the wrong one in the same change.
- Add a line to the decision log in §15 for every real choice. Don't delete old entries. Add a new entry that supersedes the old one.
- A section marked N/A keeps its one-line reason, because it shows that someone asked the question.

### Instructions for AI coding agents

- Read this file before you write code that touches `crates/globe-engine`, `globe_core::runtime`, `globe_core::session`, `globe_core::git` or `crates/globe/src/migration.rs`.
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
- No accounts, cloud service or sync. Globe keeps its state on the local machine. The agents call their own model services.
- No multi-user or shared workspaces. The message board connects one user's agents. It is not a team chat between people.
- No security sandbox. A worktree separates changes. It does not contain a hostile agent.
- No copy of Arc's branding or exact visuals.

**Context diagram, as built today.** §4.4 shows the target.

```
                  +------------------------- Globe process ---------------------------+
[User] --input--> | UI thread (GPUI): Shell > Space > Chat > Live transcript view     |
                  |        | asks                  ^ told what changed                 |
                  |        v                       |                                   |
                  | Engine: every thread, each behind its own lock                     |
                  |        ^ updates, bounded at 1,024, one reader thread per agent    |
                  |        |                                                           |
                  | Runtime worker, one per live agent ----- stdio -----> [claude CLI] ------> Anthropic API
                  |                                          stdio -----> [codex app-server] -> OpenAI API
                  | Archive worker, one per app ------------ files -----> [Data dir]           |
                  | Background executor -------------------- git CLI ---> [Project repo and worktrees]
                  |                     -------------------- ignore, notify -> [Project files] |
                  |                     -------------------- sqlite3, read-only -> [T3, Claude Code, Codex state]
                  +--------------------------------------------------------------------+
```

The data dir is `dirs::config_dir()` joined with `Globe ADE`. On macOS that is `~/Library/Application Support/Globe ADE`. On Linux it is `~/.config/Globe ADE`. It holds `spaces.json`, `threads/v1/` and `worktrees/`.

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
| F7 | developer | pin, rename, settle and archive threads, and find unsent new threads at the top of the sidebar | Should | `chat.rs`, `thread.rs`, `shell/threads.rs` |
| F8 | developer | see a map of how a project's files reference each other | Should | `index.rs`, `graph.rs` |
| F9 | developer | import chats and projects from T3 Code, Claude Code and Codex without overwriting my local copies | Should | `migration.rs`, `discovery.rs` |
| F10 | developer | delete a thread and its worktree | Should | Target only, see §13 |
| F11 | developer | search text across all threads | Could | Target only, see §6 |
| F12 | developer | tell one main agent for each project what I want, choose its model and those of its sub-agents, and follow all of it in Main Chat | Must | Target only, see §4.5 |
| F13 | agent | take a task from the main agent, post on the board, and reach the user by name | Must | The host does it (§4.5). No screen shows it yet. |
| F14 | developer | get an alert on my phone when an agent needs me, or for every status update, and answer it there | Must | Target only, see §4.5 |
| F15 | developer | give a seat to an assistant that runs on its maker's servers | Should | Target only, see §4.5 |

### 2.2 Nonfunctional requirements

The scale target is about 10 times a heavy user today: 1,500 threads, 5 GB of transcripts, 50 spaces, a largest thread of 50 MB and 10 agents running at once. §3 shows where these numbers come from.

| Quality | Target | Now |
|---|---|---|
| **Crash safety** | A window crash stops no agent and loses no event. A crash of the agent host loses at most 2 s of the text the host received. The next host ends leftover agents before any thread resumes. | Not met. Agents run inside the window's process, so a crash cuts off all of them (§8). |
| **Memory** | Globe's own processes stay under 300 MB with 10 agents running. An idle agent holds no process. | One GPUI experiment used 70 MiB for one stream. The finished app is unmeasured. |
| **Frame rate** | 60 displayed frames per second on a 60 Hz display while the visible chat streams 1,000 chunks per second and up to 10 other agents stream | The GPUI experiments measured 60 displayed frames per second at 1,000 and 10,000 chunks per second for one stream (2026-12-19, M2 MacBook Air, one run each). Several streams at once are untested. |
| **UI thread work per save** | Under 1 ms, whatever the thread length | A save shares the turns with the archive worker instead of copying them. It takes 0.02 ms of UI thread time for a 38 MB thread (§3). |
| **Startup to a usable sidebar** | Under 500 ms, whatever the total transcript size | Each space parses every one of its threads at startup, archived threads included. The space on screen loads first, so with 1,500 generated threads (about 140 MB) its sidebar is ready after 31 ms of the headless benchmark. Starting the window adds a few hundred ms (§3). |
| **Open a thread** | p95 under 300 ms for a 50 MB thread | Every thread is already in memory, because startup paid for it. |
| **Durability** | No loss of acknowledged prompts or finished turns. At most 2 s of streamed text lost on a crash or power loss. | Not met. A crash loses everything since the last successful save. `Thread::receive` checks the 2 s limit only when another update arrives, so text that arrives just before a long pause stays unsaved for the whole pause. In a test on 2026-12-21, a reply was still missing from the disk after a 5 s pause. A checkpoint (prompt sent, turn started, request opened, turn finished, process exited) queues a save at once, but that save waits behind other archive jobs, including worktree creation. A crash can therefore lose an acknowledged prompt or a finished turn. Text that an agent writes after Globe crashes never reaches Globe's transcript. |
| **Disk writes while streaming** | Proportional to the bytes streamed | Proportional to the thread size times the save count: about 19 MB/s for a 38 MB thread (§3). |
| **Concurrent agents** | 10 running at once without UI slowdown. An idle agent holds no process. | A chat keeps its CLI process until the process exits, the chat is settled or archived, or Globe quits. There is no limit. |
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
| Disk writes while one large thread streams | about 19 MB/s, or 68 GB per hour | `Thread::receive` rewrites the 38 MB snapshot about every 2 s while text keeps arriving. Inferred from the measured size and the code. |
| Archive worker load | about 65 ms per save of a 38 MB thread, or 3% of one core for each large streaming thread | Serialize plus write, every 2 s. All saves share the one archive thread. Its queue is unbounded. Queued saves share every turn and block that has not changed since. |
| Startup parse | at least 0.4 s and 410 MB resident now, at least 5 s and 5 GB at the target | Parse ran at about 1 GB/s in the benchmark. Every space loads every thread at startup. Inferred lower bound. |
| Memory per agent process | 160 to 200 MB resident | Two `claude` processes on one Mac, sampled once with `ps` on 2026-12-21. This is a sample, not a profile. |
| Ten idle agents | about 2 GB resident | 10 times 200 MB. Inferred. |
| Memory of an agent host with no UI | 1.6 MiB with no agents, 4.6 MiB with 10, 12.4 MiB with 50 | Measured on an Apple M3 Pro with a release build, one run each. The test process used `globe_core::runtime` to supervise fake agents that only sleep. It held no transcripts, so a real host uses more. |
| Message board | about 200 KB per day, 73 MB per year | 10 agents, 20 posts each per day, 1 KB per post. Assumed, not measured. |
| Worktree disk | one full working copy per Git thread, plus any build output the agent creates | `git::create` adds worktrees. No code removes them. |
| Project graph | at most 320 files listed, 20,000 entries visited and 128 KB read per file | Constants in `index.rs`. Its cost does not grow with the project. |
| Stream rate | 10,000 chunks per second at peak | The GPUI experiment. The UI applies updates in batches of up to 2,048. |

**Verdict:** One machine is enough at the target scale. The limits come from the storage design and the process lifecycle, not from hardware.

1. Each save rewrites the whole transcript, so the cost grows with thread length.
2. Startup parses every transcript of every project and keeps all of them in memory.
3. Globe never reclaims agent processes or worktrees.

§4.3 removes each limit without a database or a new dependency.

**Where the memory goes.** Rust keeps Globe's own share small. It does not change the agents' share, because each agent is a separate CLI process that Globe doesn't write. With 10 agents, the CLIs use about 2 GB and Globe uses a small fraction of that. Ending idle agents (§4.3, item 3) saves more memory than any change to Globe's own code.

---

## 4. Architecture  `[Ch 1]`

### 4.1 Components

| Component | Responsibility | Tech | Why this |
|---|---|---|---|
| UI shell | Window, spaces, sidebar, settings, model picker, project graph view. **Phone access** in settings turns the listener on, shows the pairing code and removes phones (`shell/phone.rs`). | GPUI 0.3.0 and gpui-component 1.0.0, crate `globe` | GPUI held 60 frames per second where Tauri fell to between 30 and 52 (D2). |
| Transcript view | Turns a `Session` into bounded, virtualized blocks. Applies stream updates at most once per frame. | `live.rs`, `live/chunks.rs` | In the Tauri prototype, re-rendering a whole growing message per chunk cost 25 times more. |
| Scroll motion | Lets the rows on screen trail the scroll on springs, and draws the map of the conversation beside them. | `flow.rs`, `live/drift.rs` | The list lays out its rows before it places the first one, so the motion uses the sizes of the same frame (D21). |
| Waiting globe | Shows the files that the agent opens on a small copy of the project graph, then lets the words of the reply sharpen. | `live/reveal.rs`, `graph/small.rs` | It paints over the transcript, which lays out and owns the text as before (D22). |
| Session model | Agent-neutral reducer over `Event`s. Numbers each event with `Seq` and derives the status. | `globe_core::session` | State changes in one place, independent of the provider, and tests run without GPUI. |
| Provider adapters | Translate CLI messages into `Event`s, and `Command`s into CLI messages | `globe_core::claude` for stream JSON, `globe_core::runtime::codex` for app-server JSON-RPC | Wire formats stay behind one boundary. Recorded fixtures are the ground truth. |
| Agent runtime | One OS thread and one child process group per live agent. Orders writes and reads, and enforces **Stop**. | `globe_core::runtime` | A process monitor runs apart from the message queue, so **Stop** works even when output is blocked. |
| Engine | Owns every thread, the model lists and the list of spaces, and is the only one that asks for a thread to be saved. Applies agent output on its own threads. Serves the window and, through the same types, other clients: watches, and changes that carry an id. A window can also hold copies of the threads of an engine in another process, through the link (§4.4). | crate `globe-engine`, `engine.rs` | A busy window holds up no agent, and two clients can't save over each other. |
| Phone listener | The network edge for a phone: a WebSocket server on 127.0.0.1, pairing and the list of paired phones. Speaks `globe-protocol` and decides nothing about threads. Nothing listens until the user turns **Phone access** on. | crate `globe-remote` | One thread accepts and each connection has its own, so a slow phone holds up only itself. `async-tungstenite` on `async-io` adds no async runtime. |
| Tailscale publisher | Has `tailscale serve` bring phones to the listener, and takes that down again (§13.1) | The `tailscale` program, in `globe_remote::Tailscale` | Tailscale carries and encrypts the way, so Globe manages no certificate and runs no server on the internet (D24, D25). |
| Archive worker | One thread that loads and saves thread records and creates worktrees, in FIFO order | `archive.rs`, `history.rs` | File and Git work stays off the UI thread. One writer means saves never race each other. |
| Primary store, the system of record | Thread records, the project list and preferences | JSON files in the data dir | No dependency, readable by people, atomic replace. |
| Git | One worktree per thread, plus changes, commit, merge and push | The `git` CLI with a 90 s timeout, no prompts and a process-group kill, in `globe_core::git` | Uses the user's own Git configuration and credentials. |
| Derived data | Project graph, sidebar list, transcript blocks | `index.rs` with a `notify` watcher on the active space, all in memory | Globe can rebuild each one from files and sessions at any time. |
| Imports | Read other apps' history once, when the user asks | `/usr/bin/sqlite3` in read-only mode, and JSON lines, in `migration.rs` | A one-time read doesn't justify an SQLite dependency (D8). |
| External services | Claude Code CLI, Codex CLI, their model APIs and their accounts | Child processes | Globe has no agent loop or account system of its own (D3, D4). |
| Agent host | Runs the agents, writes every thread file, runs phone access and keeps the message boards. Has no UI. | The same `globe` binary, started as `globe host`, crate `globe-host` | A crash in the window can't reach it (§4.4). |
| Message board, without its screens | One main agent, its tasks and all posts of a project | An append-only log in the host, and MCP tools for the agents | Works the same for Claude Code and Codex (§4.5). |

### 4.2 Key questions

- **System of record vs derived data.** Three systems of record each own different facts.
  - Globe's data dir owns what the user saw and chose: transcripts as displayed, titles, pins, settled and archive state, the drafts of new threads, model choices, the worktree for each thread and the project list.
  - The provider owns the agent's own context. Globe stores only the provider's session id in `Source.session` and resumes with it. If the provider has lost that session, Globe keeps the old id and does not start a fresh session on its own. With Claude the turn fails, as the fixture `resume-missing.jsonl` shows. With Codex no turn starts (§8). A failed resume says so and offers **Start fresh**, which clears the id (§8). After that, the user can pass context with the explicit handoff.
  - Git owns the code. Globe never copies file contents into its store.

  The project graph, the transcript blocks in `Live` and the sidebar list are derived. A future search index would be derived too. Globe must be able to rebuild each of them from the systems of record.
- **Operational vs analytical.** Operational only. Each `Session` counts its own diagnostics. Globe has no analytics or telemetry.
- **Cloud services vs self-hosted.** Local only, by design. See the non-goals.
- **Monolith vs services.** One binary. `globe-core`, `globe-engine` and `globe-remote` have no GPUI and no UI. `globe-engine` holds every thread, its rules and the engine that owns them. `globe-remote` lets a phone reach the engine. `globe` is the app. The binary runs as two processes, a window and an agent host. The reason for the split is crash isolation, not scale.

### 4.3 Target architecture for scale

Four changes remove the limits from §3. §4.4 then moves the agents and the archive worker out of the window's process. Each change ships on its own and ends with a test that proves it.

1. **Thread store v2: metadata apart from the transcript, and transcripts loaded on open.** Each thread gets a directory. A small `meta.json` holds the title, settled and archive state, pin, draft, model, effort, permissions, sources, worktree, origin, `updated_ms` and turn count. The sidebar reads only the `meta.json` files. A chat loads its transcript when the user opens it. Unload transcripts from memory only after a measurement shows memory pressure.
2. **Append-only event log with compaction.** `Session` already folds numbered events (§5.1), so store the events instead of the whole session. The thread buffers the events since its last flush and sends only those to the archive worker. The worker appends them to `events.jsonl`, one `{"seq": n, "event": ...}` object per line. The worker compacts on its own thread. When the log grows larger than the snapshot, the worker reads `snapshot.json`, replays the log, writes a new snapshot with a temporary file and a rename, then truncates the log. Load reads the snapshot and replays each event whose `seq` is at or above the snapshot's next sequence number, so every crash point converges (§8).
   - Keep one row per event, and never merge rows. `Session::apply` numbers each event it applies, so a merged row leaves `next_seq` too low, and a crash before the truncate then replays text twice (§8).
   - Flush on a timer that starts when the first unsaved event arrives, so text reaches the disk within 2 s even if the agent goes quiet. Flush a checkpoint event at once. A prompt or a finished turn counts as acknowledged only after its row is synced to disk.
   - Create worktrees on a different thread, so that a slow checkout can't delay an append.
   - UI thread work per save becomes proportional to the new events.
   - Disk writes become proportional to the log's bytes. Each row adds about 60 bytes to its chunk of text. Compaction runs only after the log outgrows the snapshot, so it adds at most about twice the log's bytes.
   - Each queued archive job holds only new events, so queue memory follows the stream rate.
   - The change needs `Serialize` and `Deserialize` on `Event` and the types it holds. It needs no new mutation API, because replay calls `Session::apply`.
3. **Agent process lifecycle.** End an agent's CLI process after 10 minutes idle, when the session status is `Idle` and no request is open. The next prompt resumes the provider session with the saved id, the same way `Record::resume` resumes after a restart. Show the count of running agents in the sidebar. Add a hard limit only if 10 running agents measurably slow the UI.
4. **Worktree lifecycle and a data dir lock.** Add a **Remove checkout** action for archived or merged threads. It runs `git worktree remove`, which refuses a dirty tree, then `git worktree prune`. Never remove a worktree that has unmerged commits or uncommitted changes without the user's confirmation. At startup, take an advisory lock on a `lock` file in the data dir, so that a second Globe instance can't write the same files or resume the same provider session. After §4.4 ships, the agent host holds this lock.

Not planned: a database, an async runtime or a plugin system for providers. §6 names the condition that would justify SQLite.

```
UI thread                                 Archive worker, one per app            Data dir
Thread.record_event -> Session::apply -> Seq
   | events since the last flush ------> Append(thread, events) ------------> threads/v2/<project>/<thread>/events.jsonl
   | metadata changes ------------------> Meta(thread, meta) ----------------> .../meta.json      atomic replace
   |                                      Compact(thread), log > snapshot ---> .../snapshot.json  atomic replace, then truncate the log
Sidebar <------------------------------- List(project): meta.json files only
Opened chat <--------------------------- Load(thread): snapshot.json, then replay events.jsonl
```

### 4.4 Crash safety

No design can promise that an app never crashes. This one makes crashes rare, and makes sure that a crash of the window costs no agent work.

**What a crash does today.** The window and the agents share one process. In GPUI 0.3.0 for macOS, the callbacks that draw the window and handle input are `extern "C"` functions, such as `display_layer`, `step` and `handle_view_event`. A Rust panic inside one of them aborts the whole process. One drawing bug therefore takes down every agent's supervisor at once.

Three tests on 2026-12-21 started a real Claude agent through `globe_core::runtime`, then aborted the host process in the middle of a turn. The CLI was version 2.1.354.

| The agent's task | How long the agent ran after the crash | What happened |
|---|---|---|
| Write a long reply | 17.9 s | It finished the reply. The full text is in Claude's own log and not in Globe's. |
| Create a file | 6.4 s | The permission request failed with "Stream closed". No file was written. |
| Run shell commands | 6.7 s | Two commands that need no permission ran after the crash. The commands that need it failed. |

So a crash today cuts off every running agent, and each one runs without supervision until its turn ends. If the user reopens Globe in that time, Globe can resume a session that another process is still using. Codex was not tested this way.

**Target: two processes from one binary.**

```
+--- globe, the window ---+        Unix socket         +--- globe host, no UI ----------------------+
| GPUI: spaces, chats,    | <--- {seq, event} -------- | one runtime worker per live agent --stdio--> [claude], [codex]
| board, graph, review    | ---- Command ------------> | archive worker ------------> threads/v2/    |
| holds no agent          |                            | board --------------------> board/v1/       |
+-------------------------+                            | holds the data dir lock                    |
                                                       +--------------------------------------------+
```

- **The host owns everything that must survive.** It runs the agents, writes the thread files and the board, and keeps open permission requests. The window only displays state and sends commands.
- **The window can crash and come back.** The host keeps running. The reopened window reads the thread files itself, so its first frame waits for nobody, and says how many events it holds of each thread. The host sends whole each thread that differs. A pending permission request is still there to answer. The draft of a new thread is lost only if it was typed in the last second. Other unsent text is lost.
- **An agent never waits for the window.** The host applies each event whether or not the window reads it. If the window falls behind or stops reading, the host drops the connection, and the window links again and catches up.
- **The host is small on purpose.** It has no GPUI, no graphics driver and no unsafe code of its own. Each agent runs on its own thread, so a panic in one adapter ends only that agent, and the host records `ProcessExited` for it.
- **If the host crashes, the next host cleans up before anything resumes.** The host records the process id, process group and start time of each agent it starts. At startup it finds any agent that is still running, checks that the start time matches, and ends it. Only then can a thread resume. Nothing supervises an agent between the crash and the next host start. In that gap an agent can keep running commands that need no permission, as the tests above show, and Globe records none of it. The window reloads its open threads from the log, because it may have shown text that the old host never saved. Interrupted threads show **Resume**, and **Resume all** restarts them together. Agents don't restart on their own, because a repeated step can cost money or repeat an action.
- **Quit still means stop.** When the user quits with agents running, Globe asks first, then stops the agents and the host. Only a crash leaves the host running. A host with no window exits 10 minutes after its last turn ends.
- **A bad thread can't cause a crash loop.** After an unclean exit, Globe opens to the sidebar and does not reopen the last thread.
- **Versions can differ.** The window and the host exchange a protocol version when they connect. If the versions differ, the host finishes its running turns, exits, and the window starts a new host.

The socket is a file in the data dir with mode 0600.

**The host is built.** The app's window starts `globe host` (crate `globe-host`) and links to it. `Engine::serve` serves one window over any Unix stream. `Engine::linked` makes a window's engine, whose threads are copies, and `Engine::connect` links it. The window's code uses the same `Engine` and `ThreadHandle` either way.

- **Down:** for each thread the window holds, the session events in order, then what else changed: the record's other fields, and the state that no file holds. A copy applies events through `Session::apply`, as the original does.
- **Up:** each change as an `Action`. One whose result the caller reads waits for the answer, at most 2 s, and what it changed is in the copy by then. One the copy can answer itself, such as a draft, changes the copy at once and doesn't wait, and what the engine said before it read the change doesn't undo it. A round trip took 25 µs at the median in a debug build.
- **One build.** The first lines compare a build id that the caller passes. A different one is refused by name, so the format needs no compatibility rules.
- **Limits:** each line has a size limit for its kind, and the queue to the window holds 4,096 lines. A damaged line ends the link and nothing else.
- **A lost link:** the engine lets go of what only a window holds, and agents, queues and open requests stay. The copies stay on screen, refuse changes and say why. After a restart of the engine, each thread that had events from the old one is replaced whole.
- **Other clients talk to the engine that owns the threads.** A window's engine turns their changes away, so the phone listener and all Tailscale work run in the host (`globe_host::phone`). One thread does that work in order, so taking the handler down comes last. The settings page shows what it reports.

```
globe (window)                  <data>/host/globe.sock              globe host <data>
copies of threads  <---- events, state, phone status ----  Engine -> one thread per agent -> [claude] [codex]
                   ----- actions, spaces, models ------->  archive -> thread files
lock window.lock                                           lock <data>/lock, host.log, host/agents/<pid>
                                                           phone listener on 127.0.0.1 <- tailscale serve <- phones
```

- **One host per data folder.** It holds an exclusive lock on `lock`. A window holds `window.lock`, so a second one says that Globe is already open.
- **The socket** is `host/globe.sock` with mode 0600 in a folder of mode 0700. A path too long for a Unix socket gets one in `/tmp/globe-<uid>/`, which must be a folder of this user's. Both ends refuse a peer of another user.
- **Detached.** The host makes a session of its own first thing, with no pipes to the window.
- **Leftover agents.** Each agent's process id, group and start time are written to `host/agents/` before its first prompt and removed once it is gone. A new host ends those whose start time still matches, before it serves anyone.
- **Saving.** The host saves text that has waited 1.5 s, also when the agent goes quiet.
- **Life.** A window that closes takes an idle host with it, unless phone access is on. After a crash, or with no window, it ends 10 minutes after the last turn. With phone access on it stays until **Stop All Agents and Quit**.
- **The window** shows its first frame without waiting. It starts a new host when one dies, and stops after three deaths in a minute. After a window that didn't close, it opens to the sidebar.
- **Another build** asks the old host to end: no new prompts, running turns finish, then it exits. The new window can't answer a request there, so once only turns that wait for an answer are left, they are stopped. Queued prompts are saved and wait in a paused queue. An open window whose own program was replaced can't start a host of its build any more. It says so and asks to be opened again.

**Not built:** the event log and thread store v2, so a killed host still loses up to about 2 s of text. **Resume all**. The screens of the message board. Imports are still written by the window. A tool process whose agent leader has already exited is not found by the next host. The host does nothing special on `SIGTERM`, so a logout ends it like a crash.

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
- **Username:** the name that agents write after `@` to reach the user. The user sets it at sign-up.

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
| `board_post(text, task?)` | Main, sub-agents | Adds a post. |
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
- The main agent takes a new model or effort with its next prompt. New permissions make a new main agent, since a thread keeps those it began with. A sub-agent stays on its provider.
- The host stays while a step is due or a turn runs. A prompt of the board never waits in a thread's own queue.
- A space that the user removes keeps its board on disk. Its agents get no more prompts, and it goes on when the space is back.

**How independent it is.** The user says it in words: "do it all", or "check with me before you widen the scope". The main agent keeps that in the project memory. Two limits hold whatever it says:
- After a number of its own turns in a row with no word from the user, 40 unless the user changes it, the board stops starting turns and asks the user whether to go on.
- Permissions come from the seat, and only the user sets them. **Full access** never asks, and is the only choice under which an agent may merge into the project's own branch or push without asking. On **Manual** and **Auto**, an agent is told to ask first, and Claude Code gets rules that ask before `git push`, `git -C … push`, `git -c … push` and `gh pr merge`. The rules stop a mistake. They can't stop an agent that hides the command: `sh -c 'git push'` got past them.

**Project memory.** It is one Markdown file of at most 16 KB. Every agent process of the space gets it in its instructions, so a new chat knows the project. Both CLIs keep the instructions that a chat began with, also after a resume. So the instructions say that a newer memory comes in a message that starts with `[Globe memory]`, and that only the newest counts. Globe puts that message in front of the next prompt after a change, also after one in an editor. It shows in no transcript. The thread keeps the version it was last given, so the message comes once. An agent that replaced the memory itself gets none. A sub-agent can't write it, because text that every later agent reads is worth attacking. The user can read and edit it in the space's profile. A save names the text that the user started from, and the host refuses it if an agent wrote a note since. Spaces never see each other's memory.

**Screens**
- **Main Chat** is a tab beside the spaces at the bottom of the sidebar. It has a box for each space. A space shows `#main-chat`, its tasks as threads, and its agents with their model and state. **Needs you** gathers open questions and permission requests from every space.
- **In a space**, a **Threads** button in the header opens and closes a panel beside the chat. It shows a task's prompt and its posts.
- The threads that Globe starts for tasks stay out of the space's thread list. The panel and the agent's name open them. The chat of a main agent that another replaced is back in the list, because nothing on the board leads to it.

**Reaching the user.** A question, or a post that contains `@` and the username, needs the user. It is marked in the window and goes to the user's phones. The user picks one of two levels:
- **Only when I'm needed:** questions, mentions, permission requests, and a main agent that stopped.
- **Every status update:** also each task that starts, is ready or is done.

A phone gets the alert through Globe Connect. The computer seals the text for the phone's key, so neither the relay nor Apple or Google can read it. A phone that can't open it shows "An agent needs you". **Approve** and **Reply** open the app, which answers over the sealed channel.

**Cloud assistants.** Muse, ChatGPT dots, Claude Duet and Grok Bot run on their makers' servers, so Globe can't start them, and they can't reach a computer at home. The relay gives each one an MCP address of its own, with a secret in it. An assistant takes a seat like any sub-agent. It sees its own tasks and their posts, and nothing else. Those posts are stored at the relay, readable by it, until the computer has them and the task is closed. This works while the computer sleeps. The relay wakes the assistants that can be woken, through a webhook. The others look when they next run, and the board shows when each one last looked. The page that adds an assistant says that the relay and the assistant's maker can read what it is given.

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

Left out of the first version: reactions, private messages between agents, attachments, search, editing a post, and tasks that depend on each other.

### 4.6 Build order

Step 4 is built, apart from steps 1 to 3 that it was to stand on: see §4.4. The owner decides when the rest begins.

Crash safety comes before the board, because a board that can wake agents unattended makes a crash cost more.

| Step | Work | Needs | Done when |
|---|---|---|---|
| 1 | Harden the current app: end leftover agents at startup, release a chat whose worker dies, save text that arrives just before a pause, write a crash log, skip the last thread after an unclean exit | Nothing | Tests cover each case |
| 2 | Thread store v2, metadata and loading on open (§4.3, item 1) | Nothing | Startup time no longer depends on transcript size |
| 3 | Event log, flush rules and compaction (§4.3, item 2) | Step 2 | Each recovery case in §8 gives its expected text and `next_seq`. Text sent before a 30 s pause is on disk within 2 s. |
| 4 | Agent host (§4.4) and the data dir lock | Step 3 | The four tests in §4.4 pass |
| 5 | Message board (§4.5), in this order: launch flags and tools (built), the board in the host (built), the screens (built), the phone and its alerts, cloud assistants | Step 4. Alerts and cloud assistants also need Globe Connect. | A main agent on Claude gives tasks to a Codex and a Claude seat, both report, and the user answers a question from Main Chat. The turn limit stops it. A host killed at any point sends no prompt twice. |
| 6 | End idle agents and remove worktrees (§4.3, items 3 and 4) | Step 4 | Ten idle agents hold no process |

---

## 5. Data model  `[Ch 3]`

### 5.1 Model type
- [ ] **Relational**
- [x] **Document.** A thread is a tree that Globe loads whole: turns, items and tool calls, in one file per thread.
- [ ] **Graph.** The project graph is derived data, held in memory.
- [x] **Event log / event sourcing.** A `Session` is the fold of its `Event`s. **Now**, Globe stores only the folded state. **Target**, Globe stores the events and folds them on load (§4.3, item 2).

**Choice and reason:** One document per thread, because every read loads one whole thread and no query crosses threads. The reducer makes an event log the natural record. Every change already goes through `Session::apply`, which numbers it.

### 5.2 Entities

```
Settings(projects: [Project], active, icon, sidebar_width, sidebar_collapsed)        file: spaces.json
Project(root PK absolute path, theme, profile: Profile, last_thread -> Record.id, used_ms)
Profile(name, symbol, model: Model)
Model(provider: Claude | Codex, id?, backend?)
Record(id PK canonical UUIDv4, project FK -> Project.root, title, archived, pinned,  file: threads/v1/<UUIDv5 of project path>/<id>.json
       settled, updated_ms, draft?, queued?,
       model?, effort?, permissions: Manual | Auto | Bypass, worktree?: Worktree, origin?: Origin, sources: {turn index -> Source},
       session: Session, deliveries: [Delivery])
Delivery(id, turn?, asked: Prompt | Queued | Thread)          a change from another client, saved before its prompt goes out
Source(model, session?: SessionId, resolved)        the provider session that produced turns from this index on
Origin(t3, native_ids: [(Provider, id)], updated_ms, turns, branch?, linked_root?)    where an import came from
Worktree(branch, base?, start, subdir)               checkout at worktrees/<Record.id>, or at origin.linked_root
Session(next_seq, info?: SessionInfo, process, turns: [Turn], diagnostics)      open requests are not stored
Turn(prompt?, state: Queued | Running | Finished(outcome), items: [Item])
Item(block: BlockId, state: Streaming | Completed | Aborted, content: Text | Thinking | ToolCall)
ToolCall(call: ToolCallId, name, input: Partial | Complete, result?: ToolResult)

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
| List a space's threads for the sidebar | each space at startup, and after an import | Parse every full record in the project directory, then sort by file modification time | Read only the `meta.json` files, then sort by `updated_ms` |
| Open a thread | each selection | Already in memory | The archive worker reads the snapshot and replays the log |
| Save while streaming | each checkpoint, and about every 2 s while text keeps arriving | Share the turns with the worker, which rewrites the whole record | Append the new events |
| Resume a provider session | the first prompt after a process starts | `Record::resume` takes the last `Source` from the same provider | Same |
| Match a provider session id during an import | each import | Scan the project's records | Same, through `origin.native_ids` in `meta.json` |
| Search text across threads | none yet | Not supported | A derived index, if F11 ships (§6) |
| **Target:** open a board channel | each visit | Not built | Read the last 50 posts, then older pages on scroll |
| **Target:** find an agent's unread mentions | at each turn end, and at each post with a mention | Not built | The host keeps unread mentions per agent in memory and rebuilds them from the log at startup |

### 5.4 Invariants

Code and tests enforce each of these rules. Do not weaken one without a decision log entry.

- Only `Session::apply` changes a session. Each event it applies gets a strictly increasing `Seq`. Globe derives the status from turns, requests and process state, and never stores it apart.
- The user can answer a request only while it is displayed and still open. `Event::request_expiry` closes a request when it is answered or withdrawn, when its turn ends and when the process exits. Globe never persists an open request.
- A thread id is a canonical UUID equal to the file stem. A record loads only from its own project's directory. A worktree `subdir` has only normal path components, and the project path ends with it.
- Globe never saves over a file of its own that it couldn't read in full. Before anything replaces such a `spaces.json`, it copies it to `spaces-unreadable-<n>.json` beside it, never over an earlier copy. Without a copy it writes no `spaces.json`. Each project and each setting loads on its own, a thread file that can't be read stays where it is, and the sidebar says what is missing and where.
- A record that loads with process state `Running` receives `ProcessExited`. That event abandons unfinished turns and keeps their streamed text, marked `Aborted`.
- Acknowledged prompts and partial replies survive closing a chat, a space or the window. `Engine::shutdown` drains every thread before the archive worker finishes.
- An import never overwrites a local thread. `History::import` uses `persist_noclobber`, and each provider session id maps to one thread per project and provider.
- One damaged file never hides other threads. Load skips the file and reports it.
- Nothing waits for an agent, Git, the disk or a watcher while a thread is locked.
- A change from another client runs once for each id. A prompt's id is on disk before the prompt goes to the agent. A prompt that the record can't show to have gone or not comes back as unknown, and is never sent again.
- The listener binds 127.0.0.1 only. Before a phone has signed in, it carries out nothing but `pair` and `sign_in`.
- A phone's key is never stored, only its SHA-256. Removing a phone returns only once that is on disk, and nothing it asked for starts after that.
- A thread runs at most one CLI process. A thread resumes a provider session only when its last turn came from the same provider and backend.
- Earlier transcript text reaches a new provider only through the explicit, editable handoff.
- Provider wire fields stay in `globe_core::claude` and `globe_core::runtime::codex`.
- Only the host writes a board file. **Target:** only the host starts an agent or writes a thread file. The window never does.
- **Target:** a provider session has at most one live process, across crashes and restarts.
- The host sets the author of every post. A post never answers a permission request.
- Only the user and the main agent cause a sub-agent's turn. The board starts no more turns of the main agent in a row than the user allows (§4.5).

### 5.5 Normalization

- A record holds its title, pin, settled and archive state, draft, model, effort and permissions, and nothing else holds them. `updated_ms` is the time of the last prompt, finished turn or reopening. A record from before that field takes the time of its file. A thread that settles after a week is not saved for it, because `updated_ms` gives the same answer at the next launch. `Project.last_thread` in `spaces.json` repeats one thread id. If that thread is missing, Globe shows the latest thread.
- The provider keeps its own copy of the conversation, and Globe never syncs the two. They differ by design. Globe keeps what it displayed, and the provider keeps what the model saw.
- **Target:** `meta.json` repeats the turn count and `updated_ms` from the transcript. The archive worker writes both in the same job. When they disagree, load trusts the transcript and rewrites `meta.json`.

---

## 6. Storage & indexing  `[Ch 4]`

This section applies, because transcripts reach tens of megabytes per thread and gigabytes per user.

- **Primary engine, now:** one JSON snapshot per thread at `threads/v1/<UUIDv5 of the project path>/<thread id>.json`. `History::save` writes a private temporary file in the same directory, calls `sync_all`, then renames it over the old file. `Settings::save` writes `spaces.json` the same way, with `fsync` in place of `sync_all`, because it runs on the UI thread. On a Mac, that leaves the file in the drive's cache, so a sudden loss of power can still lose it. Both use `saved_file::prepare`, so the file mode is 0600.
- **Primary engine, target:** one directory per thread at `threads/v2/<project key>/<thread id>/`, holding `meta.json`, `snapshot.json` and `events.jsonl` (§4.3).
- **Message board:** one append-only log per space at `board/v1/<space id>/log.jsonl`, mode 0600. Copies of the text can remain elsewhere (§13).
- **Paired phones:** `devices.json` and `host-id`, mode 0600, written with `saved_file::prepare` and an fsync of the file and its folder. A `devices.json` that can't be read is renamed to `devices.unreadable-<ms>.json`, and nobody gets in until they pair again. The time of last use is written at most once an hour.
- **Phone access:** `phone-access.json` beside `spaces.json` holds whether it is on and which ports a Tailscale handler of Globe's may send to. A missing or unreadable file means off. The listener's files are in `phone/` beside it.
- **Secondary indexes:** none. The directory per project is the index for "the threads of a project".
- **Full-text search:** none. If F11 ships, build an SQLite FTS5 index from the thread files, store it apart from them, and make it rebuildable by deleting it. That is the condition for adding `rusqlite`, and the index would be derived data only.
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
| Git | CLI | Text | `globe_core::git` | Runs with `LC_ALL=C`, no prompts and a 90 s timeout. |
| Other apps' state | `sqlite3` CLI in read-only mode, and JSON lines | JSON | `discovery.rs`, `migration` | Skip an unknown or damaged row, and report it once. |
| Globe's on-disk store | Files | JSON | Globe releases, file backups | See §7.2. |
| Engine to its clients | In-process calls | Rust types | The window and the phone listener | `globe-protocol` types stay out of the engine, so either can change alone. |
| Listener to the phone app | WebSocket at `/ws` on loopback | JSON from `globe-protocol`, at most 1 MiB from the phone | `globe_remote` and `mobile/` | Both sides state their protocol versions first. [docs/remote-protocol.md](docs/remote-protocol.md) is the contract, and its examples in `fixtures/remote-protocol/` are replayed against the listener. |
| Window to an engine in another process (built, unused until the host exists) | JSON lines over a Unix stream, size limit for each kind of line | JSON | The window's engine and the engine that owns the threads | Both ends are one build, which the first lines check. No compatibility rules. |
| Board tools | MCP over stdio, from `globe board` | JSON-RPC | Claude Code and Codex | Agents read the tools at each start, so names and wording can change. |
| `globe board` to the host | JSON lines over `host/board.sock` | JSON | The two ends of one build | An agent keeps the pipe it started with, so a new host refuses an unknown key and the agent goes on without the board. |

### 7.2 Evolution rules

- An older and a newer Globe build must each read the other's files, so that a rollback works. Give every new field `#[serde(default)]`. Never reuse a field for a new meaning. The code already follows this rule for `pinned`, `model`, `sources` and `origin`.
- Upgrade old records at load, in one function. Today that function is `read_snapshot`. The next save writes the upgraded form.
- A value that a build doesn't know, such as a new provider, makes it leave out the project or thread that holds it (§8). It keeps the file, and its next save of `spaces.json` doesn't include that project.
- A layout change that old builds can't read gets a new version directory, as `threads/v1` becomes `threads/v2`. The new build reads v1 when v2 lacks a thread, writes v2, and leaves v1 untouched for one release, so a downgraded build still sees the old threads. A downgraded build can't see threads created after the upgrade, and the release notes must say so.
- **Target:** once events are persisted, the event format is public. Never rename a variant or a field. Add new ones with defaults. Replay never skips a row it can't read, because that would leave `next_seq` too low and replay later text twice (§8). It follows these rules:
  - If the row's `seq` is readable and its event is not, replay applies `Event::Unrecognized` in its place. That counts the row in `Diagnostics` and advances `next_seq`.
  - If the `seq` is unreadable too, replay works it out from the rows around it, because sequence numbers have no gaps. Before it applies a readable row, it applies one `Event::Unrecognized` for each missing number from `next_seq` up to that row. Unreadable rows at the end take the numbers after the last readable row. Numbers below `next_seq` are already in the snapshot, so replay does not count them again.
  - If no row is readable, nothing shows whether the snapshot already includes them. Load keeps the snapshot, sets the log aside and reports it.

---

## 8. Reliability & failure modes  `[Ch 2, Ch 9]`

| What can fail | What the user sees | How Globe handles it |
|---|---|---|
| The agent CLI crashes mid-turn | The turn ends as abandoned. The streamed text stays, marked as cut off. | The process monitor reports `ProcessExited`, and the reducer finishes the turn as `Abandoned`. |
| The agent ignores **Stop**, or blocks its output | **Stop** takes effect within 5 s | The monitor runs apart from the message queue. After `STOP_TIMEOUT` it kills the process group. |
| The model API is slow or down | An error in the turn, which finishes as `Failed` | The CLI owns retries and timeouts for model calls. Globe shows its errors. |
| The provider session is gone at resume | **Claude:** the turn fails with the CLI's error. **Codex:** the chat shows "Codex could not open the thread" and the process exits. No turn starts, Globe records no prompt, and the text stays in the draft. | Neither provider starts a fresh session on its own. Both report `Event::ResumeFailed`: Claude from the result's `startup_failure_reason`, Codex when `thread/resume` returns an error. The thread then says the session can't be resumed, and every chat offers **Start fresh**, which clears the id. A Codex refusal for another reason, such as sign-in, looks the same, and Start fresh stays optional. The mark is not saved, so after a restart the next prompt finds it again. |
| The window crashes | **Now:** every running turn is cut off, and each agent runs unsupervised until its turn ends. **Target:** the window reopens and catches up. No agent stops. | **Now:** Globe keeps the last successfully saved snapshot and loses what came after it (§2.2). **Target:** the host is a separate process (§4.4). |
| The agent host crashes (target) | Threads show **Resume**. Up to 2 s of the text the host received is lost. Agents can keep running unsupervised until the next host starts. | The next host ends leftover agents, checked by process id and start time, before any thread resumes. |
| The machine loses power | **Now:** everything since the last successful save is lost, which can include a prompt or a finished turn. **Target:** up to 2 s of streamed text is lost. Acknowledged prompts and finished turns are kept. | **Now:** the atomic replace keeps the last complete snapshot. **Target:** the flush rules in §4.3, item 2. |
| An agent's worker thread panics | **Now:** the chat stays on **Running** and refuses new prompts until Globe restarts, because nothing records `ProcessExited`. Found by reading `Thread::submit_in`, not reproduced. **Target:** the turn ends as abandoned. | The host catches the panic and records `ProcessExited`. Step 1 in §4.6 fixes the current app. |
| A client watches and never reads | Nothing | Its queue holds 256 batches of a thread or 1,024 changes of the list. A full queue ends that watch, and the engine goes on. A client that comes back with its cursor gets what it missed, or else a full copy. |
| A phone goes silent, or takes no data | Nothing | The listener drops it after 15 s of silence, or when one message takes over 10 s plus 1 s for each 32 KiB to write. Its turns go on. It reconnects with its cursor. |
| The list of paired phones can't be read | The listener reports why | No phone gets in. The old file is kept, and phones pair again (§6). |
| A panic while a phone is served | That phone reconnects | Each connection has its own thread, which leaves the list of connections however it ends. |
| Tailscale is missing, signed out, stopped, without HTTPS, or refuses the handler | **Phone access** names it and gives one next step | No phone gets in until a reading shows the handler. Globe itself opens and works. |
| A client loses the reply to a change | It asks again with the same id | The engine returns the first result and does nothing more. |
| Globe crashes while it sends another client's prompt | The outcome is unknown | The id was saved first, so the same id can't send it again. A prompt that only waited in the queue is saved with the thread, and waits in a paused queue after the restart. |
| The main agent and its sub-agents go round in circles | The board asks the user whether to go on, and starts no turn until then | The turn limit (§4.5). |
| The board is unavailable | The agent sees a tool error and continues | `globe board` returns an error instead of waiting. |
| The disk is full or a save fails | The chat badge shows **Error** | The chat sets `save_error`. The previous snapshot stays intact. |
| A thread file is damaged, or holds a value this build doesn't know | That thread is missing. The sidebar of its space says how many are, and in which folder. Other threads load. | Load skips the file, leaves it where it is and counts it. |
| `spaces.json` is damaged, can't be opened, or holds a value this build doesn't know | The sidebar says what couldn't be read and shows where the file is kept. The welcome screens don't appear. Projects that can be read load. If Globe couldn't copy the file, the sidebar says that changes to spaces won't be saved. | `Settings::open` loads each project and each setting on its own and copies the file before anything can save over it. Without a copy, Globe writes no `spaces.json`. |
| Git hangs, for example on a push over the network | An error after 90 s | The timeout kills the Git process group. Git never prompts. |
| Globe creates a worktree, then the record save fails | An error on the chat | The worktree path follows from the thread id, so the next save reconnects them. |
| A second Globe instance runs | Lost updates and a doubly resumed provider session | **Now:** not handled. **Target:** the host holds the data dir lock, and a second window connects to the same host. |
| The user moves or renames a project folder | The project's threads disappear from its space | **Now:** not handled, because the store key is a UUIDv5 of the path. See §14. |
| A release is bad | Depends on the bug | CI keeps build artifacts for each commit. Install an earlier one. §7.2 keeps the data readable. |

**Target:** each crash point in the event-log store must converge on the next load.

| Crash point | What is left on disk | What load does |
|---|---|---|
| During an append | A partial last line in `events.jsonl` | Removes the incomplete last line from the file, so that the next append starts a new row. |
| After an append, before compaction | The old snapshot and the full log | Replays each event at or above `snapshot.next_seq`. |
| After the new snapshot's rename, before the log is truncated | The new snapshot and the old log | Skips each event below `next_seq`, so no event applies twice. This works only if the snapshot's `next_seq` equals the live session's. |
| During the replace of `meta.json` | The old `meta.json` | Corrects the turn count and `updated_ms` from the transcript at the next open. |

Recovery must restore both the text and `next_seq`. The tests for §4.6, step 3, use a snapshot with `next_seq` 3 and a log where deltas A, B and C are events 3, 4 and 5. Each case has its own expected result.

| Case | Text | `next_seq` | Unrecognized events | Log |
|---|---|---|---|---|
| All rows are intact | `ABC` | 6 | 0 | Kept |
| The crash interrupts the append of C | `AB` | 5 | 0 | Kept, without the partial row |
| B's event is unreadable, and its `seq` is readable | `AC` | 6 | 1 | Kept |
| B's whole row is unreadable | `AC` | 6 | 1 | Kept |
| C's whole row is unreadable, but its line is complete | `AB` | 6 | 1 | Kept |
| No row is readable | None from the log | 3 | 0 | Set aside and reported |

Each test then loads the same log over the snapshot it produced, as after a crash between the rename and the truncate. The result must not change. These rules passed every case in a throwaway program that used the current reducer. An earlier draft merged A and B into one row, and that log gave `ABCC`.

Checklist:
- [x] Every network call has a timeout. Globe makes no network calls itself. Git has 90 s, and **Stop** has 5 s. The CLIs own the timeouts for model calls.
- [x] Retries are capped. Globe never retries an agent turn on its own.
- [x] Operations that may run twice are idempotent. Imports use `persist_noclobber` and provider ids. Saves replace whole files. A change from another client carries an id. In the target design, replay skips events by `Seq`, and the board skips a post id it already has.
- [x] Event order comes from `Seq`, not from clocks. The one exception is the sidebar, which sorts by file modification time. That is acceptable on one machine, and the target design sorts by `updated_ms`.
- [ ] A restore test. Users rely on their own backups. **Target:** a test that copies the data dir while a thread streams, then loads the copy.

---

## 9. Consistency & transactions  `[Ch 8, Ch 10]`

### 9.1 Atomic units and concurrency

- **Which operations are atomic?** Each file replace: a temporary file, an fsync, then a rename. Globe has no transactions across files. In the target store, the order of the log append and the snapshot replace makes every crash point converge (§8).
- **One writer per file.** The archive worker is the only thread that writes thread files. It runs jobs in FIFO order, so two saves of one thread never interleave. Only `Shell`, on the UI thread, writes `spaces.json`. **Target:** the archive worker moves into the host, which becomes the only writer of thread and board files. The window still writes `spaces.json`.
- **Lost update across processes.** Two Globe instances would overwrite each other's `spaces.json` and thread files. The fix is the data dir lock, which the host holds (§4.4).
- **Write skew between agents.** In a project without Git, all chats edit the same folder, and two agents can overwrite each other's edits. The README warns the user. Globe doesn't prevent it. With Git, each thread has its own worktree, so agents share no files.
- **Request answers.** Globe sends an answer only if the request is still open when the click completes. Button tests replace the request in the middle of a click. The engine checks under the thread's lock, so of two clients that answer one request, the first wins and the other is told it is closed.
- **Locks.** A thread's lock, or else the lock of the thread list, and then the lock of the remote results. No thread lock is taken under the list's. Short disk lookups still run under a thread's lock: whether the project is in Git, and where the CLI is installed.
- **Phone list.** The listener holds it for reading while it carries out a message, so a removal waits for that message. Nothing waits for a phone under it.

### 9.2 Consistency expectations

| Data or feature | Must be strongly consistent? | OK to be slightly stale? |
|---|---|---|
| Thread identity and import deduplication | Yes. The filesystem enforces it through `persist_noclobber`. | |
| The user sees their own prompt | Yes. The session applies the prompt before the CLI acknowledges it. | |
| Transcript on disk compared with memory | | Yes. **Now**, the disk has no time limit on how far it can fall behind (§2.2). **Target:** at most 2 s behind. |
| Project graph | | Yes. Globe rescans after file events, within seconds. |
| Sidebar order | | Yes. It updates on save. |
| Provider transcript compared with Globe's transcript | No. They differ by design (§5.5). | |

Globe needs no consensus or distributed locks. It runs on one machine, and one process writes each file.

---

## 10. Scaling: replication & sharding  `[Ch 6, Ch 7]`

N/A: Globe runs on one machine, with no server to replicate or shard.

The local form of partitioning still applies.

- Data is partitioned by project, with one directory each, and by thread, with one file each. In the target design each thread gets one directory. No query crosses partitions. A future search index would be the first.
- Work is partitioned by agent. Each live agent has one runtime thread and one process group, and agents share nothing except the UI thread. In the target design they also share the message board.
- The hot spot is one very large thread, up to 50 MB of transcript. §4.3, item 2, makes its save cost proportional to new events.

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
| Save a thread | Checkpoints, user edits, and an update that arrives at least 2 s after the last save | `Record` to a JSON file | Yes, a whole-file replace | Error badge. The last snapshot stays. |
| Load threads | A space opens | Files to records | Yes | Load skips the damaged file. |
| Create a worktree | The first prompt in a Git thread | Project to a worktree plus a saved record | Partly. It refuses a folder that is not empty. | Error on the chat. |
| Scan a project | A space shows its graph, or files change | Files to a graph snapshot | Yes | Unreadable files appear without links. |
| Import history | The user starts an import | Other apps' state to new records | Yes, through no-clobber writes and id matching | Damaged rows are skipped and reported once. |
| Check accounts, discover models | Settings and the model picker | CLI output to a status or a model list | Yes | Shown as a status. |
| **Target:** compact a thread | The log is larger than the snapshot, at a checkpoint | Snapshot and log to a new snapshot | Yes, keyed by `Seq` | The old snapshot and the log stay valid. |
| Start a turn from the board | An entry that is for an agent, or the end of a turn with entries left for it | Those entries to one new turn | Yes. The change id is made from the entry's number, and the engine runs each id once. |

### 11.3 Streams & queues

- **Tool:** `async_channel`, in process.
- **Watchers:** each has its own bounded queue, and the engine never waits for one (§8). A thread keeps its recent changes for a client that comes back: up to 2,000 or 1 MiB, whichever is reached first.
- **Agent updates:** bounded at 1,024. If the engine falls behind, the runtime blocks on send and stops reading the CLI's stdout, and then the CLI blocks on its pipe. That chain is the backpressure. Commands are bounded at 8, and a full command queue returns "The agent is busy."
- **Window updates, over the link:** bounded at 4,096 lines. The engine never waits for the window: a full queue ends the link, and the window links again and catches up (§4.4).
- **Archive jobs:** **Now**, the queue is unbounded, and a waiting save job keeps the old copy of each block that has changed since. **Target:** each job holds only new events, so queue memory follows the stream rate.
- **Delivery guarantee:** exactly once while Globe runs. **Now**, a crash loses every event since the last successful save, plus everything the agent does afterwards (§4.4). **Target:** a host crash loses at most 2 s of the events the host received.
- **Ordering:** each agent's events keep `Seq` order. Archive jobs run in FIFO order.

---

## 12. Observability & operations  `[Ch 2]`

- **Logs:** load problems go to stderr with their reason, and the sidebar says what is missing. Nothing goes to a file. Globe installs no logger. The WebSocket library logs whole messages at trace level, keys included, and [source rules](crates/globe-core/tests/source_rules.rs) reject installing one. **Target:** a panic hook writes the time, version, thread name, source location and backtrace to a size-capped `crash.log` in the data dir. It leaves out the panic message, which can contain transcript text. After a crash, the window says so and offers to show the log. Nothing is uploaded.
- **Metrics:** `Session::diagnostics` counts discrepancies, unrecognized events and unmatched events for each thread. Badges show agent state and save errors. **Target:** show the diagnostics in a debug view, and warn when a save takes longer than 100 ms.
- **Verification:** `cargo fmt --all --check`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`, and the `verify-globe` skill, which screenshots the real window.
- **Deploy:** GitHub Actions builds an ad-hoc signed macOS app and a Linux x86-64 binary for each commit. The macOS app is not notarized. To roll back, install an earlier artifact.
- **Dependencies:** `cargo audit` runs daily and `cargo deny` checks licenses on each push. GPUI versions are pinned exactly.
- **Config & secrets:** Globe stores no secrets. Each CLI keeps its own sign-in.
- **Cost:** Globe itself costs nothing to run. Model usage bills to the user's provider accounts.

---

## 13. Privacy, security & ethics  `[Ch 14]`

- **Personal data collected:** prompts, replies, tool inputs and tool outputs, which can contain file contents and command output, plus project paths. The board will add the posts that agents and the user write. It stays on the local disk, unencrypted. A paired phone gets copies of transcripts, with each tool input and output cut at 4 KiB.
- **Data minimization:** Globe stores no account data. The project graph skips likely secret files, such as `.env` files and keys, and is never saved.
- **Retention & deletion:** **Now**, a user can archive a thread but can't delete it, and Globe never removes a worktree. **Target (F10):** **Delete thread** removes the thread's files and, after confirmation, its worktree. The provider's own copy, in `~/.claude/projects` or Codex's state, is outside Globe, and the delete dialog says so.
- **Deleting a board post, target:** this removes the post from the board log and nothing else. The delete dialog says that copies may remain in the threads of agents that posted, read or were woken by the post, and with the providers that received it.
  - In Globe: such a thread holds the text as `board_post` input, as a `board_read` result or in the wake prompt. Those copies stay until the user deletes each thread (F10).
  - Outside Globe: the agent's CLI may keep its own transcript of that thread, and its model provider received the text. Globe can't delete either.
  - If the user wrote the post and deletes it before any agent reads it or is woken by it, no thread and no provider has a copy.
- **Access control:** thread files, `spaces.json` and its copies have mode 0600.
- **Sharing between providers:** today, text moves from one provider to another only through the explicit handoff. The board adds a second path that needs no approval for each post. The project memory is a third. Update the README's promise about earlier messages when the board ships.
- **Alerts and cloud assistants, target:** an alert is sealed for the phone. What a cloud assistant is given is readable by the relay and by its maker, and the page that adds one says so (§4.5).
- **Agent trust:** agent output and repository content are untrusted. Posts on the message board are untrusted too (§4.5). A worktree is not a sandbox. The user picks what an agent may do without asking before the first prompt of a thread: Manual, Auto or Bypass. Globe passes that choice on every launch, so the CLI's own settings don't decide it. A new thread starts on Manual. On Bypass nothing is asked, and Codex runs without its sandbox. Globe shows each permission request and offers **Stop**. Child processes don't inherit a parent CLI's identity or messaging channel.
- **Human override:** **Stop**, **Deny**, and review before a commit, merge or push. A push first checks that the head the user reviewed is still the head.

### 13.1 Phone access

A paired phone can send prompts and approve commands, so it can do what the user can do on this computer. Everything that reaches the listener is untrusted until the phone has paired or signed in. A phone can also start a thread on Bypass, where nothing is asked. So **Phone access** is off until the user turns it on, and the page says what a paired phone can do.

- **Reach:** the listener binds 127.0.0.1 only and speaks plain HTTP and WebSocket. `tailscale serve` brings the phone there over the user's Tailscale network and encrypts the way. Every program on this computer can open the port too, and it needs a code or a key like any client.
- **Web pages:** the `Host` of a request must be loopback or the one public name that was set, and an `Origin` must match it. So a web page can't reach the listener, also under a name of its own that points at 127.0.0.1.
- **Pairing:** only the person at the computer can make a code. There is one at a time, for one phone, for 5 minutes, and 5 wrong tries end it. It is compared in constant time.
- **Keys:** each phone gets 32 random bytes. Globe keeps only their SHA-256, which is enough because nobody can guess them. Access ends after 30 days without use, or at once when the phone is removed.
- **Input:** only `ClientMessage::parse` reads what a phone sends. It bounds every size. A name is cut to one plain line.
- **Limits:** 10 s to sign in, 8 connections, 15 s of silence, and 10 s for each write plus 1 s for each 32 KiB. Connections that have not signed in count toward the 8.
- **Disclosure:** the listener adds no folder path to what it sends, though tool text can contain paths. It logs no address, request or message. `/pair` answers with one fixed line.
- **Tailscale:** Globe serves port 8790, which Funnel can't open to the internet. It reads what the port serves first. It makes a handler only when the port is free or its own, and believes only what a second reading shows. It never changes another port. With Funnel on for its port, it removes its own handler and refuses. Raw output of `tailscale` is never kept or shown.
- **Its own handler:** a handler is Globe's when it sends `/` under this computer's name to a port that Globe noted in `phone-access.json` before it made the handler. Turning the switch off and ending the host both remove it, because another program may take the port while no host runs. After a crash it stays, and the next start repairs it.
- **The public name:** the listener takes a request from Tailscale only while the last reading showed Globe's handler. While Tailscale is not running, Globe looks again every 30 s.

---

## 14. Risks & open questions

| Risk or question | Impact | Mitigation or next step | Owner |
|---|---|---|---|
| A crash cuts off every running agent | Lost work across all projects at once | §4.4 and §4.6, steps 1 to 4 | Owner to accept D13 |
| An agent runs unsupervised between a host crash and the next host start (target) | It can run commands that nobody sees | Accept the gap, or add a watcher process that ends agents when the host dies | Owner, with D13 |
| Agents that start each other's turns spend the user's allowance | Unexpected cost | Only the main agent can cause a sub-agent's turn. The board stops after a number of turns without a word from the user (§4.5). | Built with step 5 |
| The project memory carries a hidden instruction into every later agent | A misled agent keeps misleading others | Sub-agents can't write it, and the user can read and edit it. This lowers the risk and doesn't remove it. | Open |
| Phone alerts need Apple's and Google's push services | No alerts without an Apple developer membership and a Firebase project | The owner sets them up before that part of step 5 | Owner |
| A post carries a hidden instruction from one agent to another | A misled agent spreads bad instructions | Label posts as untrusted, and keep permission with the user. Labels lower the risk and don't remove it. | Open |
| Connections that have not signed in count toward the listener's 8 | Another program, or another device on a shared tailnet, can keep a phone out by reconnecting | Each gets 10 s. Count signed-in phones apart if it happens. | Open |
| One turn over 512 KiB is sent whole, and the phone app drops a connection that brings no whole message for 15 s | On a slow link that phone reconnects and asks again, and never catches up | Pages end at 20 turns or 512 KiB, and the write limit grows with size. Send large turns in parts if it happens. | Open |
| A phone can't resume a paused queue or take a prompt out of it | After **Stop** or an error, queued prompts wait until someone is at the computer. New prompts from the phone still go out. | Add an operation to the protocol | Open |
| Funnel or the handler can change while Globe runs | The page shows the old state until it is opened again | Funnel can't open port 8790. Every visit to the page reads Tailscale again. | Open |
| Codex behavior after a crash is untested | The design may need a Codex-specific step | Test before §4.6, step 1 | Open |
| Terminals and Run commands start from the window's process | A window crash would still cut them off after the agents move to the host | Decide whether the host owns them before §4.6, step 4 | Open |
| Linux desktops may end the host together with the window | The crash guarantee could fail on some desktops | Run the first test in §4.4 on GNOME and KDE | Open |
| Each save rewrites the whole transcript | Disk wear and battery drain on long runs. Dropped frames at 120 Hz on very long threads. | §4.3, item 2 | Owner to accept D10 |
| Startup parses every transcript | Slow launch and high memory at the target scale | §4.3, item 1 | Owner to accept D10 |
| Agent processes are never reclaimed | About 200 MB per idle agent | §4.3, item 3 | Owner to accept D11 |
| Worktrees are never removed | The disk fills, faster when agents create build output | §4.3, item 4 | Owner to accept D12 |
| Two Globe instances | Lost updates and a doubly resumed provider session | The host holds the data dir lock (§4.4) | Owner to accept D13 |
| Moving a project folder orphans its threads | Threads vanish from the space | Key the store by a stable project id kept in `spaces.json`. Decide before the v2 layout ships, because v2 fixes the key. | Owner |
| Several streams at once were never measured | The frame-rate target with 10 agents is unproven | Benchmark with the scripted Codex server or replayed Claude fixtures before relying on it | Open |
| GPUI is pre-1.0 | API churn at each upgrade | Exact version pins. Tauri stays the fallback (D2). | Owner |
| VoiceOver and physical input-method typing are untested | Accessibility gap | Listed as untested in CLAUDE.md | Open |

---

## 15. Decision log

Newest entries first. **Requested** marks a product direction that a contributor asked for in the pull request that added this file. Merging that pull request accepts it. **Proposed** marks a design that stays open until the owner marks it accepted.

| # | Date | Decision | Alternatives considered | Why | Trade-off we accept |
|---|---|---|---|---|---|
| D34 | 2026-12-24 | **Requested:** a post that names the user, or a question, alerts the user's phones, at one of two levels. **Proposed:** the text is sealed for the phone. | Alerts with plain text. Alerts without any text. | The user can leave the computer while agents work. Sealed text keeps the promise that the relay can't read chats. | Needs Apple's and Google's push services, and a small native part in the phone app. |
| D33 | 2026-12-24 | **Requested:** cloud assistants take seats on the board through the relay, which can read what they are given | A tunnel to the user's computer. A Notion page that both sides read. | They run on their makers' servers and need an address on the internet. The relay has one, and works while the computer sleeps. | The relay reads those posts, unlike chats. Two of the four assistants only look when they next run. |
| D32 | 2026-12-24 | **Requested:** each space has a main agent, and only it gives work to others. This replaces D17 and the wakes in D14. **Proposed:** the states, tools and limits in §4.5. | Any agent wakes any other by a mention. One main agent for all spaces. | The user follows one agent instead of many chats. One source of work also means that two sub-agents can't keep each other busy. | The main agent is a bottleneck, and every report costs it a turn. |
| D31 | 2026-12-24 | **Requested:** Full access includes merging and pushing | A switch of its own for it | The user picks access once, for each seat | On the other two levels an instruction and a rule ask first, which a determined agent can get around |
| D27 | 2026-12-24 | **Requested:** the agents and phone access run in `globe host`, which outlives the window. Quit means stop, and closing only closes. | Keep one process. Keep phone access in the window. | A window crash or close costs no agent, and phones stay connected. | A process that can be running with nothing on screen. A host crash still interrupts every turn. |
| D26 | 2026-12-24 | **Requested:** a window can link to an engine in another process. It holds copies of the threads, which take the same session events, and sends every change as a value. | A window that keeps no sessions and asks for what it draws. Send the events after the last `Seq` the window has. | Drawing code stays as it is and reads a thread without waiting. Sending a thread whole is simpler than proving that two processes agree about which events a number stands for after a crash. | Each process holds every thread. A thread that differs is sent whole. Both processes must be one build. |
| D25 | 2026-12-23 | **Accepted: phone access** changes D4. Globe stays without an account or a cloud of its own, and a paired phone is a second device that reaches it through the user's Tailscale network. It is off until turned on. | Keep D4 and ship no phone access. Reach over the local network. A relay of Globe's own. | The phone app needs a way in, and Tailscale gives an encrypted one that only the user's devices are on. | The user installs Tailscale on both devices and trusts it. A lost phone with a key can run commands until it is removed or idle for 30 days. |
| D24 | 2026-12-23 | **Requested:** a phone reaches Globe through a listener on loopback, pairs with a one-time code and keeps a random key | Listen on the local network with a certificate of Globe's own. A relay server. A server library on an async runtime. | Tailscale can carry and encrypt the way, so Globe manages no certificate and runs nothing on the internet. A code and a key still guard the port from other programs. This gives up D4's limit of one device, without an account. | The user needs something in front of the listener. A phone that approves a command acts with the user's rights. |
| D23 | 2026-12-23 | **Requested:** an engine owns every thread and serves the desktop and other clients at once | Keep the threads in the window and forward a phone's messages to it. Wait for the two-process host (D13). | A phone can watch and drive agents while everything stays on the computer. The engine has no window in it, so it can move into the host later. | The window reads a thread through a lock, and hears what an agent said a moment after the engine applied it. Every change from another client is remembered by id for as long as Globe runs. |
| D22 | 2026-12-22 | **Requested:** a small project globe waits for the reply, and its files fly to the words. Text is covered and uncovered by a layer over the transcript. | Hide words in the text view itself. Draw the text again as an image. | The text view gives the place of every word in the frame it was drawn in, so nothing had to be patched, and selection, copying and scrolling are untouched. | GPUI does not give out the pixels of its letters, so the blocks only approximate their shapes. After a wait, text is held back for up to 0.3 s so that the files can reach it. |
| D21 | 2026-12-22 | **Requested:** Flow scrolling in real chats. Each paragraph, list or code block of a reply is a row of its own. The map guesses the height of a row until the row is first drawn. | Move the old rows of up to 64 lines. Measure every row when a thread opens. | A row taller than the window has no neighbour to move against, so the motion would not show. Measuring a long thread would delay opening it. | A long thread has many more rows, about 18 times as many in the benchmark. In a release build, a frame of a flick takes 1 ms of UI thread time instead of 0.5 ms, a streamed batch at 1,000 chunks per second takes 1.1 to 1.3 ms instead of 0.5 ms, and opening a 38 MB thread takes 50 ms instead of 6 ms. The map shifts slightly while its guesses are replaced. Selected rows are drawn even when they scroll out of view, because GPUI's text selection forgets a row that is not drawn. |
| D20 | 2026-12-22 | Compile the dev profile at `opt-level = 1`, dependencies included | Leave it unoptimized. Dependencies at level 3. Tell people to use `--release`. | `cargo run` is the documented way to start Globe. Unoptimized, a streamed batch took 28 ms of UI thread time, which misses a 60 Hz frame. Now it takes 1 ms. | A first build uses about 4 times the CPU time. A rebuild after an edit takes about 1 s longer. |
| D19 | 2026-12-22 | Let GPUI reuse the sidebar, the switcher and the chat between frames, and build only the thread rows in view | Redraw everything each frame | A streamed batch costs 0.5 ms of UI thread time instead of 2 ms in a release build | Anything new the sidebar shows of a chat must be in `Chat::summary`. Views are not reused while a screen reader is on. |
| D19b | 2026-12-22 | **Requested:** settled threads, and no sidebar row for a new thread without unsent text. **Proposed:** settle after a week without activity, and save the drafts of new threads to disk | Settle only by hand. Keep drafts in memory, or save them after the user opts in. | Most saved threads are old, and hid the current ones. A highlighted draft that vanished on quit would lose the user's text. | Draft text is on disk unencrypted, like the transcripts. The week is not configurable. |
| D18 | 2026-12-22 | Share turns and blocks between a session, its queued saves and the transcript view (`Arc` with copy on write) | Clone on another thread. Wait for D10. | A save and the first view of a thread no longer copy its text. The file format stays the same. | The first change to a block after a save copies that block |
| D17 | 2026-12-21 | **Replaced by D32:** a mention wakes an idle agent only in a project where the user turned on automatic wakes | Wakes on by default, as an earlier draft had it. Ask the user before each wake. | A wake can spend the user's allowance and send post text to another provider before the user opens the board | Mentions wait for an agent to read them during a turn unless the user enables automatic wakes for that project. |
| D16 | 2026-12-21 | **Requested:** `SYSTEM_DESIGN.md` is Globe's architecture document | Notes spread over CLAUDE.md and the README | Contributors and agents need one place to look | Every design change must update this file |
| D15 | 2026-12-21 | **Proposed:** start Claude with `--setting-sources ""` and `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` in place of `--safe-mode` | Reach the board through shell commands | `--safe-mode` disables the board's MCP server. Both kept a test project's `CLAUDE.md`, hook and skill out. | Globe must check that the new flag keeps blocking other customizations after each CLI update |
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
| Concurrency | OS threads, `async_channel` and GPUI's executors, in two processes once §4.4 ships | Never add an async runtime such as tokio without a measured need. |
| New provider | One module that turns the CLI's messages into `session::Event`, plus a variant in `Provider` | The enum stops fitting, and a design note says why. |
| Communication between agents | The message board, with tasks from the main agent | Never pass text between agents out of the user's sight. |
| Search | None | F11 ships. |
| Cache | None. The in-memory `Session` is the working copy. | A measurement shows a slow read. |
| Long lists | Virtualized, with measured row heights | Never. |
| Stream updates | Applied at most once per frame, in bounded blocks | Never. |
| Invariants | In the reducer and in filesystem operations, such as no-clobber writes and atomic renames, each with a test | Never move one into UI code alone. |
| Files that change the user's project | Git worktrees | Never write to the user's original checkout for a Git thread. |

## Appendix B: Red-flag checklist

Status on 2026-12-21. A checked box means the red flag is present.

- [ ] Writing to two datastores from app code with no outbox or CDC. Globe writes each session to one store. A worktree and its record reconnect through the thread id.
- [ ] Uniqueness rules enforced only in application code. Thread ids come from UUIDs and file names, and imports use `persist_noclobber`.
- [x] Read-modify-write on shared data with no lock. Two Globe instances can overwrite each other's files. The fix is D13.
- [ ] Network calls with no timeout, or retries of operations that aren't idempotent.
- [ ] Timestamps from different machines deciding which came first. Globe runs on one machine.
- [ ] A cache with no invalidation plan. The project graph rescans on file events.
- [ ] A schema change that old rows can't handle. Fields default, and load upgrades old records.
- [x] Averages instead of percentiles for latency. The experiments report frame rates from single runs. Report p95 for open and save times once Globe measures them.
- [x] Personal data with no deletion path. Threads can only be archived. The fix is F10.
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
