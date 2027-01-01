//! TypeScript in T3 workflows beyond plain expressions: typed callbacks,
//! function blocks that only return, reduce, sorted and reversed copies,
//! computed keys, type assertions and the Object functions. Every definition
//! goes through the real compiler and step machine, and every run is saved
//! and checked as a restart would.
use super::*;
use serde_json::json;

const HEAD: &str = "const { workflow, step, title } = T3;
const Finding = Schema.Struct({ file: Schema.String, line: Schema.Int, severity: Schema.Literals(['low', 'high']) });";

const REPORT: &str = "Schema.Struct({
    repo: Schema.String,
    owners: Schema.Record(Schema.String, Schema.String),
    findings: Schema.Array(Finding)
})";

fn workflow(payload: &str, body: &str) -> String {
    format!(
        "{HEAD}\nworkflow('demo', {{ version: 1, payload: {payload} }}, Effect.fn(function* (payload) {{ {body} }}));"
    )
}

fn report() -> Value {
    json!({
        "repo": "globe",
        "owners": {"src": "ali", "docs": "sam", "10": "ten", "2": "two"},
        "findings": [
            {"file": "src/b.rs", "line": 9, "severity": "high"},
            {"file": "src/a.rs", "line": 3, "severity": "low"},
            {"file": "docs/c.md", "line": 9, "severity": "low"},
            {"file": "src/d.rs", "line": 1, "severity": "high"}
        ]
    })
}

fn start(def: &Definition, input: Value) -> Entry {
    let entry = Entry::new(
        &Book::empty(),
        def,
        StartScope::Project(None),
        None,
        None,
        input,
        Timestamp::now(),
    )
    .unwrap();
    let saved: Entry = serde_json::from_str(&serde_json::to_string(&entry).unwrap()).unwrap();
    assert!(
        saved.valid_outputs(entry.expanded.as_deref().unwrap_or(def)),
        "{saved:#?}"
    );
    saved
}

fn begin(source: &str, input: Value) -> Entry {
    let def = Definition::parse(source).unwrap_or_else(|e| panic!("{e}\n{source}"));
    // A restart compiles the saved source again and must find the same steps.
    assert_eq!(Definition::parse(source).unwrap(), def);
    start(&def, input)
}

#[track_caller]
fn evaluates(expression: &str, expected: Value) {
    let run = begin(
        &workflow(REPORT, &format!("return {expression};")),
        report(),
    );
    assert_eq!(
        run.phase.status(),
        Status::Completed,
        "{expression} {run:?}"
    );
    assert_eq!(
        run.summary(true).result.unwrap_or_default(),
        expected,
        "{expression}"
    );
}

#[track_caller]
fn pauses(expression: &str, reason: &str) {
    let source = workflow(REPORT, &format!("return {expression};"));
    let run = begin(&source, report()).summary(true);
    assert_eq!(run.status, Status::Paused, "{expression} {run:?}");
    let detail = run.detail.unwrap_or_default();
    assert!(detail.contains(reason), "{expression}: {detail}");
}

#[track_caller]
fn rejects(body: &str, reason: &str) {
    let error = Definition::parse(&workflow(REPORT, body)).unwrap_err();
    assert!(
        error.contains("column") && error.contains(reason),
        "{body}: {error}"
    );
}

#[test]
fn typed_callbacks_and_function_blocks_follow_typescript() {
    for (expression, expected) in [
        (
            "payload.findings.map((f: { file: string; line: number }) => f.file)",
            json!(["src/b.rs", "src/a.rs", "docs/c.md", "src/d.rs"]),
        ),
        (
            "payload.findings.map(({ file, line }: typeof Finding.Type, i: number) => `${i}:${file}:${line}`)",
            json!([
                "0:src/b.rs:9",
                "1:src/a.rs:3",
                "2:docs/c.md:9",
                "3:src/d.rs:1"
            ]),
        ),
        (
            "payload.findings.filter((f): boolean => { return f.severity === 'high'; }).map((f) => f.line)",
            json!([9, 1]),
        ),
        (
            "payload.findings.map<string>((f) => f.severity)",
            json!(["high", "low", "low", "high"]),
        ),
        (
            "payload.findings.find((f: Schema.Schema.Type<typeof Finding>) => f.line === 3)!.file",
            json!("src/a.rs"),
        ),
        (
            "payload.findings.some((f: { severity: 'low' | 'high' }) => { return f.severity === 'low' })",
            json!(true),
        ),
        (
            "payload.findings.map((f): readonly string[] => [f.file, f.severity]).at(-1)",
            json!(["src/d.rs", "high"]),
        ),
        (
            "payload.findings.map((f): { at: string } => ({ at: `${f.file}#L${f.line}` }))[0].at",
            json!("src/b.rs#L9"),
        ),
    ] {
        evaluates(expression, expected);
    }
}

