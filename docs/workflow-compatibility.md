# T3 workflow compatibility

Globe runs T3 Code workflow files written in TypeScript. It doesn't run them as JavaScript. Globe compiles a defined part of the language into named steps, saves each result, and rejects everything else when you define the workflow. The error names the line and column.

A compiled workflow can't read files, call the network or reach a secret. Only agents act on your project, and they always run with approval required. Write one workflow per file. Globe accepts both a direct definition and `export default [workflow(…)]`.

## What you can write

```ts
const { workflow, agent, step, ask, stop } = T3;

const Todo = Schema.Struct({ file: Schema.String, line: Schema.Int });

workflow(
  "todo-sweep",
  { version: 1, payload: Schema.Struct({ area: Schema.String }) },
  Effect.fn(function* (payload) {
    const audit = yield* agent("audit", {
      brief: `List the TODO comments in ${payload.area.trim()}. Reply with JSON shaped {"todos":[{"file":"","line":0}]} and nothing else.`,
      returns: Schema.Struct({ todos: Schema.Array(Todo) }),
    });
    const { todos } = audit.value;
    if (todos.length === 0) return yield* stop("nothing to do");

    const list = todos.map(({ file, line }) => `- ${file}:${line}`).join("\n");
    const answer = yield* ask("approve", { title: `Fix ${todos.length} TODOs?`, choices: ["Fix", "Skip"] });
    if (Option.getOrNull(answer)?.choice === "Fix") {
      yield* agent("fix", { thread: audit.thread, brief: `Fix these TODO comments:\n${list}` });
    } else {
      yield* step("skipped", { returns: Schema.String }, Effect.succeed(list));
    }
    return { found: todos.length };
  }),
);
```

| Area | Supported |
|---|---|
| Steps | `step`, `step.try`, `agent`, `agent.try`, `ask`, `wait`, `sleep`, `invoke`, `within`, `title`, `tags`, `subject`, `stop`, `skip` |
| Limits | `concurrency` on the workflow, `within(pool, { limit }, …)` around one step, an `Effect.all`, another `within` or an `Effect.gen` |
| Recovery | `retry` on a step, with optional `Schedule.spaced` or `Schedule.exponential` delays. Explicit `resumeAfter` on the workflow for failed calculations and store operations. |
| Triggers | `every`, `daily`, `webhook` with an optional delivery key, [`issues.opened` and `pullRequests.opened`](workflow-issue-triggers.md) |
| Cleanup | One [`onEnd` effect](workflow-cleanup.md) that computes a value or updates a store entry |
| Control flow | `if`, `else if` and `else` with steps inside, early `return`, `return yield* step(...)`, `for…of` over a literal, constant or payload array, `Effect.all` with an array or an object |
| Names | `const` for values, schemas and store entries, in the workflow body or above it. Object and array destructuring. |
| Operators | `+ - * / %`, `< <= > >=`, `=== !==`, `== null`, `!= null`, `&& \|\| ??`, `!`, `? :`, `?.`, template text, spread |
| Text methods | `toUpperCase`, `toLowerCase`, `trim`, `trimStart`, `trimEnd`, `startsWith`, `endsWith`, `includes`, `indexOf`, `lastIndexOf`, `slice`, `substring`, `at`, `charAt`, `split`, `replace`, `replaceAll`, `padStart`, `padEnd`, `repeat`, `toString`, `length` |
| Array methods | `map`, `flatMap`, `filter`, `find`, `findIndex`, `some`, `every`, `includes`, `indexOf`, `lastIndexOf`, `slice`, `at`, `concat`, `join`, `reduce`, `toSorted`, `toReversed`, `length` |
| Functions | `String`, `JSON.parse`, `JSON.stringify`, `Math.min`, `max`, `round`, `floor`, `ceil`, `abs`, `Object.keys`, `values`, `entries` and `fromEntries` |
| `Option` | `isSome`, `isNone`, `getOrNull`, `getOrUndefined`, `getOrElse` |
| Effects in a step | `Effect.succeed(value)`, `Effect.sync(() => value)`, `Effect.try(() => value)`, `Effect.void`, and one use of a store entry |
| Schemas | `String`, `NonEmptyString`, `Number`, `Finite`, `Int`, `Boolean`, `Null`, `Void`, `Unknown`, `Any`, `Json`, `Struct`, `optional`, `optionalKey`, `Array`, `NonEmptyArray`, `Record`, `NullOr`, `Union`, `Literal`, `Literals`, `T3.Tick`, `T3.WebhookRequest` |
| Imports | Constants from `.ts` files inside the workflow's folder |

Use a store entry as the whole effect of a step:

```ts
const runs = T3.store.entry("demo/runs", Schema.Number);

const count = yield* step("increment", { returns: Schema.Number },
  runs.update((current) => Option.getOrElse(current, () => 0) + 1)
    .pipe(Effect.map(Option.getOrElse(() => 0))));
```

