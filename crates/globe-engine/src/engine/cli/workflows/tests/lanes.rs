//! Agents written side by side in a concurrent `Effect.all` run at the same
//! time, inside their limits, and every prompt still goes out once. Runs that
//! nobody approved for that keep their groups in order.
use super::*;
use crate::engine::cli::schedules::Schedule;
use serde_json::json;
use std::time::Instant;

const LIMIT: &str = include_str!("../../../../../../../fixtures/claude-code/usage-limit.jsonl");

fn side_by_side(name: &str, tasks: &[&str], options: &str) -> String {
    let members: Vec<String> = tasks
        .iter()
        .map(|task| format!("agent(\"{task}\", {{ brief: \"Task {task}\" }})"))
        .collect();
    format!(
        r#"const {{ workflow, agent }} = T3;
workflow("{name}", {{ version: 1, payload: Schema.Struct({{ name: Schema.String }}) }},
  Effect.fn(function* (payload) {{
    yield* Effect.all([{}]{options});
  }}));"#,
        members.join(", ")
    )
}

/// A CLI that notes each prompt in `seen`, then answers only once the file
/// named after its task is in the project folder.
fn gated(tasks: &[&str]) -> String {
    let mut work = String::from("printf '%s\\n' \"$line\" >> seen\n");
    for task in tasks {
        let hold = common::hold(task);
        work.push_str(&format!(
            "case \"$line\" in *'Task {task}'*) {} ;; esac\n",
            hold.trim_end()
        ));
    }
    common::on_prompt(TEXT, &work)
}

fn use_cli(host: &Host, script: &str) {
    globe_testing::script(&host.dir.path().join("replay"), script);
}

fn release(host: &Host, task: &str) {
    fs::write(host.dir.path().join("project").join(task), "").unwrap();
}

fn seen(host: &Host, task: &str) -> usize {
    fs::read_to_string(host.dir.path().join("project/seen"))
        .unwrap_or_default()
        .matches(&format!("Task {task}"))
        .count()
}

fn begin(host: &Host, workflow: &str) -> String {
    host.request(Action::Start {
        workflow: workflow.into(),
        version: None,
        project: Some(host.engine.spaces()[0].id()),
        input: json!({"name": "Globe"}),
        key: None,
        subject: None,
    })
    .detail
    .unwrap()
    .run
    .run_id
}

fn show(host: &Host, id: &str) -> Detail {
    host.request(Action::Show { run_id: id.into() })
        .detail
        .unwrap()
}

fn step<'a>(detail: &'a Detail, name: &str) -> Option<&'a StepRecord> {
    detail.steps.iter().find(|step| step.name == name)
}

