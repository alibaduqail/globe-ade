# Changelog

## Unreleased

### Work across computers

- Send an idle conversation and selected Git changes over SSH from **Settings → Move conversation**. On the receiving computer, review the package and choose a project or clone one from an address you enter. The CLI can also prepare a clone with `globe move accept FINGERPRINT --clone URL --into FOLDER`. Add that folder in Globe before running the command again to import.
- Bind spaces on different computers and opt into load balancing. Review the recommended computer or pick a specific one before starting a thread.
- Recover a missing worktree and private branch at the reviewed remote commit. A pending handoff also checks the original folder before its first prompt.
- Review requests and send supported decline notes on the phone or in a browser. A suggestion link lets a guest read conversations in the shared project for 15 minutes and propose messages for one thread. Only the owner can send those messages.
- Connect Jira Data Center, Azure DevOps Server or Bitbucket Data Center in **Issues**. Older builds cannot read the tracker settings after a server is added.
- Test, duplicate or disable local agents, hide and reorder models, and choose private configuration folders for compatible ACP agents.
- Watch a leased Simlock device and send touches and keystrokes. Closing the view stops the stream.
- Run eligible agents in an `Effect.all` group concurrently, up to four per host. Existing schedules keep their previous behavior. A workflow file with saved parallel runs or cleanup records needs a build that understands them.
- Enable issue and pull request opening triggers. Workflow expressions now support typed callbacks, `reduce`, `toSorted`, `toReversed` and object helpers.
- Continue a workflow agent in the same thread after approval. Record a timestamp once, update a shared counter atomically, and deduplicate webhooks by delivery ID.
- Set retry delays for calculations and workflow store operations. The next attempt waits through a restart and respects the automation switch.
- Limit how many runs can work at once with `concurrency`, or use `within` to share a queue across workflows. Waiting runs keep their order after a restart.
- Run a cleanup effect with `onEnd`. Its store change and the outcome of the run are saved together.
- Open a local project and run installed Claude Code or Codex providers in the native Windows app. Connecting to a Globe host through WebView2 remains available.
- Check the delivered Mac archive after signing, verify mobile builds before store submission, and validate the relay before deployment. Release jobs require an explicit release action.

### Background work

**Agents go on when the window closes or crashes.** They now run in a process of their own, `globe host`, which Globe starts and stops for you.

- **Close the window** while an agent works and it goes on, as long as the computer is awake. The next window shows what happened, and a request that came meanwhile still waits for your answer.
- **A crash of the window stops no agent.** Open Globe again and go on. Before, every reply that was running was cut off.
- **Quit still stops everything.** Globe asks first while an agent is at work or phone access is on, and offers to close only the window. **Stop All Agents and Quit** is in the menu.
- **A notification finds you** when a thread needs you, fails or finishes while no window is open. Click it to open the thread. **Settings → Notifications** turns them off.
- **Phones stay connected** when you close the window.
- **After an update,** replies that are running finish before the new version takes over. A note in the sidebar says so and can stop them at once.
- **A second window** says that Globe is already open, and changes nothing.
- **A loss of power costs less text.** Globe saves a running reply after 1.5 seconds instead of two.

### Safety

- **A crash is fixed.** Globe’s window closed when you opened it while an agent replied and then clicked in that thread. The agent went on.
- **Agents no longer write Claude Code's memory without a question.** Later sessions read it, also in a terminal, so a text hidden in a project could have planted something there.
- **Add to project** lists every file that goes in, and warns about files that usually hold passwords or keys, also if a commit of the thread had one and a later one deleted it. **Merge** and **Push** warn as well. After a conflict, one click writes the request that asks the agent to resolve it.
- **Add to project** also warns when a thread wrote a file that Git runs by itself, such as a hook in `.husky`, or one that a hook of yours starts, such as `scripts/check.sh` or the scripts in `package.json`. When Globe saves a thread’s work, it runs the hooks as your project has them, and not as the agent changed them.
- **Nothing is lost without a word.** Globe tries again by itself when a thread couldn’t be saved, asks before it quits until then, and says why it couldn’t. A deleted copy comes back with the edits that were never committed, as they were after the last reply, or Globe says why they didn’t. The sidebar also counts threads that the system doesn’t let Globe read, and names a project that it can’t open.
- **A thread whose copy was deleted** gets a new one from the project as it is now, and not from where the thread began.

### Read the work and add it

- **Comment on the changes.** Point at a line, choose **Comment**, and go on reading. All comments go into one message for the agent, each with its line. This takes the place of **Quote in chat**.
- **Read only what is new.** After you sent work back, **Since your last message** in **Changes** shows what the agent changed after that, and not the whole work again. It begins earlier if you stopped a reply or only asked something since.
- **Code in Changes has the colours of its language,** as it has in a reply. The words that an edit changed keep the plain colour on their own ground.
- **Add to project… is in Changes too,** so whoever has read them doesn’t have to go back for the button.
- **Undo after Add to project** puts your project back to how it was, as long as nothing would be lost by that. The thread keeps its changes.
- **One after the other.** Finished threads with work that your project lacks are under **To review**. After **Add to project**, **Review next** opens the next one.
- **Work that isn’t in your project yet** is easy to see: the sidebar says how many files of a thread weren’t added, a new thread tells you what it starts without, and Globe no longer settles such a thread by itself.
- **The pull request is in the thread.** Its row says **#7 checks failed**, or that it was merged, whoever opened it. The bar above the message opens it, asks the agent to fix the failed checks, or settles the thread after the merge.
- **Changes also works in your project folder,** where every imported chat and every thread without a copy works. It lists what isn’t committed there, your own edits included.
- **Open page** shows a changed web page in your browser, before and after you add it to your project.

