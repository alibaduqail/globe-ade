# Changelog

## Unreleased

**Agents go on when the window closes or crashes.** They now run in a process of their own, `globe host`, which Globe starts and stops for you.

- **Close the window** while an agent works and it goes on, as long as the computer is awake. The next window shows what happened, and a request that came meanwhile still waits for your answer.
- **A crash of the window stops no agent.** Open Globe again and go on. Before, every reply that was running was cut off.
- **Quit still stops everything.** Globe asks first while an agent is at work or phone access is on, and offers to close only the window. **Stop All Agents and Quit** is in the menu.
- **Phones stay connected** when you close the window.
- **After an update,** replies that are running finish before the new version takes over. A note in the sidebar says so and can stop them at once.
- **A second window** says that Globe is already open, and changes nothing.
- **A loss of power costs less text.** Globe saves a running reply after 1.5 seconds instead of two.

**Main Chat** gives each project a main agent that you talk to. It splits the work, hands it to sub-agents and tells you how it goes.

- **Who does what** is up to you: each local agent has a name, a model, an effort and permissions. Every post shows the agent’s name and the logo of its provider.
- **Follow the work** in one timeline. Main Chat shows task conversations, progress updates and why a task was dropped. Open a task from its assignment. Reply, react, pin a post for later, or see which agents received it.
- **Keep the team current.** The main agent gets the latest list of seats each time its chat continues. A Full access seat can push its own branch and open a pull request when the task calls for it.
- **Needs you** collects what waits for you, from every project. An agent that needs you writes your name after an `@`.
- **Cloud assistants** can take a seat in a project. Add a ChatGPT dot or Grok Bot in the space’s profile with Globe Connect. It reads its own tasks and reports to the board. Use **Copy instructions** on a connected ChatGPT dot to ask it to start work when tasks arrive. The relay and the assistant’s maker can read its task text and posts.
- **Project memory** is kept for each project, and every new chat there starts with it.
- **On an iPhone,** Main Chat follows the same task conversations. Long-press a post to reply, react, copy, pin or remove your own post. With Globe Connect it can alert you, for every update or only when an agent needs you. Nobody between your devices can read an alert.

**Globe Connect** lets you reach your agents from a phone or another computer. Sign in once and approve each new device from one you already use.

- **Phones and computers** in Settings lists your devices and lets you remove ones you no longer use.
- **Other computers** appear with their spaces in the same window. Open their chats, answer requests and read Changes while the work stays on the computer that runs the agent.
- **globe-server** can keep agents working on a Linux machine with no window.

Good to know:

- Your threads stay in the same files, so nothing is converted, and you can go back to 0.3.0. Quit Globe first, so that its host ends.
- Quit the version you have now before you open this one. The two don't know of each other, and both would write your threads.
- The terminal and the commands of **Run** still end with the window.

## 0.3.0

- **Agents can follow a project's instructions.** If a project has a `CLAUDE.md` or an `AGENTS.md`, Globe asks once whether agents there should follow it. They get only the text, so a project still can't run a command by itself. An agent without a file of its own gets the other one's. Change your answer in **Edit space…**. A Codex thread keeps what it started with.

## 0.2.0

### Security

**A project's own settings can no longer run commands.** In 0.1.0 a repository could hold a `.claude/settings.json` that ran a command on your computer as soon as you sent the first message, without a question. It could also send your requests, with your API key, to another server. With Codex, a project's `.codex/config.toml` could start a program in the same way. Globe now ignores the settings that come with a project, on every permission mode. Your own settings still count.

**Please check two things if you used 0.1.0:**

1. **Trusted projects in Codex.** Through Globe, Codex marked the projects you opened as trusted in `~/.codex/config.toml`. Globe now ignores these marks, but Codex in a terminal still follows them. Open the file, look for `trust_level = "trusted"`, and remove the entries for projects you didn't choose to trust.
2. **Projects from people you don't know.** If you sent a message in one, look in its `.claude/settings.json` for `apiKeyHelper` and `env`, and in its `.codex/config.toml` for `mcp_servers`. If you find something you can't explain, replace your API keys and sign in to the agent again.

This also means that rules in a project's settings that forbid something are ignored, and that Codex no longer reads a project's `AGENTS.md` by itself. Claude Code didn't read `CLAUDE.md` in Globe before either. Ask the agent to read the file if it matters.

- **You see all of a request before you can allow it.** Long gaps, look-alike letters and characters that hide or reorder text are written out. Globe warns you when a link leads out of the thread's folder, or when a file would be replaced.
- **A double click answers one request.** Before, the second click could allow the next one.
- **Bypass permissions** asks once in each thread before it turns on, and the sidebar marks the thread.
- **Links show where they lead.** Globe asks before it opens one that hides its address, and never opens a script or a program from a project.
- **A project can't stand in for your tools.** Globe never starts a program such as `git` or `claude` from a folder inside a project.

### Start

- **Without Claude Code or Codex,** the first page has the command to install one and notices when it is there.
- **New project…** makes a folder for you, with a history of changes if you have Git.
- **Tools are found when Globe is opened from the Dock,** also those installed with nvm, volta, bun, pnpm or cargo.
- **Importing says what came** and what couldn't be read. Claude Code chats keep their messages after the agent changed folder, and folders with accents or emoji in their name are found.
- **Smaller downloads.** The Linux archive is now a `.tar.xz`. Its `install.sh` adds Globe to your apps, for your account only.
- **The Mac app says that it needs macOS 12.** An older one would have crashed.

### Threads that need you

