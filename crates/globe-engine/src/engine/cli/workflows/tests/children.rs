use super::*;
use serde_json::json;

const CONFIRM: &str = r#"T3.workflow("confirm", {version:1, payload:Schema.String},
    Effect.fn(function* (item) {
        const ok = yield* T3.wait("ready", {returns:Schema.Boolean});
        return {item:item, ok:ok.value};
    }));"#;

const BATCH: &str = r#"const {invoke} = T3;
    T3.workflow("batch", {version:1, payload:Schema.Array(Schema.Array(Schema.String))},
    Effect.fn(function* (items) {
        for (const group of items) {
            for (const items of group) {
                const child = yield* invoke(`check-${items}`, {name:"confirm", version:1}, items);
                yield* T3.title(child.value.item);
            }
        }
        return items.length;
    }));"#;

#[test]
fn input_loop_children_review_and_resume_the_same_pinned_calls_once() {
    let mut host = Host::new(TEXT);
    host.request(define(CONFIRM));
    host.request(define(BATCH));
    let actor = Uuid::new_v4().to_string();
    let start = json!({"action":"start","workflow":"batch","idempotencyKey":"once",
        "input":[["web"],[],["ios"]]});
    let first = agents::call(&host, &actor, start.clone(), |review| {
        assert!(review.details.contains("2 child calls"));
        assert!(review.details.contains("check-web → confirm v1"));
        assert!(review.details.contains("check-ios → confirm v1"));
        Ok(())
    })
    .unwrap();
    let id = &first["run"]["runId"];
    let web = &first["steps"][0]["childRunId"];
    assert_eq!(first["children"][0]["runId"], *web);
    let signal = |host: &Host, child: &Value, ok: bool| {
        agents::call(
            host,
            &actor,
            json!({"action":"signal","runId":child,
            "wait":"ready","signalId":child,"value":ok}),
            |_| Ok(()),
        )
        .unwrap()
    };
    host.request(define(&CONFIRM.replace("version:1", "version:2")));
    signal(&host, web, true);
    host.restart();
    assert_eq!(signal(&host, web, true)["alreadyDelivered"], true);
    let second = agents::call(&host, &actor, start.clone(), |_| {
        panic!("duplicate approval")
    })
    .unwrap();
    assert_eq!(second["run"]["runId"], *id);
    assert_eq!(second["run"]["title"], "web");
    assert_eq!(second["steps"][1]["name"], "check-ios");
    let ios = &second["steps"][1]["childRunId"];
    assert_ne!(ios, web);
    assert_eq!(second["children"][0]["version"], 1);
    signal(&host, ios, false);
    host.restart();
    let done = agents::call(&host, &actor, start, |_| panic!("duplicate approval")).unwrap();
    assert_eq!(done["run"]["result"], 3);
    assert_eq!(done["run"]["title"], "ios");
    assert_eq!(done["steps"][0]["childRunId"], *web);
    assert_eq!(done["steps"][1]["childRunId"], *ios);
    assert_eq!(
        done["steps"][1]["result"]["value"],
        json!({"item":"ios","ok":false})
    );
    assert_eq!(host.request(Action::List).runs.len(), 3);
}

#[test]
fn input_loop_children_check_all_inputs_names_and_aggregate_steps_before_review() {
    let mut host = Host::new(TEXT);
    let actor = Uuid::new_v4().to_string();
    let begin = |items| json!({"action":"start","workflow":"batch","idempotencyKey":"once","input":[items]});
    let child = CONFIRM
        .replace(
            "payload:Schema.String",
            r#"payload:Schema.Literals(["a","b","c","d","e"])"#,
        )
        .replace(
            "const ok",
            &format!("{} const ok", "yield* T3.title(item);".repeat(6)),
        );
    assert!(request(&host.engine, define(BATCH)).is_err());
    host.request(define(&child));
    host.request(define(BATCH));
    let four = begin(json!(["a", "b", "c", "d"]));
    let declined = agents::call(&host, &actor, four.clone(), |review| {
        assert!(review.details.contains("4 child calls"));
        Err("Declined".into())
    });
    assert_eq!(declined.unwrap_err(), "Declined");
    for items in [
        json!(["a", 1]),
        json!(["a", "unknown"]),
        json!(["a", "a"]),
        json!(["a", "b", "c", "d", "e"]),
    ] {
        assert!(
            agents::call(&host, &actor, begin(items), |_| panic!(
                "invalid plan reached review"
            ))
            .is_err()
        );
    }
    let stale = agents::call(&host, &actor, begin(json!(["a"])), |_| {
        for name in ["batch", "confirm"] {
            host.request(Action::Delete {
                name: name.into(),
                version: 1,
            });
        }
        host.request(define(
            &child.replace("const ok", "yield* T3.title(item); const ok"),
        ));
        host.request(define(BATCH));
        Ok(())
    });
    assert_eq!(stale.unwrap_err(), machine::STALE);
    assert!(
        agents::call(&host, &actor, four, |_| panic!(
            "36 child steps reached review"
        ))
        .is_err()
    );
    assert!(host.request(Action::List).runs.is_empty());
    let empty = agents::call(&host, &actor, begin(json!([])), |review| {
        assert!(review.details.contains("0 child calls"));
        Ok(())
    })
    .unwrap();
    assert_eq!(empty["run"]["result"], 1);
    assert_eq!(empty["steps"], json!([]));
    host.restart();
    assert_eq!(host.request(Action::List).runs.len(), 1);
}

