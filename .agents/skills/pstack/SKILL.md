---
name: pstack
description: Use pstack for non-trivial Globe work, including features, investigations, parallel tasks, code reviews and adversarial reviews. Also use when asked for pstack or poteto-mode.
---

# pstack for Codex

## Locate pstack

Use the pstack installation shared with Claude Code. Look for
`~/.claude/plugins/cache/cursor-plugins/pstack/*/skills/poteto-mode/SKILL.md`.
If several versions exist, use the `installPath` for this project under
`plugins["pstack@cursor-plugins"]` in `~/.claude/plugins/installed_plugins.json`.
The version directory containing `skills/` and `agents/` is the pstack root.

Without Claude Code, use `${CODEX_HOME:-$HOME/.codex}/plugins/cache/cursor-plugins/pstack/*`
or the `pstack/` directory of a local [cursor/plugins](https://github.com/cursor/plugins) checkout.
If unavailable, report that pstack could not load and continue with the repo guidance.

## Choose the workflow

Read `skills/poteto-mode/SKILL.md` in full. The lead selects the workflow from the user's goal before delegating. A worker follows its assigned slice without starting another panel or swarm.

- **Code or design review.** For a request to review a diff, challenge a design or find regressions, read and follow `skills/interrogate/SKILL.md`. It owns the reviewer assignments, including parallel reviews. Have each reviewer independently reproduce findings, then rerun and consolidate them. Keep review-only work read-only. A routine self-check during implementation stays with the feature.
- **Other parallel work.** When the user asks for parallel workers or the lead splits independent tasks across agents, read and follow `skills/swarm/SKILL.md` before the first spawn. Assign disjoint outputs, wait for each worker and verify the combined result.
- **Task playbook.** Read the matching `skills/poteto-mode/playbooks/<name>.md` for the underlying work. A playbook such as investigation or trace forensics still needs the review or parallel workflow above when applicable. Keep investigations read-only. For a feature, use the feature playbook and architect skill. A single implementation worker needs no swarm.

Call `update_plan` with the steps and any throughput checkpoint, even for a short investigation. Update it as work finishes. If unavailable, give the checklist in a progress update. Read each additional routed skill at `skills/<name>/SKILL.md` as needed and resolve links from its directory.

## Start fresh workers

For every Codex `spawn_agent` call, explicitly set `fork_turns: "none"` on the first attempt. Omitting it inherits the conversation. Use a new worker for each assignment or retry unless the user requests continuity or the work depends on a running worker's state.

Start each brief with `Read <absolute path to skills/poteto-mode/worker.md> before anything else.` Include the absolute paths to `skills/poteto-mode/SKILL.md` and the applicable agent file (normally `agents/poteto-agent.md`). Give the worker the goal, relevant context, scope, constraints, verification steps and expected output. It cannot see earlier messages.

## Translate Cursor instructions

- Use Codex file and shell tools for reads, searches and commands. Use the repo's verification steps for Globe. Flag unavailable Cursor-only checks that affect the result.
- For `Task`, use the session's supported delegation tools when permitted. Respect the requested worker count and keep the current model unless the user requests another. If delegation is unavailable, do the work locally and distinguish self-review from independent review.
- Follow the user's scope and the session's permissions throughout. A playbook alone does not authorize commits, pushes, PRs, messages or changes to external services.
