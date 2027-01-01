# Run Globe ADE natively on Windows

`GlobeNative.exe` is a native Windows app built with .NET 10 WinForms. It works in two ways, and neither needs WSL:

- **On this PC.** Open a project folder and run the Claude Code or Codex CLI installed on Windows. Globe keeps the threads, transcripts and saved sessions on this PC. No Globe host is involved.
- **On a Globe host.** Connect to a private `globe serve --web-dist` host and use its web workspace in Microsoft Edge WebView2.

## Requirements

- 64-bit Windows (`x86_64`). `GlobeNative.exe` bundles its .NET 10 runtime and never installs anything or starts background services.
- For a project on this PC: Claude Code for Windows, the Codex CLI for Windows, or both, set up as their own Windows instructions say and signed in by you. Globe never downloads a provider, signs in, or reads your credentials. Its Claude Code messages follow recordings of Claude Code 2.1.358, and its Codex messages follow the `codex app-server` protocol that Globe's Linux and macOS engine drives. An older CLI may refuse the options Globe sends, so update it if a thread fails to start.
- For a Globe host: the Microsoft Edge WebView2 Evergreen Runtime, and a running private Globe host started with `--web-dist` over HTTPS or loopback.

## Work on a project on this PC

1. Extract `globe-<version>-windows-native-x86_64.zip` into a permanent folder and run `GlobeNative.exe`.
2. Under **On this PC**, select **Open folder…** and choose the project folder. Recent projects appear in the list above the button.
3. Choose a provider, an access mode and, if you want, a model. Leave the model empty to use the one set in the CLI. The thread header shows the model the CLI reports once it starts.
4. Select **New thread**, write a prompt and press **Send** or Ctrl+Enter.

You can also open a folder directly from PowerShell:

```powershell
.\GlobeNative.exe --project "C:\Projects\app"
```

### Access modes

| Mode | What the agent may do |
|---|---|
| **Supervised** | Each command, file change or other request to act appears above the composer. **Allow once** or **Deny** answers that one request. |
| **Read-only** | Globe denies every request to act. Claude Code also starts without its `Write`, `Edit`, `MultiEdit` and `NotebookEdit` tools. Codex turns run in its `readOnly` sandbox. |

In both modes Globe denies, without asking, any request whose file or folder lies outside the project, and any question the agent asks through a form. Globe for Windows can't show those forms yet, so ask the agent to put questions in its reply.

### Stopping, closing and resuming

- **Stop** asks the agent to stop its turn. If it hasn't stopped after 8 seconds, or you select **End now**, Globe ends the agent's process and every process it started.
- Closing the window or the project gives a running turn 4 seconds to stop, then ends the process. What had arrived stays in the transcript, marked as stopped early.
- Each thread keeps one agent process while it's open. After a restart, the next prompt resumes the saved Claude Code session or Codex thread. If the provider no longer has it, Globe says so and the next prompt starts a new session. The earlier messages stay in the transcript, but the agent won't remember them.

### Where Globe looks for a provider

Globe uses the program you chose with **Locate…**, then `claude.exe` or `codex.exe` on `PATH`, skipping relative `PATH` entries and any inside the project. Claude Code's native installer in `%USERPROFILE%\.local\bin` also counts. For an npm or WinGet install, Globe looks beside the `.cmd` launcher for the program it starts, or runs the CLI's JavaScript entry with `node.exe`. For any other install, select **Locate…**. Globe never runs a `.cmd`, `.bat` or `.ps1` launcher, because Windows would pass it to a shell. **Use PATH** forgets the program you chose.

## Security boundaries on this PC

