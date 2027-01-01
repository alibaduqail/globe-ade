//! The T3 language, run through the real compiler and step machine without an
//! engine. Every run is also saved and checked as a restart would.
use super::*;
use serde_json::json;

fn workflow(head: &str, payload: &str, body: &str) -> String {
    format!(
        "{head}\nT3.workflow('demo', {{version: 1, payload: {payload}}}, Effect.fn(function* (payload, run) {{ {body} }}));"
    )
}

fn begin(source: &str, input: Value) -> (Definition, Entry) {
    let def = Definition::parse(source).unwrap_or_else(|e| panic!("{e}\n{source}"));
    let entry = Entry::new(
        &Book::empty(),
        &def,
        StartScope::Project(None),
        None,
        None,
        input,
        Timestamp::now(),
    )
    .unwrap();
    // A payload loop runs the plan that was expanded for this input.
    let def = entry.expanded.as_deref().unwrap_or(&def).clone();
    let entry = reopen(&def, &entry);
    (def, entry)
}

fn reopen(def: &Definition, entry: &Entry) -> Entry {
    let saved: Entry = serde_json::from_str(&serde_json::to_string(entry).unwrap()).unwrap();
    assert!(saved.valid_outputs(def), "{saved:#?}");
    saved
}

fn change(def: &Definition, entry: &mut Entry, change: Change) {
    entry.apply(def, change, Timestamp::now(), None).unwrap();
    *entry = reopen(def, entry);
}

fn answer(def: &Definition, entry: &mut Entry, name: &str, choice: &str) {
    let signal = Change::Signal {
        name: name.into(),
        choice: choice.into(),
        reason: None,
    };
    change(def, entry, signal);
}

fn visible(entry: &Entry) -> Vec<String> {
    entry.detail().steps.into_iter().map(|s| s.name).collect()
}

const ITEMS: &str = "Schema.Struct({
    name: Schema.String, note: Schema.optional(Schema.String), count: Schema.Number,
    items: Schema.Array(Schema.Struct({file: Schema.String, line: Schema.Number}))
})";

fn items() -> Value {
    json!({"name":" Globe 🌍 ","count":3,"items":[
        {"file":"src/a.ts","line":3}, {"file":"src/b.rs","line":9}, {"file":"lib/c.ts","line":12}
    ]})
}

#[track_caller]
fn evaluates(expression: &str, expected: Value) {
    let source = workflow("", ITEMS, &format!("return {expression};"));
    let (_, run) = begin(&source, items());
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
    let source = workflow("", ITEMS, &format!("return {expression};"));
    let (_, run) = begin(&source, items());
    let run = run.summary(true);
    assert_eq!(run.status, Status::Paused, "{expression} {run:?}");
    assert!(run.detail.unwrap().contains(reason), "{expression}");
}

#[test]
fn the_documented_release_can_transform_its_payload_in_a_step() {
    let source = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/workflows/release.ts"
    ))
    .replace(
        "Effect.succeed(\"3 fixes\")",
        "Effect.succeed(payload.name.toUpperCase())",
    );
    let (def, mut run) = begin(&source, json!({"name":"Globe"}));
    assert_eq!(run.steps[1].result, Some(json!("GLOBE")));
    assert_eq!(run.question().unwrap().request.title, "Ship Globe? GLOBE");
    answer(&def, &mut run, "ship", "Ship");
    assert_eq!(run.summary(true).result, Some(json!({"shipped":"Globe"})));
}

