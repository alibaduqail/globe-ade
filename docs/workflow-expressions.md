# Workflow expressions and types

Globe compiles the expressions in a T3 workflow file into a fixed tree when you define the workflow. The tree reads the run's payload, constants and earlier results, and nothing else. It has no access to files, the network, the clock or random numbers. A named step can read its own start time with `Date.now()`. [workflow-compatibility.md](workflow-compatibility.md) covers the statements around expressions.

T3 Code runs workflow files with Node's type stripping, so a type never changes a value. Globe ignores types at run time too. When it compiles the file, it checks each type against the shape it already knows and refuses the definition when they can't match. At run time every operation still checks its values, so a method called on the wrong kind of value pauses the run.

## Functions

| Function | Result |
|---|---|
| `JSON.parse(text)`, `JSON.stringify(value, null, indent)` | A value, or its JSON text |
| `String(value)` | The text of a number, boolean, null or text |
| `Math.min`, `Math.max`, `Math.round`, `Math.floor`, `Math.ceil`, `Math.abs` | A number |
| `Object.keys(object)`, `Object.values(object)`, `Object.entries(object)` | An array of keys, values or `[key, value]` pairs |
| `Object.fromEntries(pairs)` | An object. A later pair replaces an earlier one with the same key. |

## Methods

- Text: `toUpperCase`, `toLowerCase`, `trim`, `trimStart`, `trimEnd`, `startsWith`, `endsWith`, `padStart`, `padEnd`, `repeat`, `replace`, `replaceAll`, `split`, `substring`, `charAt`
- Text and arrays: `includes`, `indexOf`, `lastIndexOf`, `slice`, `at`
- Arrays: `concat`, `join`, `toReversed`, `toSorted`, `map`, `flatMap`, `filter`, `find`, `findIndex`, `some`, `every`, `reduce`
- Numbers, booleans and text: `toString`

No method changes the value it is called on. Use `toSorted` and `toReversed` in place of `sort` and `reverse`.

## Functions you write

A callback is an arrow function. Its body is one expression, or a block that holds only `return` and one expression:

```ts
payload.findings.filter((finding) => finding.severity === "high");
payload.findings.filter((finding) => { return finding.severity === "high"; });
```

The same two forms work in `Effect.sync` and `Effect.try`, in the fallback of `Option.getOrElse`, and in a store update. Keep the returned value on the same line as `return`, as JavaScript would otherwise return `undefined`.

A callback can name its values, destructure them, and give each a type:

| Method | Values, in order |
|---|---|
| `map`, `flatMap`, `filter`, `find`, `findIndex`, `some`, `every` | The item and its index |
| `reduce` | The total so far, the item and its index. A first total follows the callback. |
| `toSorted` | Two items to compare |

`reduce` without a first total starts from the first item and pauses the run on an empty array. A callback that returns `undefined` to `map` or `reduce` pauses the run.

## Sorting

`toSorted` keeps items that compare equal in their original order. Without a compare function it sorts numbers, booleans, null and text by their text, in UTF-16 code units, as JavaScript does, so `[10, 9, 1].toSorted()` gives `[1, 10, 9]`. Pass a compare function to sort objects or arrays:

```ts
payload.findings.toSorted((a, b) => a.line - b.line);
```

The compare function must return a number. The compiler refuses one that returns a boolean. A compare function that contradicts itself still ends in one fixed order, and a restart finds the same order.

## Objects

An object can compute a key, as in `{ ...counts, [finding.severity]: 1 }`. The key is the text of the value, and an object or array as a key pauses the run.

`Object.keys`, `Object.values` and `Object.entries` list keys that are whole numbers first, in numeric order, as JavaScript does. The other keys follow in the order `toSorted()` gives text. T3 Code lists those keys in the order they were added, so a file that depends on that order can give a different result in Globe.

## Types

A type can go in these places:

```ts
payload.findings.map((finding: typeof Finding.Type, index: number) => `${index}: ${finding.file}`);
payload.findings.map((finding): string => finding.file);
payload.findings.reduce<Record<string, number>>((counts, f) => ({ ...counts, [f.severity]: (counts[f.severity] ?? 0) + 1 }), {});
JSON.parse(payload.body) as { id: string };
({ limit: 3 }) satisfies Record<string, number>;
payload.findings.find((f) => f.line === 3)!.file;
export const LIMITS: Record<string, number> = { lines: 5 }; // in a module
```

- A parameter's type must fit the values the callback receives. The body then reads the value as that type.
- A return type, and the type in `map<T>` or `reduce<T>`, must fit what the function returns. `reduce<T>` also types the total.
- `as` must name a type the value can have, such as a shape for the result of `JSON.parse`. `as unknown as T` works as in TypeScript.
- `satisfies` checks the value and keeps the type the compiler knew.
- `value!` says the value is present. Reading a field of an absent value still pauses the run.

These types are supported:

- `string`, `number`, `boolean`, `null`, `undefined`, `unknown`, `any` and `object`
- Literal types such as `"open"`, `3` and `true`, and unions written with `|`
- Arrays written as `T[]`, `readonly T[]`, `Array<T>` or `ReadonlyArray<T>`, and tuples, which read as arrays of their members
- Object types such as `{ id: string; note?: string }`, and `Record<string, T>`
- `typeof Name.Type` and `Schema.Schema.Type<typeof Name>` for a schema declared above the workflow, or for `Tick` and `WebhookRequest` taken from `T3`

## Not supported

- Blocks that hold anything besides one `return`, `function` expressions, `async` functions, optional parameters and default values
- `type` aliases, interfaces, intersections with `&`, generics other than `Array`, `ReadonlyArray` and `Record`, and types on a `const` other than an exported constant in a module
- `sort`, `reverse` and other methods that change an array, and functions of `Object` besides the four above

## Limits

- Each part of a type counts as one of the 1,024 expression terms in a workflow, and types nest at most 16 levels.
- `typeof Name.Type` copies the schema. The copy counts toward the same size limit as schemas built from other schemas.
- Each comparison in `toSorted` and each step of `reduce` counts toward the 8 MiB of work one expression can do. The total of a `reduce` is a value, so it can't exceed 64 KiB.