// Advance the host until the run shows what the test waits for.
fn until(host: &Host, id: &str, done: impl Fn(&Detail) -> bool) -> Detail {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        host.engine.advance_workflows(Timestamp::now()).unwrap();
        let detail = show(host, id);
        if done(&detail) {
            return detail;
        }
        assert!(Instant::now() < deadline, "{detail:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// Wait without advancing, so no new prompt can go out.
fn eventually(done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while !done() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn idle(host: &Host, passes: usize) {
    for _ in 0..passes {
        host.engine.advance_workflows(Timestamp::now()).unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn saved_run(host: &Host, id: &str) -> Entry {
    let registry = lock(host.engine.workflow_store().unwrap());
    let run = registry.book.runs.iter().find(|run| run.run_id == id);
    run.unwrap().clone()
}

#[test]
fn two_agents_side_by_side_are_out_together_and_journal_as_in_order() {
    let host = Host::new(TEXT);
    use_cli(&host, &gated(&["left", "right"]));
    let pair = side_by_side("pair", &["left", "right"], ", { concurrency: 2 }");
    host.request(define(&pair));
    let id = begin(&host, "pair");
    // Both agents have their prompts and neither has replied.
    let both = until(&host, &id, |_| {
        seen(&host, "left") + seen(&host, "right") == 2
    });
    assert_eq!(both.run.status, Status::Running);
    assert!(
        both.steps
            .iter()
            .all(|step| step.status == StepStatus::Running)
    );
    assert_eq!(host.threads().len(), 2);
    assert!(
        host.threads()
            .iter()
            .all(|thread| thread.state() != ThreadState::Done)
    );
    release(&host, "left");
    release(&host, "right");
    let done = until(&host, &id, |detail| detail.run.status.ended());
    assert_eq!(done.run.status, Status::Completed);
    assert!(saved_run(&host, &id).lanes.is_empty());

    host.request(define(&side_by_side("single", &["left", "right"], "")));
    let order = begin(&host, "single");
    let order = until(&host, &order, |detail| detail.run.status.ended());
    let journal = |detail: &Detail| {
        detail
            .steps
            .iter()
            .map(|s| {
                (
                    s.name.clone(),
                    s.kind.clone(),
                    s.status,
                    s.attempts,
                    s.result.clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(journal(&done), journal(&order));
    assert_eq!((seen(&host, "left"), seen(&host, "right")), (2, 2));
}

#[test]
fn a_group_never_has_more_agents_out_than_its_concurrency() {
    let host = Host::new(TEXT);
    use_cli(&host, &gated(&["one", "two", "three"]));
    let trio = side_by_side("trio", &["one", "two", "three"], ", { concurrency: 2 }");
    host.request(define(&trio));
    let id = begin(&host, "trio");
    until(&host, &id, |_| seen(&host, "one") + seen(&host, "two") == 2);
    idle(&host, 5);
    let held = show(&host, &id);
    assert!(step(&held, "three").is_none(), "{held:?}");
    assert_eq!(host.threads().len(), 2);
    release(&host, "one");
    let third = until(&host, &id, |_| seen(&host, "three") == 1);
    assert_eq!(step(&third, "one").unwrap().status, StepStatus::Completed);
    assert_eq!(step(&third, "two").unwrap().status, StepStatus::Running);
    assert_eq!(host.threads().len(), 3);
    release(&host, "two");
    release(&host, "three");
    let done = until(&host, &id, |detail| detail.run.status.ended());
    assert_eq!(done.run.status, Status::Completed);
    assert_eq!(
        ["one", "two", "three"].map(|task| seen(&host, task)),
        [1, 1, 1]
    );
}

#[test]
fn a_host_sends_at_most_four_workflow_agents_at_once() {
    let host = Host::new(TEXT);
    let tasks = ["p1", "p2", "p3", "p4", "p5"];
    use_cli(&host, &gated(&tasks));
    let many = side_by_side("many", &tasks, ", { concurrency: \"unbounded\" }");
    host.request(define(&many));
    let id = begin(&host, "many");
    let out = |host: &Host| tasks.iter().map(|task| seen(host, task)).sum::<usize>();
    until(&host, &id, |_| out(&host) == 4);
    idle(&host, 5);
    let held = show(&host, &id);
    assert_eq!(seen(&host, "p5"), 0);
    assert!(step(&held, "p5").is_some_and(|step| step.thread_id.is_none()));
    assert_eq!(host.threads().len(), 4);
    release(&host, "p1");
    until(&host, &id, |_| seen(&host, "p5") == 1);
    assert_eq!(host.threads().len(), 5);
    for task in &tasks[1..] {
        release(&host, task);
    }
    let done = until(&host, &id, |detail| detail.run.status.ended());
    assert_eq!(done.run.status, Status::Completed);
    assert_eq!(tasks.map(|task| seen(&host, task)), [1; 5]);
}

#[test]
fn lost_receipts_pause_their_lanes_and_resume_only_rechecks_them() {
    let mut host = Host::new(TEXT);
    use_cli(&host, &gated(&["left", "right"]));
    let pair = side_by_side("pair", &["left", "right"], ", { concurrency: 2 }");
    host.request(define(&pair));
    let id = begin(&host, "pair");
    until(&host, &id, |_| {
        seen(&host, "left") + seen(&host, "right") == 2
    });
    release(&host, "left");
    release(&host, "right");
    for thread in host.threads() {
        host.wait(&thread, ThreadState::Done);
    }
    // The saved lanes open again, but the receipts are gone.
    let retained = host.detach_archive();
    let data = host.dir.path().join("data");
    let paused = until(&host, &id, |detail| detail.run.status == Status::Paused);
    assert!(paused.run.uncertain, "{:?}", paused.run);
    assert!(request(&host.engine, paused.run.change(Change::Retry)).is_err());
    host.request(paused.run.change(Change::Resume));
    let again = until(&host, &id, |detail| detail.run.status == Status::Paused);
    assert!(again.run.uncertain);
    assert!(host.threads().is_empty());

    host.engine.shutdown();
    fs::copy(data.join(store::FILE), retained.join(store::FILE)).unwrap();
    fs::rename(&data, host.dir.path().join("without-receipt")).unwrap();
    fs::rename(&retained, &data).unwrap();
    host.engine = Host::open(host.dir.path());
    host.request(again.run.change(Change::Resume));
    let done = until(&host, &id, |detail| detail.run.status.ended());
    assert_eq!(done.run.status, Status::Completed, "{:?}", done.run);
    assert_eq!(host.threads().len(), 2);
    assert_eq!((seen(&host, "left"), seen(&host, "right")), (1, 1));
    assert!(done.steps.iter().all(|step| step.attempts == 1));
}

#[test]
fn cancel_stops_every_live_lane_and_sends_nothing_new() {
    let host = Host::new(INTERRUPT);
    let pair = side_by_side("pair", &["left", "right"], ", { concurrency: 2 }");
    host.request(define(&pair));
    let id = begin(&host, "pair");
    until(&host, &id, |_| host.threads().len() == 2);
    let threads = host.threads();
    for thread in &threads {
        host.wait(thread, ThreadState::Waiting);
    }
    let waiting = until(&host, &id, |detail| detail.run.status == Status::Waiting);
    let visible = host
        .engine
        .project_workflows(
            waiting.run.project.as_deref().unwrap(),
            ProjectQuery::Read {
                run_id: id.parse().unwrap(),
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(visible["run"]["status"], "waiting");
    assert_eq!(visible["steps"].as_array().unwrap().len(), 2);
    assert!(
        visible["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["threadId"].is_null())
    );
    let cancelling = host.request(waiting.run.change(Change::Cancel {
        reason: Some("Changed plans".into()),
    }));
    let run = cancelling.detail.unwrap().run;
    assert!(run.cancelling && run.status == Status::Running, "{run:?}");
    host.engine.advance_workflows(Timestamp::now()).unwrap();
    for thread in &threads {
        host.wait(thread, ThreadState::Stopped);
    }
    let cancelled = until(&host, &id, |detail| detail.run.status.ended());
    assert_eq!(cancelled.run.status, Status::Cancelled);
    assert_eq!(cancelled.run.detail.as_deref(), Some("Changed plans"));
    assert!(
        cancelled
            .steps
            .iter()
            .all(|step| step.status == StepStatus::Failed)
    );
    assert!(!host.received().contains("control_response"));

    // A lane that was not sent yet never goes out.
    let later = side_by_side("later", &["first", "second"], ", { concurrency: 2 }");
    host.request(define(&later));
    let id = begin(&host, "later");
    let first = host.launch_with(ThreadState::Waiting, || {
        host.engine.advance_workflows(Timestamp::now()).unwrap();
    });
    let open = show(&host, &id);
    assert!(step(&open, "second").is_some_and(|step| step.thread_id.is_none()));
    host.request(open.run.change(Change::Cancel { reason: None }));
    host.engine.advance_workflows(Timestamp::now()).unwrap();
    host.wait(&first, ThreadState::Stopped);
    let cancelled = until(&host, &id, |detail| detail.run.status.ended());
    assert_eq!(cancelled.run.status, Status::Cancelled);
    assert_eq!(host.threads().len(), 3);
    assert!(!host.received().contains("Task second"));
}

/// Only the left member's first attempt fails. Process scheduling cannot
/// decide which of two simultaneous prompts receives the failure.
fn fails_first() -> String {
    let work = format!(
        "case \"$line\" in *'Task left'*)\nif mkdir first 2>/dev/null; then\n{}printf '%s\\n' \"$line\" | (\n{}\n)\nexit 0\nfi ;;\nesac\n{}",
        common::hold("fail"),
        common::replay(LIMIT, &[]),
        common::hold("go")
    );
    common::on_prompt(TEXT, &work)
}

#[test]
fn a_failed_lane_stops_new_work_keeps_its_siblings_reply_and_resume_repeats_only_it() {
    let host = Host::new(TEXT);
    use_cli(&host, &fails_first());
    host.request(define(
        r#"const { workflow, agent, within } = T3;
workflow("guarded", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* (payload) {
    yield* within("p", { limit: 1 }, Effect.all([
      agent("left", { brief: "Task left" }),
      agent("right", { brief: "Task right" }),
    ], { concurrency: 2 }));
  }));"#,
    ));
    let id = begin(&host, "guarded");
    until(&host, &id, |_| host.threads().len() == 2);
    release(&host, "fail");
    let failed = until(&host, &id, |detail| {
        step(detail, "left").is_some_and(|step| step.status == StepStatus::Failed)
    });
    // The sibling that was sent goes on. Nothing new starts.
    assert_eq!(failed.run.status, Status::Running, "{:?}", failed.run);
    assert_eq!(step(&failed, "right").unwrap().status, StepStatus::Running);
    release(&host, "go");
    let paused = until(&host, &id, |detail| detail.run.status == Status::Paused);
    assert!(!paused.run.uncertain);
    let right = step(&paused, "right").unwrap();
    assert_eq!(right.status, StepStatus::Completed);
    assert!(right.result.is_some());
    assert_eq!(host.threads().len(), 2);
    // Resuming takes back the pool's place, then repeats only the failed lane.
    host.request(paused.run.change(Change::Resume));
    let done = until(&host, &id, |detail| detail.run.status.ended());
    assert_eq!(done.run.status, Status::Completed, "{:?}", done.run);
    let left = step(&done, "left").unwrap();
    assert_eq!((left.attempts, left.failures.len()), (2, 1));
    assert_eq!(step(&done, "right").unwrap().attempts, 1);
    assert_eq!(host.threads().len(), 3);
    assert_eq!(host.received().matches("Task right").count(), 1);
}

#[test]
fn a_checkpoint_that_does_not_fit_pauses_its_lane_and_sends_nothing_new() {
    let host = Host::new(TEXT);
    use_cli(&host, &gated(&["left", "right"]));
    host.request(define(
        r#"{"name":"copy","version":1,"steps":[{"kind":"step","name":"text","value":"{{input.name}}"}]}"#,
    ));
    let pair = side_by_side("pair", &["left", "right"], ", { concurrency: 2 }");
    host.request(define(&pair));
    let id = begin(&host, "pair");
    host.engine.advance_workflows(Timestamp::now()).unwrap();
    eventually(|| seen(&host, "left") == 1);
    // Fill the room that ordinary saves have, as a long history would.
    let old = {
        let mut registry = lock(host.engine.workflow_store().unwrap());
        let now = Timestamp::now();
        let mut next = registry.book.clone();
        let record = Entry::new(
            &next,
            next.definition("copy", None).unwrap(),
            StartScope::Project(None),
            None,
            None,
            json!({"name": "x".repeat(SOURCE_LIMIT - 32)}),
            now,
        )
        .unwrap();
        for _ in 0..120 {
            let mut saved = record.clone();
            saved.run_id = Uuid::new_v4().to_string();
            next.runs.push(saved);
        }
        let oldest = next.runs.last().unwrap().run_id.clone();
        registry.save(next, now, true).unwrap();
        oldest
    };
    // The reply of the agent that is out can't be saved either.
    release(&host, "left");
    let paused = until(&host, &id, |detail| detail.run.status == Status::Paused);
    assert!(paused.run.uncertain, "{:?}", paused.run);
    assert_eq!(paused.run.detail.as_deref(), Some(store::FULL));
    assert_eq!(host.threads().len(), 1);
    assert_eq!(seen(&host, "right"), 0);

    host.request(show(&host, &old).run.change(Change::Forget));
    host.request(show(&host, &id).run.change(Change::Resume));
    release(&host, "right");
    let done = until(&host, &id, |detail| detail.run.status.ended());
    assert_eq!(done.run.status, Status::Completed, "{:?}", done.run);
    assert_eq!(host.threads().len(), 2);
    assert_eq!((seen(&host, "left"), seen(&host, "right")), (1, 1));
}

#[test]
fn a_run_saved_without_approval_for_lanes_keeps_its_group_in_order() {
    let mut host = Host::new(TEXT);
    use_cli(&host, &gated(&["left", "right"]));
    host.request(define(
        r#"const { workflow, agent, wait } = T3;
workflow("later", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* (payload) {
    yield* wait("go", { returns: Schema.Number });
    yield* Effect.all([
      agent("left", { brief: "Task left" }),
      agent("right", { brief: "Task right" }),
    ], { concurrency: 2 });
  }));"#,
    ));
    let id = begin(&host, "later");
    host.engine.shutdown();
    // An older build saved the same run, without the approval.
    let path = host.dir.path().join("data").join(store::FILE);
    let mut file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let run = file["runs"][0].as_object_mut().unwrap();
    assert_eq!(run.remove("parallel"), Some(json!(true)));
    assert!(!run.contains_key("lanes"));
    let bytes = serde_json::to_vec(&file).unwrap();
    let data = host.dir.path().join("data");
    let saved = crate::saved_file::prepare(&data, |out| std::io::Write::write_all(out, &bytes));
    saved.unwrap().persist(&path).unwrap();
    host.engine = Host::open(host.dir.path());

    let waiting = show(&host, &id);
    host.request(waiting.run.change(Change::Deliver {
        name: "go".into(),
        value: json!(1),
    }));
    until(&host, &id, |_| seen(&host, "left") == 1);
    idle(&host, 5);
    assert!(step(&show(&host, &id), "right").is_none());
    assert_eq!(host.threads().len(), 1);
    release(&host, "left");
    until(&host, &id, |_| seen(&host, "right") == 1);
    release(&host, "right");
    let done = until(&host, &id, |detail| detail.run.status.ended());
    assert_eq!(done.run.status, Status::Completed);
    assert!(!saved_run(&host, &id).parallel);
}

#[test]
fn a_run_without_groups_saves_exactly_the_fields_it_did_before() {
    let mut host = Host::new(TEXT);
    host.request(define(GATE));
    host.request(start("release", "plain", None));
    let pair = side_by_side("pair", &["left", "right"], "");
    host.request(define(&pair));
    begin(&host, "pair");
    host.engine.shutdown();
    let text = fs::read_to_string(host.dir.path().join("data").join(store::FILE)).unwrap();
    for field in ["\"parallel\"", "\"lanes\"", "\"group\""] {
        assert!(!text.contains(field), "{field}");
    }
    host.engine = Host::open(host.dir.path());
}

#[test]
fn edited_lanes_make_the_file_unreadable_and_leave_it_unchanged() {
    let mut host = Host::new(TEXT);
    let trio = side_by_side("trio", &["one", "two", "three"], ", { concurrency: 2 }");
    host.request(define(&trio));
    begin(&host, "trio");
    host.engine.shutdown();
    let data = host.dir.path().join("data");
    let path = data.join(store::FILE);
    let original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let lanes = &original["runs"][0]["lanes"];
    assert_eq!(lanes.as_array().unwrap().len(), 3);
    assert!(lanes[2].get("steps").is_none());
    let mut over_limit = original.clone();
    let mut third = lanes[1].clone();
    third["steps"][0]["name"] = json!("three");
    over_limit["runs"][0]["lanes"][2] = third;
    let mut unapproved = original.clone();
    unapproved["runs"][0]
        .as_object_mut()
        .unwrap()
        .remove("parallel");
    let mut paused = original.clone();
    paused["runs"][0]["phase"] = json!({"paused": {"uncertain": false}});
    let mut missing = original.clone();
    missing["runs"][0]["lanes"].as_array_mut().unwrap().pop();
    for damaged in [over_limit, unapproved, paused, missing] {
        let bytes = serde_json::to_vec(&damaged).unwrap();
        let file = crate::saved_file::prepare(&data, |out| std::io::Write::write_all(out, &bytes));
        file.unwrap().persist(&path).unwrap();
        assert!(saved(&data, Action::List).is_err());
        host.engine = Host::open(host.dir.path());
        assert!(!host.engine.poll_workflows());
        assert!(request(&host.engine, define(GATE)).is_err());
        assert!(host.threads().is_empty());
        host.engine.shutdown();
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    let bytes = serde_json::to_vec(&original).unwrap();
    let file = crate::saved_file::prepare(&data, |out| std::io::Write::write_all(out, &bytes));
    file.unwrap().persist(&path).unwrap();
    assert_eq!(saved(&data, Action::List).unwrap().runs.len(), 1);
    host.engine = Host::open(host.dir.path());
}

#[test]
fn an_approved_start_names_the_agents_that_run_at_once() {
    let host = Host::new(TEXT);
    use_cli(&host, &gated(&["left", "right"]));
    let pair = side_by_side("pair", &["left", "right"], ", { concurrency: 2 }");
    host.request(define(&pair));
    let begin = json!({
        "action": "start", "workflow": "pair", "input": {"name": "Globe"},
        "idempotencyKey": "once"
    });
    let actor = Uuid::new_v4().to_string();
    let started = agents::call(&host, &actor, begin, |review| {
        assert!(
            review
                .details
                .contains("Up to 2 agent steps run at the same time."),
            "{}",
            review.details
        );
        assert!(
            review
                .details
                .contains("left, right can work in the project folder at the same time.")
        );
        Ok(())
    })
    .unwrap();
    let id = started["run"]["runId"].as_str().unwrap();
    let run = saved_run(&host, id);
    assert!(run.parallel);
    assert_eq!(run.lanes.len(), 2);
}

#[test]
fn a_schedule_saved_before_lanes_keeps_its_runs_in_order() {
    let mut host = Host::new(TEXT);
    use_cli(&host, &gated(&["left", "right"]));
    host.request(define(
        r#"const { workflow, agent } = T3;
workflow("nightly", { version: 1, payload: T3.Tick },
  Effect.fn(function* (tick) {
    yield* Effect.all([
      agent("left", { brief: "Task left" }),
      agent("right", { brief: "Task right" }),
    ], { concurrency: 2 });
  }));"#,
    ));
    let due = Timestamp::now().as_millisecond() + 3_600_000;
    let schedule = |id: &str, at_ms: i64| {
        Action::Schedule(ScheduleRequest {
            id: id.into(),
            workflow: "nightly".into(),
            version: None,
            reviewed_source: None,
            project: Some(host.engine.spaces()[0].id()),
            subject: None,
            input: json!({}),
            schedule: Schedule::Once { at_ms },
        })
    };
    let (old, new) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    host.request(schedule(&old, due));
    host.request(schedule(&new, due + 1));
    host.engine.shutdown();
    let data = host.dir.path().join("data");
    let path = data.join(store::FILE);
    let mut file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for trigger in file["triggers"].as_array_mut().unwrap() {
        assert_eq!(trigger["parallel"], json!(true));
        if trigger["timer"]["id"] == json!(old) {
            trigger.as_object_mut().unwrap().remove("parallel");
        }
    }
    let bytes = serde_json::to_vec(&file).unwrap();
    let saved = crate::saved_file::prepare(&data, |out| std::io::Write::write_all(out, &bytes));
    saved.unwrap().persist(&path).unwrap();
    host.engine = Host::open(host.dir.path());
    let later = Timestamp::from_millisecond(due + 10_000).unwrap();
    host.engine.advance_workflows(later).unwrap();
    host.engine.advance_workflows(later).unwrap();
    let runs = lock(host.engine.workflow_store().unwrap())
        .book
        .runs
        .clone();
    let fired = |id: &str| {
        let prefix = format!("trigger:{id}:");
        let run = runs.iter().find(|run| {
            run.key
                .as_deref()
                .is_some_and(|key| key.starts_with(&prefix))
        });
        run.unwrap().clone()
    };
    let (old, new) = (fired(&old), fired(&new));
    assert!(!old.parallel && old.lanes.is_empty());
    assert_eq!(old.steps.last().unwrap().name, "left");
    assert!(new.parallel);
    assert_eq!(new.lanes.len(), 2);
}

#[test]
fn only_agents_and_calculations_that_share_no_thread_run_side_by_side() {
    let groups = |members: &str| {
        let source = format!(
            r#"const {{ workflow, agent, step, within }} = T3;
workflow("shape", {{ version: 1, payload: Schema.Struct({{ name: Schema.String }}) }},
  Effect.fn(function* (payload) {{
    const first = yield* agent("first", {{ brief: "Task first" }});
    {members};
  }}));"#
        );
        Definition::parse(&source).unwrap().groups().to_vec()
    };
    let a = r#"agent("a", { brief: "Task a" })"#;
    let b = r#"agent("b", { brief: "Task b" })"#;
    let value = r#"step("n", { returns: Schema.Number }, Effect.succeed(1))"#;
    let group = |first, lanes, limit| {
        vec![super::super::source::Group {
            first,
            lanes,
            limit,
        }]
    };
    let all = |members: &[&str], options: &str| {
        format!("yield* Effect.all([{}]{options})", members.join(", "))
    };
    assert_eq!(
        groups(&all(&[a, b], ", { concurrency: 2 }")),
        group(1, 2, 2)
    );
    assert_eq!(
        groups(&all(&[a, value, b], ", { concurrency: 'unbounded' }")),
        group(1, 3, 3)
    );
    assert_eq!(
        groups(&all(&[a, value, b], ", { concurrency: 2 }")),
        group(1, 3, 2)
    );
    let nested = format!(
        "yield* within('p', {{ limit: 2 }}, {})",
        all(&[a, b], ", { concurrency: 2 }").trim_start_matches("yield* ")
    );
    assert_eq!(groups(&nested), group(2, 2, 2));
    let continued = r#"agent("c", { thread: first.thread, brief: "Task c" })"#;
    let twice = r#"agent("d", { thread: first.thread, brief: "Task d" })"#;
    assert_eq!(
        groups(&all(&[a, continued], ", { concurrency: 2 }")),
        group(1, 2, 2)
    );
    let pooled = r#"within("q", { limit: 1 }, agent("e", { brief: "Task e" }))"#;
    for members in [
        all(&[a, b], ""),
        all(&[a, b], ", { concurrency: 1 }"),
        all(&[a, value], ", { concurrency: 2 }"),
        all(&[continued, twice], ", { concurrency: 2 }"),
        all(&[a, pooled], ", { concurrency: 2 }"),
    ] {
        assert!(groups(&members).is_empty(), "{members}");
    }
}