`runs.update` reads and writes the key in one operation. Two runs incrementing the same counter each see a distinct result. The callback receives an `Option`. Return `undefined` to delete the key. Use `.pipe(Effect.map(Option.getOrNull))` or a fallback to read the result. Without the pipe, declare `Schema.Void`. A failed schema check leaves the stored value unchanged.

Use `runs.get.pipe(Effect.map(Option.getOrNull))` to read, `runs.set(1)` to write and `runs.delete` to remove the key. A run that an agent started uses the store of its own conversation.

To record a time once, read it inside a named step.

```ts
const started = yield* step("read-time", { returns: Schema.Number }, Effect.sync(() => Date.now()));
```

`Date.now()` gives the start of that step attempt in milliseconds since the Unix epoch. A later wait or restart keeps the recorded value. Use `Effect.sync` or `Effect.try` inside `step` or `step.try`. Reading the clock in the workflow body or in `Effect.succeed` fails validation.

## Receive one run per webhook delivery

Use `payload: T3.WebhookRequest` and a trigger such as `triggers: [T3.webhook("deploys", { key: (r) => r.headers["x-delivery-id"] })]`. Declaring the trigger creates no listener. Register the declared name with `globe workflow hook create NAME deploys --project PATH`. Keep its secret URL private.

When that sender retries a delivery, the same ID returns the same saved run even after a restart or a change in the body. Removing the run also removes its delivery record. A missing or empty header falls back to the standard delivery headers. With no ID at all, each delivery starts a new run.

The key can read one lower-case header. Globe accepts `x-github-delivery`, `x-gitea-delivery`, `x-gitlab-event-uuid`, `linear-delivery`, `webhook-id` and `idempotency-key`. A definition can also select `x-delivery-id`, `x-request-id`, `x-event-id`, `x-event-uuid`, `x-webhook-id`, `x-webhook-delivery`, `x-webhook-delivery-id` or `x-idempotency-key`. Only the selected extra header reaches that run. Put a delivery identifier in this header and keep credentials out of it.

## Retry a failed step

```ts
const slots = T3.store.entry("slots", Schema.Number);
const count = yield* step("read", {
  returns: Schema.Number,
  retry: { times: 3, schedule: Schedule.exponential("2 seconds") },
}, slots.get.pipe(Effect.map(Option.getOrNull)));
```

Here the read fails until the key holds a number. Globe tries again after 2, 4 and 8 seconds. Use `Schedule.spaced("2 seconds")` for equal delays. Without a schedule, the next attempt is eligible at the next poll. A retry keeps its place in any enclosing pool, and its deadline survives a restart. `step.try` returns a failure only once the attempts run out.

A failed `step` pauses after its last attempt. The workflow option `resumeAfter: ["5 minutes", "20 minutes"]` resumes it after the first and second pause in that run. A resume reacquires pool places and starts a fresh series of attempts at the failed step. An owner can also resume immediately. Globe requires explicit delays for automatic resumption. A failed or unconfirmed agent turn always needs a person to decide what happens next.

Use up to eight retries and eight resume delays. Write positive whole seconds, minutes, hours or days. Disabling automation suspends retries and resumes. Cancelling a run stops them permanently.

## Continue an agent's thread

`thread: audit.thread` sends the next brief to the same thread as the earlier `audit` agent of this run. Its reply becomes the step's value, as with a new agent.

- Only the result of an earlier `agent` call in the same run can name a thread. A payload, a constant, a store value or `agent.try` can't.
- The thread keeps its project, model, title, workspace and modes, so those options are refused beside `thread`.
- Before it sends, Globe checks that the thread is still open, is in the same project, holds the receipt of the earlier step, runs with approval required and uses the provider that answered that step. If not, nothing is sent and the step fails. `agent.try` returns that failure. A plain `agent` pauses the run, and Resume checks again.
- A continued thread that is busy with a reply of yours fails the same way.
- If Globe can't confirm delivery, the run pauses and Resume only reads the original receipt, as for a new agent.

## Limit how many runs work at once

```ts
const { workflow, within, agent, step } = T3;

workflow(
  "release",
  { version: 1, payload: Schema.Struct({ branch: Schema.String }), concurrency: 4 },
  Effect.fn(function* (payload) {
    const built = yield* within("builders", { limit: 2 }, agent("build", { brief: `Build ${payload.branch}.` }));
    yield* within("deploy", { limit: 1 }, Effect.gen(function* () {
      yield* agent("deploy", { brief: `Deploy this build:\n${built.value}` });
      yield* step("deployed", { returns: Schema.String }, Effect.succeed(payload.branch));
    }));
  }),
);
```

`concurrency` limits the runs of one workflow, all its versions together. `within` limits a part of it, and `limit: 1` is a lock. Every run in Globe shares the pools, including runs that an agent started and runs in other projects. `concurrency` uses the pool that has the workflow's name.

