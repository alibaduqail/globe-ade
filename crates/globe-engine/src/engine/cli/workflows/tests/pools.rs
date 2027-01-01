//! Places in pools, through the real store. Every step of these runs is saved
//! and opened again as a restart would.
use super::*;
use serde_json::json;

fn held(name: &str, head: &str, open: &str, close: &str) -> String {
    format!(
        "const {{ workflow, within, wait, step }} = T3;
        workflow('{name}', {{ version: 1, payload: Schema.Struct({{ name: Schema.String }}){head} }},
          Effect.fn(function* (payload) {{
            {open} wait('done', {{ returns: Schema.Number }}) {close};
            yield* wait('after', {{ returns: Schema.Number }});
            return payload.name;
          }}));"
    )
}

fn pooled(name: &str, pool: &str, limit: u32) -> String {
    let open = format!("yield* within('{pool}', {{ limit: {limit} }},");
    held(name, "", &open, ")")
}

fn capped(limit: u32) -> String {
    held("capped", &format!(", concurrency: {limit}"), "yield*", "")
}

fn run(host: &Host, id: &str) -> Run {
    let detail = host.request(Action::Show { run_id: id.into() }).detail;
    detail.unwrap().run
}

fn begin(host: &Host, workflow: &str, key: &str) -> String {
    host.request(start(workflow, key, None))
        .detail
        .unwrap()
        .run
        .run_id
}

fn deliver(host: &Host, id: &str, name: &str, value: Value) {
    host.request(run(host, id).change(Change::Deliver {
        name: name.into(),
        value,
    }));
}

fn cancel(host: &Host, id: &str) {
    host.request(run(host, id).change(Change::Cancel { reason: None }));
}

/// The step that each run has reached, or its queue or final status.
fn at(host: &Host, ids: &[String]) -> Vec<String> {
    ids.iter()
        .map(|id| {
            let run = run(host, id);
            if run.status != Status::Waiting {
                return run.status.label().into();
            }
            let step = run.progress.step.unwrap();
            if step.kind == "queue" {
                run.detail.unwrap()
            } else {
                step.name
            }
        })
        .collect()
}

#[test]
fn a_pool_admits_in_order_through_restarts_and_cancellations() {
    let mut host = Host::new(TEXT);
    host.request(define(&pooled("two", "p", 2)));
    let ids: Vec<_> = (0..6)
        .map(|n| begin(&host, "two", &format!("k{n}")))
        .collect();
    let queue = "Queued for p.";
    assert_eq!(
        at(&host, &ids),
        ["done", "done", queue, queue, queue, queue]
    );
    let waiting = run(&host, &ids[2]);
    assert_eq!(waiting.progress.step.unwrap().name, "@pool:p");

    // A queued run can leave the line, and nobody can signal it past the line.
    let jump = Action::Send {
        address: Address::Run {
            run_id: ids[2].clone(),
            name: "@pool:p".into(),
        },
        id: None,
        value: json!(1),
    };
    assert!(request(&host.engine, jump).is_err());
    cancel(&host, &ids[2]);
    host.restart();
    assert_eq!(
        at(&host, &ids),
        ["done", "done", "cancelled", queue, queue, queue]
    );
    deliver(&host, &ids[0], "done", json!(1));
    assert_eq!(
        at(&host, &ids),
        ["after", "done", "cancelled", "done", queue, queue]
    );
    host.restart();
    cancel(&host, &ids[1]);
    assert_eq!(
        at(&host, &ids),
        ["after", "cancelled", "cancelled", "done", "done", queue]
    );
    // The same key never asks twice.
    assert_eq!(begin(&host, "two", "k5"), ids[5]);
    deliver(&host, &ids[4], "done", json!(1));
    assert_eq!(at(&host, &ids[5..]), ["done"]);
}

#[test]
fn a_failed_admission_write_retries_the_same_queue_after_restart() {
    let mut host = Host::new(TEXT);
    host.request(define(&pooled("one", "p", 1)));
    let ids = ["a", "b", "c"].map(|key| begin(&host, "one", key));
    let path = host.dir.path().join("data").join(store::FILE);
    let backup = path.with_extension("saved");
    {
        // The cancellation reached disk, but saving the next run cannot.
        let mut registry = lock(host.engine.workflow_store().unwrap());
        let now = Timestamp::now();
        let mut next = registry.book.clone();
        let first = next.runs.iter().position(|r| r.run_id == ids[0]).unwrap();
        next.apply_change(first, Change::Cancel { reason: None }, now)
            .unwrap();
        registry.save(next, now, true).unwrap();
        fs::rename(&path, &backup).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(registry.admit(now).is_err());
        fs::remove_dir(&path).unwrap();
        fs::rename(&backup, &path).unwrap();
    }
    let queue = "Queued for p.";
    assert_eq!(at(&host, &ids), ["cancelled", queue, queue]);
    host.restart();
    host.advance();
    assert_eq!(at(&host, &ids), ["cancelled", "done", queue]);
    host.restart();
    deliver(&host, &ids[1], "done", json!(1));
    assert_eq!(at(&host, &ids), ["cancelled", "after", "done"]);
}