#[test]
fn reduce_folds_in_order_with_or_without_a_first_total() {
    for (expression, expected) in [
        (
            "payload.findings.reduce((total, f) => total + f.line, 0)",
            json!(22),
        ),
        (
            "payload.findings.map((f) => f.line).reduce((a: number, b) => Math.max(a, b))",
            json!(9),
        ),
        (
            "['a', 'b', 'c'].reduce((text, letter, i) => text + i + letter, '')",
            json!("0a1b2c"),
        ),
        (
            "['a', 'b', 'c'].reduce((text, letter, i) => text + i + letter)",
            json!("a1b2c"),
        ),
        (
            "payload.findings.reduce<Record<string, number>>((counts, f) => ({ ...counts, [f.severity]: (counts[f.severity] ?? 0) + 1 }), {})",
            json!({"high": 2, "low": 2}),
        ),
        (
            "payload.findings.reduce((longest: string, f) => f.file.length > longest.length ? f.file : longest, '')",
            json!("docs/c.md"),
        ),
        (
            "payload.findings.reduce((seen: string[], f) => seen.includes(f.severity) ? seen : [...seen, f.severity], [])",
            json!(["high", "low"]),
        ),
    ] {
        evaluates(expression, expected);
    }
}

#[test]
fn sorted_copies_are_stable_and_leave_the_array_alone() {
    for (expression, expected) in [
        (
            "payload.findings.toSorted((a, b) => a.line - b.line).map((f) => f.file)",
            json!(["src/d.rs", "src/a.rs", "src/b.rs", "docs/c.md"]),
        ),
        (
            "payload.findings.toSorted((a, b) => b.line - a.line).map((f) => f.file)",
            json!(["src/b.rs", "docs/c.md", "src/a.rs", "src/d.rs"]),
        ),
        (
            "payload.findings.toSorted((a, b) => a.file < b.file ? -1 : a.file > b.file ? 1 : 0).map((f) => f.file)",
            json!(["docs/c.md", "src/a.rs", "src/b.rs", "src/d.rs"]),
        ),
        ("[10, 9, 1, 100].toSorted()", json!([1, 10, 100, 9])),
        (
            "['b', 'a', 'B', '🌍', '\\uffff'].toSorted()",
            json!(["B", "a", "b", "🌍", "\u{ffff}"]),
        ),
        (
            "[true, null, 'm', 2].toSorted()",
            json!([2, "m", null, true]),
        ),
        (
            "[payload.findings.toReversed()[0].file, payload.findings[0].file]",
            json!(["src/d.rs", "src/b.rs"]),
        ),
        (
            "[3, 1, 2].toSorted((a, b) => a - b).toReversed()",
            json!([3, 2, 1]),
        ),
        // A compare function that contradicts itself still ends in one fixed
        // order, which a restart finds again.
        (
            "[3, 1, 2, 5, 4].toSorted((a, b) => 1)",
            json!([4, 5, 2, 1, 3]),
        ),
    ] {
        evaluates(expression, expected);
    }
}

#[test]
fn object_functions_list_keys_in_a_fixed_order() {
    for (expression, expected) in [
        // Whole-number keys come first, as in JavaScript. Globe sorts the
        // other keys, where T3 Code keeps the order in which they arrived.
        (
            "Object.keys(payload.owners)",
            json!(["2", "10", "docs", "src"]),
        ),
        (
            "Object.values(payload.owners).join(',')",
            json!("two,ten,sam,ali"),
        ),
        (
            "Object.entries(payload.owners).map(([path, owner]: [string, string]) => `${owner}@${path}`)",
            json!(["two@2", "ten@10", "sam@docs", "ali@src"]),
        ),
        (
            "Object.fromEntries(Object.entries(payload.owners).filter(([path]) => !path.startsWith('1')))",
            json!({"2": "two", "docs": "sam", "src": "ali"}),
        ),
        (
            "Object.fromEntries(payload.findings.map((f) => [f.severity, f.line]))",
            json!({"high": 1, "low": 9}),
        ),
        (
            "{ [payload.repo]: payload.findings.length, [1 + 1]: true }",
            json!({"globe": 4, "2": true}),
        ),
        ("Object.keys(payload.findings[0]).length", json!(3)),
    ] {
        evaluates(expression, expected);
    }
}

