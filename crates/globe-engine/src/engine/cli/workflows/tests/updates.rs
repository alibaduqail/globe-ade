//! `entry.update`: one read and write of a store key that no other run can
//! split, with T3's return contract.
use super::{agents::call, *};
use serde_json::json;

const COUNT: &str = r#"const { workflow, step, store } = T3;
const runs = store.entry("demo/runs", Schema.Number);
workflow("count", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* () {
    const after = yield* step("count", { returns: Schema.Number },
      runs.update((current) => Option.getOrElse(current, () => 0) + 1)
        .pipe(Effect.map(Option.getOrElse(() => 0))));
    return after;
  }));"#;

fn begin(workflow: &str, key: &str, name: &str) -> Action {
    Action::Start {
        workflow: workflow.into(),
        version: None,
        project: None,
        input: json!({ "name": name }),
        key: Some(key.into()),
        subject: None,
    }
}

fn stored(host: &Host) -> (Value, u64) {
    let snapshot = host.request(Action::Store {
        prefix: "demo/".into(),
    });
    (
        serde_json::to_value(snapshot.entries).unwrap(),
        snapshot.store_revision,
    )
}

fn put(host: &Host, value: Value) {
    host.request(Action::Put {
        key: "demo/runs".into(),
        value,
        revision: None,
    });
}

#[test]
fn concurrent_updates_each_see_the_count_before_them() {
    let mut host = Host::new(TEXT);
    host.request(define(COUNT));
    let engine = &host.engine;
    let mut counts: Vec<Value> = std::thread::scope(|scope| {
        let runs: Vec<_> = (0..8)
            .map(|index| {
                scope.spawn(move || {
                    let key = format!("caller-{index}");
                    let started = request(engine, begin("count", &key, "Globe")).unwrap();
                    let run = started.detail.unwrap().run;
                    assert_eq!(run.status, Status::Completed, "{run:?}");
                    run.result.unwrap()
                })
            })
            .collect();
        runs.into_iter().map(|run| run.join().unwrap()).collect()
    });
    counts.sort_by_key(|count| count.as_u64());
    assert_eq!(counts, (1..=8).map(Value::from).collect::<Vec<_>>());
    assert_eq!(stored(&host).0, json!([{"key":"demo/runs","value":8}]));
    host.restart();
    assert_eq!(stored(&host).0, json!([{"key":"demo/runs","value":8}]));
}

#[test]
fn an_update_counts_once_per_run_across_restart_and_a_repeated_start() {
    let once = r#"const { workflow, step, store, ask } = T3;
const runs = store.entry("demo/runs", Schema.Number);
workflow("once", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* () {
    const count = yield* step("count", { returns: Schema.Number },
      runs.update((current) => Option.getOrElse(current, () => 0) + 1)
        .pipe(Effect.map(Option.getOrElse(() => 0))));
    yield* ask("go", { title: "Go?", choices: ["Yes"] });
    return count;
  }));"#;
    let mut host = Host::new(TEXT);
    host.request(define(once));
    let waiting = host.request(begin("once", "a", "Globe")).runs.remove(0);
    assert_eq!(waiting.status, Status::Waiting, "{waiting:?}");
    let (counted, revision) = stored(&host);
    assert_eq!(counted, json!([{"key":"demo/runs","value":1}]));
    host.restart();
    let again = host
        .request(begin("once", "a", "Globe"))
        .detail
        .unwrap()
        .run;
    assert_eq!(again.run_id, waiting.run_id);
    host.engine.advance_workflows(Timestamp::now()).unwrap();
    assert_eq!(stored(&host), (counted.clone(), revision));
    let run = host.request(Action::List).runs.remove(0);
    let done = host
        .request(run.change(Change::Signal {
            name: "go".into(),
            choice: "Yes".into(),
            reason: None,
        }))
        .runs
        .remove(0);
    assert_eq!(done.status, Status::Completed, "{done:?}");
    assert_eq!(done.result, Some(json!(1)));
    assert_eq!(stored(&host), (counted, revision));
    host.restart();
    host.request(begin("once", "b", "Globe"));
    assert_eq!(stored(&host).0, json!([{"key":"demo/runs","value":2}]));
}