#[test]
fn input_loop_children_reject_dynamic_targets_and_effectful_children() {
    for invalid in [
        BATCH.replace(r#"name:"confirm""#, "name:items"),
        BATCH.replace(", version:1}", "}"),
        BATCH.replace(", version:1}", ", version:items}"),
        BATCH.replace(", version:1}", ", version:0}"),
        BATCH.replace("}, items);", "}, child.value);"),
        BATCH.replace("}, items);", "}, items, {key:'shared'});"),
        BATCH.replace(
            "for (const items of group)",
            "for (const items of ['fixed'])",
        ),
        BATCH.replace("const child =", "if (items === 'a') return; const child ="),
    ] {
        assert!(Definition::parse(&invalid).is_err(), "{invalid}");
    }
    let host = Host::new(TEXT);
    for source in [
        PIPELINE,
        r#"{"name":"explain","version":1,"steps":[{"kind":"store","name":"data","key":"private"}]}"#,
        r#"T3.workflow("explain",{version:1,payload:T3.Tick,triggers:[T3.every("5 minutes")]},() => Effect.succeed(true));"#,
    ] {
        host.request(define(source));
        assert!(request(&host.engine, define(&BATCH.replace("confirm", "explain"))).is_err());
        host.request(Action::Delete {
            name: "explain".into(),
            version: 1,
        });
    }
    host.request(define(CONFIRM));
    host.request(define(&BATCH.replace(
        "yield* T3.title(child.value.item);",
        "yield* T3.agent(`launch-${items}`, {brief:child.value.item});",
    )));
    let start =
        json!({"action":"start","workflow":"batch","idempotencyKey":"once","input":[["web"]]});
    assert!(
        agents::call(&host, &Uuid::new_v4().to_string(), start, |_| {
            panic!("a launch depending on an unknown child result reached approval")
        })
        .is_err()
    );
    assert!(host.request(Action::List).runs.is_empty());
    assert!(host.threads().is_empty());
}

#[test]
fn input_loop_children_require_conversation_review_even_for_an_empty_list() {
    use crate::engine::cli::schedules::Schedule;
    use globe_core::git::Stop;
    let mut host = Host::new(TEXT);
    let source = r#"T3.workflow("batch", {version:1, payload:Schema.Struct({
        jobs:Schema.optional(Schema.Array(Schema.Struct({id:Schema.String, target:Schema.String}))),
        scheduledAt:Schema.optional(Schema.String)
    })}, Effect.fn(function* (p) {
        for (const job of p.jobs ?? [])
            yield* T3.invoke(job.id, {name:"confirm", version:1}, job.target);
    }));"#;
    host.request(define(CONFIRM));
    host.request(define(source));
    host.restart_managed();
    let space = host.engine.spaces().remove(0);
    let begin = json!({"action":"start","workflow":"batch","idempotencyKey":"once","input":{}});
    assert!(
        host.engine
            .control_project_workflow(
                &space,
                serde_json::from_value(begin.clone()).unwrap(),
                &Stop::default()
            )
            .is_err()
    );
    for action in [
        Action::Start {
            workflow: "batch".into(),
            version: None,
            project: None,
            key: None,
            subject: None,
            input: json!({}),
        },
        Action::Schedule(ScheduleRequest {
            id: Uuid::new_v4().to_string(),
            workflow: "batch".into(),
            version: None,
            reviewed_source: None,
            project: None,
            subject: None,
            input: json!({}),
            schedule: Schedule::Interval { minutes: 5 },
        }),
        Action::CreateHook {
            workflow: "batch".into(),
            version: None,
            project: space.id(),
            name: "push".into(),
        },
    ] {
        assert!(request(&host.engine, action).is_err());
    }
    let snapshot = host.request(Action::List);
    assert!(snapshot.runs.is_empty() && snapshot.timers.is_empty() && snapshot.hooks.is_empty());
    let mut start = begin;
    start["input"] = json!({"jobs":[{"id":"first", "target":"web"}]});
    let actor = Uuid::new_v4().to_string();
    let parent = agents::call(&host, &actor, start, |_| Ok(())).unwrap();
    assert_eq!(parent["steps"][0]["name"], "first");
    host.engine.shutdown();
    let root = host.dir.path().join("data");
    let path = root.join(store::FILE);
    let mut saved_runs: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved_runs["runs"][0]["input"], "web");
    saved_runs["runs"][0]["input"] = json!("different");
    fs::write(&path, serde_json::to_vec(&saved_runs).unwrap()).unwrap();
    assert!(saved(&root, Action::List).is_err());
}

