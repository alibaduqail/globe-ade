<img src="assets/icon.svg" align="right" width="72" height="72" alt="">

# Globe

Globe is a desktop app for working with Claude Code and Codex. Open a project folder and ask an agent to explain the code, fix a bug, or add a feature.

Each project has its own space with pinned chats, a default model and a map of how its files connect. Swipe sideways in the sidebar to switch projects while agents keep working.

![Globe with four threads for a bakery website: one needs an answer, one is running and two are done. In the open thread, the agent has changed Saturday's closing time and shows the edited line.](assets/globe-example.png)

*A sample project. Each thread works in its own Git worktree, and the ones that need you come first.*

## Download

Get the latest version from the [releases page](https://github.com/alibaduqail/globe-ade/releases/latest). You can explore the file map without signing in to an agent.

**Mac with Apple silicon**

1. Download `globe-…-macos-arm64.zip`, open it, and move **Globe ADE** to your Applications folder.
2. Open it. The app is not notarized by Apple, so macOS refuses the first time.
3. Open **System Settings → Privacy & Security**, scroll down to the message about Globe ADE, and click **Open Anyway**. macOS asks once.

**Linux on x86-64, with Wayland or X11**

The program needs glibc 2.39 or newer, as in Ubuntu 24.04 and Debian 13, and a Vulkan driver.

```sh
sudo apt install sqlite3 libvulkan1 mesa-vulkan-drivers libwayland-client0 libxkbcommon0 libxkbcommon-x11-0 libfontconfig1 libfreetype6
tar -xzf globe-*-linux-x86_64.tar.gz
./globe-*-linux-x86_64/globe
```

Linux shortcuts use Ctrl in place of Command; for example, Ctrl+N opens a new thread and Ctrl+, opens settings. Globe looks for Claude Code and Codex in `/usr/bin`, `/usr/local/bin`, and `~/.local/bin`.

<details>
<summary>Build it yourself</summary>

Install [Rust using rustup](https://rustup.rs/). On a Mac, also run `xcode-select --install`. On Ubuntu, install the build and graphics dependencies:

```sh
sudo apt install build-essential pkg-config sqlite3 libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libfreetype-dev libvulkan1 mesa-vulkan-drivers
```

Then open a new terminal and run:

```sh
git clone https://github.com/alibaduqail/globe-ade.git
cd globe-ade
cargo run --locked
```

The first build can take five to ten minutes, because it optimizes the interface libraries. Later builds take seconds. To open your build from Finder, run `scripts/bundle.sh` in the same folder. It creates `target/release/Globe ADE.app`.

</details>

## Start your first thread

Use the account for the agent you want to run.

1. Install [Claude Code](https://code.claude.com/docs/en/quickstart) or [Codex](https://developers.openai.com/codex/cli/). In Globe, open **Settings**, then **AI subscriptions**, and sign in if needed. When you return to Globe, it checks again for a CLI that was missing or signed out.
2. Click the project name at the top of the sidebar, then **Add project…**, and choose your project folder. If you skipped that on first launch, an empty chat also has **Open a project folder…**.
3. Click **New thread**, choose a model beside **Send**, and ask, "What does this project do, and which file should I read first?"

The strip at the right edge of a chat is a map of the conversation and its scroll bar. The bright lines are the part on screen. Point at it to see which prompt a part belongs to, click to jump there, or drag to skim.

While the agent works, a small globe of your project turns to the files it opens. The files then fly to the words of the reply. To see less of this, turn on Reduce Motion in macOS, or lower **Dither** in **Settings → Appearance**.

Click the graph button at the top of the sidebar to open the map of your project. Rotate the globe and hover over a file to see its connections.

![The project map: the bakery website's files as linked dots on a globe, with a key in the sidebar](assets/globe-map.jpg)

To change project colors, open **Settings** and choose **Appearance**. On macOS, you can also change Globe's Dock icon there.

## Make a space your own

Click the project name to see every space. Type to find one, or choose **Edit this space…** to set its name, symbol and the model for new threads. Reorder spaces in **Settings → Spaces**.

The row at the bottom of the sidebar holds the spaces you used last, and any space where an agent is working or needs you. Swipe or press **Control+Tab** to move through that row, or press **Command+1** through **Command+9** on macOS (Ctrl+1 through Ctrl+9 on Linux) to jump directly. **Pin** keeps a chat at the top of its space.

The button under each draft names the model and effort the next prompt will use. Click it to change them. Each model family that Claude Code and Codex offer your account has one row, with its versions beside it. You can also search, or type an exact model ID and choose its provider. The slider beside the list sets how hard the highlighted model works: click a level, drag up and down, or press Tab and use Up and Down. Setting a level chooses that model, and so does Enter. Escape chooses nothing. Changing either during a reply affects the next prompt.

The button beside it sets what the agent may do without asking, and names what your next prompt runs with. The thread keeps your choice, and every new thread starts on **Manual**. A change applies from the next prompt. A reply that is running keeps the mode it started with, so the button reads **Next** until it ends, and queued messages pause. Press **Stop** to end that reply. For a new mode, Globe restarts the agent once it has no reply to finish, and the agent resumes its session. Anything it left running in the background stops with it.

- **Manual** asks you. Claude Code asks before edits and most commands. Codex works freely in its folder and asks before it leaves its sandbox.
- **Auto** lets the provider’s own reviewer answer in your place. It can refuse a step.
- **Bypass permissions** never asks for permission. The agent can change anything your account can, and Codex runs without its sandbox.

Switching providers keeps the transcript and working folder but starts a fresh provider session. To give the new agent context, click **Insert last exchange**. Review or edit the text before sending. Globe never transfers earlier messages automatically.

## Work inside a thread

The sidebar lists threads that need you first, then your drafts, then the ones that are running. A green check marks a reply you haven't opened yet. Right-click a thread to pin, rename, settle, archive or split it.

Press **Shift-Command-]** or **Shift-Command-[** (Ctrl+Shift+] and Ctrl+Shift+[ on Linux) for the next or previous thread in the order the sidebar lists them. Settled and archived threads are skipped.

A new thread joins the sidebar once you type in it. Until you send it, it stays under **Drafts** near the top with an orange line under it, and Globe saves the text. An empty new thread is gone when you open another one, even if you changed its model. If it already has its own worktree, it moves to **Settled** instead, so you can still reach the folder.

**Settle** a thread when you are done with it for now, or press **⇧⌘S**. It moves to **Settled** at the bottom of the list, and Globe opens the next thread. You can still open, search and read it, and your next message reopens it. Globe settles a thread by itself after a week without a message or a reply. It leaves pinned threads, thread groups, and threads with unsent text or an open terminal or run panel alone.

Press **⌘S** to hide the sidebar. Move the pointer to the left edge of the window to bring it back for a moment.

Drag one sidebar thread onto another in the same space. Globe opens a **Thread group** with the thread you dropped on at the left and the one you dragged at the right. Drop more threads onto the group to add panes. Each chat keeps its own model, worktree and draft.

Click a member to return to the group and focus that pane. Drag one member onto another to swap them. Use **×** to remove a member or **Ungroup** to separate all the chats. Both keep the chats open. Globe remembers group membership and order when you reopen the space.

Press **Option-Command-Left** or **Option-Command-Right** to move between panes. On Linux that is Ctrl+Alt and an arrow, which some desktops, GNOME among them, keep for themselves. The next and previous thread keys also reach every pane.

Press **⌘K** to find a space, thread, file or action. The command bar looks for files in the focused thread. It can also choose its model and pin, rename, archive or settle it.

One line above a thread holds what you need most: **Changes** once the thread has its own branch, and icons for Files and Terminal. Click the thread’s name for the rest: pin, rename, Run, GitHub, its folder, settle and archive. The branch is under the composer.

- **Terminal** opens a shell in the thread’s working folder. Return to chat or switch spaces to leave it running. **End** closes it. You can also toggle Terminal with Control and backtick.
- **Run** saves setup, build and launch commands for the space. Each thread runs its own copy when you click **Run**, and Globe keeps the commands. Environment overrides apply to those commands. Globe keeps them only when you click **Save**, and stores them locally in plain text. Keep credentials out of these fields.
- **Files** previews text and adds an editable path to your draft. You can also type **@** and part of a filename.

Click **Split** inside a tool to keep the conversation beside it. Narrow windows can scroll sideways across panes.

The commands, edits and other steps of a reply fold into one line. While the agent works, the line names the step it is at. Afterwards it counts them, such as **Ran 6 commands, read 2 files**. Click it to see each step, and click a step to see its input and output.

Press **Escape** to go from Files, Run, GitHub or the project graph back to the prompt. An open file closes first, then the file list. A tool beside the chat stays open. What you typed in Run or GitHub is still there when you return. Terminal keeps Escape for the program running in it.

The round button sends a prompt. During a reply it stops the agent, or queues what you have typed. If you have scrolled up, sending jumps to the end and follows the reply. Queueing leaves you where you are reading. The queue advances on success and pauses on Stop, failure or a change of model, effort or permissions. When an agent asks for permission or asks a question, type what to do instead, then press Enter or the round button to decline with that text. Codex can’t take a reason with a decline, so Globe queues the text as a follow-up. Globe saves what you have typed and not sent, and your queued messages. After a restart the queue is paused, so nothing goes out until you click **Resume**.

## Review on GitHub

For GitHub.com projects, install and sign in to the GitHub CLI. Use **Changes** to commit and push the thread branch, then open **GitHub**. Review the base branch and message before creating a draft or ready PR. Globe shows checks for the published commit and recent review feedback. **Add to chat** copies feedback into an editable draft. **Review comment** lets you check a PR comment before posting it.

## Closing and quitting

Agents run in a process of their own, `globe host`, which the window starts. A closed or crashed window stops no agent.

- **Closing the window** ends the window. While agents work or phone access is on, they go on. Otherwise everything ends.
- **Quit** asks first while agents work or phone access is on: stop everything, close the window and keep going, or cancel. **Stop All Agents and Quit** in the menu doesn't ask.
- With no window and phone access off, the host ends 10 minutes after the last turn ended.
- The computer has to be awake. Agents don't run while it sleeps.
- After an update, the old host finishes its turns and takes no new prompts. Then the new one starts. **Stop them now** ends the turns at once.
- If the host itself crashes, the next one first ends the agents it left behind. Turns that were running are interrupted.

Its short log is `host.log` in Globe's data folder. It holds starts, stops and crashes, and no conversation.

## Use Globe from your phone

**Phone access** lets a phone read your threads, send prompts and answer the agent on this computer. It is off until you turn it on. Phones stay connected when you close the window. The computer has to be awake.

A paired phone can approve commands, and it can start threads on **Bypass permissions**, which never ask. It can’t change the permissions of a thread that has started, and its **Allow** is always for one request. While something is allowed for the session, the phone says that some steps run without asking. When you change them on the computer during a reply, the phone names both what the reply runs with and what comes next. Pair only phones that you control.

You need:

- [Tailscale](https://tailscale.com/download) on the computer and on the phone, signed in to the same network.
- HTTPS certificates turned on for that network, on the [DNS page of the Tailscale admin console](https://login.tailscale.com/admin/dns).
- The phone app in [`mobile/`](mobile). It is not in an app store. Run it from source: `pnpm install`, then `pnpm start`, in that folder.

Then:

1. On the computer, open **Settings**, then **Phone access**, and turn it on. If something is in the way, the page says what to do.
2. Click **Pair a phone**.
3. In the phone app, scan the QR code, or type the address and the code. A code works once, for 5 minutes.

To remove a phone, click **Remove** next to it on the same page, then **Remove** again. It is cut off at once. A phone that isn't used for 30 days loses its access.

Good to know:

- Globe uses port 8790 on your Tailscale network, through `tailscale serve`. It leaves your other ports alone and never replaces a handler that it didn't make. It won't use the port while Funnel is on for it.
- Other devices on your Tailscale network can reach the port, but need a code or a key to get in.
- Turning the switch off cuts off every phone and removes the handler. **Stop All Agents and Quit** does the same, and the phones connect again at the next start. After a crash of the host the handler stays until then.
- On Linux, Tailscale may need `sudo tailscale set --operator=$USER` once.
- The phone app connects only to `ts.net` names.

## Before an agent makes changes

Check which folder the agent will work in.

- **With Git**, sending the first message or opening a tool in a new chat creates a separate worktree from the selected base. Newer edits stay in your original folder. When the agent finishes, click **Changes** to review its work.
- **Without Git**, agents edit files directly in the folder you opened. All chats for that project share those files.

Agents can take some actions without asking, and on **Bypass permissions** they never ask first. When an agent asks for permission, the request shows the command, or the file and the lines it changes, and every other setting of the call. Choose **Allow once** or **Deny**, or press **⌘↩** to allow. The key answers the request on screen in the focused thread, once every part of a question has a choice. A request that has only just appeared doesn’t take it, and while it says **More below** the key scrolls instead. It also does nothing while you type in a field other than the composer. Clicking **Stop** or pressing **⌘.** interrupts the agent. It doesn't undo earlier edits.

Some requests also have **Allow for session**, and the card says what that button allows: a command or a pattern of commands, a folder to read, all edits and file commands such as `rm` in the thread’s folder, later changes and deletions of named files, or a network host. It comes from what Claude Code or Codex offers for that request. No key presses it. The grant lasts as long as the agent’s process. It is gone after you settle or archive the thread, change its permissions, or quit Globe, and then the agent asks again. A new model or effort ends it with your next message, and a change of permissions during a reply ends it when the reply does. Globe saves none of it, and nothing is added to the project. While something is allowed, the thread lists it above the composer, where **Ask again** ends the idle agent. Many requests have no third button. Claude Code asks every time about a command that writes a file with `>`, and Codex offers it for file changes and network hosts but not for ordinary commands.

If Globe crashes, or is killed, the replies that were running are cut off. The next start ends any agent that was left running, says so in the sidebar and opens without your last thread, in case that thread caused the crash. When Globe itself failed, `crash.log` in its data folder says where in the code. It holds nothing from your threads, and Globe sends it nowhere.

Globe saves your chats on your computer without encrypting them. Each provider can send your messages and relevant project content to its online service.

## License

Globe is under the [MIT license](LICENSE). Each download lists the open source libraries inside it in `THIRD_PARTY_LICENSES.txt`. The Claude and OpenAI logos are [trademarks of their owners](assets/providers/README.md).
