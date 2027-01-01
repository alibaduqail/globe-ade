//! The onEnd cleanup runs once per ended run and is saved with its store
//! change. The engine clock moves explicitly, so retries never sleep.
use super::*;
use serde_json::json;

const CLEAN: &str = r#"const { workflow, wait, stop, skip, store } = T3;
const ended = store.entry("ended", Schema.Array(Schema.String));
workflow("clean", {
  version: 1,
  payload: Schema.Struct({ name: Schema.String }),
  onEnd: (payload, end) => ended.update((list) => [...Option.getOrElse(list, () => []), `${payload.name}:${end.outcome}:${end.reason ?? "-"}`]),
}, Effect.fn(function* (payload) {
  const go = yield* wait("go", { returns: Schema.String });
  if (go.value === "stop") return yield* stop("stopped here");
  if (go.value === "skip") return yield* skip("skipped here");
  return go.value;
}));"#;

const ON_END: &str = r#"onEnd: (payload, end) => ended.update((list) => [...Option.getOrElse(list, () => []), `${payload.name}:${end.outcome}:${end.reason ?? "-"}`]),"#;

const PARSE: &str = r#"const { workflow, wait, step, store } = T3;
const ended = store.entry("ended", Schema.Array(Schema.String));
workflow("parse", {
  version: 1,
  payload: Schema.Struct({ name: Schema.String }),
  onEnd: (payload, end) => ended.update((list) => [...Option.getOrElse(list, () => []), `${payload.name}:${end.outcome}:${end.reason ?? "-"}`]),
}, Effect.fn(function* (payload) {
  const go = yield* wait("go", { returns: Schema.String });
  const parsed = yield* step("parse", { returns: Schema.Number }, Effect.try(() => JSON.parse(go.value)));
  return parsed;
}));"#;

const PARENT: &str = r#"{
    "name":"parent", "version":1,
    "steps":[
        {"kind":"invoke","name":"child","workflow":"clean","version":1},
        {"kind":"step","name":"after","value":"{{steps.child.outcome}}"}
    ]
}"#;

const BOSS: &str = r#"const { workflow, invoke } = T3;
workflow("boss", { version: 1, payload: Schema.Array(Schema.Struct({ name: Schema.String })) },
  Effect.fn(function* (items) {
    for (const item of items) {
      const child = yield* invoke(`sub-${item.name}`, { name: "clean", version: 1 }, item);
    }
    return items.length;
  }));"#;

fn ms(value: i64) -> Timestamp {
    Timestamp::from_millisecond(value).unwrap()
}

fn at(host: &Host, action: Action, time: i64) -> Box<Snapshot> {
    host.engine.workflow_at(action, ms(time)).unwrap()
}

fn show(host: &Host, id: &str) -> Detail {
    host.request(Action::Show {
        run_id: id.to_owned(),
    })
    .detail
    .unwrap()
}

fn advance(host: &Host, time: i64, id: &str) -> Detail {
    host.engine.advance_workflows(ms(time)).unwrap();
    show(host, id)
}

fn begin(host: &Host, key: &str, time: i64) -> Detail {
    at(host, start("clean", key, None), time).detail.unwrap()
}

fn deliver(host: &Host, run: &Run, value: &str, time: i64) -> Detail {
    let change = Change::Deliver {
        name: "go".into(),
        value: json!(value),
    };
    at(host, run.change(change), time).detail.unwrap()
}

fn cancel(reason: &str) -> Change {
    Change::Cancel {
        reason: (!reason.is_empty()).then(|| reason.to_owned()),
    }
}

fn put(host: &Host, value: Value, time: i64) {
    let revision = host.request(Action::List).store_revision;
    at(
        host,
        Action::Put {
            key: "ended".into(),
            value,
            revision: Some(revision),
        },
        time,
    );
}

fn ended(host: &Host) -> (u64, Value) {
    let stored = host.request(Action::Store {
        prefix: "ended".into(),
    });
    let value = stored
        .entries
        .into_iter()
        .find(|entry| entry.key == "ended")
        .map_or(Value::Null, |entry| entry.value);
    (stored.store_revision, value)
}

fn cleanup(detail: &Detail) -> &StepRecord {
    detail
        .steps
        .iter()
        .find(|step| step.name == "onEnd")
        .unwrap()
}