#[test]
fn a_full_history_still_releases_the_slot_and_can_resume_after_cleanup() {
    let mut host = Host::new(TEXT);
    host.request(define(&pooled("one", "p", 1)));
    let ids = ["a", "b"].map(|key| begin(&host, "one", key));
    // One completed record has nearly 64 KiB each of input and output.
    // Fill the 15 MiB available to ordinary saves in a single checkpoint.
    host.request(define(
        r#"{"name":"copy","version":1,"steps":[{"kind":"step","name":"text","value":"{{input.name}}"}]}"#,
    ));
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
        assert!(record.phase.status().ended());
        for _ in 0..120 {
            let mut saved = record.clone();
            saved.run_id = Uuid::new_v4().to_string();
            next.runs.push(saved);
        }
        let oldest = next.runs.last().unwrap().run_id.clone();
        registry.save(next, now, true).unwrap();
        oldest
    };
    cancel(&host, &ids[0]);
    host.restart();
    assert_eq!(at(&host, &ids), ["cancelled", "paused"]);
    let paused = run(&host, &ids[1]);
    assert_eq!(paused.detail.as_deref(), Some(store::FULL));
    host.request(run(&host, &old).change(Change::Forget));
    host.request(paused.change(Change::Resume));
    host.restart();
    assert_eq!(at(&host, &ids), ["cancelled", "done"]);
}

#[test]
fn a_workflow_keeps_its_own_place_until_it_ends_across_versions() {
    let mut host = Host::new(TEXT);
    host.request(define(&capped(1)));
    let first = begin(&host, "capped", "a");
    host.request(define(&capped(1).replace("version: 1", "version: 2")));
    let ids = [
        first,
        begin(&host, "capped", "b"),
        begin(&host, "capped", "c"),
    ];
    let queue = "Queued for capped.";
    assert_eq!(at(&host, &ids), ["done", queue, queue]);
    deliver(&host, &ids[0], "done", json!(1));
    assert_eq!(at(&host, &ids), ["after", queue, queue]);
    host.restart();
    deliver(&host, &ids[0], "after", json!(1));
    assert_eq!(at(&host, &ids), ["completed", "done", queue]);
    assert_eq!(run(&host, &ids[0]).result, Some(json!("Globe")));
}

const NESTED: &str = r#"const { workflow, within, wait, step } = T3;
workflow("nested", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* () {
    const sum = yield* within("outer", { limit: 1 }, Effect.gen(function* () {
      const inner = yield* within("inner", { limit: 1 }, Effect.gen(function* () {
        const given = yield* wait("go", { returns: Schema.Json });
        const value = Option.getOrNull(given);
        yield* step("check", { returns: Schema.Number }, Effect.succeed(value));
        const more = yield* wait("more", { returns: Schema.Number });
        return Option.getOrElse(more, () => 0) + 1;
      }));
      return inner * 2;
    }));
    return sum;
  }));"#;

#[test]
fn a_resumed_run_takes_back_all_its_places_before_the_queue() {
    let mut host = Host::new(TEXT);
    host.request(define(NESTED));
    host.request(define(&pooled("outside", "outer", 1)));
    host.request(define(&pooled("inside", "inner", 1)));
    let nested = begin(&host, "nested", "a");
    let outer = begin(&host, "outside", "b");
    let inner = begin(&host, "inside", "c");
    let later = begin(&host, "outside", "d");
    let ids = [nested.clone(), outer.clone(), inner.clone(), later.clone()];
    let (full_outer, full_inner) = ("Queued for outer.", "Queued for inner.");
    assert_eq!(at(&host, &ids), ["go", full_outer, full_inner, full_outer]);

    // A failed step pauses the run, and both places go to the next in line.
    deliver(&host, &nested, "go", json!("no number"));
    assert_eq!(at(&host, &ids), ["paused", "done", "done", full_outer]);
    host.restart();
    host.request(run(&host, &nested).change(Change::Resume));
    let back = "Queued for outer, inner.";
    assert_eq!(at(&host, &ids), [back, "done", "done", full_outer]);
    host.restart();
    deliver(&host, &inner, "done", json!(1));
    // One of two is free. The run takes neither, so it can't block anyone.
    assert_eq!(at(&host, &ids), [back, "done", "after", full_outer]);
    let passing = begin(&host, "inside", "e");
    assert_eq!(at(&host, std::slice::from_ref(&passing)), ["done"]);
    deliver(&host, &passing, "done", json!(1));
    deliver(&host, &outer, "done", json!(1));
    // It comes back before the run that was queued all along. The same step
    // fails again and lets that one in.
    assert_eq!(at(&host, &ids), ["paused", "after", "after", "done"]);
    assert_eq!(run(&host, &nested).pauses, 2);
}

