<img src="assets/icon.svg" align="right" width="72" height="72" alt="">

# Globe

Globe ADE is a native desktop app for supervising coding agents. Open a project folder, choose Claude Code, Codex or a configured ACP agent, and ask it to explain the code or make a change.

Each project has its own space with pinned chats, a default model and a map of how its files connect. Swipe sideways in the sidebar to switch projects while agents keep working.

![Globe with four threads for a bakery website: one needs an answer, one is running, one has work to review and one is done. In the open thread, the agent has changed Saturday's closing time, and a button adds the change to the project.](assets/globe-example.png)

*A sample project. Each thread works in its own Git worktree, and the ones that need you come first.*

## Download

Get a packaged build from the [releases page](https://github.com/alibaduqail/globe-ade/releases/latest). This guide describes the source tree. A release may have fewer options. You can explore a project map without signing in.

**Windows**

Use the [native Windows app](docs/windows-native.md) to open a local project with Claude Code or Codex, or to connect to a Globe host through WebView2. For the full Linux desktop on the same PC, use the [WSLg launcher](docs/windows.md).

**Mac with Apple silicon, macOS 12 or newer**

1. Download `globe-…-macos-arm64.zip`, open it, and move **Globe ADE** to your Applications folder.
2. Open it. Mac builds use ad hoc signing by default. Distributors can enable [Developer ID signing and notarization](docs/macos-release.md).
3. If macOS blocks a trusted ad hoc build, verify its source and checksum. You can then use **System Settings → Privacy & Security → Open Anyway**.

**Linux on x86-64, with Wayland or X11**

The program needs glibc 2.39 or newer, as in Ubuntu 24.04 and Debian 13, and a Vulkan driver. In the download folder, set `release` to the exact archive name without `.tar.xz`. This example installs version 0.3.0.

```sh
sudo apt install xz-utils sqlite3 libvulkan1 mesa-vulkan-drivers libwayland-client0 libxkbcommon0 libxkbcommon-x11-0 libfontconfig1 libfreetype6
release=globe-0.3.0-linux-x86_64
tar -xf "$release.tar.xz"
./"$release"/install.sh
```

Then open **Globe ADE** from your apps. The script copies the program to `~/.local/bin/globe-ade` and adds its launcher and icon, for your account only. To update, repeat these steps with the new release name. To try Globe without installing it, run `./"$release"/globe` in place of the last line. You can name a folder after it to open that project.

Globe is developed on a Mac, and its tests also run on Linux. If something is wrong on your desktop, please [open an issue](https://github.com/alibaduqail/globe-ade/issues). If no folder picker opens, install `xdg-desktop-portal-gtk`.

On GNOME, Globe prefers X11 when available so the desktop can draw the title bar. For the optional web view, see [the Linux browser guide](docs/linux-browser.md).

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

The `target` folder grows with every build, to 50 GB after some weeks. Run `scripts/clean.sh` now and then. It keeps the libraries, so the next build stays short. [CONTRIBUTING.md](CONTRIBUTING.md) says how to send a change.

</details>

## Start your first thread

1. **Sign in to an agent.** The first page shows whether Claude Code and Codex are installed and signed in. If neither is, it has the command that installs each one and notices when it is there. You use your own account. Later you find this page under **Settings → Accounts**.
2. **Choose a project.** Open the folder of your project, or let **New project…** make one. You can also import chats from Claude Code, Codex and T3 Code. **Skip for now** starts in `~/GlobeProjects/Untitled`.
3. **Ask something.** Click **New thread** and type, "What does this project do, and which file should I read first?" Press Enter to send.

While the agent works, a small globe of your project turns to the files it opens. Click the graph button at the top of the sidebar for the whole map. Turn it, point at a file to see what it is linked to, and click the file to open it.

![The project map: the bakery website's files as linked dots on a globe, with a key below it](assets/globe-map.jpg)

## Before an agent makes changes

### Which files it changes

Choose a workspace before the first prompt.

- **New worktree** creates a separate Git branch and folder from the selected commit. Edits you haven't committed stay in your original folder. [Review and bring in the changes](#bring-the-work-into-your-project) when you’re ready.
- **Local** works directly in your project folder, including uncommitted changes. Other local threads see the same files. Folders without a Git commit use this mode.

A copy keeps changes apart. It doesn't lock an agent in: a command that you allow can reach anything your account can.

### What it may do without asking

Check the permission button beside the model before sending a prompt. The desktop uses these names for built-in agents.

- **Supervised** asks you before edits and most commands in Claude Code. Codex starts in a read-only sandbox and asks about edits and untrusted commands.
- **Auto-accept edits** allows edits in the workspace. Codex requests workspace write access and can ask for additional permissions.
- **Auto** lets the provider's reviewer handle requests.
- **Full access** lets the agent act with your account's privileges. Codex runs without its sandbox.

Use **Plan first** to request a plan. Codex tracks planning separately from its permissions. Claude Code can wait for you to approve a plan before it starts editing. An external ACP program controls its own access. Review the program before you run it.

A change applies from the next prompt. A reply that is running keeps its mode until it ends or you press **Stop**. After a change Globe restarts the agent, so what it left running in the background ends.

### When it asks you

The request shows the command, or the file and the lines it changes, and every other setting that changes what happens. It warns you when a file would be replaced, or when a link leads out of the thread's folder.

- **Allow once** works when you have seen the end of the request. Until then the button says **Read on**. **⌘↩** does the same as the button, and **⌘D** denies.
- **Deny with a reason:** type what to do instead and press Enter. Codex can't take a reason, so Globe sends the text as your next message.
- **Allow for session** appears when the agent offers it, and the card says what it covers. It ends with the agent's process, for example when you quit Globe, settle the thread or change its permissions. A line above the composer says so meanwhile, **Show** there lists what is allowed, and **Ask again** ends it earlier. Globe saves none of it.
- **Answer a question** with the keys 1 to 9, or with ↑ ↓ and Space.

**Stop**, or **⌘.**, ends a reply. It doesn't undo what the agent already did.

### What Globe trusts

Files in a project can come from anyone, so Globe doesn't let them change how an agent runs.

- **Your own settings count.** Globe uses the settings of Claude Code and Codex in your home folder.
- **A project's settings are ignored.** That covers `.claude/settings.json`, `.claude/settings.local.json` and the `.codex` folder, because they can name commands to run. Rules in them that forbid something are ignored too.
- **A project's instructions count once you say so.** If a project has a `CLAUDE.md` or an `AGENTS.md`, Globe asks once whether agents there should follow it. They get the text of the file, and of the Markdown and text files it names with `@`. Nothing in the project runs because of it. Change your answer in **Edit space…**. A Codex thread keeps what it started with.
- **Your own Claude Code setup is off until you turn it on.** **Settings → Accounts** has one switch for your skills, commands, agents, plugins, your own `CLAUDE.md` and what Claude Code remembers of each project. The other is for your hooks and MCP servers, which are programs. Of the servers, only those that you added with `--scope user` count. A project’s own ones stay off. Switching off also ends the agents that had them, once they have nothing to finish.
- **An agent can't plant anything in Claude Code's memory.** Claude Code lets agents write there without a question, and later sessions read it, also in a terminal. Globe refuses it while your own setup is off. While it is on, Globe asks on Supervised and Plan first.
- **Check your tool servers.** Codex can load servers in `~/.codex/config.toml`. Review the project and shared tools in **Settings → Tools and skills** before enabling them.
- **Git runs your project's hooks.** Saving a thread's work, adding it to your project and pushing run them, as they would in a terminal. In a thread's copy, Globe runs the version that your project has, and not one that the agent changed there. If a thread wrote a file that Git runs by itself, a script that one of your hooks names, or a file that tells npm, make, Lefthook, pre-commit, Husky or lint-staged what to run, Globe names it before that happens. **Add to project** also says which hooks can start. It doesn't look further: a hook that runs your tests runs what the agent wrote in them.
- **Review links and visuals.** Check a link's destination before you open it. Saved visuals start with a static preview. Choose **Run offline** only if you trust the content.

To report a security problem, see [SECURITY.md](SECURITY.md).

### What leaves your computer

- Your selected provider receives your prompts, attachments and any project content the agent sends. Commands and tool servers can contact other services.
- Your Claude Code settings can add user instructions, skills and project memory. Provider status and usage checks contact the services you use.
- Git hosting tools can check pull requests, branches, issues and CI status. Publishing a comment, commit or pull request sends it to the selected host.
- A [paired phone](#use-globe-from-your-phone) or an [authorized client](docs/serving.md) can read conversations within its grant. Agents on a [message board](#work-with-several-agents) can see board content across providers.

Globe keeps the thread archive on the computer running the host. It stores the archive as private files without encrypting their contents. [Globe Connect](docs/globe-connect.md) uses a relay when you configure and sign in to that service.

## Make a space your own

Each project is a **space** with its own threads, colors and model for new threads.

### Switch between spaces

Click the project name to see every space, and type to find one. You can also swipe sideways over the sidebar or press **Control+Tab**. The row at the bottom has the spaces you used last, and any where an agent works or needs you.

### Change its name, colors and model

- **Name, symbol, model for new threads, and whether agents follow the project's instructions:** click the project name, then **Edit space…**.
- **Colors and Dither:** **Settings → Appearance**. On a Mac you can choose the Dock icon there too.
- **Order:** **Settings → Projects**. You can remove a space there. Its files and chats stay, and they come back when you add the folder again.

### Import chats

**Settings → Import projects** copies chats from Claude Code, Codex and T3 Code. The originals stay as they are. Globe reports the chats it copied and any records it couldn't read.

To import a T3 snapshot from a terminal, close Globe and finish running agents first. Run `globe import-t3 /path/to/statev2.sqlite /absolute/project/path`. Omit the project path to import all eligible projects. Repeating the same import keeps the existing local copies.

### Save its commands

**Run**, in the menu under a thread's name, keeps the commands that set up, build and launch your project. See [Run your project](#run-your-project).

### Find something that was said

Press **⇧⌘F** and type a few words of it. Globe looks through what you and your agents wrote in every thread, and leaves out commands, their output, and messages you haven’t sent. Threads with exactly your words come first, then those with all of them in one message, then those where they are spread over the name and several messages. You needn’t type accents. Press Enter to open the thread at that place. The next **⇧⌘F** goes on where you were, and typing replaces the words.

## Work inside a thread

### Find the thread that needs you

Click **All projects** beside the space name, or choose **All projects inbox** from the command bar. The oldest questions come first, followed by failures, running work and recent replies. Each row names its project. Opening the inbox leaves unread replies alone until you select a thread. Click **All projects** again to return to the current space.

Choose **Snooze** on a running thread or reply to hide it from the inbox. Open **Snoozed** to restore it with **Unsnooze**. A new question or failure brings the thread back automatically, even after a restart.

Threads that need you come first in the sidebar, the one that has waited longest at the top, then your drafts, the ones that are running, and under **To review** those that have finished work your project doesn't have yet. Each says what it is about: what it asks, the step it is on, why it failed, or when you last used it. It also says how many messages are **queued** behind the reply, or **paused** until you press **Resume**. **⇧⌘A** opens the next one that needs you, in any project, and then goes through those that failed or finished since you looked. **⌘B** goes back to the thread you were in.

While you are in another app, Globe shows a notification when a thread needs you, fails or finishes. It also does while its window is closed and agents go on. Click one to open its thread. On a Mac, the Dock icon counts the threads that need you. **Settings → Notifications** turns this off. A switch below it says whether Globe keeps the computer from going to sleep by itself while an agent works or a thread waits to continue. That is on, and works only with a plug in, and for a thread that continues within 12 hours. Closing the lid always sends a Mac to sleep. On Linux it can also refuse a suspend that you ask for until the agent is done. A copy started with `cargo run` shows no notifications on a Mac.

A thread stays under **Running** while the agent has a command or a helper at work, also after its reply. The line above the composer names it and can stop it.

### Write and send

- **Add a file:** type **@** and part of a name, or paste or drop files.
- **Paste a long log:** more than 1,000 lines or 64 KB go to a file in Globe's folder, and the message names it. The agent reads and searches it there without asking. It stays on your computer with the thread.
- **Add a picture:** paste a screenshot, drop a picture anywhere in the chat, or press the picture button. A message can have up to 10. Globe makes large ones smaller and removes where a photo was taken.
- **Write during a reply:** Enter puts the message in a queue, which goes on when the reply succeeds. You can edit or remove each waiting message. After **Stop**, an error, a restart or a change of model, click **Resume**.
- **Try again:** after a reply that failed or was stopped, **Try again** sends the message again and **Edit message** puts it back in the composer. What the agent already did stays.
- **Continue when a limit starts again:** when a limit of your plan stopped a thread, press **Continue at** with the time. The message waits in the queue and goes out by itself a minute after the limit starts again. The window can be closed, and Globe keeps the computer awake if it has power. **Don’t** is beside it, and so is **Continue now** if the limit is over earlier than expected. Until then, a message that you write joins the others, also after **Don’t**. When a limit stopped several threads today, a note in the sidebar has one button for all of them, and then says when they continue and how many of them will stop at a first question, with one **Don’t** for all, which **Undo** takes back. Quitting Globe and **Stop** take the time back. Another model, effort or permissions do too, until you press **Use what is selected now**. If it passes while Globe can’t send, such as during an update, nothing goes out, and the thread says so.
- **Use an earlier message:** press Up in an empty composer.

Globe saves what you have typed and not sent.

### Use your skills and commands

Open **Settings → Tools and skills** to review what your agent can use. Type `/` in the composer to see commands. Type `$` for skills or `@` for project files. The choices depend on the provider and project.

### Choose a model

The button under the composer names the model and how hard it works. Click it to choose another version, search, or type a model ID. The slider beside the list sets the effort. A change applies to the next prompt.

Switching providers keeps the local conversation and workspace. By default, the next provider starts without the previous conversation. **Insert last exchange** puts an editable excerpt in the draft. Check it before sending.

After a reply finishes, turn on **Share history with providers and tools** above the composer to let new sessions, side chats and agent tools use earlier messages. Agent-launched tasks and threads inherit sharing. Turn it off to revoke future access through this thread. This cannot recall text already sent. The switch is separate from project access granted to a paired client.

The CLI equivalent for a new thread is `globe thread start /absolute/project/path "Review the tests" --local --provider codex --share-history`. Omit `--share-history` to keep sharing off.

### Compare two models

Start a new thread in a Git project on a local branch. Type a text prompt, click **Compare two models**, and choose two different models and their effort levels. Review the branch and commit. Both runs start from that commit in separate copies. Uncommitted changes, attached pictures and pasted files stay out of the comparison.

Click **Start 2 runs** to confirm. Both runs use Supervised permissions, and each counts toward provider usage. The two threads open side by side. Use **Changes** to inspect either result and **Add to project…** on the one you want. If a run fails to start, check its saved draft and base commit, then retry just that pane.

### See how much is used

- **Context** under the composer says how full the thread is. An agent shortens a long conversation by itself, and can lose details then. A new thread starts empty.
- **A limit of your plan** shows beside it once 75% is used, with the time it starts again when you point at it.
- **Settings → Usage** has the limits that Claude Code and Codex report, and what your threads used of them, subagents included: in the five hours of the limit that runs now, or in the last 7, 30 or 90 days. It lists threads, projects and models by their share. Click a thread to open it. A share is a part of what Globe's replies used, not of the whole limit. It weighs what a model reads and writes about as providers charge for them, so a long conversation that is read again with each step counts too. It weighs every model the same. Globe counts from the first reply after you install this version, and what other apps use isn't in it. A reply that is killed before its end isn't counted. The counts stay when a thread goes.

### Read a reply

- Steps such as commands and edits fold into one line. Click it to see them, and click a step for its input and output.
- Click a path in a reply to open the file at that line.
- Drag across a prompt or a reply to select text, and press **⌘C** to copy it. Right-click a message and choose **Copy message** for all of it, with its Markdown.
- The strip at the right edge is a map of the conversation and its scroll bar. Click to jump, or drag to skim.
- **⌘F** finds words in the thread. Page Up and Page Down scroll while you type.
- **⌘+**, **⌘−** and **⌘0** change the size of the text in threads, Changes, Files and terminals.
- For less motion, choose **Reduced** under **Motion** in **Settings → Appearance**. Globe also follows Reduce Motion, Increase Contrast and Reduce Transparency in macOS.

### See what one reply changed

After an agent finishes a reply in its Git copy, click **Show changes on map** above the composer. The map highlights the changed files and shows what they connect to in the current copy. The list also includes deleted files. Filter the list, use the arrow keys to choose a file and press Enter to open the saved diff.

The diff compares the files saved just before your prompt with those saved at the end of that reply. It includes other edits made in the same copy during that time. Later edits stay out of the diff. Choose **Open current file** to inspect the file as it is now.

The map prioritizes changed files within its 320-file limit and reports omissions. It leaves out private paths, links and moves across the project boundary. If either snapshot is unavailable, use **Changes** to review the current work instead.

### Look at files

Click the folder icon. Search by name, or type `src/app.ts:42` to go to a line. **Add to chat** puts the path into your message. Open an editable text file to change it. Save checks whether the file changed on disk.

Files, **@**, the command bar and the map show the same list. In a Git project it has what Git tracks and new files that aren't ignored. Elsewhere it leaves out `node_modules`, Python environments and build output. `.env` files are hidden.

### Use the terminal

Click the terminal icon or press **⌘J** for a shell in the thread's folder. It keeps running when you go back to the chat, and **End** closes it. Hold Command, or Control on Linux, and click an address to open it.

### Run your project

Open **Run** in the menu under the thread's name. Press Enter in **Setup**, **Build** or **Launch** to run that command in the thread's folder. Each has its own output, so a server can stay up while you build.

- **Stop** does what Ctrl+C does. The command is killed after five seconds, or when you press it again.
- Commands run in your own shell with what its start files export. Aliases and shell functions don't work here.
- **Run Setup by itself** prepares each new copy with your saved command. Only **Save** changes that command. `$GLOBE_PROJECT` is your project folder, so `cp "$GLOBE_PROJECT/.env" .` copies your settings. A thread started from a phone offers Setup and doesn't run it.
- Environment overrides are saved on this computer as plain text. Globe hides their values until you press **Edit**.

### See threads side by side

Drag one thread onto another in the sidebar. Drop more onto the group to add them, or use **×** and **Close split view** to take it apart. The pane with a line at its top has the keyboard. In a narrow window you see one thread at a time, and **Next thread** leads to the other. To keep a chat beside its files or its terminal, click **Split** in the tool. If the window gets too narrow for both, the tool is alone until there is room again.

### Settle a thread

**Settle** a thread, or press **⇧⌘S**, when you are done with it for now. It moves to the bottom of the list, and your next message brings it back. Globe settles a thread by itself after a week without use, unless it is pinned, failed, unread, holds unsent text or changed files that your project doesn't have yet. You can settle a draft too, and it keeps its text.

### Try something another way

Right-click a prompt and choose **New thread from here**. The new thread knows what was said before that prompt, has your files as they were then, and holds the prompt for you to change. The thread you came from stays as it is, so you can compare the two and keep the better one.

Globe remembers which threads came from one another. The new thread says where it began and leads back there, and Claude Code is told that the other copy isn't its own. Threads whose names begin the same show how they end. Once you add one of them to your project, **Settle the 2 other tries** puts the rest away.

- The files come back in a copy of their own, with what wasn't committed. Files that Git ignores, such as a `.env`, aren't in it. Before each prompt, Globe keeps the files that changed, in its own data folder. It keeps nothing if that is more than 64 MB or 5,000 files, takes longer than ten seconds, or if work was done in another Git repository inside the copy. The menu then says why.
- Without Git there are no copies, so both threads work on the same files, as they are now.
- Claude Code doesn't know a reply that was stopped or failed right before that prompt. It goes on from the one before. Codex can't go on from the middle of a conversation at all. Both times, the new thread shows what was said, and **Insert last exchange** tells the agent the end of it.

**Use again** in the same menu puts the prompt back into the composer. The menu also says when you sent it.

### Take something back

Right-click an earlier prompt and choose **Edit from here…** to review a rewind. Restoring the files requires a separate **Revert files too** choice. If the copy changes during review, Globe refuses the restore. Check the new changes before trying again.

For ten seconds **Undo** takes back settling a thread or removing a space. So does **⌘Z** while the composer is empty.

## Work with several agents

Open **Message board** in the sidebar. Choose the main agent and workers in **Board settings**. Post a task, follow replies and check **Needs you** for questions and approvals. Board posts and project memory can reach other providers on the team. Each turn can use your provider allowance.

Use **Settings → Scheduled tasks** for a prompt that runs later or repeats. Use **Settings → Workflows** for a sequence of steps. Review the project, provider and permissions before starting unattended work. Run `globe schedule --help` or `globe workflow --help` for the command line options.

## Bring the work into your project

A thread in a Git project works on a copy. Bring back what you like in one of three ways.

### Add everything at once

Click **Add to project…** above the composer, or at the top of **Changes** once you have read them. Globe lists every file, commits the changes and merges them into your folder. It warns about files that look like a place for passwords or keys, and then Enter alone doesn't add them. If the project changed the same lines meanwhile, **Ask the agent to resolve it** writes that request for you. It refuses, and says so, while your folder is on another branch or has uncommitted edits to files that Git knows. It never replaces a file of yours that Git doesn't know.

**Undo** beside the message puts your project back to how it was, and the thread keeps its changes. It is there until you close the message or the window. It refuses if something could get lost, and says what: once your project has a newer commit or staged changes, if you edited one of those files or put your own where an old one would come back, or if the work was pushed or another branch started from it. Clear that away and press **Undo** again.

A thread whose work isn't in your project says so in the sidebar, such as **2 files not added**. That goes by what is in the files, so work that came in with another thread, or with a squash merge on GitHub, counts as added. If your project took the work out again, the thread says that too. Globe doesn't settle such a thread by itself, and a new thread tells you that it starts without that work.

### Review it line by line

![Changes: the line with the new closing time, and below it a comment that asks whether the footer shows it too. Buttons at the top show everything or only what is new since the last message, and add the work to the project.](assets/globe-changes.jpg)

Click **Changes**. Stage the files you want, write a message and commit. **Merge…** brings the commits into your folder, and **Push…** sends them to `origin`. Point at a line, choose **Comment** and write what the agent should know or change. The comment stays below its line while you read on, and **Add all 3 to the message** puts them into the chat, each with the file, the number and the line. **⌘↩** in a comment does that at once. A comment follows its line when the agent adds something above it. If the line itself changed, the comment is above the text of its file. Stage what you have read: what the agent changes later then stands alone under **Not staged**, and the page opens there. Comments that you didn't add are in the draft when you open Globe again. Changes shows only the thread's own work, also after it takes in newer work from its base branch.

After you sent work back, **Since your last message** at the top shows only what the agent changed after that, also if it was committed meanwhile. If you stopped the reply before, or the last one changed nothing, it begins at an earlier message and names that one. What the thread took in from your project’s branch meanwhile is there too. **Everything** goes back to the whole work, where you stage, commit and merge. There are no such buttons while all of the work is that new, in a thread without a copy of its own, or if Globe couldn't keep the files before that message.

A thread that works right in your project folder, as an imported chat does, has **Changes** too. There it lists everything that isn't committed, your own edits included, and leaves merging and pushing to you.

It works from the keyboard too: ↑ ↓ choose a file, S stages or unstages it, Space scrolls, C goes to the message, ⌘↩ commits and Escape goes back.

A thread follows its folder. If the agent switches or renames the branch, Globe shows the new one.

### Open a pull request

Open **Settings → GitHub** to check your GitHub.com account, even before opening a repository. Globe uses the same account as GitHub CLI (`gh`). If prompted, install GitHub CLI and click **Refresh**. Choose **Sign in with GitHub**, then **Copy code and open GitHub**. Paste the one-time code into GitHub and approve the request in your browser. The CLI manages the credentials for all projects.

You need a project on GitHub.com.

1. Commit and push in **Changes**.
2. Click **GitHub** in the thread toolbar or choose it in the menu under the thread's name.
3. Check the base branch and the text, then create a draft or a ready pull request.

The page then shows the checks and recent feedback. **Add to chat** copies feedback into your draft. Globe shows you a comment once more before it posts it.

From then on the thread's row says how it stands, such as **#7 checks failed**, also if an agent opened the pull request. In place of **Add to project**, the bar above the message has **Open #7**. If checks failed, **Ask the agent to fix it** puts their names into your message. Once it was merged, one click settles the thread.

## Closing and quitting

Agents run in a process of their own, `globe host`, which the window starts. A closed or crashed window stops no agent.

- **Closing the window** ends the window. What agents do, what they left running in the background and phone access go on. With none of that, everything ends.
- **Quit** asks first while an agent is at work or phone access is on. You can stop everything, close only the window, or cancel. **Stop All Agents and Quit** in the menu doesn't ask, and neither does Quit in the Dock or a logout. Those stop everything too.
- **While no window is open, a notification tells you** when a thread needs you, fails or finishes, unless you turned them off. A paired phone shows it too, and so does the next window.
- The host can stay up for background work, a service, or connected devices. Check **Settings → Background service** and `globe status` before an update.
- The terminal and the commands of **Run** belong to the window and end with it.
- The computer has to be awake. Agents don't run while it sleeps.
- After an update, the old host finishes its turns and takes no new prompts. What waits for your answer or runs in the background is stopped, because the new window can't reach it. Then the new host starts. **Stop them now** ends the turns at once.
- If the host itself crashes, the next one first ends the agents it left behind. Turns that were running are interrupted.

Its short log is `host.log` in Globe's data folder. It holds starts and stops, and no conversation.

## Connect another computer or browser

- To share a project with a T3 client, open **Settings → Local server**. Review [which conversations and tools the client can access](docs/serving.md).
- To open an existing T3 environment, choose **Connect to a T3 Code server** in the command bar or run `globe --connect`. The server keeps its own files and runs the agents.
- To use the built-in [web client](docs/web.md), serve the bundled web directory and issue a browser or guest link.
- To continue an idle conversation with its unpushed commits, staged files and other edits, choose [**Settings → Move conversation**](docs/move.md). Carry the reviewed file to another computer or use `globe move send` over SSH.
- To use a different browser build, choose a [trusted frontend folder](docs/custom-frontends.md) under **Settings → Local server**.
- To use another Globe computer, configure [Globe Connect](docs/globe-connect.md). The [relay guide](relay/README.md) covers self-hosting. [Globe Server](docs/server.md) runs without a desktop on Linux.

## Tools and integrations

- [Connect a tracker](docs/trackers.md) for Linear, Jira, Azure DevOps or Bitbucket. **Issues** supports both cloud services and self-hosted Jira, Azure DevOps and Bitbucket servers.
- [Use a Simlock pool](docs/simlock.md) to borrow a device, watch its screen, send touches and type.
- [Manage local agents](docs/provider-controls.md) to test a provider, order its models, separate its settings or turn it off.
- [Move a conversation](docs/move.md) with its Git changes or [choose a linked computer](docs/load-balancing.md) to start a new one.
- [Check T3 workflow compatibility](docs/workflow-compatibility.md) before importing a TypeScript definition. Run `globe workflow validate FILE` to check the actual source.
- [Pair a browser or phone](docs/web.md) to review requests, propose messages for approval, or use granted file, Git, terminal, workflow and MCP tools.

For distribution, see [macOS signing](docs/macos-release.md), [mobile builds and store submission](docs/mobile-release.md) and [hosting a relay](docs/relay-operations.md). Each guide distinguishes local checks from steps that need a release account.

## Use Globe from your phone

The [phone app](mobile/README.md) can open a single shared project by its HTTPS link, connect through a configured Globe Connect relay or pair directly over Tailscale. The steps below describe Tailscale pairing. See [mobile releases](docs/mobile-release.md) for internal and store build profiles.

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
- Direct Tailscale pairing uses a `ts.net` name. Relay sign-in has a separate device approval step.

## Keyboard shortcuts

Press **⌘/** to see this list in Globe.

| | Mac | Linux |
|---|---|---|
| **Threads** | | |
| New thread | ⌘N | Ctrl+N |
| Next or previous thread | ⌥⌘↓ or ⌥⌘↑ | Ctrl+Page Down or Ctrl+Page Up |
| Next thread that needs you | ⇧⌘A | Ctrl+Shift+A |
| Back to the last thread | ⌘B | Ctrl+B |
| Settle or reopen the thread | ⇧⌘S | Ctrl+Shift+S |
| Undo settling | ⌘Z | Ctrl+Z |
| Allow or deny what the agent asks for | ⌘↩ or ⌘D | Ctrl+Enter or Ctrl+D |
| Stop the reply | ⌘. | Ctrl+. |
| Previous or next prompt | ⌥↑ or ⌥↓ | Alt+↑ or Alt+↓ |
| Start or end of the thread | ⌘Home or ⌘End | Ctrl+Home or Ctrl+End |
| Find in the thread | ⌘F | Ctrl+F |
| Find in all threads | ⇧⌘F | Ctrl+Shift+F |
| Pane on the right or left | ⌥⌘→ or ⌥⌘← | Ctrl+Alt+→ or Ctrl+Alt+← |
| **Spaces** | | |
| Next or previous space | ⌃Tab or ⌃⇧Tab | Ctrl+Tab or Ctrl+Shift+Tab |
| One of the first nine spaces | ⌘1 to ⌘9 | Ctrl+1 to Ctrl+9 |
| Edit the space | ⇧⌘E | Ctrl+Shift+E |
| Import projects | ⇧⌘I | Ctrl+Shift+I |
| **Tools** | | |
| Terminal | ⌘J | Ctrl+J |
| Sidebar | ⌘S | Ctrl+S |
| **Globe** | | |
| Search and commands | ⌘K | Ctrl+K |
| Settings | ⌘, | Ctrl+, |
| Larger, smaller or usual text | ⌘+, ⌘− or ⌘0 | Ctrl++, Ctrl+− or Ctrl+0 |
| Keyboard shortcuts | ⌘/ | Ctrl+/ |
| Close the window | ⌘W | Ctrl+W |
| Quit | ⌘Q | Ctrl+Q |

Escape goes from a tool back to the chat, except in the terminal, where the program gets it. On Linux, programs in the terminal also get Ctrl with B, J, K, N, Q and W. Add Shift to reach Globe.

## When something goes wrong

- **An agent or tool isn't found.** Globe looks where your own terminal looks, including nvm, Homebrew and cargo installs. If it can't read your shell's setup, it looks in `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin`, `~/.local/bin` and the PATH it was started with.
- **A thread's folder is gone.** Globe offers to create it again on its branch. Edits that were never committed come back as they were after the last reply, unless something was committed since. If Globe couldn't write them down then, such as when the reply was cut off, they come back as they were before your last message, and Globe says so.
- **Globe closed in the middle of a reply.** The agent works on. Open Globe again to see it. Only when the process that runs the agents ends, as when the computer restarts, is a reply cut off. What had arrived is kept, and any agent that was left running is ended first. After a crash Globe opens without your last thread. If Globe itself crashed, `crash.log` in its data folder says where in the code. It holds nothing from your threads, and Globe sends it nowhere.

## License

Globe is under the [MIT license](LICENSE). The native integration includes code from [T3 Code](https://github.com/pingdotgg/t3code) under [its MIT license](LICENSE-T3) and [Lucide icons](crates/globe/src/collaboration/icons/LICENSE-LUCIDE). The Claude and OpenAI logos are [trademarks of their owners](assets/providers/README.md).