#[test]
fn each_conversation_counts_in_its_own_partition() {
    let host = Host::new(TEXT);
    host.request(define(COUNT));
    host.request(begin("count", "local", "Globe"));
    let alice = Uuid::new_v4().to_string();
    let bob = Uuid::new_v4().to_string();
    let start = |thread: &str, key: &str| {
        let args = json!({"action":"start","workflow":"count","input":{"name":"Globe"},"idempotencyKey":key});
        call(&host, thread, args, |_| Ok(())).unwrap();
    };
    start(&alice, "one");
    start(&alice, "two");
    start(&bob, "one");
    let read = |thread: &str| {
        let args = json!({"action":"store","key":"demo/"});
        call(&host, thread, args, |_| panic!("a read requested approval")).unwrap()
    };
    assert_eq!(
        read(&alice),
        json!({"entries":[{"key":"demo/runs","value":2}]})
    );
    assert_eq!(
        read(&bob),
        json!({"entries":[{"key":"demo/runs","value":1}]})
    );
    assert_eq!(stored(&host).0, json!([{"key":"demo/runs","value":1}]));
}

#[test]
fn an_update_returns_an_option_and_undefined_deletes_the_key() {
    let cycle = r#"const { workflow, step, store } = T3;
const runs = store.entry("demo/runs", Schema.Number);
workflow("cycle", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* () {
    yield* step("bump", { returns: Schema.Void },
      runs.update((n) => (Option.isSome(n) && n.value >= 2 ? undefined : Option.getOrElse(n, () => 0) + 1)));
    const kept = yield* step("kept", { returns: Schema.NullOr(Schema.Number) },
      runs.update((n) => (Option.isNone(n) ? undefined : n.value)).pipe(Effect.map(Option.getOrNull)));
    const fallback = yield* step("fallback", { returns: Schema.Number },
      runs.update((n) => Option.getOrUndefined(n)).pipe(Effect.map(Option.getOrElse(() => -1))));
    return { kept, fallback };
  }));"#;
    let mut host = Host::new(TEXT);
    host.request(define(cycle));
    for (key, result, left) in [
        (
            "one",
            json!({"kept":1,"fallback":1}),
            json!([{"key":"demo/runs","value":1}]),
        ),
        (
            "two",
            json!({"kept":2,"fallback":2}),
            json!([{"key":"demo/runs","value":2}]),
        ),
        ("three", json!({"kept":null,"fallback":-1}), json!([])),
        (
            "four",
            json!({"kept":1,"fallback":1}),
            json!([{"key":"demo/runs","value":1}]),
        ),
    ] {
        let detail = host.request(begin("cycle", key, "Globe")).detail.unwrap();
        assert_eq!(detail.run.result, Some(result), "{key}");
        let bump = &detail.steps[0];
        assert_eq!(bump.name, "bump");
        assert!(bump.result.as_ref().is_none_or(Value::is_null), "{key}");
        assert_eq!(stored(&host).0, left, "{key}");
        host.restart();
    }
}

#[test]
fn an_update_reads_earlier_results_constants_and_its_own_callbacks() {
    let recent = r#"const { workflow, step, store } = T3;
const LIMIT = 2;
const recent = store.entry("demo/recent", Schema.Array(Schema.String));
workflow("recent", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* (payload) {
    const name = yield* step("name", { returns: Schema.String }, Effect.succeed(payload.name.toUpperCase()));
    const list = yield* step("remember", { returns: Schema.Array(Schema.String) },
      recent.update((current) => [...Option.getOrElse(current, () => []).filter((item) => item !== name), name].slice(-LIMIT))
        .pipe(Effect.map(Option.getOrElse(() => []))));
    return list;
  }));"#;
    let host = Host::new(TEXT);
    host.request(define(recent));
    for (key, name, expected) in [
        ("1", "a", json!(["A"])),
        ("2", "b", json!(["A", "B"])),
        ("3", "a", json!(["B", "A"])),
        ("4", "c", json!(["A", "C"])),
    ] {
        let run = host.request(begin("recent", key, name)).detail.unwrap().run;
        assert_eq!(run.result.as_ref(), Some(&expected), "{run:?}");
    }
    assert_eq!(
        stored(&host).0,
        json!([{"key":"demo/recent","value":["A","C"]}])
    );
}