#[test]
fn text_methods_follow_javascript() {
    for (expression, expected) in [
        ("payload.name.trim().toLowerCase()", json!("globe 🌍")),
        ("payload.name.length", json!(10)),
        ("'straße'.toUpperCase()", json!("STRASSE")),
        ("'a-b-c'.replace('-', '+')", json!("a+b-c")),
        ("'a-b-c'.replaceAll('-', '+')", json!("a+b+c")),
        ("'price'.replace('ri', '[$&$$]')", json!("p[ri$]ce")),
        ("'x'.padStart(3, '0') + 'y'.padEnd(2)", json!("00xy ")),
        (
            "'2026-12-31T09:00'.slice(0, 10).split('-')",
            json!(["2026", "12", "31"]),
        ),
        (
            "'globe'.slice(-3, -1) + 'globe'.substring(3, 1)",
            json!("oblo"),
        ),
        ("'globe'.at(-1) + 'globe'.charAt(9)", json!("e")),
        ("'a/b/c'.lastIndexOf('/') - 'a/b/c'.indexOf('/')", json!(2)),
        ("'ab'.repeat(2).includes('ba')", json!(true)),
        ("'refs/tags/v1'.startsWith('refs/tags/')", json!(true)),
        ("'🌍x'.indexOf('x')", json!(2)),
        ("payload.count.toString() + String(true)", json!("3true")),
    ] {
        evaluates(expression, expected);
    }
    pauses("payload.name.trim().slice(0, 7)", "splits");
    pauses("'ab'.repeat(40000)", "64 KiB");
    pauses("'ab'.repeat(-1)", "zero or more");
}

#[test]
fn array_methods_and_callbacks_follow_javascript() {
    for (expression, expected) in [
        (
            "payload.items.map((item) => `- ${item.file}:${item.line}`).join('\\n')",
            json!("- src/a.ts:3\n- src/b.rs:9\n- lib/c.ts:12"),
        ),
        (
            "payload.items.filter(({ file, line }) => file.endsWith('.ts') && line > 3).map(x => x.file)",
            json!(["lib/c.ts"]),
        ),
        ("payload.items.map((item, i) => i * 2)", json!([0, 2, 4])),
        (
            "payload.items.find((item) => item.line === 9)?.file",
            json!("src/b.rs"),
        ),
        (
            "payload.items.find((item) => item.line === 1)?.file.trim() ?? 'none'",
            json!("none"),
        ),
        (
            "payload.items.findIndex((item) => item.line === 1)",
            json!(-1),
        ),
        ("payload.items.some((item) => item.line > 10)", json!(true)),
        (
            "payload.items.every((item) => item.line > 10)",
            json!(false),
        ),
        (
            "payload.items.map((a) => payload.items.filter((b) => b.line < a.line).length)",
            json!([0, 1, 2]),
        ),
        (
            "payload.items.flatMap((x) => [x.line, x.line + 1]).slice(1, 3)",
            json!([4, 9]),
        ),
        (
            "['a', '', null, 'b'].filter(Boolean).concat('c', ['d'])",
            json!(["a", "b", "c", "d"]),
        ),
        ("[1, [2].length, null].join()", json!("1,1,")),
        (
            "['x', 'y'].includes('y') && ['x'].indexOf('y') === -1",
            json!(true),
        ),
        (
            "payload.items[payload.items.length - 1].file",
            json!("lib/c.ts"),
        ),
        ("payload.items.at(-1)?.line", json!(12)),
    ] {
        evaluates(expression, expected);
    }
}

