# Changelog

## Unreleased

- **Chats are saved in a new format.** Long ones save much faster, and a crash in the middle of a save loses nothing that was saved before. Your chats are copied into it in the background the first time you open Globe. The files of 0.1.0 stay as they are. If you go back to 0.1.0, it shows your chats as they were before the update, without the ones you started since.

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