fn queued(detail: &Detail) -> bool {
    detail
        .run
        .progress
        .step
        .as_ref()
        .is_some_and(|step| step.kind == "queue")
}

#[test]
fn project_controls_cannot_trigger_a_write_to_the_owners_store() {
    let def = Definition::parse(CLEAN).unwrap();
    assert!(!def.allows_project_start());
    assert!(!def.allows_project_cleanup());
    let local_value = Definition::parse(&CLEAN.replace(
        ON_END,
        "onEnd: (payload, end) => Effect.succeed(end.outcome),",
    ))
    .unwrap();
    assert!(local_value.allows_project_start());
    assert!(local_value.allows_project_cleanup());

    // An owner can already have a project run waiting when a paired
    // operator connects. Neither a signal nor a cancel may reach this store.
    let mut host = Host::new(TEXT);
    host.request(define(CLEAN));
    host.restart_managed();
    let space = host.engine.spaces().remove(0);
    let run = begin(&host, "private", 1_000).run;
    let run_id = run.run_id.parse().unwrap();
    {
        let mut registry = lock(host.engine.workflow_store().unwrap());
        let waiting = &mut registry.book.runs[0];
        waiting.project = Some(space.id());
        waiting.key = Some("trigger:hook:triage:once".to_owned());
    }
    for control in [
        ProjectControl::Signal {
            run_id,
            wait: "go".into(),
            value: json!("ok"),
            signal_id: None,
        },
        ProjectControl::Cancel {
            run_id,
            reason: None,
        },
    ] {
        assert!(
            host.engine
                .control_project_workflow(&space, control, &globe_core::git::Stop::default())
                .is_err()
        );
    }
    assert_eq!(show(&host, &run.run_id).run.status, Status::Waiting);
    assert_eq!(ended(&host).1, Value::Null);
}

#[test]
fn a_full_book_can_cancel_then_free_room_for_its_cleanup() {
    let host = Host::new(TEXT);
    host.request(define(CLEAN));
    host.request(define(
        r#"{"name":"copy","version":1,"steps":[{"kind":"step","name":"text","value":"{{input.name}}"}]}"#,
    ));
    let mut start = start("clean", "large", None);
    let Action::Start { input, .. } = &mut start else {
        unreachable!()
    };
    *input = json!({"name":"x".repeat(32_000)});
    let running = at(&host, start, 1_000).detail.unwrap().run;
    let oldest = {
        let mut registry = lock(host.engine.workflow_store().unwrap());
        let mut next = registry.book.clone();
        let mut remaining = store::LIMIT - serde_json::to_vec(&next).unwrap().len();
        // Leave room for the cancellation and cleanup record, but not the
        // 32 KB store update. Include the array separators in the budget.
        while remaining > 12_000 {
            let size = ((remaining - 8_000) / 2).min(60_000);
            let filler = Entry::new(
                &next,
                next.definition("copy", None).unwrap(),
                StartScope::Project(None),
                None,
                None,
                json!({"name":"f".repeat(size)}),
                ms(1_000),
            )
            .unwrap();
            remaining -= serde_json::to_vec(&filler).unwrap().len() + 1;
            next.runs.push(filler);
            assert!(next.runs.len() <= MAX_RUNS);
        }
        let old = next.runs[1].summary(false);
        registry.save(next, ms(1_000), true).unwrap();
        old
    };
    let cancelled = at(&host, running.change(cancel("")), 2_000).detail.unwrap();
    assert_eq!(cancelled.run.status, Status::Cancelled);
    assert_eq!(cleanup(&cancelled).status, StepStatus::Running);
    assert_eq!(ended(&host).1, Value::Null);
    at(&host, oldest.change(Change::Forget), 3_000);
    assert_eq!(
        cleanup(&show(&host, &running.run_id)).status,
        StepStatus::Completed
    );
    assert_eq!(ended(&host).1.as_array().unwrap().len(), 1);
}