- **One folder, checked each time.** A project must be a local folder, not a drive root, a network share or a folder holding Globe's own data. Globe resolves links and short names when you open the project and checks the folder again before every start. If the folder has gone or now leads elsewhere, nothing starts.
- **No shell.** Globe starts the provider directly with a fixed argument list. Your prompt and the agent's answers travel over the process's standard input and output, never on its command line.
- **The project's own settings stay out.** Claude Code starts with `--setting-sources user` and `--strict-mcp-config`, so the project's `.claude/settings.json` hooks, commands and MCP servers don't run. Globe marks the project and the folders above it untrusted for Codex, so Codex loads none of the project's `.codex` settings. Every Codex action goes to the user for approval, never to Codex's automatic reviewer, and network access is off in its sandbox.
- **No memory writes outside the project.** Claude Code's automatic memory is off for these threads.
- **Agent output is untrusted.** The transcript shows plain text only. It opens no links and runs nothing.
- **Nothing outlives Globe.** Every provider process runs in a Windows job that ends it when Globe ends, including after a crash.
- **Saved data stays with you.** Threads, transcripts, the project list and the providers you chose live under `%LOCALAPPDATA%\GlobeADE\Native\Local`. Each file is written in full and then moved into place, so a crash keeps the previous version. A file Globe can't read is set aside or skipped, never written over. Only one Globe window uses this folder at a time.

### Limits on this PC

- A command you allow runs with your Windows account's rights. Globe checks file paths in a request, but can't tell which files a shell command will touch. Codex's sandbox on Windows depends on the Codex version. Read its documentation before you rely on it.
- Globe shows replies as plain text, without Markdown formatting, and doesn't yet show diffs, images, subagent output, or turns that a provider starts by itself after a background task.
- One prompt at a time per thread. Wait for the reply or stop it before sending the next.
- Only `x86_64` Windows is built and tested. Automated tests drive recorded Claude Code sessions and a scripted Codex app server. They don't run a signed-in Claude Code or Codex.

## Connect to a Globe host

On the machine hosting your project, start `globe serve` with `--web-dist` and either `--web-pair` or `--guest`, as described in [the web companion guide](web.md):

```sh
globe serve --project "/absolute/path/to/your/project" --web-dist "/path/to/web" --web-pair --operate
```

For remote access from Windows, publish the host over HTTPS using `--tailscale` or `--https-origin`. For local access on the same machine, use the printed loopback address (`http://127.0.0.1:<port>`).

1. Under **On a Globe host**, enter only the server origin (for example `https://studio.tail-net.ts.net:8443` or `http://127.0.0.1:8790`) and select **Connect**.
2. When Globe displays **Pair this browser**, paste your one-time pairing link or code into Globe's masked pairing field and select **Pair**.

You can also prefill the server origin from PowerShell without passing any pairing token on the command line:

```powershell
.\GlobeNative.exe --origin https://studio.tail-net.ts.net:8443
```

### Security boundaries for a Globe host

- **HTTPS or loopback only.** Remote `http://` hosts, wildcard/multicast/broadcast/link-local addresses, credentials in URLs, non-root paths, and non-HTTP schemes are rejected.
- **Strict origin pinning.** Top-level navigation stays on `/` at the selected origin. Only the host's sandboxed MCP app route can open in a frame. Pop-ups, file downloads, cross-origin resources and cross-origin WebSockets are blocked.
- **No native bridges.** WebView2 host objects, `WebMessage` bridges, default script dialogs, DevTools, password autosave, general autofill, external file drops, and OS primary-account single sign-on are disabled.
- **No link token leakage.** Pairing links and tokens are rejected from the origin input, command-line arguments, window title, and saved server catalog.
- **All device permissions denied.** Camera, microphone, geolocation, notifications, clipboard read, file read/write, and local network permission prompts are denied and never saved in the profile.
- **Isolated profiles and sign out.** Each server origin uses its own WebView2 profile directory under `%LOCALAPPDATA%\GlobeADE\Native\Profiles`. Select **Sign out & clear** in the top bar to delete cookies, cache, and local session data for that server, or **Clear all profiles** from the Connect screen.

## Build, test, and package from source

From 64-bit PowerShell on Windows with the .NET 10 SDK installed:

```powershell
./windows/native/build.ps1 -Test -Package
```

The tests need neither WebView2 nor a provider. Policy tests check origins, navigation, permissions and profiles. Local engine tests replay the recorded sessions in `fixtures/claude-code` and a scripted Codex app server. Each runs as a real child process, so the tests cover approvals, denials, stopping, killing a stuck agent, resuming and closing. The packager outputs `target/dist/globe-<version>-windows-native-x86_64.zip` containing `GlobeNative.exe` at the archive root alongside `LICENSE`, `README.txt`, and `THIRD_PARTY_NOTICES.txt`.