#[test]
fn operators_follow_javascript() {
    for (expression, expected) in [
        ("1+2*3-4/2", json!(5)),
        ("(1 + 2) * 3 % 5", json!(4)),
        ("0.1 + 0.2", json!(0.1 + 0.2)),
        (
            "`${1 / 4} ${1e21 * 1} ${0.000001 * 1} ${1e-7 * 1}`",
            json!("0.25 1e+21 0.000001 1e-7"),
        ),
        ("-payload.count + 1", json!(-2)),
        ("'v' + 1 + 2", json!("v12")),
        ("1 + 2 + 'v'", json!("3v")),
        ("payload.count >= 3 && payload.count < 4", json!(true)),
        ("'a' < 'b'", json!(true)),
        ("payload.count > 2 ? 'many' : 'few'", json!("many")),
        ("false ? 1 : null ? 2 : 3", json!(3)),
        ("payload.note ?? 'none'", json!("none")),
        ("payload.note?.trim().length ?? 0", json!(0)),
        ("payload.note === undefined", json!(true)),
        ("payload.note == null && payload.name != null", json!(true)),
        ("'' || 'fallback'", json!("fallback")),
        ("0 && payload.items[9].file", json!(0)),
        ("!payload.items.length", json!(false)),
        (
            "{ note: payload.note, ...{ a: 1, b: 2 }, b: 3 }",
            json!({"a":1,"b":3}),
        ),
        (
            "[...payload.items.map((x) => x.line), 1]",
            json!([3, 9, 12, 1]),
        ),
        ("JSON.parse('{\"ok\":[1]}').ok[0]", json!(1)),
        (
            "JSON.stringify({ a: 'x', b: [1] })",
            json!("{\"a\":\"x\",\"b\":[1]}"),
        ),
        ("JSON.stringify([1], null, 2)", json!("[\n  1\n]")),
        (
            "Math.max(1, payload.count) + Math.round(-2.5) + Math.floor(1.9)",
            json!(2),
        ),
    ] {
        evaluates(expression, expected);
    }
    pauses("1 / 0", "finite");
    pauses("payload.note + 'x'", "undefined");
    pauses("payload.items === payload.items", "scalar");
    pauses("`${payload.items}`", "scalar");
    pauses("JSON.parse('nope')", "JSON.parse failed");
    pauses("payload.items[9].file", "Missing field 9");
}

#[test]
fn anything_outside_the_language_still_fails_to_compile() {
    for body in [
        "return payload.name.normalize();",
        "return payload.name.constructor('return process')();",
        "return payload.items.map(payload.name);",
        "return payload.items.map(() => 1);",
        "return payload.items.map((x) => { const y = x; return y; });",
        "return payload.items.map((x) => x.missing);",
        "return payload.items.map((x) => x) + x;",
        "return payload.items.toUpperCase();",
        "return payload.count.trim();",
        "return payload.items.sort();",
        "return payload.name.replace(/a/g, 'b');",
        "return payload.name == 'Globe';",
        "return payload.note || 'a' ?? 'b';",
        "return payload.count++;",
        "return payload.count ** 2;",
        "return payload.name.padStart();",
        "return Math.random();",
        "return Date.now();",
        "const t = Date.now(); return t;",
        "yield* T3.step('time', {returns: Schema.Number}, Effect.succeed(Date.now()));",
        "yield* T3.step('time', {returns: Schema.Number}, Effect.sync(() => Date.now(123)));",
        "yield* T3.step('time', {returns: Schema.Number}, Effect.sync(() => Date.parse(payload.name)));",
        "return process.env.HOME;",
        "return globalThis;",
        "return new Date();",
        "return (() => 1)();",
        "let x = 1; return x;",
        "const x = 1; x = 2; return x;",
        "const x = yield* T3.sleep('nap', '1 second'); return x;",
        "if (payload.count) { const x = 1; } return x;",
        "if (payload.count) const x = 1; return 1;",
        "if (payload.count) { return 1; } else { return 2; } return 3;",
        "yield* T3.step('s', {returns: Schema.String}, Effect.promise(() => fetch('x')));",
        "yield* T3.step('s', {returns: Schema.String}, Effect.sync(() => { const x = 'x'; return x; }));",
        "yield* T3.ask.try('s', {title: 'x', choices: ['y']});",
        "yield* T3.agent('s', {brief: 'x', runtimeMode: payload.name});",
        "yield* T3.agent('s', {brief: 'x', project: payload.name});",
        "yield* T3.step(payload.name, {returns: Schema.String}, Effect.succeed('x'));",
    ] {
        let error = Definition::parse(&workflow("", ITEMS, body)).unwrap_err();
        assert!(
            error.contains("line") && error.contains("column"),
            "{body}: {error}"
        );
    }
}