#[test]
fn a_group_and_a_section_return_their_values() {
    let host = Host::new(TEXT);
    host.request(define(NESTED));
    let id = begin(&host, "nested", "a");
    deliver(&host, &id, "go", json!(3));
    deliver(&host, &id, "more", json!(4));
    assert_eq!(run(&host, &id).result, Some(json!(10)));

    host.request(define(
        r#"const { workflow, within, step } = T3;
        const LIMITS = { builders: 2 };
        workflow("group", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
          Effect.fn(function* (payload) {
            const [a, b] = yield* Effect.all([
              within("b", { limit: LIMITS.builders }, step("a", { returns: Schema.Number }, Effect.succeed(1))),
              within("b", { limit: LIMITS.builders }, step("b", { returns: Schema.Number }, Effect.succeed(2))),
            ], { concurrency: "unbounded" });
            const both = yield* within("b", { limit: 2 }, Effect.all({
              c: step("c", { returns: Schema.Number }, Effect.succeed(3)),
            }));
            const last = yield* within("b", { limit: 2 }, Effect.gen(function* () {
              if (payload.name === "stop") return yield* T3.stop("early");
              return yield* step("d", { returns: Schema.Number }, Effect.succeed(4));
            }));
            return a + b + both.c + last;
          }));"#,
    ));
    let done = host.request(start("group", "a", None)).detail.unwrap();
    assert_eq!(done.run.result, Some(json!(10)), "{:?}", done.run);
    let names: Vec<_> = done.steps.iter().map(|step| step.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "@pool:b",
            "a",
            "@pool:b#2",
            "b",
            "@pool:b#3",
            "c",
            "@pool:b#4",
            "d"
        ]
    );
    let stopped = host.request(Action::Start {
        workflow: "group".into(),
        version: None,
        project: None,
        input: json!({"name":"stop"}),
        key: None,
        subject: None,
    });
    assert_eq!(stopped.runs[0].status, Status::Stopped);
}

#[test]
fn the_smallest_limit_inside_counts_and_nobody_passes_the_first_in_line() {
    let host = Host::new(TEXT);
    for (name, limit) in [("lock", 1), ("two", 2), ("three", 3)] {
        host.request(define(&pooled(name, "m", limit)));
    }
    let ids = [
        begin(&host, "two", "a"),
        begin(&host, "three", "b"),
        begin(&host, "lock", "c"),
        begin(&host, "three", "d"),
    ];
    let queue = "Queued for m.";
    assert_eq!(at(&host, &ids), ["done", "done", queue, queue]);
    deliver(&host, &ids[0], "done", json!(1));
    assert_eq!(at(&host, &ids), ["after", "done", queue, queue]);
    deliver(&host, &ids[1], "done", json!(1));
    assert_eq!(at(&host, &ids), ["after", "after", "done", queue]);
    deliver(&host, &ids[2], "done", json!(1));
    assert_eq!(at(&host, &ids), ["after", "after", "after", "done"]);
}

#[test]
fn a_capped_workflow_sends_each_prompt_once_and_one_agent_at_a_time() {
    let mut host = Host::new(TEXT);
    host.request(define(
        r#"const { workflow, agent } = T3;
        workflow("build", { version: 1, payload: Schema.Struct({ name: Schema.String }), concurrency: 1 },
          Effect.fn(function* (payload) {
            yield* agent("build", { brief: `Build ${payload.name} now` });
          }));"#,
    ));
    let project = host.engine.spaces()[0].id();
    let begin = |host: &Host, name: &str| {
        host.request(Action::Start {
            workflow: "build".into(),
            version: None,
            project: Some(project.clone()),
            input: json!({ "name": name }),
            key: Some(name.into()),
            subject: None,
        })
        .detail
        .unwrap()
        .run
        .run_id
    };
    let ids = [begin(&host, "first"), begin(&host, "second")];
    host.launch_with(ThreadState::Done, || {
        host.advance();
    });
    assert_eq!(host.threads().len(), 1);
    assert_eq!(run(&host, &ids[1]).status, Status::Waiting);
    host.restart();
    // The reply of the first run is read once, and only then the next can go.
    host.advance();
    assert_eq!(run(&host, &ids[0]).status, Status::Completed);
    host.launch_with(ThreadState::Done, || {
        host.advance();
    });
    host.restart();
    host.advance();
    assert_eq!(run(&host, &ids[1]).status, Status::Completed);
    let received = host.received();
    assert_eq!(received.matches("Build first now").count(), 1);
    assert_eq!(received.matches("Build second now").count(), 1);
}