const PARENT: &str = r#"{
    "name": "parent", "version":1,
    "steps":[
        {"kind":"invoke","name":"child","workflow":"release","version":1},
        {"kind":"step","name":"report","value":"{{steps.child.outcome}} / {{steps.child.value}}"}
    ]
}"#;

#[test]
fn a_child_is_pinned_shown_and_resumed_once_across_restart() {
    let mut host = Host::new(TEXT);
    assert!(request(&host.engine, define(PARENT)).is_err());
    host.request(define(GATE));
    host.request(define(PARENT));
    host.request(define(&GATE.replace("\"version\":1", "\"version\":2")));
    let snapshot = host.request(Action::Get {
        name: "parent".into(),
        version: None,
    });
    assert_eq!(snapshot.children.len(), 1);
    assert_eq!(snapshot.children[0].version, 1);
    assert!(
        request(
            &host.engine,
            Action::Delete {
                name: "release".into(),
                version: 1
            }
        )
        .is_err()
    );
    let start = start("parent", "same", None);
    let parent = host.request(start.clone()).detail.unwrap();
    assert_eq!(parent.run.status, Status::Waiting);
    let child_id = parent.steps[0].child_run_id.clone().unwrap();
    host.restart();
    let snapshot = host.request(start.clone());
    assert_eq!(snapshot.runs.len(), 2);
    assert_eq!(snapshot.questions[0].run_id, child_id);
    let child = snapshot
        .runs
        .iter()
        .find(|run| run.run_id == child_id)
        .unwrap();
    assert_eq!(child.parent_run_id.as_ref(), Some(&parent.run.run_id));
    assert_eq!(child.version, 1);
    let answer = child.change(Change::Signal {
        name: "ship".into(),
        choice: "Ship".into(),
        reason: None,
    });
    host.request(answer.clone());
    assert!(request(&host.engine, answer).is_err());
    host.restart();
    let finished = host.request(start);
    assert_eq!(finished.runs.len(), 2);
    let detail = finished.detail.unwrap();
    assert_eq!(detail.run.run_id, parent.run.run_id);
    assert_eq!(detail.run.result, Some(json!("completed / Shipped Globe")));
    assert_eq!(detail.steps[0].child_run_id.as_ref(), Some(&child_id));
    assert_eq!(
        detail.steps[0].result.as_ref().unwrap()["value"],
        "Shipped Globe"
    );
}

#[test]
fn cancelling_a_parent_stops_its_exact_supervised_child_even_when_disabled() {
    let mut host = Host::new(INTERRUPT);
    host.request(define(PIPELINE));
    host.request(define(&PARENT.replace("release", "explain")));
    assert!(request(&host.engine, start("parent", "once", None)).is_err());
    let project = host.engine.spaces()[0].id();
    let state = host.request(start("parent", "once", Some(project.clone())));
    assert_eq!(
        state
            .workflows
            .iter()
            .find(|w| w.name == "parent")
            .unwrap()
            .agents,
        2
    );
    let parent = state.detail.unwrap().run;
    let thread = host.launch(ThreadState::Waiting);
    host.advance();
    host.request(Action::Enable(false));
    let stopping = host.request(parent.change(Change::Cancel { reason: None }));
    assert!(stopping.runs.iter().all(|run| run.cancelling));
    host.advance();
    host.wait(&thread, ThreadState::Stopped);
    host.advance();
    host.restart();
    let final_state = host.request(Action::Enable(true));
    assert_eq!(final_state.runs.len(), 2);
    assert!(
        final_state
            .runs
            .iter()
            .all(|run| run.status == Status::Cancelled)
    );
    assert!(
        final_state
            .runs
            .iter()
            .all(|run| run.project.as_deref() == Some(project.as_str()))
    );
    assert_eq!(host.threads().len(), 1);
    assert_eq!(host.received().matches("Inspect Globe first").count(), 1);
}

