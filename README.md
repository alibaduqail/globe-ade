<img src="assets/icon.svg" align="right" width="72" height="72" alt="">

# Globe

Globe is a desktop app for working with Claude Code and Codex. Open a project folder and ask an agent to explain the code, fix a bug, or add a feature.

Each project has its own space with pinned chats, a default model and a map of how its files connect. Swipe sideways in the sidebar to switch projects while agents keep working.

![Globe with four threads for a bakery website: one needs an answer, one is running, one has work to review and one is done. In the open thread, the agent has changed Saturday's closing time, and a button adds the change to the project.](assets/globe-example.png)

*A sample project. Each thread works in its own Git worktree, and the ones that need you come first.*

## Download

Get the latest version from the [releases page](https://github.com/alibaduqail/globe-ade/releases/latest). You can explore the file map without signing in to an agent.

**Mac with Apple silicon, macOS 12 or newer**

1. Download `globe-…-macos-arm64.zip`, open it, and move **Globe ADE** to your Applications folder.
2. Open it. The app is not notarized by Apple, so macOS refuses the first time.
3. Open **System Settings → Privacy & Security**, scroll down to the message about Globe ADE, and click **Open Anyway**. macOS asks once.

**Linux on x86-64, with Wayland or X11**

The program needs glibc 2.39 or newer, as in Ubuntu 24.04 and Debian 13, and a Vulkan driver.

```sh
sudo apt install xz-utils sqlite3 libvulkan1 mesa-vulkan-drivers libwayland-client0 libxkbcommon0 libxkbcommon-x11-0 libfontconfig1 libfreetype6
tar -xf globe-*-linux-x86_64.tar.xz
./globe-*-linux-x86_64/install.sh
```

Then open **Globe ADE** from your apps. The script copies the program to `~/.local/bin/globe-ade` and adds its launcher and icon, for your account only. To update, do the same with a newer archive. To try Globe without installing it, run `./globe-*-linux-x86_64/globe` in place of the last line. You can name a folder after it to open that project.

Globe is developed on a Mac, and its tests also run on Linux. If something is wrong on your desktop, please [open an issue](https://github.com/alibaduqail/globe-ade/issues). If no folder picker opens, install `xdg-desktop-portal-gtk`.

On GNOME, Globe opens its window through X11, because GNOME draws a title bar only there.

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

- **With Git**, each thread works on a copy of your project, a Git worktree on a branch of its own. Your folder stays as it is until you [bring the work in](#bring-the-work-into-your-project). The copy starts from the last commit, so it lacks edits you haven't committed.
- **Without Git**, or before the first commit, agents change the files in your folder directly. Globe can't undo that. All threads of the project share those files, and Globe warns you when another one is at work there.

A copy keeps changes apart. It doesn't lock an agent in: a command that you allow can reach anything your account can.

### What it may do without asking

The button beside the model says what your next prompt runs with. A new thread starts on **Manual**, or on what you chose in **Edit space…** for the threads of a project. **Full access** can’t be chosen there, and a thread that you start on a phone always begins on Manual.

- **Plan first** has Claude Code look around, write a plan and wait for you. Meanwhile it asks as on Manual. What your own Claude settings or a skill of yours allow still runs without a question. Press **Start** to begin as on Manual, or **Start and allow edits** if it needn't ask before each edit until its process ends. What you queued then waits for **Resume**. To change the plan, type what you want and press Enter. Codex doesn't have this.
- **Manual** asks you. Claude Code asks before edits and most commands. Codex works freely in its folder and asks before it leaves its sandbox.
- **Allow edits** is like Manual, but Claude Code changes files in its folder without asking. It can delete some there too. It still asks before most commands, and before it writes anywhere else. In a thread with a copy, your project stays as it is until you add the work. Codex doesn't need this, because Manual lets it edit already.
- **Auto** lets the agent's own reviewer answer in your place. It can refuse a step.
- **Full access** never asks, except when the agent makes a plan by itself, and the agent may merge and push. It can do anything your account can, and Codex runs without its sandbox. Globe asks once in each thread before it turns this on, and marks the thread in the sidebar.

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
- **An agent can't plant anything in Claude Code's memory.** Claude Code lets agents write there without a question, and later sessions read it, also in a terminal. Globe refuses it while your own setup is off. While it is on, Globe asks on Manual and Plan first.
- **Your own Codex setup always counts.** Codex starts the MCP servers in your `~/.codex/config.toml` for each thread, and Globe has no switch for that.
- **Git runs your project's hooks.** Saving a thread's work, adding it to your project and pushing run them, as they would in a terminal. In a thread's copy, Globe runs the version that your project has, and not one that the agent changed there. If a thread wrote a file that Git runs by itself, a script that one of your hooks names, or a file that tells npm, make, Lefthook, pre-commit, Husky or lint-staged what to run, Globe names it before that happens. **Add to project** also says which hooks can start. It doesn't look further: a hook that runs your tests runs what the agent wrote in them.
- **What an agent writes is only text.** Links in a reply show where they lead, and Globe asks before it opens one that hides its address. Globe opens pages, documents and pictures in their own program, but never a script or a program.

To report a security problem, see [SECURITY.md](SECURITY.md).

### What leaves your computer

- Your messages with their pictures, and what an agent reads or runs in your project, go to Anthropic or OpenAI under your own account. Commands you allow can reach the internet too.
- With your own Claude Code setup on, your `CLAUDE.md`, the names and descriptions of your skills, and what Claude Code remembers of the project go to Anthropic with your messages.
- Agents of one team read each other’s posts and the project memory, so with both providers in a team, each gets text that the other’s agents wrote.
- Git and GitHub get something only when you push, open a pull request or post a comment, or when an agent runs such a command. Globe also asks GitHub by itself what became of the branches that were pushed, with the names of these branches and your `gh` account. It does that when you come back to its window, when a reply ends, and each minute while checks run.
- Claude Code and Codex ask their own services how much of your plan is used, when Globe starts and when you open the list of models or **Settings → Usage**.
- A phone or another computer gets your threads only after you [pair it](#use-globe-from-your-phone) or approve it in Globe Connect.

Globe collects nothing. Its only server is that of Globe Connect, which you use only if you sign in to it. That server can't read your chats, but knows your account's name and your devices by name. Globe keeps your chats on your computer, readable only by your account but not encrypted.

## Make a space your own

Each project is a **space** with its own threads, colors and model for new threads.

### Switch between spaces

Click the project name to see every space, and type to find one. You can also swipe sideways over the sidebar or press **Control+Tab**. The row at the bottom has the spaces you used last, and any where an agent works or needs you.

### Change its name, colors and model

- **Name, symbol, model for new threads, and whether agents follow the project's instructions:** click the project name, then **Edit space…**.
- **Colors and Dither:** **Settings → Appearance**. On a Mac you can choose the Dock icon there too.
- **Order:** **Settings → Spaces**. You can remove a space there. Its files and chats stay, and they come back when you add the folder again.

### Import chats

**Settings → Import projects** copies chats from Claude Code, Codex and T3 Code. The originals stay as they are. At the end Globe says how many chats came, and what it couldn't read.

### Save its commands

**Run**, in the menu under a thread's name, keeps the commands that set up, build and launch your project. See [Run your project](#run-your-project).

### Find something that was said

Press **⇧⌘F** and type a few words of it. Globe looks through what you and your agents wrote in every thread, and leaves out commands, their output, and messages you haven’t sent. Threads with exactly your words come first, then those with all of them in one message, then those where they are spread over the name and several messages. You needn’t type accents. Press Enter to open the thread at that place. The next **⇧⌘F** goes on where you were, and typing replaces the words.

## Work inside a thread

### Find the thread that needs you

Threads that need you come first in the sidebar, the one that has waited longest at the top, then your drafts, the ones that are running, and under **To review** those that have finished work your project doesn't have yet. Each says what it is about: what it asks, the step it is on, why it failed, or when you last used it. It also says how many messages are **queued** behind the reply, or **paused** until you press **Resume**. **⇧⌘A** opens the next one that needs you, in any project, and then goes through those that failed or finished since you looked. **⌘B** goes back to the thread you were in.

While you are in another app, Globe shows a notification when a thread needs you, fails or finishes, and when an agent asks you something on the message board. It also does while its window is closed and agents go on. Click one to open its thread. On a Mac, the Dock icon counts the threads that need you. **Settings → Notifications** turns this off. A switch below it says whether Globe keeps the computer from going to sleep by itself while an agent works or a thread waits to continue. That is on, and works only with a plug in, and for a thread that continues within 12 hours. Closing the lid always sends a Mac to sleep. On Linux it can also refuse a suspend that you ask for until the agent is done. A copy started with `cargo run` shows no notifications on a Mac.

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

Turn on **Skills and commands** in **Settings → Accounts**. Then type **/** at the start of a message to pick one, or let Claude Code use a skill by itself. **/compact** works without the switch: it turns a long conversation into a summary, which frees up context. The list is for Claude Code only.

### Choose a model

The button under the composer names the model and how hard it works. Click it to choose another version, search, or type a model ID. The slider beside the list sets the effort. A change applies to the next prompt.

You can switch between Claude Code and Codex in a thread. The new agent starts without the earlier messages. **Insert last exchange** puts the last one into your draft, and nothing goes out until you send it.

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

### Look at files

Click the folder icon. Search by name, or type `src/app.ts:42` to go to a line. **Add to chat** puts the path into your message.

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

For ten seconds **Undo** takes back settling a thread or removing a space. So does **⌘Z** while the composer is empty. Globe asks before you quit or remove a space while an agent is working or waits for you.

## Give work to a team

Each space has a **Main Chat**. Open it with the button in front of the spaces, or press **⇧⌘M** (Ctrl+Shift+M on Linux). Tell the main agent what you want done. It gives tasks to the other agents of the team, and each task has its own thread and, with Git, its own worktree.

- Set up the team in the space’s profile. Each sub-agent has a name, a model, an effort and permissions, and the board shows it with the logo of its provider: “Codex PR tester”. Without sub-agents, the main agent has nobody to give work to.
- **Needs you** lists the questions, permission requests and mentions of all spaces. Set the name that agents mention you by under **Settings**, then **Your name**.
- The **Project memory** in the profile is told to every new chat of the space. Agents can add to it.
- The main agent asks you before it goes on after a number of turns that you set.
- The phone app has **Main Chat** too, so you can answer and give work from there.
- An iPhone can alert you when an agent needs you, or for every update. Choose it under **Alerts** in the app’s settings. Alerts need Globe Connect and [a relay with a push key](relay/README.md#5-alerts-on-iphones).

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
- With no window and phone access off, the host ends 10 minutes after the last work ended. It stays for a thread that continues later.
- The terminal and the commands of **Run** belong to the window and end with it.
- The computer has to be awake. Agents don't run while it sleeps.
- After an update, the old host finishes its turns and takes no new prompts. What waits for your answer or runs in the background is stopped, because the new window can't reach it. Then the new host starts. **Stop them now** ends the turns at once.
- If the host itself crashes, the next one first ends the agents it left behind. Turns that were running are interrupted.

Its short log is `host.log` in Globe's data folder. It holds starts and stops, and no conversation.

## Use Globe on all your devices

**Globe Connect** brings your computers, your phone and a server together. Sign in once on each. The projects of your other computers then appear below your own, and on your phone. You read, prompt, answer and stop there as if it ran here. The agents run on the computer that has the project, and go on when you close the window or the laptop that you look from.

Globe Connect needs a small service of its own to find your devices, and there is no public one yet. [The relay](relay/README.md) says how to run yours and how to build Globe with its address. Until then, use a phone through Tailscale as described below.

1. On a computer, open **Settings**, then **Phones and computers**, and sign in with GitHub or Apple in the browser. On a phone, the sign-in is under **Globe Connect** in the app's settings.
2. Do the same on the next device. Both show six digits. Compare them, and approve the new device on the one that you already have.

Good to know:

- Your chats and prompts are encrypted from one device to the other. The service sees device names, sizes and times, and nothing of what you write. [How it works](docs/globe-connect.md) has the details.
- Nobody gets in with your GitHub or Apple account alone. A device that you already have must approve each new one.
- Any of your phones and computers can use the others with all that Globe can do there. If you lose one, remove it at once on the same page of another one. A server can be opened but can't open the others.
- A computer has to be awake. For agents that never stop, [set up a server](#keep-agents-running-on-a-server).
- On your phone, a thread's menu shows what the agent changed. Files, the terminal and Run work only on the computer that has the project.

## Use your phone through Tailscale

This works without Globe Connect. **Phone access** lets a phone read your threads, send prompts and answer the agent on this computer. It is off until you turn it on. Phones stay connected when you close the window. The computer has to be awake.

A paired phone can approve commands, and it can start threads on **Full access**, which never ask. It can’t change the permissions of a thread that has started, and its **Allow** is always for one request. While something is allowed for the session, the phone says that some steps run without asking. When you change them on the computer during a reply, the phone names both what the reply runs with and what comes next. Pair only phones that you control.

You need:

- [Tailscale](https://tailscale.com/download) on the computer and on the phone, signed in to the same network.
- HTTPS certificates turned on for that network, on the [DNS page of the Tailscale admin console](https://login.tailscale.com/admin/dns).
- The phone app in [`mobile/`](mobile). It is not in an app store. Run it from source: `pnpm install`, then `pnpm start`, in that folder.

Then:

1. On the computer, open **Settings**, then **Phone access**, and turn it on. In a build with Globe Connect, it is under **Pair a phone over Tailscale** in **Phones and computers**. If something is in the way, the page says what to do.
2. Click **Pair a phone**.
3. In the phone app, scan the QR code, or type the address and the code. A code works once, for 5 minutes.

To remove a phone, click **Remove** next to it on the same page, then **Remove** again. It is cut off at once. A phone that isn't used for 30 days loses its access.

Good to know:

- Globe uses port 8790 on your Tailscale network, through `tailscale serve`. It leaves your other ports alone and never replaces a handler that it didn't make. It won't use the port while Funnel is on for it.
- Other devices on your Tailscale network can reach the port, but need a code or a key to get in.
- Turning the switch off cuts off every phone and removes the handler. **Stop All Agents and Quit** does the same, and the phones connect again at the next start. After a crash of the host the handler stays until then.
- On Linux, Tailscale may need `sudo tailscale set --operator=$USER` once.
- The phone app connects only to `ts.net` names.

## Keep agents running on a server

`globe-server` runs your agents on a Linux machine that is always on, without a window. Your phone and your computers reach it through Globe Connect. [Globe on a server](docs/server.md) says how to set it up.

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
| Main Chat | ⇧⌘M | Ctrl+Shift+M |
| Show or hide the space’s threads | ⇧⌘T | Ctrl+Shift+T |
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

Globe is under the [MIT license](LICENSE). Each download lists the open source libraries inside it in `THIRD_PARTY_LICENSES.txt`. The Claude and OpenAI logos are [trademarks of their owners](assets/providers/README.md).