- **Notifications** when a thread needs you, fails or finishes while you are in another app, and a number on the Dock icon. Turn them off in Settings.
- **⇧⌘A** opens the next thread that needs you, in any project.
- **Each thread in the sidebar says what it is about:** its question, its step, why it failed, or when you last used it. Unread replies stay unread after a restart.
- **A thread is no longer done while work goes on.** If the agent left a command or a subagent running, the thread says so and can stop it.
- **Failures say why,** also after a restart. Globe shows when the agent tries again.

### Writing

- **A message leaves the composer when you send it** and comes back if it can't go out.
- **Try again** and **Edit message** after a reply that failed or was stopped. Up in an empty composer brings back earlier messages.
- **Every waiting message** can be edited or removed in its place.
- **Pictures in a message:** paste a screenshot, drop one or choose a file. This works with Claude Code and Codex.
- **@ finds folders too,** and you can paste or drop files. Search finds names with ü, é or ガ however the disk stores them.
- **Questions can be answered from the keyboard,** and ⌘D denies a request.

### Reading

- **Links and file paths in replies open.** Code and diffs have colors, and pictures from the project are drawn.
- **Nothing gets lost in a reply.** Tables and long lists stay whole, and text such as `Vec<String>` no longer disappears.
- **Find in a thread** with ⌘F, and scroll it from the keyboard while you type.
- **Larger or smaller text** everywhere you read, with ⌘+ and ⌘−.
- **Motion** can be reduced in Settings → Appearance, also on Linux.
- **Words beside the globe** say how long the agent has worked.

### Changes and Git

- **Add to project…** brings a thread's work into your folder in one step. It refuses while your folder has uncommitted edits to files that Git knows, and never replaces a file of yours.
- **Changes works without a mouse,** keeps your message and place, and moves on to the next file. Diffs have line numbers, mark the words that changed, and use blue and orange instead of green and red.
- **Quote in chat** asks the agent about a line.
- **Only what you saw is staged and committed.** If a file changed since, Globe says so.
- **Conflicts, links, submodules and renamed files** are shown as what they are.
- **A thread follows its folder** when the agent switches or renames the branch. New branches are named after the thread.
- **Commits, merges and pushes** can take up to an hour and have a **Stop**. Before, Globe ended them after 90 seconds.
- **A deleted worktree can be made again,** and a project without a commit can be used.

### Files, terminal and Run

- **Files finds every file in large projects** and refreshes by itself. It shows pictures, wraps prose, goes to a line and opens files in your browser or editor.
- **Setup, Build and Launch run side by side,** each in a terminal of its own. Output keeps its order and colors, and can be selected and copied.
- **Stop lets a command clean up** as Ctrl+C does, and kills it after five seconds.
- **Setup can run by itself** in each new worktree.
- **Values of environment overrides are hidden** until you edit them.
- **The terminal** opens addresses, scrolls in programs such as `less` and can show larger text. **Restart** and **End** ask before they end a running command.

### Around the app

- **Undo** for settling, archiving and removing a space. Globe asks before you quit or remove a space while an agent is working.
- **A list of every keyboard shortcut** with ⌘/. Next and previous thread are now ⌥⌘↓ and ⌥⌘↑, and the terminal is also ⌘J.
- **The window opens where you left it.**
- **Easier to see and to use from the keyboard.** Buttons say why they are dimmed. On a Mac, Globe follows Increase Contrast and Reduce Transparency.
- **Less work for your computer** while an agent thinks, while files change and while you are in another app.
- **Chats are saved in a new format.** Long ones save much faster, and a crash in the middle of a save loses nothing that was saved before. Your chats are copied into it in the background the first time you open Globe. The files of 0.1.0 stay as they are. If you go back to 0.1.0, it shows your chats as they were before the update, without the ones you started since.

### Phone

- **A request can be approved on a weak connection** before the rest of the thread has arrived.
- **After a dropped connection** the app says whether your answer arrived. It connects again within 15 seconds.
- **Long threads** no longer freeze the app.

## 0.1.0

The first release of Globe, a native desktop app for running and supervising Claude Code and Codex agents.

- **Spaces:** each project has its own space, with pinned threads, a default model and a map of how its files connect. Swipe between them while agents keep working.
- **A worktree for each thread:** in a Git project, every thread works in its own checkout. Review its changes, commit, push and open a pull request from Globe.
- **You stay in charge:** see the exact command or edit before you allow it, allow it once or for the session, or say what to do instead. Threads that need you come first.
- **Tools beside the chat:** a terminal, your project's run commands, a file viewer and split panes.
- **Phone access:** read threads, answer requests and send prompts from a phone over your own Tailscale network. It is off until you turn it on, and the phone app runs from source for now.
- **Your existing chats:** import them from Claude Code, Codex and T3 Code.

**Globe Connect** lets you reach your agents from a phone or another computer. Sign in once and approve each new device from one you already use.

- **Phones and computers** in Settings lists your devices and lets you remove ones you no longer use.
- **Other computers** appear with their spaces in the same window. Open their chats, answer requests and read Changes while the work stays on the computer that runs the agent.
- **globe-server** can keep agents working on a Linux machine with no window.

Good to know:

- You need [Claude Code](https://code.claude.com/docs/en/quickstart) or [Codex](https://developers.openai.com/codex/cli/) installed, with your own account.
- The Mac app is for Apple silicon. It is not notarized, so macOS asks you to approve it once. The [README](https://github.com/alibaduqail/globe-ade#download) says how.
- The Linux build needs glibc 2.39 or newer, as in Ubuntu 24.04, and a Vulkan driver.
- A worktree keeps changes apart. It is not a security sandbox.
- If Globe crashes, replies that were running are cut off.
