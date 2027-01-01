# Provider controls

Globe runs two kinds of provider. Claude Code and Codex are built in. Local agents are commands that the user adds: an ACP agent, Pi or OpenCode 2. This page covers the controls for local agents, under **Settings → Accounts → Local agents**, and compares them with T3 Code's provider settings.

## What a local agent is

A local agent is a display name, an executable, a list of arguments and a list of model IDs. Globe saves the executable as the absolute path it resolved. The path must be an executable file outside every open project. An agent's identity comes from its executable, name and arguments, and from whether it has private folders. Threads and queued prompts belong to that identity, so changing any of them makes a new agent and leaves existing threads on the old one. Turning an agent off or hiding a model doesn't change its identity.

Saving an agent never runs it. Globe runs the command only when the user presses **Test**, **Check agent**, **Find models** or a sign-in button, or sends a prompt. Each check runs in a new temporary folder and sends no prompt. The process gets a cleared environment with only the login basics, such as `HOME`, `LANG` and the XDG folders, so a parent agent's credentials never reach it.

## Private folders

An ACP agent can have private folders. Globe then sets `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME` and `XDG_CACHE_HOME` to `config`, `data`, `state` and `cache` in `agents/<agent ID>` under the Globe profile. **Test**, **Check agent**, **Find models**, sign-in and every thread of the agent use the same folders. Globe creates them so that only the user can open them, and refuses to run the agent if one of them is a link or another account can open it.

Private folders keep apart only what a CLI stores under those four variables. `HOME` stays the same, so the CLI still finds its installation. A CLI that keeps its sign-in or sessions in a fixed folder in the home folder still shares them with every other copy. Many CLIs do, and more of them ignore XDG on macOS. Globe can't tell which kind a CLI is. Private folders are not a sandbox. The agent can still read and write everything the user can.

Pi and OpenCode 2 don't speak ACP and keep their own folders, so they can't have private folders.

Private folders are part of the identity, so an existing agent's sessions never move to other folders. Choose them on a new draft or on a copy made with **Duplicate**. **Manage** shows where a saved agent's folders are. Removing the agent keeps its folders, so adding the same agent again keeps its sign-in. Globe stores no secret there. The CLI's own sign-in writes what it needs.

## Controls

Each saved agent's row has these buttons.

- **Test** opens the agent and checks it once. Globe resolves the saved path again and refuses to run it if the path now resolves to a different program or identity. The result shows whether the agent reports that it is signed in, which protocol it speaks, whether it takes images and whether it can resume a session. If the agent offers sign-in methods, a button for each appears.
- **Duplicate** opens a copy as a new draft, named with the next free number, such as `Work 2`. The copy gets its own identity and threads. Change its arguments to run a second profile or account, if the agent takes one as an argument, or give it private folders. A copy of an agent with private folders gets new, empty folders of its own, so a CLI that follows XDG signs in again there. The copy starts unshared, and Globe turns plan support off until the copy is checked again.
- **Manage** opens the saved agent. The name, executable, arguments and private folders are read-only there, because they make up its identity. The model list can change.
- **Turn off** keeps the agent's settings and threads. While it is off, Globe starts no process for it, not for a new thread, a queued prompt, a check or a paired device. Its threads stay and name it as turned off. A prompt queued for it waits, paused. Turning the agent off also stops sharing it, and **Turn on** doesn't share it again. A turn that is already running finishes, and its process gets no further prompt.
- **Share agent** lets paired devices with agent control run this agent. An agent that is off can't be shared.
- **Remove** removes the configuration. Running turns continue.

Inside **Manage** and a new draft:

- **Find models** asks the agent for its models and adds new IDs to the end of the list, up to 100.
- **Order** lists the saved model IDs. **Make first**, **Up**, **Down** and **Remove** change the list. The first model starts every thread that names no model, and the picker shows the models in this order. Changing the list turns sharing off when the agent is saved.
- **Hide** removes a model from the desktop and paired-device pickers. Existing threads keep their model. **Show** brings it back. The first model stays visible. Hiding controls the list of choices and leaves the sharing grant unchanged.
- **Private folders** gives a new draft its own XDG folders. See [Private folders](#private-folders).
- **Presets** fill the name, command and arguments of a known agent. A preset can replace a blank draft or another unchanged preset. **Clear fields** empties a draft so that a preset can fill it.
- **Refresh ACP registry online** and **Open registry file…** show entries from an ACP Registry index. Only the display name can be copied from an entry. Its commands, downloads and environment are never used.

## Compared with T3 Code

| T3 Code | Globe |
|---|---|
| Several instances of one driver, each with its own ID | Several local agents with one executable. **Duplicate** makes one with its own identity. Claude Code and Codex have one instance each. |
| A config folder for each instance | **Private folders** for ACP agents, through the XDG variables only. Claude Code, Codex, Pi and OpenCode 2 don't get one. |
| Test and refresh of an instance's status | **Test** on each row and **Check agent** in the editor. Globe never checks in the background. |
| Models section with custom models, order and favourites | **Find models**, the model ID list and **Order**. Globe has no favourites. |
| Hide a model from the picker | **Hide** in **Order**. |
| Enable or disable an instance | **Turn off** and **Turn on** for local agents. |
| Environment variables, with sensitive values | None. Globe passes only the login basics and never saves a variable. |
| Accent colour and display name | Display name only. |
| Install or update commands | **Install or update…** for managed CLIs and **Copy install command** for others. Globe never runs an install command itself. |
| ACP Registry install | The registry is read for names only. The user installs the agent and enters its path. |

Several instances of Claude Code or Codex, each with its own config folder, would need a backend ID for the built-in providers and their own launchers. That crosses the storage and runtime boundaries in [SYSTEM_DESIGN.md](../SYSTEM_DESIGN.md), so it waits for its own design.