#[test]
fn cleanup_runs_once_for_each_way_a_run_ends() {
    let mut host = Host::new(TEXT);
    host.request(define(CLEAN));
    let mut ids = Vec::new();
    for (key, change, status) in [
        ("done", Some("done"), Status::Completed),
        ("stop", Some("stop"), Status::Stopped),
        ("skip", Some("skip"), Status::Skipped),
        ("cancel", None, Status::Cancelled),
    ] {
        let started = begin(&host, key, 1_000);
        assert_eq!(started.run.status, Status::Waiting);
        assert!(started.steps.iter().all(|step| step.name != "onEnd"));
        let change = match change {
            Some(value) => Change::Deliver {
                name: "go".into(),
                value: json!(value),
            },
            None => cancel(""),
        };
        let finished = at(&host, started.run.change(change), 2_000).detail.unwrap();
        assert_eq!(finished.run.status, status, "{key}");
        let record = cleanup(&finished);
        assert_eq!(
            (record.status, record.kind.as_str(), record.attempts),
            (StepStatus::Completed, "store", 1)
        );
        assert_eq!(finished.steps.last().unwrap().name, "onEnd");
        ids.push(finished.run.run_id.clone());
    }
    let expected = json!([
        "Globe:completed:-",
        "Globe:stopped:stopped here",
        "Globe:skipped:skipped here",
        "Globe:cancelled:Cancelled by the user.",
    ]);
    assert_eq!(ended(&host), (4, expected.clone()));
    assert_eq!(show(&host, &ids[0]).run.result, Some(json!("done")));
    host.restart();
    for id in &ids {
        advance(&host, 100_000_000, id);
    }
    host.engine.advance_workflows(Timestamp::now()).unwrap();
    assert_eq!(ended(&host), (4, expected));
}

#[test]
fn a_failed_cleanup_retries_then_pauses_and_resume_repeats_only_the_cleanup() {
    let mut host = Host::new(TEXT);
    host.request(define(&CLEAN.replace(
        "version: 1,",
        r#"version: 1, resumeAfter: ["10 seconds"],"#,
    )));
    put(&host, json!(5), 500);
    let started = begin(&host, "key", 1_000);
    let id = started.run.run_id.clone();
    let ending = deliver(&host, &started.run, "done", 2_000);
    assert_eq!(ending.run.status, Status::Running);
    assert_eq!(ending.run.result, None);
    assert!(
        ending
            .run
            .detail
            .as_ref()
            .unwrap()
            .starts_with("Retry 1 of 3 at")
    );
    assert_eq!(ending.run.progress.step.as_ref().unwrap().name, "onEnd");
    let record = cleanup(&ending);
    assert_eq!(
        (record.status, record.attempts, record.failures.len()),
        (StepStatus::Running, 2, 1)
    );
    host.restart();
    for (time, attempts) in [(3_999, 2), (4_000, 3), (7_999, 3), (8_000, 4)] {
        assert_eq!(
            cleanup(&advance(&host, time, &id)).attempts,
            attempts,
            "{time}"
        );
    }
    let paused = advance(&host, 16_000, &id);
    assert_eq!(paused.run.status, Status::Paused);
    assert_eq!(paused.run.pauses, 1);
    let record = cleanup(&paused);
    assert_eq!(
        (record.status, record.attempts, record.failures.len()),
        (StepStatus::Failed, 4, 3)
    );
    assert!(record.detail.is_some());
    assert_eq!(paused.run.detail, record.detail);
    // resumeAfter belongs to the body. A person decides about a cleanup.
    host.restart();
    assert_eq!(
        advance(&host, 1_000_000, &id).run.revision,
        paused.run.revision
    );
    put(&host, json!(["kept"]), 1_000_001);
    let done = at(&host, paused.run.change(Change::Resume), 1_000_002)
        .detail
        .unwrap();
    assert_eq!(done.run.status, Status::Completed);
    assert_eq!(done.run.result, Some(json!("done")));
    assert_eq!(done.run.pauses, 1);
    let go = done.steps.iter().find(|step| step.name == "go").unwrap();
    assert_eq!(go.attempts, 1);
    let record = cleanup(&done);
    assert_eq!(
        (record.status, record.attempts, record.failures.len()),
        (StepStatus::Completed, 5, 4)
    );
    assert!(!record.failures[3].retrying);
    assert_eq!(ended(&host), (3, json!(["kept", "Globe:completed:-"])));
}

