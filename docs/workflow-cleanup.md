# Workflow cleanup

A T3 workflow can name one cleanup in its `onEnd` option. Globe runs it once when a run completes, stops, is skipped or is cancelled, and never when the run pauses. This page says what the cleanup can do, when Globe tries it, and what it saves. [T3 workflow compatibility](workflow-compatibility.md) covers the rest of the language.

```ts
const { workflow, step, store } = T3;
const machines = store.entry("machines", Schema.Array(Schema.String));

workflow("fix", {
  version: 1,
  payload: Schema.Struct({ name: Schema.String }),
  onEnd: (payload, end) =>
    machines.update((list) => Option.getOrElse(list, () => []).filter((id) => id !== end.id)),
}, Effect.fn(function* (payload, run) {
  yield* step("machine", { returns: Schema.Void },
    machines.update((list) => [...Option.getOrElse(list, () => []), run.id]));
  // …
}));
```

## What the cleanup can be

- Write it as `(payload, end) => effect` on one line up to the `=>`. Both parameters are optional, and `()` is allowed.
- Declare `payload` before `onEnd` in the options.
- The effect is one store access, such as `entry.set(…)`, `entry.update(…)`, `entry.delete` or `entry.get.pipe(…)`, or one of `Effect.succeed`, `Effect.sync`, `Effect.try` and `Effect.void`.
- `end.id` is the run's id. `end.outcome` is `completed`, `stopped`, `skipped` or `cancelled`. `end.reason` is the reason for a stop, a skip or a cancel, and is absent after a completed run.
- The cleanup can read constants and store entries declared above the workflow. It can't read a name from the body, start an agent, ask, wait, sleep, invoke a child or hold a pool.
- Store keys are fixed strings, so a cleanup can't delete a key named after `end.id`. Keep run ids in a list, as above, and remove the id.
- A T3 workflow can invoke a child only if the child's cleanup doesn't use the store, as with a child's store steps.

## When Globe tries it

| How the body ended | First try | After a failed try | After the last failed try |
|---|---|---|---|
| Completed, stopped or skipped | At once | Again after 2, 4 and 8 seconds | The run pauses at `onEnd` |
| Cancelled | At once, after an agent turn in flight has stopped | Again after 5 minutes, 20 minutes, 80 minutes and 5 hours | `onEnd` stays failed, and nothing tries it again |

- A try reads and writes the workflow store, and Globe saves its store change, the run's outcome and the `onEnd` record in one save. If Globe stops before that save, nothing of the try remains, and Globe makes the try again after it opens.
- Globe tries a cleanup only while automation is on. A host that serves one project's hooks tries only the runs it may advance. Waits count from the failed try, and they go on through a restart.
- A value cleanup gives the same result on every try. Its retries keep T3's schedule, but only a store cleanup can succeed on a later try.
- If saving a try would overfill the saved history, the try counts as failed. A run that was taking back its places pauses at `onEnd` instead.

## While it runs

- After a normal end the run shows as running, with the detail `Running onEnd.` or the time of its next try. It isn't ended yet. It keeps the place of its workflow's `concurrency`, and any pool it didn't leave, and it counts toward the 16 active runs.
- A parent waits for its child's cleanup before it reads how the child ended. A cancelled child has ended already, so its parent goes on while Globe retries the child's cleanup.
- A cancelled run gives back its places at once, as in T3.
- The `onEnd` record comes after the body's steps in the run's detail, and in its count of failed steps.

## Pause, resume and cancel

- A run that pauses at `onEnd` doesn't resume on `resumeAfter`. A person decides, as in T3.
- Resume repeats only the cleanup. It takes back the run's places first, then tries at once, and a failure starts a new series of three retries. The body doesn't run again.
- Cancelling a run during its cleanup, or while it is paused at `onEnd`, makes its outcome `cancelled`. The cleanup then follows the cancelled schedule from its first try.
- A signal or an answer to a run in its cleanup is refused as out of date.

## What stays in use

- A version can't be deleted while one of its runs hasn't ended, or while a cancelled run still owes a try. It can be deleted after the cleanup works or makes its last try.
- A cancelled run can't be removed from the history while it still owes a try.

## Saved runs

- The cleanup is saved as the run's `onEnd` record, beside its steps. A run in its cleanup is saved in the phase `ending`, with the way its body ended kept in the record.
- Opening the file checks each record against its run and its version. The kind of step must match the version's `onEnd`, the time of the next try must follow the last failure, and a record that owes a try needs its version. A file that fails any check is refused, and Globe leaves it unchanged.
- A Globe without `onEnd` refuses a history that holds a cleanup record, and leaves the file unchanged. A history with no cleanup record is saved as before.