#[test]
fn type_assertions_change_no_value() {
    for (expression, expected) in [
        (
            r#"(JSON.parse('[{"n":2},{"n":1}]') as { n: number }[]).toSorted((a, b) => a.n - b.n).map((x) => x.n)"#,
            json!([1, 2]),
        ),
        (
            "(payload.repo as unknown as string).toUpperCase()",
            json!("GLOBE"),
        ),
        (
            "({ limit: 3 } satisfies Record<string, number>).limit",
            json!(3),
        ),
        (
            "payload.findings.map((f) => f.line) as readonly number[]",
            json!([9, 3, 9, 1]),
        ),
        (
            "payload.findings.find((f) => f.line > 5)!.severity",
            json!("high"),
        ),
        (
            "(JSON.parse('null') as string | null) ?? 'none'",
            json!("none"),
        ),
    ] {
        evaluates(expression, expected);
    }
}

#[test]
fn function_blocks_work_in_steps() {
    let source = workflow(
        REPORT,
        "const high = yield* step('high', { returns: Schema.Array(Finding) }, Effect.sync((): Array<typeof Finding.Type> => {
             return payload.findings.filter((f) => f.severity === 'high');
         }));
         const lines = yield* step('lines', { returns: Schema.Number }, Effect.try(() => { return high.reduce((sum, f) => sum + f.line, 0); }));
         return { files: high.map((f) => f.file), lines };",
    );
    let run = begin(&source, report());
    assert_eq!(
        run.summary(true).result,
        Some(json!({"files": ["src/b.rs", "src/d.rs"], "lines": 10}))
    );
}

const TRIAGE: &str = r#"const { workflow, step, title } = T3;
const Finding = Schema.Struct({ file: Schema.String, line: Schema.Int, severity: Schema.Literals(["low", "high"]) });
const rank = { high: 0, low: 1 } as const;

export default workflow(
  "triage",
  {
    version: 1,
    payload: Schema.Struct({ repo: Schema.String, findings: Schema.Array(Finding) }),
    returns: Schema.Struct({ first: Schema.String, files: Schema.Array(Schema.String) }),
  },
  Effect.fn(function* (payload) {
    const counts = payload.findings.reduce<Record<string, number>>(
      (total, f) => ({ ...total, [f.severity]: (total[f.severity] ?? 0) + 1 }),
      {},
    );
    yield* title(`${payload.repo}: ${Object.entries(counts).map(([level, n]) => `${n} ${level}`).join(", ")}`);
    if ((counts.high ?? 0) === 0) {
      return yield* T3.skip("nothing urgent");
    }
    const files = yield* step("order", { returns: Schema.Array(Schema.String) }, Effect.sync((): string[] => {
      return payload.findings
        .toSorted((a: typeof Finding.Type, b: typeof Finding.Type) => rank[a.severity] - rank[b.severity] || a.line - b.line)
        .map(({ file, line }) => `${file}:${line}`);
    }));
    return { first: files[0]!, files };
  }),
);"#;

#[test]
fn a_typed_triage_workflow_takes_the_same_path_after_a_restart() {
    let mut input = report();
    input.as_object_mut().unwrap().remove("owners");
    let run = begin(TRIAGE, input.clone());
    assert_eq!(run.title, "globe: 2 high, 2 low");
    let files = ["src/d.rs:1", "src/b.rs:9", "src/a.rs:3", "docs/c.md:9"];
    assert_eq!(
        run.summary(true).result,
        Some(json!({"first": files[0], "files": files}))
    );
    let steps: Vec<_> = run.detail().steps.into_iter().map(|s| s.name).collect();
    assert_eq!(steps, ["order"]);

    input["findings"] = json!([{"file": "a.rs", "line": 1, "severity": "low"}]);
    let run = begin(TRIAGE, input);
    assert_eq!(run.title, "globe: 1 low");
    let run = run.summary(true);
    assert_eq!(run.status, Status::Skipped);
    assert!(run.detail.unwrap_or_default().contains("nothing urgent"));
}