#[test]
fn a_pause_owes_no_cleanup_until_the_run_is_cancelled() {
    let mut host = Host::new(TEXT);
    host.request(define(PARSE));
    let started = at(&host, start("parse", "key", None), 1_000)
        .detail
        .unwrap();
    let paused = deliver(&host, &started.run, "oops", 2_000);
    assert_eq!(paused.run.status, Status::Paused);
    assert!(paused.steps.iter().all(|step| step.name != "onEnd"));
    host.restart();
    advance(&host, 100_000, &paused.run.run_id);
    assert_eq!(ended(&host), (0, Value::Null));
    let cancelled = at(
        &host,
        paused.run.change(cancel("No longer needed.")),
        200_000,
    )
    .detail
    .unwrap();
    assert_eq!(cancelled.run.status, Status::Cancelled);
    assert_eq!(cleanup(&cancelled).status, StepStatus::Completed);
    assert_eq!(
        ended(&host),
        (1, json!(["Globe:cancelled:No longer needed."]))
    );
}

#[test]
fn a_cancelled_cleanup_follows_its_schedule_then_releases_the_version() {
    let mut host = Host::new(TEXT);
    host.request(define(CLEAN));
    put(&host, json!(5), 500);
    let started = begin(&host, "key", 1_000);
    let id = started.run.run_id.clone();
    let cancelled = at(&host, started.run.change(cancel("")), 2_000)
        .detail
        .unwrap();
    assert_eq!(cancelled.run.status, Status::Cancelled);
    assert_eq!(
        cancelled.run.detail.as_deref(),
        Some("Cancelled by the user.")
    );
    assert_eq!(cleanup(&cancelled).attempts, 2);
    let delete = Action::Delete {
        name: "clean".into(),
        version: 1,
    };
    let refused = host.engine.workflow_at(delete.clone(), ms(3_000));
    assert!(refused.unwrap_err().contains("onEnd"));
    let forget = host
        .engine
        .workflow_at(cancelled.run.change(Change::Forget), ms(3_000));
    assert!(forget.unwrap_err().contains("onEnd"));
    host.restart();
    for (time, attempts) in [(301_999, 2), (302_000, 3), (1_502_000, 4), (6_302_000, 5)] {
        assert_eq!(
            cleanup(&advance(&host, time, &id)).attempts,
            attempts,
            "{time}"
        );
    }
    let last = advance(&host, 24_302_000, &id);
    let record = cleanup(&last);
    assert_eq!(
        (record.status, record.attempts, record.failures.len()),
        (StepStatus::Failed, 5, 4)
    );
    assert_eq!((last.run.status, last.run.pauses), (Status::Cancelled, 0));
    assert_eq!(
        advance(&host, 100_000_000, &id).run.revision,
        last.run.revision
    );
    assert_eq!(ended(&host), (1, json!(5)));
    host.engine.workflow_at(delete, ms(100_000_001)).unwrap();
    host.restart();
    let kept = show(&host, &id);
    assert_eq!(cleanup(&kept).status, StepStatus::Failed);
    at(&host, kept.run.change(Change::Forget), 100_000_002);
    assert!(host.request(Action::List).runs.is_empty());
}

#[test]
fn cancelling_a_run_paused_at_its_cleanup_starts_the_cancelled_schedule() {
    let mut host = Host::new(TEXT);
    host.request(define(CLEAN));
    put(&host, json!(5), 500);
    let started = begin(&host, "key", 1_000);
    let id = started.run.run_id.clone();
    deliver(&host, &started.run, "done", 2_000);
    advance(&host, 4_000, &id);
    advance(&host, 8_000, &id);
    let paused = advance(&host, 16_000, &id);
    assert_eq!(paused.run.status, Status::Paused);
    let cancelled = at(&host, paused.run.change(cancel("Stop it.")), 20_000)
        .detail
        .unwrap();
    assert_eq!(cancelled.run.status, Status::Cancelled);
    let record = cleanup(&cancelled);
    assert_eq!(
        (record.status, record.attempts, record.failures.len()),
        (StepStatus::Running, 6, 5)
    );
    assert!(
        record
            .detail
            .as_ref()
            .unwrap()
            .starts_with("Retry 1 of 4 at")
    );
    let resume = cancelled.run.change(Change::Resume);
    assert!(host.engine.workflow_at(resume, ms(21_000)).is_err());
    put(&host, json!([]), 22_000);
    host.restart();
    assert_eq!(
        cleanup(&advance(&host, 319_999, &id)).status,
        StepStatus::Running
    );
    let cleaned = advance(&host, 320_000, &id);
    assert_eq!(cleanup(&cleaned).status, StepStatus::Completed);
    assert_eq!(ended(&host).1, json!(["Globe:cancelled:Stop it."]));
}