### Several agents, and nights

- **The thread that has waited longest for you comes first** in the sidebar, and each thread says how many messages are queued behind its reply, or paused until you resume them.
- **Keys for many agents.** **⇧⌘A** goes on to threads that failed or finished once none needs you, and then to work that isn’t in your project. **⌘B** goes back to the thread you were in, and **⌘W** closes the window while agents go on. A number pressed too early no longer turns into a refused question.
- **Try something another way.** Right-click a prompt and choose **New thread from here**. The new thread knows what was said before it, has your files as they were then, and holds the prompt for you to change. The other thread stays as it is. Each knows where it came from, and once one is in your project, one button settles the others. **Use again** puts an earlier prompt back into the composer.
- **Continue when a limit starts again.** When a limit of your plan stops a thread, press **Continue at 2:06 AM**, or whenever yours starts again. Globe sends the message then, also with the window closed. If several threads stopped, one button in the sidebar does it for all, and says how many of them will stop at a question. **Don’t** takes it back, and **Undo** gives it again. More messages can join it, and if you choose another model meanwhile, **Use what is selected now** sends them to that one.
- **The computer stays awake** while an agent works or a thread waits to continue, if it has power. **Settings → Notifications** turns that off.
- **See how much is used.** The line under the composer says how full a thread’s context is, and names a limit of your plan once 75% of it is used. **Settings → Usage** shows your limits with the time each starts again, and which threads, projects and models used them up, in the last five hours or by day. Globe counts from now on.
- **Usage** says what its chart leaves out, and a limit that is used up says when it starts again.

### Talk to an agent

- **Plan first.** Choose it beside the model, and Claude Code shows you a plan and waits. Agree to begin, or say what to do differently. What you say about a plan stays in the thread.
- **Allow edits** is a new choice beside the model. Claude Code then changes files in its folder without asking, and still asks before most commands.
- **Choose what new threads start on.** **Edit space…** has **Plan first**, **Manual**, **Allow edits** and **Auto** beside the model, for each project.
- **Your own skills and commands.** Turn them on in **Settings → Accounts**, then type **/** to pick one. Your agents, plugins, your own `CLAUDE.md` and Claude Code’s memory come along. A second switch adds your hooks and the MCP servers you added for all projects. What a project brings stays off, as before.
- **Shorten a conversation** of Claude Code with **/compact**. The thread also says when Claude Code did so by itself.
- **Paste a log of any length.** A long one becomes a file that the agent reads, instead of freezing the window.
- **The question about `CLAUDE.md`** says that the agent works without it until you answer.
- **Type from anywhere.** After a click into a reply, what you type goes into the message.
- **Copy from a thread.** Prompts can be selected like replies, and a right click on a message offers **Copy message**, with its Markdown. The Mac has an Edit menu.

### Find your way

- **A calmer look.** A new thread has its composer in the middle of the page. Each space shows its colours at the bottom of the sidebar, notes no longer push **New thread** down, and a thread that continues later has a clock. A terminal beside a chat no longer loses its right edge in a narrow window, and with large text nothing is printed over the branch.
- **Small windows** keep the chat in sight: two threads in a split view take turns when there is no room for both, and what an agent may do without asking is one line above the composer.
- **Find in all threads.** Press **⇧⌘F** and type a few words of what you or an agent wrote. Enter opens the thread at that place. It finds words that are spread over a thread, doesn’t mind accents, and goes on where you were when you open it again. The command bar hands over what you typed there.
- **Click a file in the project graph** to open it.
- **Results of a search** leave out the signs for bold text, code and headings, and the bar of a terminal names the project’s folder in place of the copy’s number.
- **The keyboard reaches more.** Shortcuts go on working after a button that you pressed goes away, Escape leads back to the message, Enter chooses the marked answer, and the command bar has **Add to project** and **New thread from the last message**. Screen readers hear what was added and why something failed.
- **Switches work with the keyboard,** the menu behind **/** tells you that your commands are off while you type one, and a thread’s name no longer ends in the middle of a sentence.
- **New project…** is in the menu of spaces and in the command bar, so it isn’t only on the welcome page. It asks for a name and no longer welcomes you again.
- **Your GitHub account in Settings.** **Settings → GitHub** shows who is signed in and signs you in through the browser. The thread's bar has a GitHub button.
- **Settle is the only way to put a thread away.** Archive is gone, and your archived threads are now under **Settled**. You can settle a draft too, and it keeps its text.
- **A title bar on Linux** that covers nothing, also where the desktop draws none.

### Good to know

- Your threads stay in the same files, so nothing is converted, and you can go back to 0.3.0. Quit Globe first, so that its host ends. 0.3.0 can’t read a thread that is on **Plan first** or **Allow edits**, and leaves it out until you open a newer Globe again, so choose **Manual** there before.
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

Good to know:

- You need [Claude Code](https://code.claude.com/docs/en/quickstart) or [Codex](https://developers.openai.com/codex/cli/) installed, with your own account.
- The Mac app is for Apple silicon. It is not notarized, so macOS asks you to approve it once. The [README](https://github.com/alibaduqail/globe-ade#download) says how.
- The Linux build needs glibc 2.39 or newer, as in Ubuntu 24.04, and a Vulkan driver.
- A worktree keeps changes apart. It is not a security sandbox.
- If Globe crashes, replies that were running are cut off.
