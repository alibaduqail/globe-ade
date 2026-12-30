# Open Globe in a browser

Use the browser companion to follow one shared project. You can read conversations, watch runs, and answer supported requests. The Globe host serves the page and its assets. You don’t need Node or a second server to use it.

## Pair a browser

1. Open the project in Globe at least once so the host knows its folder.
2. From the Globe source directory, set `project` to the saved project’s absolute path. Use the same Globe build as the desktop app.
3. Start the host with a trusted copy of [the web directory](../web/). Anyone who can reach the listener can load the app. Keep credentials, profile files, and other projects out of that directory.

```sh
project="/absolute/path/to/your/project"
./target/debug/globe serve --project "$project" --web-dist "$PWD/web" --web-pair
```

4. Open the printed link in the browser you want to pair. If you already see **Pair this browser**, paste the link there. Check that the server address matches.
5. Leave the command running. Press **Ctrl+C** in its terminal to end access.

The command listens on this computer’s loopback address. Keep the link private. It expires in five minutes and works once. The browser removes the code from the address, exchanges it with the same host, and uses an HttpOnly cookie for subsequent requests. A paired session lasts up to 24 hours.

## Choose what the browser can do

Use one of these combinations with `--web-dist "$PWD/web"`.

| Flags | Access |
| --- | --- |
| `--guest` | Read conversations for 15 minutes. Guests cannot send messages, stop runs, or answer requests. |
| `--web-pair` | Read conversations and run status. |
| `--web-pair --operate` | Also start supervised threads, send text, stop a matching run, and answer supported requests. |

For tool activity, add `--changes` to a paired session. It also grants access to saved patches on the host. Never combine extra grants with `--guest`. Only give `--operate` to someone you trust to direct an agent on this project.

## Work in a thread

- Press **Command+K** on macOS or **Ctrl+K** elsewhere to search titles, branches, and models. Use the arrow keys and **Enter** to open a result. On a phone, tap **Show threads** to return to the list.
- After opening a supervised thread, press **Tab** to reach **Skip to message** or **Skip to request**.
- Select **Load earlier messages** to read older turns. Scroll up to stop following the stream. **Jump to latest** resumes following it.
- Select text to copy a passage. Use **Copy message as Markdown** to copy the original message. The companion formats code and emphasis. Agent-supplied HTML, images, and links stay inert.
- With supervised access, choose **New thread** and check **Model**. Globe selects the project’s model when available. New threads start in Manual mode. **Separate copy** starts from the current Git commit. **Project folder** works directly on the shared files. Choose the latter for a folder without Git.
- In a supervised thread, type a message and choose **Send**. **Enter** inserts a line break. **Command+Enter** or **Ctrl+Enter** sends. You can draft the next message while a run is active. The host checks permissions and the selected model again before sending.
- Choose **Stop** to interrupt the displayed run and hold its queue. Answer a question with the offered choices or a custom reply when allowed. Review hidden command arguments in Globe on the host before choosing **Allow once**. Session-wide approvals and unsupported requests stay on the desktop.

## Recover a connection

The companion reconnects to the same host and checks the session again. It keeps drafts in this tab across thread switches and temporary disconnects. Closing or reloading the tab, changing sessions, or losing access clears those drafts.

Globe does not resend a command after a disconnect. If delivery is uncertain, check the conversation before choosing **I checked**. That button clears the warning. To send a missing message, choose **Send** yourself.

## Run the web checks

Use Node 24 or newer from the repository root. Run the protocol tests without any installed packages.

```sh
node --test web/test/client.test.mjs web/test/session.test.mjs
```

With an existing Globe binary on an unmanaged macOS or Linux runner, include the loopback tests.

```sh
GLOBE_WEB_BINARY="$PWD/target/debug/globe" node --test web/test/*.test.mjs
```

The loopback suite creates a temporary home and project. It uses the host’s [scripted test provider](../crates/t3-host/tests/fixtures/provider.sh) to exercise launch, messages, activity, approvals, questions, and Stop. It checks the served files, guest restrictions, history, and reconnection, then closes the test processes and removes the temporary home. These Node tests do not check browser layout.