#[test]
fn update_mistakes_are_rejected_when_the_workflow_is_defined() {
    let body = "Option.getOrElse(current, () => 0) + 1";
    let pipe = "\n        .pipe(Effect.map(Option.getOrElse(() => 0)))";
    for bad in [
        // The callback must return a value, never the Option itself.
        COUNT.replace(body, "current"),
        COUNT.replace(body, "current + 1"),
        COUNT.replace(body, "Option.map(current, (n) => n + 1)"),
        COUNT.replace(body, "Option.getOrElse(other, () => 0)"),
        COUNT.replace(body, "Date.now()"),
        COUNT.replace("(current) =>", "(current, index) =>"),
        COUNT.replace(
            &format!("(current) => {body}"),
            "(current) => { const next = 1; return next; }",
        ),
        // A step that returns a number must read the Option.
        COUNT.replace(pipe, ""),
        COUNT.replace("Option.getOrElse(() => 0)))", "Option.getOrThrow))"),
        COUNT.replace("step(\"count\"", "step.try(\"count\""),
        COUNT.replace("runs.update(", "runs.modify("),
    ] {
        assert!(Definition::parse(&bad).is_err(), "{bad}");
    }
    for good in [
        COUNT.to_owned(),
        COUNT.replace("(current) =>", "current =>"),
        COUNT.replace(&format!("(current) => {body}"), "() => 1"),
        COUNT.replace(
            &format!("(current) => {body}"),
            "(current) => { return Option.getOrElse(current, () => 0) + 1; }",
        ),
        COUNT
            .replace(pipe, "")
            .replace("returns: Schema.Number", "returns: Schema.Void"),
    ] {
        Definition::parse(&good).unwrap();
    }
    // A project visitor still cannot reach the shared store.
    assert!(!Definition::parse(COUNT).unwrap().allows_project_start());
}

#[test]
fn a_failed_update_changes_nothing_and_a_resume_tries_it_again() {
    let template = r#"const { workflow, step, store } = T3;
const runs = store.entry("demo/runs", Schema.Number);
workflow("guard", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* (payload) {
    const after = yield* step("change", { returns: RETURNS }, runs.update(UPDATE));
    return after;
  }));"#;
    let count = "(n) => Option.getOrElse(n, () => 0) + 1";
    let read = ".pipe(Effect.map(Option.getOrNull))";
    for (before, update, returns, fixed) in [
        // The stored value no longer fits the schema.
        (
            Some(json!("not a number")),
            format!("{count}){read}"),
            "Schema.NullOr(Schema.Number)",
            Some((json!(7), json!(8))),
        ),
        // The next value does not fit the schema.
        (
            Some(json!(5)),
            "(n) => payload.name)".into(),
            "Schema.Void",
            None,
        ),
        // The step's own result does not fit, so the key is not deleted.
        (
            Some(json!(5)),
            format!("() => undefined){read}"),
            "Schema.Number",
            None,
        ),
        // The callback fails.
        (None, "(n) => n.value + 1)".into(), "Schema.Void", None),
    ] {
        let source = template
            .replace("RETURNS", returns)
            .replace("UPDATE)", &update);
        let host = Host::new(TEXT);
        host.request(define(&source));
        if let Some(value) = &before {
            put(&host, value.clone());
        }
        let unchanged = stored(&host);
        let paused = host.request(begin("guard", "one", "Globe")).runs.remove(0);
        assert_eq!(paused.status, Status::Paused, "{source}");
        assert_eq!(stored(&host), unchanged, "{source}");
        if let Some((value, result)) = fixed {
            put(&host, value);
            let run = host.request(paused.change(Change::Resume)).runs.remove(0);
            assert_eq!(run.result, Some(result.clone()), "{source}");
            assert_eq!(stored(&host).0, json!([{"key":"demo/runs","value":result}]));
        }
    }
}