#[test]
fn a_paused_child_is_retried_in_place_and_a_parent_can_consume_its_structured_result() {
    let mut host = Host::new(TEXT);
    host.request(define(
        r#"{"name":"lookup","version":1,"steps":[{"kind":"store","name":"item","key":"report"}]}"#,
    ));
    host.request(define(
        &PARENT
            .replace("release", "lookup")
            .replace("steps.child.value", "steps.child.value.count"),
    ));
    let start = start("parent", "once", None);
    let waiting = host.request(start.clone());
    let parent = waiting.detail.unwrap().run;
    let child = waiting
        .runs
        .iter()
        .find(|run| run.status == Status::Paused)
        .unwrap();
    assert_eq!(parent.status, Status::Waiting);
    assert!(request(&host.engine, parent.change(Change::Resume)).is_err());
    host.request(Action::Put {
        key: "report".into(),
        value: json!({"count":4}),
        revision: None,
    });
    host.request(child.change(Change::Retry));
    host.restart();
    let finished = host.request(start);
    assert_eq!(finished.runs.len(), 2);
    assert_eq!(
        finished.detail.unwrap().run.result,
        Some(json!("completed / 4"))
    );
}

#[test]
fn child_invocations_are_bounded_and_no_chained_calls_or_dynamic_targets_are_accepted() {
    let host = Host::new(TEXT);
    host.request(define(GATE));
    host.request(define(PARENT));
    let grandparent = PARENT
        .replace("\"parent\"", "\"grandparent\"")
        .replace("release", "parent");
    assert!(request(&host.engine, define(&grandparent)).is_err());
    assert!(Definition::parse(&PARENT.replace("release", "{{input.name}}")).is_err());
    assert!(Definition::parse(&PARENT.replace("release", "parent")).is_err());
    let steps = (0..5)
        .map(|i| json!({"kind":"invoke","name":format!("sub{i}"),"workflow":"release","version":1}))
        .collect::<Vec<_>>();
    assert!(
        Definition::parse(&json!({"name":"many","version":1,"steps":steps}).to_string()).is_err()
    );
    assert!(host.request(Action::List).runs.is_empty());
}

#[test]
fn a_wait_payload_can_become_the_input_to_a_child_that_stops_or_is_cancelled() {
    let mut host = Host::new(TEXT);
    host.request(define(GATE));
    host.request(define(
        r#"{
        "name":"parent","version":1,
        "steps":[
            {"kind":"wait","name":"payload"},
            {"kind":"invoke","name":"child","workflow":"release","version":1,"from":"payload"}
        ]
    }"#,
    ));
    for (key, outcome) in [("denied", "stopped"), ("cancel", "cancelled")] {
        let start = start("parent", key, None);
        let initial = host.request(start.clone()).detail.unwrap().run;
        let step = host.request(initial.change(Change::Deliver {
            name: "payload".into(),
            value: json!({"name":"Package"}),
        }));
        assert_eq!(step.questions[0].request.title, "Release Package?");
        let child = step
            .runs
            .iter()
            .find(|run| run.run_id == step.questions[0].run_id)
            .unwrap();
        host.request(child.change(if outcome == "stopped" {
            Change::Signal {
                name: "ship".into(),
                choice: "Hold".into(),
                reason: None,
            }
        } else {
            Change::Cancel { reason: None }
        }));
        host.restart();
        let result = host.request(start).detail.unwrap().run.result.unwrap();
        assert_eq!(result["outcome"], outcome);
        assert!(result["reason"].is_string());
    }
}

#[test]
fn inherited_child_input_is_checked_before_the_parent_dispatches_an_agent() {
    let host = Host::new(TEXT);
    host.request(define(&GATE.replace("input.name", "input.missing")));
    host.request(define(&PARENT.replace(
        r#"{"kind":"invoke""#,
        r#"{"kind":"agent","name":"early","provider":"claude","brief":"Do work"},{"kind":"invoke""#,
    )));
    let project = host.engine.spaces()[0].id();
    let result = request(&host.engine, start("parent", "once", Some(project)));
    assert!(result.unwrap_err().contains("missing"));
    assert!(host.request(Action::List).runs.is_empty());
    assert!(host.threads().is_empty());
}
