# Balance new threads across computers

Globe can pick which linked computer starts a new thread. It prefers the one with the fewest running threads, and you can weigh each computer with a preference. Balancing is off until you turn it on. Globe always shows the computer it picked before anything is sent, and you can pick another.

Balancing only ranks computers that already have access. It never approves a device, links a server or widens a grant.

## Start a thread on a Globe Connect computer

1. Open an approved computer from **Devices** and choose a space.
2. Select **New thread**. Write the first message.
3. With balancing off, **Start on** names the computer on screen. Select it to start the thread there.

The thread starts with the space's model and **Manual** permissions. Change them on that computer.

### Turn on balancing

Select **Turn on load balancing** in the new thread panel. The setting is saved on this computer and applies to every new thread you start from it.

Balancing only considers spaces you bound to each other:

1. Open a space on the first computer and select **New thread**. Select **Start a group with this space**.
2. Open the matching space on another computer and select **New thread**. Select **Join** followed by the space from step 1.

A binding names the computer and space by their ids. Globe never matches spaces by name or folder. **Unbind this space** removes it from its group.

While the panel is open, Globe connects to each bound computer that Globe Connect approves and that is online. It reads their spaces and threads over the same channel that **Devices** uses, and closes the connection when the panel closes.

### Read the preview

Each computer in the group has a row. The first computer that can take the thread is marked **Recommended**, and the one that **Start on** will use is marked **Starts here**. A line above the rows says why it won.

A computer can't take the thread when it is set to **Never**, is unreachable, is still being checked, has lost its approval, or no longer has the bound space. Its row says which, and Globe never picks it.

Select **Use** on any row to pick that computer yourself. Balancing won't replace your pick. **Let balancing choose** returns to the recommendation.

## Preferences

Each computer has a preference. Select it in its row to go to the next one.

| Preference | Effect |
| --- | --- |
| Prefer | Tried before Normal computers, whatever their load |
| Normal | The default |
| Last resort | Only when no Prefer or Normal computer can take the thread |
| Never | Never picked by balancing. You can still pick it with **Use** |

Within one preference, the computer with fewer busy threads wins. On a Globe Connect computer Globe counts threads that are preparing, running or stopping across all spaces. On a linked server it counts threads that are starting, preparing, running or queued in the granted project. A computer whose load Globe can't read comes after the others. If two computers are still tied, they go in a fixed order, so the same facts always give the same choice.

## Agents and linked servers

An agent that calls `t3_thread_handoff` without `environmentId` can also use balancing. With balancing on, Globe ranks the servers that the turn already linked with `t3_environment_link`. For each one it reads the environment to check that the server grants handoffs from this project, and `t3_thread_list` to count its busy threads. A server set to **Never** is not contacted.

- With two or more servers that can take the copy, the destination picker lists them best first. The first is marked **Recommended**, and each shows its load and preference.
- With one, Globe skips the picker.
- The handoff review always names the destination, says whether balancing chose it, and lists every linked server with its status.
- If no linked server can take it, nothing is sent and the error lists each server's status.
- A turn with no linked server links one the usual way, with its own approval. Balancing doesn't run.
- An `environmentId` in the call is always used as given, also for a server set to **Never**.

Preferences for linked servers are saved under `environments` in the settings file. The desktop doesn't edit them yet.

## Safety

- After Globe sends a start or a handoff, it never sends it again, to that computer or another. If the reply is lost or unconfirmed, Globe says it couldn't confirm the result. In the new thread panel, **Start on** stays on that computer and is disabled until you select **I checked, allow start** or explicitly pick another computer.
- The existing reviews still run. Balancing never skips the destination picker for two or more choices, or the handoff review.
- Globe never asks one linked computer to reach another.
- Globe keeps the settings in `load-balancing.json` in its profile folder, readable only by you. If another window changes the file while the panel is open, Globe reloads the saved choices instead of overwriting them. If a save fails or the file can't be read, balancing stays off (or keeps your picked host without silently switching back to the current computer) and Globe never writes over the file. Move it aside to start over.

The rules live in `crates/globe-engine/src/engine/cli/tools/environment/peers/balance.rs`. The desktop panel is in `crates/globe/src/shell/peer_computer/balance.rs`.