#[test]
fn nested_callbacks_cannot_exceed_the_work_budget() {
    let source = workflow(
        "",
        "Schema.Array(Schema.Number)",
        "return payload.map((a) => payload.filter((b) => payload.some((c) => a + b === c)).length);",
    );
    let (_, run) = begin(&source, json!(vec![1; 2000]));
    assert_eq!(run.phase.status(), Status::Paused);
    assert!(run.summary(true).detail.unwrap().contains("too much work"));
    let nested = "payload.map((a) => ".repeat(20) + "1" + &")".repeat(20);
    assert!(
        Definition::parse(&workflow(
            "",
            "Schema.Array(Schema.Number)",
            &format!("return {nested};")
        ))
        .is_err()
    );
}

#[test]
fn constants_schemas_and_destructuring_are_shared_by_steps() {
    let source = workflow(
        "const { step } = T3; const prefix = 'check'; const limits = { lines: 5 };
         const Finding = Schema.Struct({ file: Schema.String, line: Schema.Int });
         const Report = Schema.Struct({ findings: Schema.NonEmptyArray(Finding), note: Schema.optional(Schema.String) });",
        ITEMS,
        "const { name, items: [] , note } = payload;",
    );
    assert!(Definition::parse(&source).is_err());
    let source = source.replace(
        "const { name, items: [] , note } = payload;",
        "const { name, items, note } = payload;
         const returns = 1;
         const large = items.filter((item) => item.line > limits.lines);
         const [first] = large;
         const missing = note?.trim();
         const report = yield* step(`${prefix}-report`, { returns: Report }, Effect.sync(() => ({ findings: large, note: missing })));
         for (const { file } of items) yield* step(`seen-${file}`, { returns: Schema.String }, Effect.succeed(file));
         return { first: first.file, total: report.findings.length, name: name.trim(), missing: missing ?? 'none', returns };",
    );
    let input =
        json!({"name":" Globe ","count":1,"items":[{"file":"a","line":3},{"file":"b","line":9}]});
    let (_, run) = begin(&source, input.clone());
    assert_eq!(visible(&run), ["check-report", "seen-a", "seen-b"]);
    assert_eq!(
        run.summary(true).result,
        Some(json!({"first":"b","total":1,"name":"Globe","missing":"none","returns":1}))
    );
    let mut small = input;
    small["items"] = json!([{"file":"a","line":3}]);
    let (_, paused) = begin(&source, small);
    assert_eq!(
        paused.summary(true).detail.as_deref(),
        Some("check-report.findings must not be empty.")
    );
}

const BRANCHES: &str = r#"const { workflow, step, ask, title } = T3;
workflow("triage", { version: 1, payload: Schema.Struct({ level: Schema.Number }) },
  Effect.fn(function* (payload) {
    if (payload.level > 2) {
      const answer = yield* ask("urgent", { title: "Page someone?", choices: ["Yes", "No"] });
      if (Option.getOrUndefined(answer)?.choice === "Yes") {
        yield* step("page", { returns: Schema.String }, Effect.succeed("paged"));
      } else yield* step("log", { returns: Schema.String }, Effect.succeed("logged"));
      yield* title("Urgent");
    } else if (payload.level > 1) {
      yield* step("queue", { returns: Schema.String }, Effect.succeed("queued"));
    } else {
      yield* ask("close", { title: "Close it?", choices: ["Yes"] });
      return "closed";
    }
    return yield* T3.stop("done");
  }));"#;

#[test]
fn a_branch_runs_only_its_own_steps_and_keeps_its_path_after_a_restart() {
    let (def, mut run) = begin(BRANCHES, json!({"level":3}));
    assert_eq!(run.question().unwrap().name, "urgent");
    answer(&def, &mut run, "urgent", "Yes");
    assert_eq!(visible(&run), ["urgent", "page"]);
    assert_eq!(run.title, "Urgent");
    assert_eq!(run.phase.status(), Status::Stopped);
    // log, queue and close were left out of five visible steps.
    let progress = run.progress();
    assert_eq!((progress.done, progress.total), (2, 2));

    let (def, mut run) = begin(BRANCHES, json!({"level":3}));
    answer(&def, &mut run, "urgent", "No");
    assert_eq!(visible(&run), ["urgent", "log"]);
    let (_, run) = begin(BRANCHES, json!({"level":2}));
    assert_eq!(visible(&run), ["queue"]);
    assert_eq!(run.title, "triage");
    let (def, mut run) = begin(BRANCHES, json!({"level":0}));
    assert_eq!(run.question().unwrap().name, "close");
    answer(&def, &mut run, "close", "Yes");
    assert_eq!(run.summary(true).result, Some(json!("closed")));
}