#[test]
fn an_agent_that_globe_lost_keeps_its_place_until_someone_decides() {
    let mut host = Host::new(TEXT);
    host.request(define(
        r#"const { workflow, agent, within } = T3;
        workflow("build", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
          Effect.fn(function* (payload) {
            yield* within("tree", { limit: 1 }, agent("build", { brief: `Build ${payload.name} now` }));
          }));"#,
    ));
    host.request(define(&pooled("next", "tree", 1)));
    let project = host.engine.spaces()[0].id();
    host.request(start("build", "a", Some(project)));
    let build = host.request(Action::List).runs[0].run_id.clone();
    let next = begin(&host, "next", "b");
    host.launch_with(ThreadState::Done, || {
        host.advance();
    });
    host.detach_archive();
    host.advance();
    let lost = run(&host, &build);
    assert!(lost.uncertain, "{lost:?}");
    let ids = [next];
    assert_eq!(at(&host, &ids), ["Queued for tree."]);
    host.restart();
    cancel(&host, &build);
    host.advance();
    assert_eq!(run(&host, &build).status, Status::Cancelled);
    assert_eq!(at(&host, &ids), ["done"]);
}

#[test]
fn turning_automation_off_keeps_the_line() {
    let host = Host::new(TEXT);
    host.request(define(&pooled("one", "p", 1)));
    let ids = [begin(&host, "one", "a"), begin(&host, "one", "b")];
    host.request(Action::Enable(false));
    cancel(&host, &ids[0]);
    assert_eq!(at(&host, &ids), ["cancelled", "Queued for p."]);
    host.request(Action::Enable(true));
    assert_eq!(at(&host, &ids), ["cancelled", "done"]);
}

#[test]
fn threads_share_a_pool_and_a_scoped_host_moves_only_its_own_runs() {
    let host = Host::new(TEXT);
    host.request(define(&pooled("one", "p", 1)));
    let first = begin(&host, "one", "a");
    let call = json!({
        "action":"start","workflow":"one","input":{"name":"private"},"idempotencyKey":"b"
    });
    let actor = Uuid::new_v4().to_string();
    let private = agents::call(&host, &actor, call, |_| Ok(())).unwrap();
    assert_eq!(private["run"]["detail"], "Queued for p.");
    let ids = [
        first,
        private["run"]["runId"].as_str().unwrap().to_owned(),
        begin(&host, "one", "c"),
    ];
    let store = host.engine.workflow_store().unwrap();
    let project = host.engine.spaces()[0].id();
    {
        let mut registry = lock(store);
        registry.hook_project = Some(project.clone());
        let mut next = registry.book.clone();
        let index = next.runs.iter().position(|r| r.run_id == ids[0]).unwrap();
        next.apply_change(index, Change::Cancel { reason: None }, Timestamp::now())
            .unwrap();
        registry.commit(next, Timestamp::now(), true).unwrap();
        // Neither waiting run belongs to the shared project's triggers.
        assert_eq!(registry.book.next_admission(Some(&project)), None);
        assert!(registry.book.next_admission(None).is_some());
    }
    assert!(!host.engine.poll_workflows());
    lock(store).hook_project = None;
    host.advance();
    let queue = "Queued for p.";
    assert_eq!(at(&host, &ids), ["cancelled", "done", queue]);
}

