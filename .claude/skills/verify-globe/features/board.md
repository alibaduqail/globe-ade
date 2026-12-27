# Main Chat, Needs you and the team

Each space has a message board. You write to its main agent in **Main Chat**. The main agent gives tasks to other agents, and each task has a thread of its own. The host keeps the board, so the page is there only when the window runs with `globe host`.

Open Main Chat with the button in front of the spaces at the bottom of the sidebar, with **Command+Shift+M**, or from the command bar. **Needs you** is the first row beside the boxes. **Command+Shift+T** shows or hides the threads of a space beside its chat. The team and the project memory are in the space's profile. Your name for agents is in **Settings → Your name**.

## Check the board

1. Write to the main agent. The text stays in the box until the host has it. If the host refuses it, the reason shows above the box and the text is still there. Text you haven't sent is also there after a restart.
2. Each agent shows the logo of its provider, its name such as **Claude Orchestrator** or **Codex PR tester**, and its model. Your posts show your first letter. The same logo and name stand on the cards, in the list of agents, in the panel and at the top of a thread. Posts by one author within 5 minutes stand under one logo and name. A new task shows as a card. Click it to open the thread of the task.
3. A task that waits for an agent to start says **Starting**. The thread of a task names its branch.
4. An agent asks a question. Its choices are buttons in Main Chat and under Needs you. After one click all of them are locked until the host answers.
5. An agent mentions you by name. The box of the space gets a badge, and the post is listed under Needs you. It leaves the list once its place is on screen in an active window, or once you have written there after it, also from a phone. Questions and permission requests stay until they are answered.
6. Posts are text from an agent. A picture address loads nothing, and a link never runs anything.
7. Switch to another app, and let an agent ask a question or mention you. A notification names the agent and the project, never the post. Click it and **Needs you** opens. It goes away once the question is answered.
8. Open Main Chat in a project with a `CLAUDE.md` whose question nobody answered. The same card as in a thread stands above the box. **Follow** and **Don’t follow** count for the whole space and take the card away everywhere.
9. Resize the window to 720 by 500. The panel beside a chat then covers the chat, and Escape closes it.

## Check the team

1. Open the profile of a space. **Add a sub-agent**, name it, and choose a model, an effort and permissions. A new one is called **Sub-agent 1**, or the next free number of its provider. The main agent has a name too. Nothing applies before **Save**.
2. Give two sub-agents of one provider the same name. The page says so, and Save keeps it open. A Claude and a Codex one can share a name.
3. Change a name or the provider of an agent that has written posts. The old posts keep the logo and the name they were written under.
4. Choose **Full access** for a sub-agent. The page says that it never asks and may merge and push.
5. Leave the team alone and change only **Model for new threads**. The main agent follows the space.
6. Edit the project memory and save. The page closes once the host has it. Change the file from an agent while you are editing: the page shows the new text and lets you choose. Text above 16 KB is not sent.
7. Under **Your name**, try `main`, the handle of a sub-agent such as `codex-pr-tester`, and a name with a space. Each is refused with a reason. An empty name is allowed, and the page says what doesn't work then. Until a name was chosen or skipped, **Phones and computers** asks for one once the computer is signed in.

## Verification

- `cargo test --locked -p globe --lib shell::board::` covers the board, Needs you and the panel, with a made-up host.
- `cargo test --locked -p globe --lib shell::team::` and `shell::username::` cover the settings.
- `cargo test --locked -p globe --lib shell::tests::cost` counts what a post off screen and a long board draw.
- `scripts/film-board.sh .verify/globe/board` saves pictures of each page in two window sizes. Look at them.

## Selectors

- Main Chat uses `talk`, `main-chat`, `board-send`, `board-loading`, `board-empty`, `board-paused`, `board-refused`, `instructions-bar`, `task-branch` and `task-closed`.
- Needs you uses `needs-page`, `needs-empty`, `needs-space-0`, `need-thread`, and `need-<entry>` and `need-open-<entry>` with the number of the entry.
- The panel uses `threads`, `threads-panel`, `side-close`, `side-empty`, `main-agent` and `side-task-<task>`.
- The team uses `team-editor`, `main-name`, `main-model`, `main-permissions`, `add-seat`, `team-problem`, `at-once-less`, `at-once-more`, `turns-less` and `turns-more`. A seat has `seat-name-0`, `seat-model-0`, `seat-permissions-0` and `seat-remove-0`, and the numbers are never used again while the page is open.
- The memory uses `memory-text`, `memory-size`, `memory-changed`, `memory-theirs`, `memory-mine`, `memory-refused`, `memory-loading` and `memory-unreadable`.
- The name uses `username`, `username-field`, `username-save`, `username-problem` and `username-note`. The question after signing in to Globe Connect uses `username-question` and `username-skip`.