#[test]
fn an_edited_file_cannot_skip_a_question_that_the_branch_reached() {
    let (def, run) = begin(BRANCHES, json!({"level":3}));
    let saved = serde_json::to_value(&run).unwrap();
    let at = run.steps.len() - 1;
    let mut forged = saved.clone();
    forged["steps"][at]["status"] = json!("completed");
    forged["steps"][at]["endedAt"] = forged["updatedAt"].clone();
    forged["steps"][at]["skipped"] = json!(true);
    let forged: Entry = serde_json::from_value(forged).unwrap();
    assert!(!forged.valid_outputs(&def));
    // Changing the input moves the branch away from the recorded steps.
    let mut forged = saved;
    forged["input"]["level"] = json!(0);
    let forged: Entry = serde_json::from_value(forged).unwrap();
    assert!(!forged.valid_outputs(&def));
}

#[test]
fn an_early_return_runs_a_returned_step_only_on_the_selected_branch() {
    let source = workflow(
        "const { step } = T3;",
        ITEMS,
        "if (payload.count === 1) return yield* step('one', {returns: Schema.String}, Effect.succeed('single'));
         return yield* T3.step('many', {returns: Schema.String}, Effect.succeed('several'));",
    );
    for (count, expected, name) in [(1, "single", "one"), (3, "several", "many")] {
        let mut input = items();
        input["count"] = json!(count);
        let (_, run) = begin(&source, input);
        assert_eq!(run.summary(true).result, Some(json!(expected)));
        assert_eq!(visible(&run), [name]);
    }
}

#[test]
fn an_early_return_keeps_its_single_saved_step() {
    // Runs saved by an earlier build find their place by position.
    for test in ["return 'a';", "{ return 'a'; }"] {
        let source = workflow(
            "",
            ITEMS,
            &format!("if (payload.count === 1) {test} return 'b';"),
        );
        assert_eq!(Definition::parse(&source).unwrap().steps.len(), 2);
    }
    let source = workflow(
        "",
        ITEMS,
        "if (payload.count === 1) return 'a'; else { yield* T3.title('other'); } return 'b';",
    );
    let (_, run) = begin(&source, items());
    assert_eq!(run.title, "other");
    assert_eq!(run.summary(true).result, Some(json!("b")));
}

#[test]
fn effect_all_returns_each_result_and_runs_in_order() {
    let source = workflow(
        "const { step } = T3;",
        ITEMS,
        "const [a, b] = yield* Effect.all([
             step('a', {returns: Schema.Number}, Effect.succeed(1)),
             step('b', {returns: Schema.Struct({n: Schema.Number})}, Effect.succeed({n: 2})),
         ], { concurrency: 2 });
         const group = yield* Effect.all({
             left: step('left', {returns: Schema.Number}, Effect.succeed(a + b.n)),
             right: step('right', {returns: Schema.String}, Effect.succeed('r')),
         }, { concurrency: 'unbounded' });
         return [group.left, group.right.toUpperCase()];",
    );
    let (_, run) = begin(&source, items());
    assert_eq!(visible(&run), ["a", "b", "left", "right"]);
    assert_eq!(run.summary(true).result, Some(json!([3, "R"])));
    let timed = workflow(
        "",
        ITEMS,
        "yield* Effect.all([T3.ask('q', {title: 'Go?', choices: ['Yes']}), T3.sleep('nap', '1 second')]); return 1;",
    );
    let (_, run) = begin(&timed, items());
    assert_eq!(run.question().unwrap().name, "q");
    for bad in [
        timed.replace("])", "], { concurrency: 2 })"),
        timed.replace("])", "], { discard: true })"),
        source.replace("concurrency: 2", "concurrency: 0"),
        source.replace("step('b'", "step('a'"),
        source.replace("return [group.left", "return [group"),
        source.replace("group.right.", "group.other."),
    ] {
        assert!(Definition::parse(&bad).is_err(), "{bad}");
    }
}