#[test]
fn pools_that_could_wait_for_each_other_are_refused() {
    let host = Host::new(TEXT);
    let around = |name: &str, outer: &str, inner: &str| {
        let open =
            format!("yield* within('{outer}', {{ limit: 1 }}, within('{inner}', {{ limit: 1 }},");
        held(name, "", &open, "))")
    };
    host.request(define(&around("ab", "a", "b")));
    host.request(define(&around("bc", "b", "c")));
    let refused = |source: &str| request(&host.engine, define(source)).unwrap_err();
    assert!(refused(&around("ca", "c", "a")).contains("same order"));
    host.request(define(&around("ac", "a", "c")));

    host.request(define(&pooled("child", "c", 1)));
    let parent = |pool: &str| {
        format!(
            "const {{ workflow, within, invoke }} = T3;
            workflow('parent', {{ version: 1, payload: Schema.Struct({{ items: Schema.Array(Schema.Struct({{ name: Schema.String }})) }}) }},
              Effect.fn(function* (payload) {{
                for (const item of payload.items) {{
                  yield* within('{pool}', {{ limit: 1 }},
                    invoke(`call-${{item.name}}`, {{ name: 'child', version: 1 }}, item));
                }}
              }}));"
        )
    };
    assert!(refused(&parent("c")).contains("outside a pool"));
    host.request(define(&parent("b")));
    assert_eq!(host.request(Action::List).workflows.len(), 5);
}

#[test]
fn a_pool_has_one_written_form() {
    let source = pooled("one", "p", 2);
    assert!(Definition::parse(&source).is_ok());
    for (from, to) in [
        ("limit: 2", "limit: 0"),
        ("limit: 2", "limit: 1.5"),
        ("limit: 2", "limit: payload.name.length"),
        ("limit: 2", "size: 2"),
        ("{ limit: 2 }", "{}"),
        ("'p'", "' '"),
        ("'p'", "payload.name"),
        ("wait('done'", "wait('@pool:p'"),
        ("version: 1", "version: 1, concurrency: 0"),
        ("version: 1", "version: 1, concurrency: 'unbounded'"),
    ] {
        let bad = source.replace(from, to);
        assert_ne!(bad, source);
        assert!(Definition::parse(&bad).is_err(), "{bad}");
    }
    for (name, head, pool) in [("one", "", "p"), ("capped", ", concurrency: 1", "capped")] {
        let inner = format!("within('{pool}', {{ limit: 1 }},");
        let nested = if head.is_empty() {
            held(name, head, &format!("yield* {inner} {inner}"), "))")
        } else {
            held(name, head, &format!("yield* {inner}"), ")")
        };
        let error = Definition::parse(&nested).unwrap_err();
        assert!(error.contains("already holds"), "{error}");
    }
    for body in [
        "if (payload.name === 'a') return 1; return 2;",
        "if (payload.name === 'a') { return 1; } else { return 2; }",
        "for (const n of [1, 2]) { return n; }",
    ] {
        let source = format!(
            "T3.workflow('early', {{ version: 1, payload: Schema.Struct({{ name: Schema.String }}) }},
              Effect.fn(function* (payload) {{
                yield* T3.within('p', {{ limit: 1 }}, Effect.gen(function* () {{ {body} }}));
              }}));"
        );
        let error = Definition::parse(&source).unwrap_err();
        assert!(error.contains("last statement"), "{error}");
    }
    // Someone outside can't take a place that the owner's runs need.
    assert!(!Definition::parse(&source).unwrap().allows_project_start());
}

#[test]
fn an_edited_file_cannot_fill_a_pool_or_lose_the_order() {
    let host = Host::new(TEXT);
    host.request(define(&pooled("one", "p", 1)));
    begin(&host, "one", "a");
    begin(&host, "one", "b");
    host.engine.shutdown();
    let data = host.dir.path().join("data");
    let path = data.join(store::FILE);
    let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(Book::open(&data).is_ok());
    // The book lists the newest run first.
    assert_eq!(saved["runs"][0]["steps"][0]["place"], 1);
    let refused = |edit: &dyn Fn(&mut Value)| {
        let mut file = saved.clone();
        edit(&mut file);
        fs::write(&path, file.to_string()).unwrap();
        assert!(Book::open(&data).is_err(), "{}", file["runs"]);
    };
    refused(&|file| file["runs"][0]["steps"][0]["place"] = json!(0));
    refused(&|file| {
        file["runs"][0]["steps"][0]
            .as_object_mut()
            .unwrap()
            .remove("place");
    });
    refused(&|file| file["runs"][1]["steps"][1]["place"] = json!(7));
    refused(&|file| file["runs"][1]["phase"] = json!({"queue":{"returning":false}}));
    // A second run inside the lock, exactly as the first one is saved.
    refused(&|file| {
        let first = file["runs"][1].clone();
        let second = &mut file["runs"][0];
        second["steps"] = first["steps"].clone();
        second["steps"][0]["place"] = json!(1);
        second["phase"] = first["phase"].clone();
    });
}
