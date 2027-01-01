//! Advance the engine clock explicitly so restart and deadline tests never sleep.
use super::*;
use serde_json::json;

const STORE: &str = r#"const { workflow, step, store } = T3;
const slot = store.entry("slots", Schema.Number);
workflow("slots", { version: 1, payload: Schema.Struct({ name: Schema.String }),
  resumeAfter: ["10 seconds"] },
  Effect.fn(function* () {
    const count = yield* step("read", { returns: Schema.Number,
        retry: { times: 2, schedule: Schedule.exponential("2 seconds") } },
      slot.get.pipe(Effect.map(Option.getOrNull)));
    yield* step("save", { returns: Schema.Void }, slot.set(count + 1));
    return count;
  }));"#;

fn ms(value: i64) -> Timestamp {
    Timestamp::from_millisecond(value).unwrap()
}

fn begin(host: &Host) -> Detail {
    host.engine
        .workflow_at(start("slots", "key", None), ms(1_000))
        .unwrap()
        .detail
        .unwrap()
}

fn advance(host: &Host, at: i64, id: &str) -> Detail {
    host.engine.advance_workflows(ms(at)).unwrap();
    host.request(Action::Show {
        run_id: id.to_owned(),
    })
    .detail
    .unwrap()
}

fn available(host: &Host) {
    host.request(Action::Put {
        key: "slots".into(),
        value: json!(8),
        revision: Some(0),
    });
}

#[test]
fn retry_deadlines_survive_restart_and_do_not_repeat_the_store_write() {
    let mut host = Host::new(TEXT);
    host.request(define(STORE));
    let started = begin(&host);
    let id = &started.run.run_id;
    assert_eq!(started.run.status, Status::Waiting);
    assert_eq!(started.run.progress.step.unwrap().kind, "retry");
    assert_eq!(started.steps[0].failures.len(), 1);
    host.restart();
    assert_eq!(advance(&host, 2_999, id).steps[0].attempts, 1);
    let second = advance(&host, 3_000, id);
    assert_eq!(second.steps[0].attempts, 2);
    assert_eq!(second.steps[0].failures.len(), 2);
    assert_eq!(second.run.pauses, 0);
    available(&host);
    host.restart();
    assert_eq!(advance(&host, 6_999, id).run.status, Status::Waiting);
    let finished = advance(&host, 7_000, id);
    assert_eq!(finished.run.result, Some(json!(8)));
    assert_eq!(finished.steps[0].attempts, 3);
    host.restart();
    assert_eq!(
        advance(&host, 100_000, id).run.revision,
        finished.run.revision
    );
    assert_eq!(begin(&host).run.run_id, *id);
    let stored = host.request(Action::Store {
        prefix: "slots".into(),
    });
    assert_eq!(stored.store_revision, 2);
    assert_eq!(stored.entries[0].value, json!(9));
}

#[test]
fn exhausting_retries_pauses_then_resumes_on_the_explicit_schedule_only() {
    let mut host = Host::new(TEXT);
    host.request(define(STORE));
    let id = begin(&host).run.run_id;
    advance(&host, 3_000, &id);
    let paused = advance(&host, 7_000, &id);
    assert_eq!(paused.run.status, Status::Paused);
    assert!(paused.run.detail.unwrap().contains("Resumes at"));
    assert_eq!(paused.run.pauses, 1);
    host.restart();
    assert_eq!(advance(&host, 16_999, &id).run.status, Status::Paused);
    assert_eq!(advance(&host, 17_000, &id).run.status, Status::Waiting);
    assert_eq!(advance(&host, 19_000, &id).steps[0].attempts, 5);
    let last = advance(&host, 23_000, &id);
    assert_eq!(last.run.status, Status::Paused);
    assert_eq!(last.run.pauses, 2);
    assert!(!last.run.detail.as_ref().unwrap().contains("Resumes at"));
    available(&host);
    host.restart();
    assert_eq!(
        advance(&host, 1_000_000, &id).run.revision,
        last.run.revision
    );
    let done = host
        .request(last.run.change(Change::Resume))
        .detail
        .unwrap();
    assert_eq!(done.run.result, Some(json!(8)));
}

#[test]
fn retries_obey_cancellation_and_the_automation_switch() {
    let mut host = Host::new(TEXT);
    host.request(define(STORE));
    let id = begin(&host).run.run_id;
    host.request(Action::Enable(false));
    let off = advance(&host, 20_000, &id);
    assert_eq!(off.steps[0].attempts, 1);
    assert_eq!(off.run.status, Status::Waiting);
    host.request(off.run.change(Change::Cancel { reason: None }));
    host.request(Action::Enable(true));
    available(&host);
    host.restart();
    assert_eq!(advance(&host, 40_000, &id).run.status, Status::Cancelled);
    assert_eq!(host.request(Action::List).store_revision, 1);
}

#[test]
fn step_try_returns_failure_only_after_its_last_attempt() {
    let mut host = Host::new(TEXT);
    let source = r#"T3.workflow("slots", {version: 1, payload: Schema.Any},
       Effect.fn(function* () {
          const result = yield* T3.step.try("test", {returns: Schema.Number,
              retry: {times: 1, schedule: Schedule.spaced("1 second")}},
              Effect.try(() => JSON.parse("bad")));
          return result.outcome;
       }));"#;
    let def = Definition::parse(source).unwrap();
    assert!(!def.allows_project_start());
    host.request(define(source));
    let initial = begin(&host);
    assert_eq!(initial.run.status, Status::Waiting);
    host.restart();
    let done = advance(&host, 2_000, &initial.run.run_id);
    assert_eq!(done.run.result, Some(json!("failed")));
    assert_eq!(done.steps[0].attempts, 2);
    assert_eq!(done.run.pauses, 0);
}

#[test]
fn malformed_and_unbounded_retry_plans_are_refused() {
    for (from, to) in [
        ("times: 2", "times: 9"),
        ("times: 2", "times: 1.5"),
        ("times: 2", "times: payload.attempts"),
        ("times: 2", "count: 2"),
        ("times: 2,", ""),
        ("Schedule.exponential", "Schedule.forever"),
        ("2 seconds", "0 seconds"),
        ("2 seconds", "4294967295 seconds"),
        ("[\"10 seconds\"]", "[\"0 hours\"]"),
    ] {
        let changed = STORE.replace(from, to);
        assert_ne!(changed, STORE);
        assert!(Definition::parse(&changed).is_err(), "{changed}");
    }
}
