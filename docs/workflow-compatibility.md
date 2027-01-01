# T3 workflow compatibility

Globe runs T3 Code workflow files written in TypeScript. It doesn't run them as JavaScript. Globe compiles a defined part of the language into named steps, saves each result, and rejects everything else when you define the workflow. The error names the line and column.

A compiled workflow can't read files, call the network, read the clock or reach a secret. Only agents act on your project, and they always run with approval required.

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
      yield* agent("fix", { brief: `Fix these TODO comments:\n${list}` });
    } else {
      yield* step("skipped", { returns: Schema.String }, Effect.succeed(list));
    }
    return { found: todos.length };
  }),
);
```

| Area | Supported |
|---|---|
| Steps | `step`, `step.try`, `agent`, `agent.try`, `ask`, `wait`, `sleep`, `invoke`, `title`, `tags`, `subject`, `stop`, `skip` |
| Triggers | `every`, `daily`. Create webhooks in Globe instead of in the file. |
| Control flow | `if`, `else if` and `else` with steps inside, early `return`, `for…of` over a literal, constant or payload array, `Effect.all` with an array or an object |
| Names | `const` for values, schemas and store entries, in the workflow body or above it. Object and array destructuring. |
| Operators | `+ - * / %`, `< <= > >=`, `=== !==`, `== null`, `!= null`, `&& \|\| ??`, `!`, `? :`, `?.`, template text, spread |
| Text methods | `toUpperCase`, `toLowerCase`, `trim`, `trimStart`, `trimEnd`, `startsWith`, `endsWith`, `includes`, `indexOf`, `lastIndexOf`, `slice`, `substring`, `at`, `charAt`, `split`, `replace`, `replaceAll`, `padStart`, `padEnd`, `repeat`, `toString`, `length` |
| Array methods | `map`, `flatMap`, `filter`, `find`, `findIndex`, `some`, `every`, `includes`, `indexOf`, `lastIndexOf`, `slice`, `at`, `concat`, `join`, `length` |
| Functions | `String`, `JSON.parse`, `JSON.stringify`, `Math.min`, `max`, `round`, `floor`, `ceil` and `abs` |
| `Option` | `isSome`, `isNone`, `getOrNull`, `getOrUndefined`, `getOrElse` |
| Effects in a step | `Effect.succeed(value)`, `Effect.sync(() => value)`, `Effect.try(() => value)`, `Effect.void`, and one use of a store entry |
| Schemas | `String`, `NonEmptyString`, `Number`, `Finite`, `Int`, `Boolean`, `Null`, `Void`, `Unknown`, `Any`, `Json`, `Struct`, `optional`, `optionalKey`, `Array`, `NonEmptyArray`, `Record`, `NullOr`, `Union`, `Literal`, `Literals`, `T3.Tick`, `T3.WebhookRequest` |
| Imports | Constants from `.ts` files inside the workflow's folder |

Use a store entry as the whole effect of a step:

```ts
const runs = T3.store.entry("demo/runs", Schema.Number);

const before = yield* step("read", { returns: Schema.Number }, runs.get.pipe(Effect.map(Option.getOrElse(() => 0))));
yield* step("save", { returns: Schema.Void }, runs.set(before + 1));
```

`runs.delete` removes the key. A run that an agent started uses the store of its own conversation.

## Where Globe differs from T3 Code

- **`Effect.all` runs one step at a time**, in the order you wrote them. Globe accepts `concurrency` for steps, agents and child workflows, and the results are the same. It rejects `concurrency` above 1 when the group has an `ask`, `wait` or `sleep`, because their time limits would start at different moments.
- **Step names are unique in the whole file**, including between an `if` and its `else`.
- **Loops over earlier results can't contain steps.** Globe plans the steps of a loop before the run starts. Use `map` or `filter` to work on an agent's results.
- **A loop over the payload that starts agents or child workflows** has a fixed path, because you approve the number of calls first. Such a workflow can't contain `ask`, `wait`, an `if` block or an early exit, and its calls can't use a `const` computed in the body.
- **`agent.try` returns a failure only when the agent certainly ended or never started.** If Globe can't confirm delivery, the run pauses so that it never sends the prompt twice. Stopping the agent by hand counts as a failure, and the workflow continues. Cancel the run to end all of it.
- **An agent replies with its data as its last message.** Describe the JSON in the `brief`. Globe checks it once and doesn't ask for a correction.
- **Undefined values**: a missing value in text or arithmetic pauses the run. T3 Code would write `undefined` or compute `NaN`. Use `??` to give it a fallback.
- **`JSON.stringify`** can order the keys of an object differently.
- **Comparing two objects or arrays** pauses the run.

## Not supported

- `onEnd`, `concurrency` and `resumeAfter` options, `within` pools, and `retry` on a step
- `let`, assignment, `while`, `switch`, `try`, functions with a block body, your own helper functions, regular expressions, `sort`, `reduce`, `Object.keys` and dates
- `Effect.gen`, `Effect.promise`, `Effect.tryPromise`, `.pipe` outside a store read, `Duration` and `Schedule`
- Node modules, commands, `fetch`, and any other access to the computer
- `thread`, `quiet`, `environment` and `issue` on an agent, model options, and every `runtimeMode` except `approval-required`
- `issues`, `pullRequests`, `signal`, `signalAll`, `start`, `runs`, `cancel`, and `update`, `entries` and `transaction` on the store
- `webhook` triggers, more than one workflow in a file, and passing a workflow value to `invoke`. Name a registered child with `{ name, version }`.
- Type annotations other than `as const`
- Importing a schema or a store entry from another file

## Limits

| Limit | Value |
|---|---|
| Source with its modules and expanded loops | 64 KiB |
| Statements, including those a loop repeats and each `if`, `else` or computed `const` | 32 |
| Expression terms | 1,024 |
| Nesting of expressions, schemas, blocks and values | 16 levels |
| One value or text | 64 KiB |
| Data one expression can process, counting every value in between | 8 MiB |
| Child workflows | 4 |

An expression that exceeds its budget pauses the run. Nothing is retried on its own.