#[test]
fn typescript_outside_the_subset_still_fails_to_compile() {
    for (body, reason) in [
        (
            "return payload.findings.map((f) => { const g = f; return g; });",
            "function block",
        ),
        ("return payload.findings.map((f) => {});", "function block"),
        (
            "return payload.findings.map((f) => { file: f.file });",
            "function block",
        ),
        (
            "return payload.findings.map((f) => { return\n f.file; });",
            "same line as return",
        ),
        ("return payload.findings.map((f)\n => f.file);", "same line"),
        (
            "return payload.findings.map((f: number) => f);",
            "does not match the values",
        ),
        (
            "return payload.findings.map((f: { missing: string }) => f.missing);",
            "does not match the values",
        ),
        (
            "return payload.findings.map((f): number => f.file);",
            "does not match its type",
        ),
        (
            "return payload.findings.map<number>((f) => f.file);",
            "does not match its type",
        ),
        (
            "return payload.findings.reduce<string>((text, f) => text + f.file, 0);",
            "does not match its type",
        ),
        (
            "return payload.findings.map((f: Finding) => f.file);",
            "Unsupported type Finding",
        ),
        (
            "return payload.findings.map((f: typeof payload.Type) => f.file);",
            "not a schema",
        ),
        (
            "return payload.findings.map((f: { file: string } & { line: number }) => f.file);",
            "intersection",
        ),
        (
            "return payload.findings.map((f: (x: string) => string) => f);",
            "Unsupported type x",
        ),
        (
            "return payload.findings.map((f: Array<string, number>) => f);",
            "Expected >",
        ),
        (
            "return payload.findings.map((f: Record<number, string>) => f);",
            "Expected string",
        ),
        (
            "return payload.findings.map((f: { a: string; a: number }) => f);",
            "Duplicate field a",
        ),
        (
            "return payload.findings.map((f, i, all) => f);",
            "at most 2 parameters",
        ),
        (
            "return payload.findings.reduce((a, f, i, all) => a, 0);",
            "at most 3 parameters",
        ),
        (
            "return payload.findings.toSorted((a, b, c) => 0);",
            "at most 2 parameters",
        ),
        (
            "return payload.findings.sort((a, b) => a.line - b.line);",
            "toSorted",
        ),
        ("return payload.findings.reverse();", "toReversed"),
        (
            "return payload.findings.toSorted();",
            "compare function to sort objects",
        ),
        (
            "return payload.findings.toSorted((a, b) => a.line > b.line);",
            "returns a number",
        ),
        (
            "return payload.findings.filter<string>((f) => true);",
            "Unknown field findings.filter on payload",
        ),
        ("return payload.repo as number;", "Assert only"),
        (
            "return { limit: 'x' } satisfies Record<string, number>;",
            "does not satisfy",
        ),
        ("return Object.keys(payload.repo);", "need an object"),
        (
            "return Object.fromEntries(payload.owners);",
            "[key, value] pairs",
        ),
        (
            "return Object.assign({}, payload.owners);",
            "Unsupported function Object.assign",
        ),
        (
            "return payload.findings.map(function (f) { return f; });",
            "reserved",
        ),
        (
            "return payload.findings.map(async (f) => f);",
            "Expected =>",
        ),
        ("return payload.findings.map((f = 1) => f);", "Expected )"),
        (
            "return payload.findings.map((f?: number) => f);",
            "Expected )",
        ),
        // A declaration in the body can't take a type yet.
        ("const count: number = 1; return count;", "Expected ="),
    ] {
        rejects(body, reason);
    }
}

#[test]
fn values_that_types_cannot_see_still_pause_the_run() {
    for (expression, reason) in [
        ("[].reduce((a, b) => a)", "first total"),
        (
            "payload.findings.reduce((a, f) => a.missing, {})",
            "returned undefined",
        ),
        (
            "(JSON.parse('[2, 1]') as number[]).toSorted((a, b) => JSON.parse('true'))",
            "must return a number",
        ),
        ("JSON.parse('[{}, {}]').toSorted()", "compare function"),
        ("Object.keys(JSON.parse('[1]'))", "need an object"),
        ("Object.fromEntries([['a']])", "[key, value] pairs"),
        ("{ [JSON.parse('{}')]: 1 }", "scalar"),
        ("payload.findings.find((f) => f.line === 7)!.file", "Use ?."),
        (
            "(JSON.parse('[1]') as string[]).map((s) => s.toUpperCase())",
            "not available",
        ),
    ] {
        pauses(expression, reason);
    }
}