#[test]
fn a_run_keeps_its_place_through_cleanup_and_a_cancel_gives_it_back() {
    let mut host = Host::new(TEXT);
    host.request(define(
        &CLEAN.replace("version: 1,", "version: 1, concurrency: 1,"),
    ));
    put(&host, json!(5), 500);
    let first = begin(&host, "first", 1_000);
    let second = begin(&host, "second", 1_000);
    assert!(!queued(&first));
    assert!(queued(&second));
    let ending = deliver(&host, &first.run, "done", 2_000);
    assert_eq!(ending.run.status, Status::Running);
    host.restart();
    assert!(queued(&show(&host, &second.run.run_id)));
    let cancelled = at(&host, ending.run.change(cancel("")), 3_000)
        .detail
        .unwrap();
    assert_eq!(cancelled.run.status, Status::Cancelled);
    let record = cleanup(&cancelled);
    assert_eq!(
        (record.status, record.attempts, record.failures.len()),
        (StepStatus::Running, 3, 2)
    );
    let admitted = show(&host, &second.run.run_id);
    assert!(!queued(&admitted));
    assert_eq!(admitted.run.progress.step.as_ref().unwrap().name, "go");
    put(&host, json!([]), 4_000);
    let cleaned = advance(&host, 303_000, &first.run.run_id);
    assert_eq!(cleanup(&cleaned).status, StepStatus::Completed);
    // The cancel came first, so the cleanup heard of the cancel.
    assert_eq!(
        ended(&host).1,
        json!(["Globe:cancelled:Cancelled by the user."])
    );
}

#[test]
fn a_resumed_cleanup_takes_back_its_place_before_it_runs() {
    let mut host = Host::new(TEXT);
    host.request(define(
        &CLEAN.replace("version: 1,", "version: 1, concurrency: 1,"),
    ));
    put(&host, json!(5), 500);
    let first = begin(&host, "first", 1_000);
    let second = begin(&host, "second", 1_000);
    let id = first.run.run_id.clone();
    deliver(&host, &first.run, "done", 2_000);
    advance(&host, 4_000, &id);
    advance(&host, 8_000, &id);
    let paused = advance(&host, 16_000, &id);
    assert_eq!(paused.run.status, Status::Paused);
    // A paused run holds no place, so the next run goes in.
    let admitted = show(&host, &second.run.run_id);
    assert_eq!(admitted.run.progress.step.as_ref().unwrap().name, "go");
    let resumed = at(&host, paused.run.change(Change::Resume), 17_000)
        .detail
        .unwrap();
    assert_eq!(resumed.run.status, Status::Waiting);
    assert_eq!(resumed.run.detail.as_deref(), Some("Queued for clean."));
    let step = resumed.run.progress.step.as_ref().unwrap();
    assert_eq!((step.name.as_str(), step.kind.as_str()), ("onEnd", "queue"));
    host.restart();
    put(&host, json!([]), 18_000);
    let current = show(&host, &second.run.run_id);
    deliver(&host, &current.run, "done", 19_000);
    let done = show(&host, &id);
    assert_eq!(done.run.status, Status::Completed);
    assert_eq!(done.run.result, Some(json!("done")));
    assert_eq!(cleanup(&done).attempts, 5);
    assert_eq!(
        ended(&host).1,
        json!(["Globe:completed:-", "Globe:completed:-"])
    );
}

#[test]
fn an_owed_cleanup_waits_through_a_restart_and_the_automation_switch() {
    let mut host = Host::new(TEXT);
    host.request(define(CLEAN));
    let started = begin(&host, "key", 1_000);
    let id = started.run.run_id.clone();
    at(&host, Action::Enable(false), 2_000);
    let cancelled = at(&host, started.run.change(cancel("")), 3_000)
        .detail
        .unwrap();
    assert_eq!(cancelled.run.status, Status::Cancelled);
    assert_eq!(cleanup(&cancelled).status, StepStatus::Running);
    host.restart();
    assert_eq!(
        cleanup(&advance(&host, 10_000, &id)).status,
        StepStatus::Running
    );
    assert_eq!(ended(&host), (0, Value::Null));
    at(&host, Action::Enable(true), 20_000);
    assert_eq!(cleanup(&show(&host, &id)).status, StepStatus::Completed);
    let expected = json!(["Globe:cancelled:Cancelled by the user."]);
    assert_eq!(ended(&host), (1, expected.clone()));
    host.restart();
    advance(&host, 100_000_000, &id);
    assert_eq!(ended(&host), (1, expected));
}

