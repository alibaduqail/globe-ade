# Agents side by side

Globe runs the agents of an `Effect.all` at the same time when the group asks for `concurrency` above 1 and the run's start approved it. Every other group runs one step at a time, in the order it was written, and gives the same results.

```ts
const [api, web] = yield* Effect.all([
  agent("api", { brief: `Review the API changes in ${payload.branch}` }),
  agent("web", { brief: `Review the web changes in ${payload.branch}` }),
], { concurrency: 2 });
```

## Which groups run side by side

A group runs side by side only when all of these hold:

- `concurrency` is a number above 1 or `"unbounded"`.
- Each member is one `agent` or one `step` that computes a value. At least two members are agents.
- No two members continue the same thread, directly or through an earlier continuation.

A group with a `within`, a store step, an `invoke`, a title, tags, a subject or a stop runs in order. Globe still accepts it, so a definition saved before this change keeps opening. A group with an `ask`, `wait` or `sleep` is refused when it has `concurrency` above 1, as before.

## Limits

- A group has at most `concurrency` members started and not finished. The next member starts, in written order, when one finishes.
- A host has at most four workflow agents out at once, across all runs. One prompt goes out per pass, oldest run first.
- Each agent is a supervised thread under manual approval, as in a sequential run.

## Approval

A run records whether its start approved running groups side by side. A run without that record runs every group in order.

| How the run started | Groups |
|---|---|
| The owner starts it in Globe or with the CLI | Side by side |
| An agent starts it and the owner approves | Side by side. The approval says how many agents run at once and which of them share the project folder |
| A schedule saved with this version of Globe | Side by side |
| A schedule saved by an earlier version | In order |
| A webhook, an issue or pull request trigger | In order |
| A child of a run | As its parent |
| A run saved by an earlier version | In order |

To let an older schedule run its groups side by side, remove it and schedule the workflow again.

## What happens when something goes wrong

- **An agent fails.** No new member starts and no unsent prompt goes out. Agents already out finish, and their replies are kept. The run then pauses. Resume repeats only the failed member. If the run held a pool's place, Resume first takes it back.
- **Globe can't confirm a delivery.** That member pauses as unconfirmed. Resume checks its original receipt and never sends the prompt again.
- **Cancel.** Globe stops every live turn. Members that weren't sent never are. The run is cancelled once every turn has stopped.
- **A checkpoint doesn't fit.** The member whose change didn't fit pauses. If it was already sent, it pauses as unconfirmed. Remove old runs or definitions, then resume.
- **Globe quits or crashes.** Each member's attempt is saved before its prompt goes out. After a restart a member that was out pauses as unconfirmed if its receipt is gone, and the others carry on.

## How a run is saved

While a group runs, the run keeps one small journal per member in `lanes`, and its phase is `group`. When every member is done, their records join the run's steps in written order, so a finished run looks exactly as if the group had run in order.

A run that uses none of this saves the same fields as before. An earlier version of Globe can't read a file with a run that was approved for groups side by side, or a schedule saved for them, and leaves the file unchanged.
