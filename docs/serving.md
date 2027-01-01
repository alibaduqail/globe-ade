# Share a project with a T3 client

The local server shares one project with T3 protocol 2 clients. The host owns the files, agents, permissions and archive. To run a computer without a desktop through Globe Connect, see [Globe Server](server.md).

## Start a share

1. Open the project in Globe. Choose **Settings → Local server**.
2. Check the project name and path. The session token grants read access to sent messages in visible project conversations, even when **Share history with providers and tools** is off. A reader cannot see your unsent drafts, archived conversations or local board agent transcripts.
3. Select only the extra permissions the client needs. For this computer alone, leave **Private network via Tailscale** off.
4. Choose **Start server**. Copy the address and token separately. Treat the token like a password. A clipboard manager may keep it.
5. On the client, choose **Connect to a T3 Code server**, enter the address and select **Session token**. For a direct one-use link, choose the pairing option instead.
6. Choose **Stop server** to disconnect clients. A new share requires new credentials.

To receive suggestions, open a chat that uses manual approvals and a built-in provider. In **Settings → Local server**, copy its suggestion link. The guest can read visible conversations across the shared project for 15 minutes and can suggest text only in that chat. Review each message under **Guest suggestions** and choose **Send** or **Decline**. Revoking the guest or stopping the share ends access and closes pending suggestions.

Use the [web companion](web.md) or the Globe phone app for these direct links. A standard read-only guest link cannot queue suggestions.

## Start a share from the command line

Open a saved project with the same build as the desktop. In a terminal at the root of the source checkout, run the following commands.

```sh
cargo build --locked -p globe
./target/debug/globe project list
project="/absolute/path/to/your/project"
./target/debug/globe serve --project "$project" --pair
```

The command prints a private link valid for five minutes. Leave the command running. Press Ctrl+C to stop the share. For an existing share, `globe status` shows the current grants and `globe pair` issues a replacement link. A new link invalidates the previous unused link.

The default listener uses loopback. For another device, use `--tailscale` or configure an HTTPS endpoint with `globe serve --help`. For browser and guest links, follow the [web guide](web.md). [Globe phone pairing](remote-protocol.md) uses a separate protocol.

## Choose permissions

| Option | What the client can do |
| --- | --- |
| `--operate` | Start supervised turns, send messages, answer requests and stop runs. |
| `--changes` | Read saved changes and exposed tool activity. |
| `--workflows` | Read shared project run status. With `--operate`, control eligible runs and use private drafts where allowed by the host policy. |
| `--mcp-apps` | With `--operate`, invoke interactive tools on enabled project HTTP MCP servers. These tools may change external data. |
| `--files` | Read tracked text and inspect Git status. |
| `--edit-files` | Read and replace tracked text, including scripts and configuration. |
| `--git-write` | Stage, unstage and commit in the project and repositories shared for Git changes. |
| `--issues` | Read issues and comments on the project's origin, including private ones. |
| `--edit-issues` | Use the host's account to create, close and reopen issues and post public comments. This requires native pairing or a token without `--web-dist`. |
| `--terminal` | Run shell commands as the host user, including outside this project, without agent approvals. |

For an outside MCP app, choose `--mcp`. Check the project and return address before entering the one-use code on Globe's approval page. The page describes what the app can read. Supervised turns and context transfers need further grants. See `globe serve --help` for the allowed combinations. Signing in to a project does not give the client a complete copy of its checkout.

## Send attachments

With agent control, a compatible client can upload attachments for a message. Check the [client capabilities](../crates/t3-client/README.md#wire-contract) before uploading. Keep the thread ID and message ID unchanged through dispatch. If the connection drops, check the thread before resending. The client does not replay writes automatically.

## Verify compatibility with the T3 fork

Use a trusted checkout of the Rust and GPUI fork with its server dependencies installed. The check needs Node with TypeScript support, SQLite, Python 3, Git, curl and OpenSSL. From the Globe checkout, run the [replay script](../scripts/verify-replay.sh).

```sh
scripts/verify-replay.sh /path/to/t3code-rust-gpui
```

The script first validates the fork's workflow examples in `evals/workflow-authoring/fixtures` with the Globe CLI. It replaces the example project ID with a temporary local path. It checks that a recorded time is accepted and that two examples which would read a new time on replay are rejected.

The script starts a loopback server with the fork's replay provider and a disposable project. It checks the fork's clients against Globe, then exercises Globe against the T3 server. It also verifies that importing a snapshot twice preserves the source and creates no duplicates. No provider sign-in is required.
