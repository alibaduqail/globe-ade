# Provider controls

Globe runs two kinds of provider. Claude Code and Codex are built in. Local agents are commands that the user adds: an ACP agent, Pi or OpenCode 2. This page covers the controls for local agents, under **Settings → Accounts → Local agents**, and compares them with T3 Code's provider settings.

## What a local agent is

A local agent is a display name, an executable, a list of arguments and a list of model IDs. Globe saves the executable as the absolute path it resolved. The path must be an executable file outside every open project. An agent's identity comes from its executable, name and arguments. Threads and queued prompts belong to that identity, so changing any of the three makes a new agent and leaves existing threads on the old one.

Saving an agent never runs it. Globe runs the command only when the user presses **Test**, **Check agent**, **Find models** or a sign-in button, or sends a prompt. Each check runs in a new temporary folder and sends no prompt. The process gets a cleared environment with only the login basics, such as `HOME`, `LANG` and the XDG folders, so a parent agent's credentials never reach it.

## Controls

Each saved agent's row has these buttons.

- **Test** opens the agent and checks it once. Globe resolves the saved path again and refuses to run it if the path now resolves to a different program or identity. The result shows whether the agent reports that it is signed in, which protocol it speaks, whether it takes images and whether it can resume a session. If the agent offers sign-in methods, a button for each appears.
- **Duplicate** opens a copy as a new draft, named with the next free number, such as `Work 2`. The copy gets its own identity and threads. Change its arguments to run a second profile or account, if the agent takes one as an argument. The copy starts unshared, and Globe turns plan support off until the copy is checked again.
- **Manage** opens the saved agent. The name, executable and arguments are read-only there, because they make up its identity. The model list can change.
- **Share agent** lets paired devices with agent control run this agent.
- **Remove** removes the configuration. Running turns continue.

Inside **Manage** and a new draft:

- **Find models** asks the agent for its models and adds new IDs to the end of the list, up to 100.
- **Order** lists the saved model IDs. **Make first**, **Up**, **Down** and **Remove** change the list. The first model starts every thread that names no model, and the picker shows the models in this order. Changing the list turns sharing off when the agent is saved.
- **Presets** fill the name, command and arguments of a known agent. A preset can replace a blank draft or another unchanged preset. **Clear fields** empties a draft so that a preset can fill it.
- **Refresh ACP registry online** and **Open registry file…** show entries from an ACP Registry index. Only the display name can be copied from an entry. Its commands, downloads and environment are never used.

## Compared with T3 Code

| T3 Code | Globe |
|---|---|
| Several instances of one driver, each with its own ID | Several local agents with one executable. **Duplicate** makes one with its own identity. Claude Code and Codex have one instance each. |
| Test and refresh of an instance's status | **Test** on each row and **Check agent** in the editor. Globe never checks in the background. |
| Models section with custom models, order and favourites | **Find models**, the model ID list and **Order**. Globe has no favourites. |
| Hide a model from the picker | Remove its ID from the list. |
| Enable or disable an instance | Remove the agent, or add it again. Globe has no off switch yet. |
| Environment variables, with sensitive values | None. Globe passes only the login basics and never saves a variable. |
| Accent colour and display name | Display name only. |
| Install or update commands | **Install or update…** for managed CLIs and **Copy install command** for others. Globe never runs an install command itself. |
| ACP Registry install | The registry is read for names only. The user installs the agent and enters its path. |

The missing rows need changes in the engine and runtime. They are listed as a contract for the runtime owner rather than made in the settings view.
