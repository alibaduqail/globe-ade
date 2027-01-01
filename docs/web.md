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

## Take suggestions from a guest

Copy a suggestion link in **Settings → Local server** or run `globe pair --suggestions THREAD_ID` on the sharing computer. Serve the web companion with `--web-dist` for browser guests. The link also works in the Globe phone app.

The guest can read conversations across the shared project for 15 minutes. Only the invited thread has a **Suggest a message** box. It must use a built-in provider and manual approvals. The owner reviews each suggestion in Globe and chooses whether to send or decline it.

- The guest sees a receipt for each suggestion: waiting, sent, queued after the current reply, declined, withdrawn, not sent, expired or access ended. A suggestion that was not sent says why.
- **Withdraw** takes back a suggestion that is still waiting. Up to three can wait per guest, eight across the share. Each 15-minute guest session allows 256 suggestions. The host retains the last 16 finished receipts per guest and refuses to queue an older ID again.
- Suggestions are plain text. They can’t start with `/`.
- If Globe can’t confirm that a suggestion arrived, the receipts settle it. **Send again** repeats the same suggestion, which the host accepts only once. **I checked** clears the warning so you can write a new one.
- A plain guest link shows no suggestion box.

## Project tools

Open a thread and select **Tools**. Choose only the [permissions](serving.md) you need when starting the share. A direct phone connection can request a smaller set during pairing. For a trusted alternative to the bundled page, [choose a frontend folder](custom-frontends.md).

| Tool | Extra flags | What you can do |
| --- | --- | --- |
| Changes | `--changes` | Read a recorded patch from a completed turn. |
| Files & Git | `--files` | Search tracked files, read text and inspect Git status. |
| File editing | `--edit-files` | Replace tracked text. If the file changed after you opened it, copy your draft before reloading. |
| Git changes | `--git-write` | Review and confirm staging, unstaging and committing. Add `--files` to inspect unstaged edits to tracked files. A changed checkout invalidates the review. |
| Terminal | `--terminal` | Open, attach, resize and close a shell. Shell commands run as the computer's user, can affect other projects and bypass agent approvals. |
| Automation | `--workflows` | List project runs and inspect step status. Shared metadata omits thread-private runs, prompts, inputs and results. |
| MCP apps | `--operate --mcp-apps` | Choose an enabled HTTP MCP server configured specifically for this project in Tools and skills. Load its interactive tools and review the arguments before each call. |

With `--workflows --operate`, the host can also allow cancellation, signals, starting compatible saved workflows and private draft calculations. These controls require a host policy limiting agents to manual approvals. Starting a run or using drafts also requires a managed host. Drafts are scoped to the login. See the [workflow guide](workflow-compatibility.md) for the supported language. The Automation panel can run a scheduled task offered by a visible widget when you grant `--operate`.

An MCP app uses its server's own `ui://` resource and runs in a sandboxed frame. Servers with custom headers, OAuth credentials or local commands are excluded. Each tool is bound to its original server, thread and login. A loaded tool expires after 15 minutes. The app can request another invocation of that tool, which needs a fresh confirmation. It can offer text for copying. It cannot send a message on its own. Opening this tool gives the client permission to invoke matching project tools, so only grant it to a trusted client.

Copy any unsaved file changes before switching threads or reconnecting. Tool panels clear their state when their thread, checkout or connection changes. Use **Sign out** to revoke the browser session on the host and clear the cookie.

## Work in a thread

- Press **Command+K** on macOS or **Ctrl+K** elsewhere to search titles, branches, and models. Use the arrow keys and **Enter** to open a result. On a phone, tap **Show threads** to return to the list.
- After opening a supervised thread, press **Tab** to reach **Skip to message** or **Skip to request**.
- Select **Load earlier messages** to read older turns. Scroll up to stop following the stream. **Jump to latest** resumes following it.
- Select text to copy a passage. Use **Copy message as Markdown** to copy the original message. The companion formats code and emphasis. Agent-supplied HTML, images, and links stay inert.
- With supervised access, choose **New thread** and check **Model**. Models are grouped by provider. Globe selects the project’s model when available, and names each provider it can’t offer with the host’s reason. New threads start in Manual mode. **Separate copy** starts from the current Git commit. With `--files` or `--edit-files`, you can start it from a local branch instead. **Project folder** works directly on the shared files and keeps its checkout. Choose it for a folder without Git. Changing the model or branch after you press **Send** cancels that send.
- In a supervised thread, type a message and choose **Send**. **Enter** inserts a line break. **Command+Enter** or **Ctrl+Enter** sends. You can draft the next message while a run is active. The host checks permissions and the selected model again before sending.
- Choose **Stop** to interrupt the displayed run and hold its queue.
- A request shows what kind it is, the tool and the description the host shares. Arguments stay hidden. Review them in Globe on the host before choosing **Allow once**. **Decline** refuses the request. When the host accepts one, you can add a note for the agent. **Stop run** on the request interrupts its run. Its buttons wait until the whole request has been on screen for half a second.
- A question form numbers each question and lists the ones still unanswered. Pick the offered choices or write your own answer when allowed. **Command+Enter** or **Ctrl+Enter** sends a complete answer.
- If a request closes or changes before you answer, the companion says so and shows only the current one. An answer or Stop meant for an earlier request is never sent. Session-wide approvals and unsupported requests stay on the desktop.

## Recover a connection

The companion reconnects to the same host and checks the session again. It keeps drafts in this tab across thread switches and temporary disconnects. Closing or reloading the tab, changing sessions, or losing access clears those drafts.

Globe does not resend a command after a disconnect. If delivery is uncertain, check the conversation before choosing **I checked**. That button clears the warning. To send a missing message, choose **Send** yourself.

## Run the web checks

Use Node 24 or newer from the repository root. Run the protocol tests without any installed packages.

```sh
node --test web/test/client.test.mjs web/test/session.test.mjs web/test/suggestions.test.mjs
```

With an existing Globe binary on an unmanaged macOS or Linux runner, include the loopback tests.

```sh
GLOBE_WEB_BINARY="$PWD/target/debug/globe" node --test web/test/*.test.mjs
```

The loopback suite creates a temporary home and project. It uses the host’s [scripted test provider](../crates/t3-host/tests/fixtures/provider.sh) to exercise launch, messages, activity, approvals, questions and Stop. It also checks served files, guest restrictions, history, reconnects, Git, a shell and a local MCP server. It then closes the test processes and removes the temporary home. These Node tests do not check browser layout.
