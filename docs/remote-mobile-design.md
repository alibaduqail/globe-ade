# Globe remote access and mobile clients

**Status: Proposal for review.** This document describes a possible direction, not implemented behavior or an accepted decision. [Globe's system design](../SYSTEM_DESIGN.md) is the source of truth for the current architecture and existing decisions. Agree on the open decisions below and update its decision log before changing process ownership, storage, or security boundaries.

## Goal

Use Globe from Android and iOS while coding agents run on a computer that owns the projects and worktrees. Desktop and both mobile clients show the same conversations, running turns, and permission requests. A phone can disconnect without stopping work.

The first version is for one user and one host. It uses a private network such as Tailscale. The host must be awake, online, and running. A home server or hosted machine could run it later, with separate decisions about where code and credentials reside.

## Current state

Globe is a single-user desktop app. Its window process currently owns the agent runtimes and thread state; the mobile clients and remote service described here do not exist. [System design §4.4](../SYSTEM_DESIGN.md#44-crash-safety) proposes a separate agent host to isolate running work from window crashes. That proposal and its durability targets are not yet implemented.

The existing design's local-only decision (D4) and proposed quit behavior in §4.4 do not yet provide remote access while the window is closed. Remote access and a longer-lived host need explicit product decisions rather than being treated as already accepted.

## Proposed architecture

```text
 Android app ──┐
               ├── private network ──┐
 iOS app ──────┘                     │
                                     ▼
 Desktop Globe ── local socket ──> Globe host on the project machine
                                     │
                         ┌───────────┴───────────┐
                         ▼                       ▼
                    Agent CLIs          Projects, worktrees,
                 (Codex / Claude)       threads and saved state
```

The host owns active agent processes, session state, open permission requests, and thread persistence. Clients display state and submit commands through one versioned Globe protocol. Provider-specific messages stay inside Globe's existing adapters; mobile clients do not implement the Codex or Claude wire protocols.

Use one host and a data-directory lock so that two processes cannot write the same thread files or resume the same provider session. Move ownership in stages: audit project settings, imports, terminal and run processes as well as thread files; the existing design currently leaves some of these in the window. Do not assume they are already safe for concurrent clients.

The existing proposal suggests a `globe host` mode in the same binary. Whether host code belongs in a separate Rust crate is an implementation choice to assess after identifying the required interfaces; a new executable or crate is not a prerequisite for the protocol.

## First client capabilities

1. List available projects and threads; open a thread and inspect its current state.
2. Choose the permitted model and settings for a new thread, submit a prompt, and stream the reply.
3. Show running, waiting, completed, and failed states; stop a running turn.
4. Show the details of an open permission request and allow or deny it.
5. Reconnect and recover the current state after the app or network is interrupted.

Project creation, diffs, file browsing, terminal access, notifications, and multiple hosts can follow. Desktop functionality must continue to work during migration.

## Interface and consistency

- Define one documented, versioned protocol and compatible evolution rules for desktop, Android, and iOS. Agree on its transport and message schemas before implementing clients. The existing local host proposal uses JSON lines over a Unix socket; the remote transport still needs a decision.
- The host orders each thread's updates with sequence numbers. A reconnecting client supplies its last observed sequence; the host replays available updates or supplies a consistent snapshot and a new cursor. Event retention, snapshot boundaries, and crash durability must be specified and tested before promising lossless replay.
- Give each mutation a client-generated request ID. The host records the outcome sufficiently durably to return the same result on retries, including after a restart where feasible. If an operation's outcome is uncertain, report that state instead of blindly starting it again.
- The host validates a request against the current thread, worktree, selected provider, model, effort, and permissions before execution. The existing submission and checked-worktree rules remain in force.
- Permission answers carry the exact request identity. The host accepts at most one valid answer to a still-open request; stale or competing responses fail clearly. Display the relevant project, requested action, and permission mode before the user acts.
- A slow or disconnected client must not block an agent. Apply bounded queues and disconnect or resynchronize clients that fall behind.
- A client disconnect does not imply Stop. A deliberate Stop acts on the selected running turn; changes to host shutdown behavior require an explicit decision.

## Security and privacy

The host can run commands and access local code, so a remote connection grants significant authority. A Git worktree separates changes; it is not a security sandbox.

- Start with a private network such as Tailscale on the host and phone. Configure device approval and access rules, protect the network account with MFA, and support revoking a lost device. Bind the host to the intended private interface or expose a loopback service through a private-network proxy. Do not expose it directly to the public internet in the first version.
- Add application-level pairing and revocation, not just network membership. Use a short-lived, single-use pairing flow, bind the resulting credential to the device, store it in the platform's protected storage, and provide a way to revoke it on the host. Specify peer authentication, transport security, expiry, rotation, and recovery before implementation; use established libraries and platform facilities.
- Manual permission mode is the initial choice for a new thread. Preserve the exact selected mode for every launch. Clearly identify Auto and Bypass, especially before a remote user starts work with those modes.
- Treat agent output and repository contents as untrusted. They cannot authorize their own commands or answer a permission request. Avoid logging credentials, transcript contents, or command output by default.
- Lock-screen notifications should contain minimal text, such as “Globe needs approval”; retrieve request details only after the app reconnects and authenticates. Push delivery may be delayed, so notifications are hints rather than the source of truth.
- Limit remote file access to explicit host operations. Define project authorization, path handling, message size limits, rate limits, timeouts, and audit behavior before offering file or terminal access.

## Proposed build order

1. **Agree on the contract.** Together with the iOS developer, specify the initial operations, versioning, reconnect semantics, pairing, request identity, and error behavior. Produce example exchanges usable by both mobile teams.
2. **Build the local host seam.** Extract ownership of agents and persisted thread state from the desktop window. Connect the desktop through a local interface. Preserve current user data and verify that a single writer owns it.
3. **Prove lifecycle and recovery.** Test window close and restart, host crash, active agents, partial replies, open approvals, competing clients, and safe recovery. Decide how quit differs from closing a window and how the host starts and stops on Linux and macOS.
4. **Add private remote access.** Implement authenticated pairing and the remote transport behind the private network. Exercise disconnects, retries, revoked devices, stale requests, and client-version mismatches before enabling remote actions.
5. **Build iOS and Android clients.** Implement the first capabilities against the same contract and test fixtures. Add notifications and richer project features after the core workflow is reliable.

Each stage should be reviewed against [the existing system design's invariants and verification plan](../SYSTEM_DESIGN.md), and update that document when a decision is accepted. A prototype can validate connectivity and mobile UX before all production guarantees exist, provided its limits are explicit and it is not used as the production host.

## Repository layout

Keep the shared host and protocol documentation in this repository. Android and iOS may live under `mobile/android/` and `mobile/ios/` if both developers prefer a shared repository; separate app repositories also work as long as both consume the same versioned contract. Agree on ownership, release cadence, and shared test fixtures with the iOS developer before choosing.

## Decisions to make together

- Does the host continue running after the desktop window closes? Recommendation: yes; provide a separate explicit action to stop the host and its agents. This changes the existing proposed quit behavior.
- Is Tailscale a required first-release dependency, and how are devices paired and revoked?
- Which mobile features are required for the first release, and can either app start new projects or only work in existing ones?
- Are iOS and Android developed in this repository or separately, and who owns protocol compatibility?
- What happens after the host crashes, including to any agent process left running? The current host design calls out an unsupervised interval; resolve and test the accepted behavior.
- Which operating systems and host lifecycle managers are supported first, and how are upgrades handled while work is running?
- What persistence and replay guarantees are required before remote access is used for real work?
