//! The T3 constructs that need the engine: caught agent failures, nested agent
//! data and the shared store.
use super::{returns::scripted, *};
use serde_json::json;

const FALLBACK: &str = r#"const { workflow, agent } = T3;
workflow("fix", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* (payload) {
    const first = yield* agent.try("fix", { brief: `Fix ${payload.name} first` });
    if (first.outcome === "failed") {
      const second = yield* agent.try("again", { brief: `Fix ${payload.name} again` });
      return { first: first.reason.length > 0, second: second.outcome };
    }
    return { first: first.value };
  }));"#;

#[test]
fn a_caught_agent_failure_takes_the_fallback_without_resending_the_first_prompt() {
    let mut host = Host::new(TEXT);
    globe_testing::script(&host.dir.path().join("replay"), &common::limited());
    host.request(define(FALLBACK));
    let id = host.engine.spaces()[0].id();
    host.request(start("fix", "once", Some(id)));
    let failed = host.launch(ThreadState::Failed);
    let run = host.advance();
    assert_eq!(run.status, Status::Running, "{run:?}");
    host.restart();
    let second = host.launch(ThreadState::Done);
    assert_ne!(second.id(), failed.id());
    let run = host.advance();
    assert_eq!(
        run.result,
        Some(json!({"first":true,"second":"done"})),
        "{run:?}"
    );
    host.restart();
    assert_eq!(host.advance().result, run.result);
    let received = host.received();
    assert_eq!(received.matches("Fix Globe first").count(), 1);
    assert_eq!(received.matches("Fix Globe again").count(), 1);
}

#[test]
fn agent_try_still_pauses_when_delivery_is_uncertain() {
    let mut host = Host::new(TEXT);
    host.request(define(FALLBACK));
    let id = host.engine.spaces()[0].id();
    host.request(start("fix", "once", Some(id)));
    host.launch(ThreadState::Done);
    host.detach_archive();
    let run = host.advance();
    assert_eq!(run.status, Status::Paused);
    assert!(run.uncertain);
    assert!(host.threads().is_empty());
    assert!(!host.received().contains("Fix Globe again"));
}

#[test]
fn nested_agent_data_is_checked_and_can_choose_the_branch() {
    let source = r#"const { workflow, agent, step } = T3;
        const Todo = Schema.Struct({ file: Schema.String, line: Schema.Int });
        workflow("sweep", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
          Effect.fn(function* () {
            const audit = yield* agent("audit", {
              brief: "List the TODO comments as JSON.",
              returns: Schema.Struct({ todos: Schema.Array(Todo) }),
            });
            if (audit.value.todos.length > 0) {
              yield* step("report", { returns: Schema.String },
                Effect.succeed(audit.value.todos.map(({ file, line }) => `${file}:${line}`).join(", ")));
            }
            return audit.value.todos.length;
          }));"#;
    for (reply, steps) in [
        (r#"{"todos":[{"file":"a.ts","line":3}]}"#, Some(2)),
        (r#"{"todos":[]}"#, Some(1)),
        (r#"{"todos":[{"file":"a.ts","line":"3"}]}"#, None),
        ("no TODOs", None),
    ] {
        let mut host = Host::new(&scripted(reply));
        host.request(define(source));
        let id = host.engine.spaces()[0].id();
        host.request(start("sweep", "once", Some(id)));
        host.launch(ThreadState::Done);
        let run = host.advance();
        host.restart();
        let detail = host
            .request(Action::Show { run_id: run.run_id })
            .detail
            .unwrap();
        if let Some(steps) = steps {
            assert_eq!(detail.run.status, Status::Completed, "{reply}");
            assert_eq!(detail.steps.len(), steps, "{reply}");
            assert_eq!(detail.run.result, Some(json!(steps - 1)));
        } else {
            assert_eq!(detail.run.status, Status::Paused, "{reply}");
            assert!(detail.run.detail.unwrap().contains("agent reply"));
        }
    }
}

const COUNTER: &str = r#"const { workflow, step, store } = T3;
const runs = store.entry("demo/runs", Schema.Number);
workflow("count", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* () {
    const before = yield* step("read", { returns: Schema.Number },
      runs.get.pipe(Effect.map(Option.getOrElse(() => 0))));
    yield* step("save", { returns: Schema.Void }, runs.set(before + 1));
    if (before > 1) yield* step("clear", { returns: Schema.Void }, runs.delete);
    return before;
  }));"#;

#[test]
fn a_t3_store_entry_is_typed_and_survives_a_restart() {
    let mut host = Host::new(TEXT);
    host.request(define(COUNTER));
    for (key, expected) in [("one", 0), ("two", 1), ("three", 2), ("four", 0)] {
        let run = host.request(start("count", key, None)).detail.unwrap().run;
        assert_eq!(run.status, Status::Completed, "{run:?}");
        assert_eq!(run.result, Some(json!(expected)), "{key}");
        host.restart();
    }
    let put = |value: Value| Action::Put {
        key: "demo/runs".into(),
        value,
        revision: None,
    };
    host.request(put(json!("not a number")));
    let paused = host.request(start("count", "bad", None)).runs.remove(0);
    assert_eq!(paused.status, Status::Paused);
    let stored = host.request(Action::Store {
        prefix: "demo/".into(),
    });
    assert_eq!(stored.entries[0].value, json!("not a number"));
    host.request(put(json!(7)));
    let run = host.request(paused.change(Change::Resume)).runs.remove(0);
    assert_eq!(run.result, Some(json!(7)));
}

#[test]
fn a_store_step_keeps_its_declared_shape() {
    for bad in [
        COUNTER.replace("runs.set(before + 1)", "runs.update((n) => n)"),
        COUNTER.replace(
            "runs.get.pipe(Effect.map(Option.getOrElse(() => 0)))",
            "runs.get",
        ),
        COUNTER.replace(
            "\"save\", { returns: Schema.Void }",
            "\"save\", { returns: Schema.Number }",
        ),
        COUNTER.replace("step(\"save\"", "step.try(\"save\""),
        COUNTER.replace("return before;", "return runs;"),
        COUNTER.replace("store.entry(\"demo/runs\"", "store.entry(name()"),
    ] {
        assert!(Definition::parse(&bad).is_err(), "{bad}");
    }
    // A project visitor still cannot reach the shared store.
    assert!(!Definition::parse(COUNTER).unwrap().allows_project_start());
}