#[test]
fn step_try_returns_a_failure_as_data() {
    let source = workflow(
        "const Body = Schema.Struct({ status: Schema.Literals(['failed', 'ok']) });",
        "T3.WebhookRequest",
        "const parsed = yield* T3.step.try('parse', { returns: Body }, Effect.try(() => JSON.parse(payload.body)));
         if (parsed.outcome === 'failed') return yield* T3.skip(`bad body: ${parsed.reason}`);
         return parsed.value.status.toUpperCase();",
    );
    let request = |body: &str| json!({"method":"POST","query":"","headers":{},"body":body});
    let (_, run) = begin(&source, request(r#"{"status":"failed"}"#));
    assert_eq!(run.summary(true).result, Some(json!("FAILED")));
    for (body, reason) in [
        ("not JSON", "JSON.parse failed"),
        (r#"{"status":"new"}"#, "declared shapes"),
    ] {
        let (_, run) = begin(&source, request(body));
        assert_eq!(run.phase.status(), Status::Skipped, "{body}");
        let detail = run.summary(true).detail.unwrap();
        assert!(detail.contains(reason), "{detail}");
    }
}

#[test]
fn the_added_schemas_check_their_values() {
    for (schema, good, bad) in [
        ("Schema.Int", json!(3.0), json!(3.5)),
        ("Schema.NonEmptyString", json!("a"), json!("")),
        ("Schema.NonEmptyArray(Schema.Number)", json!([1]), json!([])),
        (
            "Schema.Union([Schema.String, Schema.Struct({ id: Schema.Number })])",
            json!({"id":1}),
            json!({"id":"1"}),
        ),
        (
            "Schema.Struct({ id: Schema.optionalKey(Schema.Finite) })",
            json!({}),
            json!({"id":"1"}),
        ),
        (
            "Schema.Struct({ any: Schema.Unknown })",
            json!({"any":[null]}),
            json!({}),
        ),
    ] {
        let def = Definition::parse(&workflow("", schema, "return 1;")).unwrap();
        let check = |value: &Value| def.check_input_fields(value, None);
        assert!(check(&good).is_ok(), "{schema}");
        assert!(check(&bad).is_err(), "{schema}");
    }
    let doubled = (1..20)
        .map(|i| format!("const S{i} = Schema.Struct({{a: S{0}, b: S{0}}});", i - 1))
        .collect::<String>();
    let head = format!("const S0 = Schema.Struct({{a: Schema.String}}); {doubled}");
    let error = Definition::parse(&workflow(&head, "S19", "return 1;")).unwrap_err();
    assert!(error.contains("too large"), "{error}");
}

#[test]
fn an_answer_has_a_fallback_when_nobody_answers() {
    let source = workflow(
        "",
        ITEMS,
        "const answer = yield* T3.ask('go', {title: 'Go?', choices: ['Yes', 'No']});
         const { choice } = Option.getOrElse(answer, () => ({ choice: 'No' }));
         return { choice, raw: Option.getOrNull(answer)?.choice ?? 'nobody' };",
    );
    let (def, mut run) = begin(&source, items());
    answer(&def, &mut run, "go", "Yes");
    assert_eq!(
        run.summary(true).result,
        Some(json!({"choice":"Yes","raw":"Yes"}))
    );
    let (def, mut run) = begin(&source, items());
    let withdraw = Change::Withdraw {
        name: "go".into(),
        reason: None,
    };
    change(&def, &mut run, withdraw);
    assert_eq!(
        run.summary(true).result,
        Some(json!({"choice":"No","raw":"nobody"}))
    );
}