#[test]
fn a_cleanup_that_cannot_be_saved_leaves_no_store_change_and_runs_once_later() {
    let mut host = Host::new(TEXT);
    host.request(define(CLEAN));
    put(&host, json!(5), 500);
    let started = begin(&host, "key", 1_000);
    let id = started.run.run_id.clone();
    deliver(&host, &started.run, "done", 2_000);
    put(&host, json!(["kept"]), 3_000);
    let data = host.dir.path().join("data");
    let path = data.join(store::FILE);
    let before = fs::read(&path).unwrap();
    let backup = data.join("preserved");
    fs::rename(&path, &backup).unwrap();
    fs::create_dir(&path).unwrap();
    let result = host.engine.advance_workflows(ms(4_000));
    fs::remove_dir(&path).unwrap();
    fs::rename(&backup, &path).unwrap();
    assert!(result.is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    let waiting = show(&host, &id);
    assert_eq!(waiting.run.status, Status::Running);
    assert_eq!(cleanup(&waiting).attempts, 2);
    assert_eq!(ended(&host), (2, json!(["kept"])));
    let done = advance(&host, 4_000, &id);
    assert_eq!(done.run.status, Status::Completed);
    let expected = json!(["kept", "Globe:completed:-"]);
    assert_eq!(ended(&host), (3, expected.clone()));
    host.restart();
    assert_eq!(ended(&host), (3, expected));
    assert_eq!(cleanup(&show(&host, &id)).status, StepStatus::Completed);
}

#[test]
fn a_parent_reads_its_child_only_after_the_child_cleans_up() {
    let mut host = Host::new(TEXT);
    host.request(define(CLEAN));
    host.request(define(PARENT));
    put(&host, json!(5), 500);
    let parent = at(&host, start("parent", "key", None), 1_000)
        .detail
        .unwrap();
    assert_eq!(parent.run.status, Status::Waiting);
    let child = host
        .request(Action::List)
        .runs
        .into_iter()
        .find(|run| run.parent_run_id.is_some())
        .unwrap();
    let ending = deliver(&host, &child, "done", 2_000);
    assert_eq!(ending.run.status, Status::Running);
    host.restart();
    assert_eq!(show(&host, &parent.run.run_id).run.status, Status::Waiting);
    put(&host, json!([]), 3_000);
    let collected = advance(&host, 4_000, &parent.run.run_id);
    assert_eq!(collected.run.status, Status::Completed);
    assert_eq!(collected.run.result, Some(json!("completed")));
    assert_eq!(show(&host, &child.run_id).run.result, Some(json!("done")));
    assert_eq!(ended(&host).1, json!(["Globe:completed:-"]));
}

#[test]
fn a_hand_edited_cleanup_is_refused_and_the_file_left_unchanged() {
    let mut host = Host::new(TEXT);
    host.request(define(CLEAN));
    put(&host, json!(5), 500);
    let started = begin(&host, "key", 1_000);
    deliver(&host, &started.run, "done", 2_000);
    host.engine.shutdown();
    let data = host.dir.path().join("data");
    let path = data.join(store::FILE);
    let original = fs::read(&path).unwrap();
    let good: Value = serde_json::from_slice(&original).unwrap();
    assert_eq!(good["runs"][0]["phase"], json!("ending"));
    assert_eq!(good["runs"][0]["onEnd"]["until"], json!(4_000));
    let edits: [fn(&mut Value); 6] = [
        |run| run["onEnd"]["until"] = json!(4_001),
        |run| run["onEnd"]["tries"] = json!(9),
        |run| {
            run.as_object_mut().unwrap().remove("onEnd");
        },
        |run| run["onEnd"]["step"]["kind"] = json!("step"),
        |run| run["onEnd"]["then"] = json!({"cancelled": "edited"}),
        |run| run["onEnd"]["step"]["threadId"] = json!(Uuid::new_v4().to_string()),
    ];
    for edit in edits {
        let mut damaged = good.clone();
        edit(&mut damaged["runs"][0]);
        let bytes = serde_json::to_vec(&damaged).unwrap();
        let file = crate::saved_file::prepare(&data, |out| std::io::Write::write_all(out, &bytes))
            .unwrap();
        file.persist(&path).unwrap();
        assert!(saved(&data, Action::List).is_err());
        host.engine = Host::open(host.dir.path());
        assert!(request(&host.engine, Action::List).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        host.engine.shutdown();
    }
    let file =
        crate::saved_file::prepare(&data, |out| std::io::Write::write_all(out, &original)).unwrap();
    file.persist(&path).unwrap();
    host.engine = Host::open(host.dir.path());
    assert_eq!(show(&host, &started.run.run_id).run.status, Status::Running);
}

#[test]
fn a_workflow_without_on_end_saves_no_cleanup_record() {
    let host = Host::new(TEXT);
    host.request(define(GATE));
    let started = host.request(start("release", "key", None)).detail.unwrap();
    let done = host
        .request(started.run.change(Change::Signal {
            name: "ship".into(),
            choice: "Ship".into(),
            reason: None,
        }))
        .detail
        .unwrap();
    assert_eq!(done.run.status, Status::Completed);
    assert!(done.steps.iter().all(|step| step.name != "onEnd"));
    let text = fs::read_to_string(host.dir.path().join("data").join(store::FILE)).unwrap();
    assert!(!text.contains("\"onEnd\"") && !text.contains("\"ending\""));
}

#[test]
fn on_end_reads_the_payload_and_the_ending_but_nothing_from_the_body() {
    assert!(CLEAN.contains(ON_END));
    for (form, kind) in [
        ("onEnd: () => Effect.void,", "step"),
        ("onEnd: (item) => Effect.succeed(item.name),", "step"),
        (
            "onEnd: (_, end) => Effect.sync(() => `${end.id} ${end.outcome}`),",
            "step",
        ),
        (
            r#"onEnd: (payload, end) => T3.store.entry("last", Schema.String).set(end.outcome),"#,
            "store",
        ),
        ("onEnd: (payload, end,) => ended.delete,", "store"),
    ] {
        let source = CLEAN.replace(ON_END, form);
        let definition =
            Definition::parse(&source).unwrap_or_else(|error| panic!("{form}: {error}"));
        assert_eq!(definition.on_end().unwrap().kind(), kind, "{form}");
        let saved = serde_json::to_string(&definition).unwrap();
        assert_eq!(Definition::parse(&saved).unwrap(), definition);
    }
    for form in [
        "onEnd: cleanup,",
        "onEnd: Effect.fn(function* () {}),",
        "onEnd: (payload, end) => { return 1; },",
        "onEnd: (payload, end)\n  => Effect.void,",
        "onEnd: (payload, payload) => Effect.void,",
        "onEnd: (payload, end) => Effect.succeed(go),",
        "onEnd: (payload, end) => Effect.succeed(end.typo),",
        r#"onEnd: (payload, end) => wait("later", { returns: Schema.String }),"#,
        "onEnd: (payload, end) => stop(end.id),",
        "onEnd: () => Effect.void, onEnd: () => Effect.void,",
    ] {
        let source = CLEAN.replace(ON_END, form);
        assert!(Definition::parse(&source).is_err(), "{form}");
    }
    let early = CLEAN
        .replace(ON_END, "")
        .replace("version: 1,", "version: 1, onEnd: () => Effect.void,");
    let error = Definition::parse(&early).unwrap_err();
    assert!(error.contains("payload before onEnd"), "{error}");
}

#[test]
fn a_t3_parent_cannot_reach_the_store_through_a_child_cleanup() {
    let host = Host::new(TEXT);
    host.request(define(CLEAN));
    let error = request(&host.engine, define(BOSS)).unwrap_err();
    assert!(error.contains("store access"), "{error}");
    let quiet = CLEAN.replace("\"clean\"", "\"quiet\"").replace(
        ON_END,
        "onEnd: (payload, end) => Effect.succeed(end.outcome),",
    );
    host.request(define(&quiet));
    host.request(define(&BOSS.replace("\"clean\"", "\"quiet\"")));
}