- A run that finds its pool full waits with the detail `Queued for builders.` Runs go in by the order in which they asked, and that order survives a restart. You can cancel a queued run, but a signal can't let it in.
- A run gives its place back when the `within` ends, and gives all its places back when the run ends, is cancelled or pauses.
- A resumed run goes ahead of the queue. It takes back all its places at once, and holds none until every one is free.
- If Globe can't confirm what an agent did, the paused run keeps its places, because the agent may still be working. Resume or cancel the run to let the next one in.
- When runs ask for different limits on one pool, the smallest limit among those inside counts. Nobody passes the first run in line.

In the `Effect.gen` of a `within`, `return` gives the `within` its value and must be the last statement. `return yield* stop(...)` can be anywhere and ends the run.

## Clean up when a run ends

```ts
const machines = T3.store.entry("machines", Schema.Array(Schema.String));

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

`onEnd` runs once when a run completes, stops, is skipped or is cancelled, and never when it pauses. It reads the payload and `end.id`, `end.outcome` and `end.reason`, but no name from the body. [Workflow cleanup](workflow-cleanup.md) says how Globe saves, retries and resumes it.

## Where Globe differs from T3 Code

- **[`Effect.all` can run agents in parallel](workflow-parallel.md).** Request a concurrency above one on a group of single agents and calculations with at least two agents. Each agent must use a different thread. Globe limits active workflow agents to four per host and returns results in source order. Older schedules and external triggers keep running each step in order. Concurrent groups with `ask`, `wait` or `sleep` are rejected.
- **Pools have a fixed order.** Globe refuses a definition when two saved workflows could wait for each other forever, for example if one enters `a` inside `b` and another enters `b` inside `a`. The same goes for a child that needs a pool its parent holds. Older saved versions count too. The name and limit of a pool must be written out or come from a constant.
- **Steps of one run never hold two places in the same pool.** Members of an `Effect.all` that take a place with `within` run in order.
- **Only you, a schedule, a webhook or an agent's approved request can start a workflow that uses pools or automatic retries.** An outside tool with workflow access to the project can't.
- **While a project is shared without the desktop app**, only the runs of its own triggers go on. Other waiting runs are passed over until Globe opens, and a place that another run holds stays taken.
- **Step names are unique in the whole file**, including between an `if` and its `else`.
- **Loops over earlier results can't contain steps.** Globe plans the steps of a loop before the run starts. Use `map` or `filter` to work on an agent's results.
- **A loop over the payload that starts agents or child workflows** has a fixed path, because you approve the number of calls first. Such a workflow can't contain `ask`, `wait`, an `if` block or an early exit, and its calls can't use a `const` computed in the body.
- **`agent.try` returns a failure only when the agent certainly ended or never started.** If Globe can't confirm delivery, the run pauses so that it never sends the prompt twice. Stopping the agent by hand counts as a failure, and the workflow continues. Cancel the run to end all of it.
- **An agent replies with its data as its last message.** Describe the JSON in the `brief`. Globe checks it once and doesn't ask for a correction.
- **Undefined values**: a missing value in text or arithmetic pauses the run. T3 Code would write `undefined` or compute `NaN`. Use `??` to give it a fallback.
- **`JSON.stringify`** can order the keys of an object differently.
- **Comparing two objects or arrays** pauses the run.
- **`onEnd` is one store access or one computed value.** Globe has no commands or network calls to clean up after, so a try and its store write are saved together or not at all. T3 Code runs any effect there and can run it more than once.

## Not supported

- Custom retry schedules, and an `onEnd` with more than one effect, a block body or step services other than the store
- `let`, assignment, `while`, `switch`, `try`, callbacks with more than a single return statement, custom helpers, regular expressions, mutating `sort` and `reverse`, and date operations beyond the step timestamp
- `Effect.gen` outside `within`, `Effect.promise`, `Effect.tryPromise`, `.pipe` outside a store read or update, `Duration` and `Schedule` outside retries
- Node modules, commands, `fetch`, and any other access to the computer
- `quiet`, `environment` and `issue` on an agent, `thread` from anything but an earlier `agent` result of the same run, model options, and every `runtimeMode` except `approval-required`
- Tracker actions other than the two opening triggers, `signal`, `signalAll`, `start`, `runs`, `cancel`, and `entries` and `transaction` on the store
- Mixing schedules and webhook triggers, exporting multiple workflows from a file, and passing a workflow value to `invoke`. Name a registered child with `{ name, version }`.
- Type aliases, interfaces and type annotations on local `const` declarations. See [workflow expressions and types](workflow-expressions.md) for supported callbacks, arrays, objects and annotations.
- Importing a schema or a store entry from another file

## Limits

| Limit | Value |
|---|---|
| Source with its modules and expanded loops | 64 KiB |
| Statements, including those a loop repeats and each `if`, `else` or computed `const`. A `within` counts as two and `concurrency` as one. | 32 |
| Expression terms | 1,024 |
| Nesting of expressions, schemas, blocks and values | 16 levels |
| One value or text | 64 KiB |
| Data one expression can process, counting every value in between | 8 MiB |
| Child workflows | 4 |
| Runs that haven't ended, including paused and queued ones | 16 |
| Name of a pool | 128 bytes |

An expression that exceeds its budget pauses the run. Nothing is retried on its own.