#[test]
fn reduce_sorting_and_object_functions_stay_inside_the_budgets() {
    let numbers = json!(vec![1; 2000]);
    for body in [
        "return payload.reduce((total, a) => total + payload.filter((b) => b === a).length, 0);",
        "return payload.toSorted((a, b) => payload.indexOf(a) - payload.indexOf(b));",
    ] {
        let source = workflow("Schema.Array(Schema.Number)", body);
        let run = begin(&source, numbers.clone()).summary(true);
        assert_eq!(run.status, Status::Paused, "{body}");
        let detail = run.detail.unwrap_or_default();
        assert!(detail.contains("too much work"), "{body}: {detail}");
    }
    // Each step of a reduce is a value, so a growing total meets the limit
    // of one value before the work budget runs out.
    let source = workflow(
        "Schema.Array(Schema.Number)",
        "return payload.reduce((all: number[], n) => all.concat(payload), []);",
    );
    let run = begin(&source, numbers).summary(true);
    assert_eq!(run.status, Status::Paused);
    assert!(run.detail.unwrap_or_default().contains("64 KiB"));

    let owners: serde_json::Map<String, Value> =
        (0..2000).map(|i| (format!("k{i}"), json!(i))).collect();
    let source = workflow(
        "Schema.Record(Schema.String, Schema.Number)",
        "return Object.keys(payload).map((k) => Object.values(payload).length);",
    );
    let run = begin(&source, Value::Object(owners)).summary(true);
    assert_eq!(run.status, Status::Paused);
    assert!(run.detail.unwrap_or_default().contains("too much work"));
}

#[test]
fn types_count_against_the_compile_limits() {
    let union = vec!["'a'"; 1100].join(" | ");
    let error = Definition::parse(&workflow(
        REPORT,
        &format!("return payload.findings.map((f): {union} => 'a');"),
    ))
    .unwrap_err();
    assert!(error.contains("1024 expression terms"), "{error}");
    let generic = format!("{}string{}", "Array<".repeat(17), ">".repeat(17));
    rejects(
        &format!("return payload.findings.map((f: {generic}) => f);"),
        "16 levels",
    );
    let suffixed = format!("string{}", "[]".repeat(17));
    rejects(
        &format!("return payload.findings.map((f: {suffixed}) => f);"),
        "16 levels",
    );
    // typeof copies a schema, and copies count toward the same limit as
    // schemas built from other schemas.
    let doubled = (1..10)
        .map(|i| format!("const S{i} = Schema.Struct({{a: S{0}, b: S{0}}});", i - 1))
        .collect::<String>();
    let source = |annotated: &str| {
        format!(
            "const S0 = Schema.Struct({{a: Schema.String}}); {doubled}
            T3.workflow('demo', {{version: 1, payload: Schema.Array(Schema.Number)}}, Effect.fn(function* (payload) {{
                return payload.map((n: typeof {annotated}.Type) => n);
            }}));"
        )
    };
    assert!(Definition::parse(&source("S8")).is_ok());
    let error = Definition::parse(&source("S9")).unwrap_err();
    assert!(error.contains("too large"), "{error}");
}

#[test]
fn module_constants_can_declare_their_type() {
    let define = |helper: &str| {
        Definition::parse(&json!({
            "name": "demo",
            "version": 1,
            "source": "import { LIMITS } from './limits.ts'; T3.workflow('demo', {version: 1, payload: Schema.Struct({})}, Effect.fn(function* (payload) { return Object.keys(LIMITS); }));",
            "modules": {"limits.ts": helper}
        }).to_string())
    };
    let def =
        define("export const LIMITS: Record<string, number> = { lines: 5, files: 2 };").unwrap();
    let run = start(&def, json!({}));
    assert_eq!(run.summary(true).result, Some(json!(["files", "lines"])));
    define("export const LIMITS: Record<string, number> = { lines: 5 } satisfies Record<string, number>;")
        .unwrap();
    let error = define("export const LIMITS: Record<string, string> = { lines: 5 };").unwrap_err();
    assert!(error.contains("does not match its type"), "{error}");
}
