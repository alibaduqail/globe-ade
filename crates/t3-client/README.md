# Direct T3 client

This Rust crate connects directly to a [native Rust host](../../docs/serving.md) or another T3 Code environment over orchestration protocol 2. The environment owns the project files, provider sessions, messages, permissions and runs. Treat workspace roots from this API as remote paths.

A connection owns one background worker. Keep it alive and await `connection.events().recv()` from one consumer. The worker publishes the server configuration, then a shell of active threads. `Command::Open(id)` replaces the previous detail subscription. Match each `Event::Thread` to the selected ID, since a previous event can already be in the UI queue. Closing a view stops its subscription. To stop a run, send `Command::Interrupt` with the displayed run ID.

A successful `send` only queues a command. Wait for the matching receipt. An accepted command can still fail during provider execution. On a transient disconnect, `Connection::take_recovery` returns a single-use session for the same origin and environment. Call `Recovery::reconnect` to check the server identity and reload permissions. For fresh credentials use `Connection::reconnect` with the previous `Config.environment_id`. Check the server before retrying any operation whose outcome is uncertain. The client never replays mutations.

In Orbit, choose **Servers → Connect another server** to keep more than one session open. Each has its own credentials, subscriptions and drafts. When you switch servers, Orbit closes the old thread subscription and keeps the shell connected. It retries a dropped connection with backoff and offers a manual retry after repeated failures. Disconnecting drops the in-memory session.

For a second address on the same server, sign in separately using `Connection::reconnect` with the expected environment ID. Wait for the replacement’s configuration and shell before calling `Connection::park` on the old connection. The returned session can reopen only its original address. Store only addresses checked by `direct_origin` and the environment ID. Keep session tokens and one-time codes out of saved settings.

## Try an isolated server

Run the wire tests from the repository root. They bind ephemeral loopback ports and use synthetic accounts.

```sh
cargo test --locked -p t3-client --test wire
cargo build --locked -p t3-client --example probe
```

For a live check, [share a disposable project with the native host](../../docs/serving.md). Use an environment bearer token or a one-time pairing credential from that host. Keep credentials out of shell history, arguments and URLs. The probe reads them from its environment.

This Bash example reads a bearer token without echoing it. Replace the port with your isolated server's port.

```bash
(
    export T3_NATIVE_ENDPOINT=http://127.0.0.1:3773
    read -rs -p "Disposable T3 bearer token " T3_NATIVE_TOKEN
    echo
    export T3_NATIVE_TOKEN
    "${CARGO_TARGET_DIR:-target}/debug/examples/probe"
)
```

With only the endpoint and token set, the probe reports counts and exits. To exercise a different path, set the corresponding variable in the subshell.

| Variable                           | Behavior                                                                                                                                                                                                                                   |
| ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `T3_NATIVE_PAIRING_CODE`           | Use in place of `T3_NATIVE_TOKEN`. Exchange a raw pairing code or a direct pairing link for the specified origin. This consumes the credential and creates a session.                                                                      |
| `T3_NATIVE_THREAD_ID`              | Read the selected thread's message and open approval counts.                                                                                                                                                                               |
| `T3_NATIVE_REPLAY_PROJECT_ID`      | Create a thread in this disposable project with the source server's `devReplay` provider. Requires write access.                                                                                                                           |
| `T3_NATIVE_REPLAY_ACTION`          | With a replay project, `turn` sends two prompts, `approval` declines a pending request, `question` answers a live question, `interrupt` stops the run, `changes` reads a checkpoint and `files` previews README.md. The default is `turn`. |
| `T3_NATIVE_REPLAY_ACTION=terminal` | On a disposable `http://127.0.0.1:PORT` project, open a shell, verify output, detach, resume and close it.                                                                                                                                 |
| `T3_NATIVE_REPLAY_READY`           | Set to `1` with the replay project ID to check for the requested provider and permissions without starting a thread.                                                                                                                       |
| `T3_NATIVE_REPLAY_IMAGE`           | Set to `1` to upload a 1×1 test PNG with the first prompt.                                                                                                                                                                                 |
| `T3_NATIVE_REPLAY_PLAN`            | Set to `1` to launch in plan mode.                                                                                                                                                                                                         |
| `T3_NATIVE_REPLAY_WORKTREE`        | Set to `1` to request a new server worktree at HEAD for the replay project.                                                                                                                                                                |

Use HTTPS or WSS outside loopback. The client first checks the public environment descriptor. It verifies the session scopes and checks the environment ID against the authenticated configuration. It disables HTTP redirects and proxies. The socket sends its bearer in the upgrade header. The client does not save the credential.

## Wire contract

| Rust source                            | Upstream sources                                                                                                                                                                                                                                  |
| -------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [Direct connection](src/direct.rs)     | [HTTP endpoints](../../../../packages/contracts/src/environmentHttp.ts), [auth](../../../../apps/server/src/auth/EnvironmentAuth.ts), [permissions](../../../../apps/server/src/auth/RpcAuthorization.ts)                                         |
| [Effect RPC and commands](src/rpc.rs)  | [WebSocket handler](../../../../apps/server/src/ws.ts), [session](../../../../packages/client-runtime/src/rpc/session.ts), [commands](../../../../packages/client-runtime/src/operations/commands.ts)                                             |
| [Question responses](src/questions.rs) | [Answer normalization and validation](../../../../packages/client-runtime/src/state/pendingUserInput.ts)                                                                                                                                          |
| [Projections](src/projection.rs)       | [Orchestration schemas](../../../../packages/contracts/src/orchestrationV2.ts), [shell reducer](../../../../packages/client-runtime/src/state/shellReducer.ts), [approval state](../../../../packages/client-runtime/src/state/threadRequests.ts) |

The client requests full records and accepts a bounded thread snapshot, with a 64 MiB WebSocket message limit. Use `Command::LoadEarlier` when `Thread.history` indicates more messages. The client loads earlier pages over authenticated HTTP while live updates continue over WebSocket. Historical approvals stay closed. It reads attachment metadata and public activity, skips reasoning records and omits attachment downloads. `Command::WatchModels` follows provider changes. `Command::RefreshModels` asks for an updated catalog without replacing the open thread.

`Command::Manage` targets the displayed thread and checks its current state, the session grant and the features advertised by the host. Native operators can rename, pin, unpin and mark a thread read. Native archives and drafts stay private. On compatible servers, `Command::ReadArchive` loads archived threads separately from the active shell.

`Command::Launch` uses the chosen model in the project root or a server-side worktree at HEAD with approval-required permissions. `Command::Send` checks the workspace, model, permissions and active run against the most recent shell. A follow-up waits in the queue unless you target a specific run for steering.

Check `Config::can_upload_images` for pictures and `Config::can_upload_files` for documents. Use `UploadImage::new` for prepared pictures or `UploadImage::file` for a document name and its bytes. The client calls `assets.persistChatAttachments` first and keeps the same thread and message IDs through dispatch. The [native host](../../docs/serving.md#send-attachments) advertises document support for sessions with agent control.

`Command::Diff` reads an exact checkpoint range. `Command::Files` searches or reads a text preview in the server checkout. `Command::Terminal` attaches to a server shell. Reattachment never supplies a directory that could launch a replacement process. A write identifies the expected server PID. Direct sessions have no relay, DPoP renewal or saved credentials.

## Inspect Git on the server

Use `Command::GitStatus` and `Command::ListRefs` with the selected thread’s checkout. The Rust host requires file access and reports tracked changes and locally known branches. Guest sessions cannot read Git. On servers granting `source-control:write`, `Command::Commit` accepts a reviewed status, selected file paths and an explicit message. The client checks the branch and status again before sending the commit. The Rust host currently exposes read-only Git.

## Save a server file

Check `Config::can_write_files` and use `Preview::edit_text()` after `Read::Open`. Build a `FileSave` from that checkout, the unchanged preview and the edited LF text. `Command::SaveFile` sends `projects.writeFile` with the original text revision. A successful `Event::FileSaved` carries the next preview for a subsequent edit. Match it to the submitted request before replacing a draft. A save and an agent message have independent acknowledgements.

On `Error::FileChanged`, read the file again and review both versions. On disconnect, the original text and the newly requested text can each differ from what reached disk. Do not replay the write. A new connection needs its own read. The client enables saves only for stable servers from 0.1.18 onward with both filesystem permissions.
