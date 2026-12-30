use super::*;
use serde_json::json;

pub(super) fn call(
    host: &Host,
    thread: &str,
    args: Value,
    approve: impl FnOnce(Confirmation) -> Result<(), String>,
) -> Result<Value, String> {
    host.engine.agent_workflow(
        thread,
        &host.engine.spaces()[0].id(),
        serde_json::from_value(args).unwrap(),
        approve,
        || Ok(()),
    )
}

fn read(host: &Host, thread: &str, args: Value) -> Result<Value, String> {
    call(host, thread, args, |_| panic!("a read requested approval"))
}

#[test]
fn an_approved_start_and_its_retry_only_expose_the_calling_threads_runs() {
    let mut host = Host::new(TEXT);
    host.request(define(GATE));
    let local = host.request(start("release", "r1", None)).runs.remove(0);
    let alice = Uuid::new_v4().to_string();
    let bob = Uuid::new_v4().to_string();
    let list = json!({"action":"list"});
    let begin = json!({"action":"start","workflow":"release","input":{"name":"Preview"},"idempotencyKey":"r1"});
    assert_eq!(
        read(&host, &alice, list.clone()).unwrap(),
        json!({"runs":[]})
    );
    assert!(read(&host, &alice, json!({"action":"read","runId":local.run_id})).is_err());
    assert!(call(&host, &alice, begin.clone(), |_| Err("Declined".into())).is_err());
    assert_eq!(host.request(Action::List).runs.len(), 1);
    let first = call(&host, &alice, begin.clone(), |prompt| {
        assert!(prompt.details.contains("Preview"));
        assert!(prompt.details.contains("release"));
        Ok(())
    })
    .unwrap();
    let id = &first["run"]["runId"];
    assert_ne!(id, &local.run_id);
    assert_eq!(first["run"]["status"], "waiting");
    assert_eq!(first["steps"][1]["name"], "ship");
    assert!(first.get("key").is_none() && first.get("input").is_none());
    host.restart();
    assert_eq!(
        read(&host, &alice, begin.clone()).unwrap()["run"]["runId"],
        *id
    );
    assert_eq!(read(&host, &bob, list).unwrap(), json!({"runs":[]}));
    assert!(read(&host, &bob, json!({"action":"read","runId":id})).is_err());
    let second = call(&host, &bob, begin, |_| Ok(())).unwrap();
    assert_ne!(second["run"]["runId"], *id);
    assert_eq!(
        read(&host, &alice, json!({"action":"questions"})).unwrap()["questions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        host.request(start("release", "r1", None))
            .detail
            .unwrap()
            .run
            .run_id,
        local.run_id
    );
}

fn approved(host: &Host, thread: &str, args: Value) -> Value {
    call(host, thread, args, |_| Ok(())).unwrap()
}

#[test]
fn store_steps_use_only_the_calling_threads_partition_including_in_children() {
    let mut host = Host::new(TEXT);
    host.request(define(
        r#"{"name":"load","version":1,"steps":[
        {"kind":"store","name":"source","key":"release/target"},
        {"kind":"store","name":"copy","key":"release/copied","from":"source"}
    ]}"#,
    ));
    host.request(define(
        r#"{"name":"parent","version":1,"steps":[
        {"kind":"invoke","name":"read","workflow":"load","version":1}
    ]}"#,
    ));
    host.request(Action::Put {
        key: "release/target".into(),
        value: json!("private profile"),
        revision: None,
    });
    let alice = Uuid::new_v4().to_string();
    let bob = Uuid::new_v4().to_string();
    let start = json!({"action":"start","workflow":"parent","idempotencyKey":"one"});
    let run = approved(&host, &alice, start);
    assert_eq!(run["children"][0]["status"], "paused", "{run}");
    assert!(!run.to_string().contains("private profile"));
    let set = json!({"action":"store_set","key":"release/target","value":null});
    assert!(call(&host, &alice, set.clone(), |_| Err("declined".into())).is_err());
    let store = json!({"action":"store","key":"release/"});
    assert_eq!(
        read(&host, &alice, store.clone()).unwrap(),
        json!({"entries":[]})
    );
    assert_eq!(
        approved(&host, &alice, set),
        json!({"entries":[{"key":"release/target","value":null}]})
    );
    let child = &run["children"][0]["runId"];
    let resume = json!({"action":"resume","runId":child});
    assert!(read(&host, &bob, resume.clone()).is_err());
    assert_eq!(
        approved(&host, &alice, resume)["run"]["status"],
        "completed"
    );
    host.restart();
    assert_eq!(
        read(&host, &bob, store.clone()).unwrap(),
        json!({"entries":[]})
    );
    assert_eq!(
        read(&host, &alice, store).unwrap(),
        json!({"entries":[{"key":"release/copied","value":null},{"key":"release/target","value":null}]})
    );
    let delete = json!({"action":"store_delete","key":"release/target"});
    assert_eq!(
        approved(&host, &alice, delete.clone()),
        json!({"entries":[]})
    );
    assert_eq!(read(&host, &alice, delete).unwrap(), json!({"entries":[]}));
    let prefix = json!({"action":"store_delete","key":"release/"});
    assert_eq!(
        read(&host, &alice, prefix).unwrap(),
        json!({"entries":[{"key":"release/copied","value":null}]})
    );
    assert_eq!(
        host.request(Action::Store {
            prefix: String::new()
        })
        .entries[0]
            .value,
        "private profile"
    );
}

#[test]
fn buffered_signals_and_receipts_are_private_even_when_a_channel_name_matches() {
    let mut host = Host::new(TEXT);
    host.request(define(r#"{"name":"build","version":1,"steps":[{"kind":"wait","name":"report","channel":" ci "}]}"#));
    let alice = Uuid::new_v4().to_string();
    let bob = Uuid::new_v4().to_string();
    let signal = json!({"action":"signal","workflow":"build","channel":" ci ","signalId":"same","value":null});
    assert_eq!(
        approved(&host, &alice, signal.clone()),
        json!({"delivery":"buffered"})
    );
    host.restart();
    let local = host.request(start("build", "one", None)).runs.remove(0);
    assert_eq!(local.status, Status::Waiting);
    let begin = json!({"action":"start","workflow":"build","idempotencyKey":"1"});
    let other = approved(&host, &bob, begin.clone());
    assert_eq!(other["run"]["status"], "waiting");
    let mut mixed = signal.clone();
    mixed["wait"] = json!("report");
    mixed["runId"] = other["run"]["runId"].clone();
    assert!(read(&host, &alice, mixed).is_err());
    let own = approved(&host, &alice, begin);
    assert_eq!(own["run"]["status"], "completed");
    assert_eq!(own["steps"][0]["result"], Value::Null);
    assert_eq!(
        read(&host, &alice, signal.clone()).unwrap(),
        json!({"delivery":"delivered","alreadyDelivered":true})
    );
    let mut bob_signal = signal.clone();
    bob_signal["value"] = json!("passed");
    assert_eq!(
        approved(&host, &bob, bob_signal),
        json!({"delivery":"delivered"})
    );
    host.restart();
    assert_eq!(
        read(
            &host,
            &bob,
            json!({"action":"read","runId":other["run"]["runId"]})
        )
        .unwrap()["run"]["result"],
        "passed"
    );
    assert_eq!(
        host.request(Action::Show {
            run_id: local.run_id
        })
        .detail
        .unwrap()
        .run
        .status,
        Status::Waiting
    );
}

#[test]
fn a_person_reviews_a_specific_question_and_stale_answers_never_apply() {
    let host = Host::new(TEXT);
    host.request(define(&GATE.replace(
        r#""name":"ship""#,
        r#""name":"ship","questionKind":"release""#,
    )));
    let actor = Uuid::new_v4().to_string();
    let stranger = Uuid::new_v4().to_string();
    let start = |key: &str| {
        approved(&host,&actor,json!({"action":"start","workflow":"release","idempotencyKey":key,"input":{"name":"Candidate"}}))["run"]["runId"].clone()
    };
    let first = start("one");
    assert_eq!(
        read(&host, &actor, json!({"action":"questions","kind":"other"})).unwrap(),
        json!({"questions":[]})
    );
    let matching = read(
        &host,
        &actor,
        json!({"action":"questions","kind":"release"}),
    )
    .unwrap();
    assert_eq!(matching["questions"][0]["runId"], first);
    for value in [json!(null), json!({"choice":"Not offered"})] {
        let invalid = json!({"action":"signal","runId":first,"wait":"ship","value":value});
        assert!(read(&host, &actor, invalid).is_err());
    }
    let answer = json!({"action":"signal","runId":first,"wait":"ship","value":{"choice":"Ship"},"signalId":"1"});
    assert!(read(&host, &stranger, answer.clone()).is_err());
    assert_eq!(
        call(&host, &actor, answer.clone(), |request| {
            assert!(request.details.contains("Release Candidate?"));
            assert!(request.details.contains("Ship"));
            Ok(())
        })
        .unwrap(),
        json!({"delivery":"delivered"})
    );
    assert_eq!(
        read(&host, &actor, answer).unwrap()["alreadyDelivered"],
        true
    );
    let finished = read(&host, &actor, json!({"action":"read","runId":first})).unwrap();
    assert_eq!(
        finished["steps"][1]["result"]["answeredBy"],
        format!("thread {actor}")
    );
    let closed = json!({"action":"withdraw","runId":first,"wait":"ship"});
    assert_eq!(
        read(&host, &actor, closed).unwrap()["withdrawal"],
        "not_open"
    );
    let second = start("two");
    let withdrawal = json!({"action":"withdraw","runId":second,"wait":"ship","reason":"Retracted"});
    let changed = approved(&host, &actor, withdrawal.clone());
    assert_eq!(changed["withdrawal"], "withdrawn");
    assert_eq!(changed["run"]["status"], "stopped");
    assert_eq!(
        read(&host, &actor, withdrawal).unwrap()["withdrawal"],
        "not_open"
    );
    let third = start("three");
    let cancel = json!({"action":"cancel","runId":third,"reason":"Stop review"});
    assert!(read(&host, &stranger, cancel.clone()).is_err());
    let stale = call(
        &host,
        &actor,
        json!({"action":"signal","runId":third,"wait":"ship","value":{"choice":"Ship"}}),
        |_| {
            assert_eq!(
                approved(&host, &actor, cancel)["run"]["status"],
                "cancelled"
            );
            Ok(())
        },
    );
    assert!(stale.is_err());
    let result = read(&host, &actor, json!({"action":"read","runId":third})).unwrap();
    assert_eq!(result["run"]["detail"], "Stop review");
    assert_eq!(result["run"]["status"], "cancelled");
}

#[test]
fn a_hook_secret_never_appears_in_the_prompt_and_rotation_invalidates_consent() {
    let host = Host::new(TEXT);
    let project = host.engine.spaces()[0].id();
    host.request(define(GATE));
    let hook = host
        .request(Action::CreateHook {
            workflow: "release".into(),
            version: None,
            project,
            name: "push".into(),
        })
        .hooks
        .remove(0);
    let actor = Uuid::new_v4().to_string();
    let hooks = json!({"action":"hooks"});
    assert!(
        call(&host, &actor, hooks.clone(), |review| {
            assert!(review.details.contains("push"));
            assert!(review.details.contains("release"));
            assert!(!review.details.contains("/api/hooks/"));
            Err("Declined".into())
        })
        .is_err()
    );
    assert!(
        call(&host, &actor, hooks.clone(), |_| {
            host.request(hook.change(HookChange::Rotate));
            Ok(())
        })
        .is_err()
    );
    let own = host
        .request(Action::Hooks {
            id: Some(hook.id.clone()),
        })
        .hooks
        .remove(0);
    let path = own.path.unwrap();
    let allowed = approved(&host, &actor, hooks);
    assert_eq!(
        allowed,
        json!({"hooks":[{"workflow":"release","name":"push","path":path.expose()}]})
    );
    assert!(
        !read(&host, &actor, json!({"action":"list"}))
            .unwrap()
            .to_string()
            .contains(path.expose())
    );
}

#[test]
fn filtered_pages_skip_unrelated_runs_and_only_accept_an_owned_cursor() {
    let host = Host::new(TEXT);
    host.request(define(
        r#"const { workflow, tags, subject, skip } = T3;
        workflow("review", { version: 1, payload: Schema.Struct({name:Schema.String}),
            returns: Schema.Struct({approved:Schema.Boolean}) },
          Effect.fn(function* (p) {
            if (p.name === "other") return yield* skip("another project");
            yield* tags(["review", p.name]);
            yield* subject(`https://example.test/project/${p.name}`);
            return {approved:true};
          }));"#,
    ));
    let actor = Uuid::new_v4().to_string();
    let stranger = Uuid::new_v4().to_string();
    let begin = |thread: &str, id: &str, name: &str| {
        approved(
            &host,
            thread,
            json!({
                "action":"start","workflow":"review","input":{"name":name},"idempotencyKey":id
            }),
        )["run"]["runId"]
            .clone()
    };
    let first = begin(&actor, "one", "docs");
    begin(&actor, "two", "src");
    let foreign = begin(&stranger, "one", "docs");
    let last = begin(&actor, "three", "docs");
    let skipped = begin(&actor, "four", "other");
    let list = |args| read(&host, &actor, args).unwrap();
    let mut filter = json!({"action":"list","limit":1,"tag":"review","subject":"https://example.test/project/docs"});
    let page = list(filter.clone());
    assert_eq!(page["more"], true);
    assert_eq!(page["runs"][0]["runId"], last);
    assert_eq!(page["runs"][0]["subject"]["kind"], "url");
    assert!(page["runs"][0].get("progress").is_none());
    filter["before"] = last;
    let older = list(filter);
    assert_eq!(older["more"], false);
    assert_eq!(older["runs"][0]["runId"], first);
    let page = list(json!({"action":"list","limit":500}));
    assert_eq!(page["runs"].as_array().unwrap().len(), 3);
    let skipped_only = list(json!({"action":"list","status":"skipped","limit":1}));
    assert_eq!(skipped_only["runs"][0]["runId"], skipped);
    let all = list(json!({"action":"list"}));
    assert_eq!(all["runs"].as_array().unwrap().len(), 4);
    assert!(all.get("more").is_none());
    for invalid in [
        json!({"action":"list","limit":0}),
        json!({"action":"list","limit":501}),
        json!({"action":"list","before":foreign}),
    ] {
        assert!(read(&host, &actor, invalid).is_err());
    }
}

#[test]
fn starts_bind_the_reviewed_version_and_conversation_to_a_normalized_retry_key() {
    use std::cell::Cell;
    let host = Host::new(TEXT);
    host.request(define(GATE));
    let actor = Uuid::new_v4().to_string();
    let begin = json!({"action":"start","workflow":"release","idempotencyKey":"once","input":{"name":"Candidate"}});
    let stale = call(&host, &actor, begin.clone(), |review| {
        assert!(review.details.contains("release v1"));
        host.request(define(&GATE.replace("\"version\":1", "\"version\":2")));
        Ok(())
    });
    assert!(stale.is_err());
    let live = Cell::new(true);
    let abandoned = host.engine.agent_workflow(
        &actor,
        &host.engine.spaces()[0].id(),
        serde_json::from_value(begin.clone()).unwrap(),
        |review| {
            assert!(review.details.contains("release v2"));
            live.set(false);
            Ok(())
        },
        || {
            if live.get() {
                Ok(())
            } else {
                Err("Caller left".into())
            }
        },
    );
    assert_eq!(abandoned, Err("Caller left".into()));
    assert!(host.request(Action::List).runs.is_empty());
    let run = approved(&host, &actor, begin);
    assert_eq!(run["run"]["version"], 2);
    let retry = json!({"action":"start","workflow":" release ","idempotencyKey":" once "});
    assert_eq!(
        read(&host, &actor, retry).unwrap()["run"]["runId"],
        run["run"]["runId"]
    );
    let show =
        json!({"action":"read","runId":format!(" {} ",run["run"]["runId"].as_str().unwrap())});
    assert_eq!(read(&host, &actor, show).unwrap(), run);
}

#[test]
fn switching_projects_isolates_the_same_thread_and_revokes_a_pending_write() {
    let host = Host::new(TEXT);
    host.request(define(GATE));
    let first = host.engine.spaces().remove(0);
    let mut other = first.clone();
    other.root = host.dir.path().join("other");
    std::fs::create_dir(&other.root).unwrap();
    other.root = other.root.canonicalize().unwrap();
    let actor = Uuid::new_v4().to_string();
    let begin = json!({"action":"start","workflow":"release","idempotencyKey":"once","input":{"name":"Package"}});
    let initial = approved(&host, &actor, begin.clone());
    let set = json!({"action":"store_set","key":" test ","value":"only in the first"});
    approved(&host, &actor, set.clone());
    host.request(Action::CreateHook {
        workflow: "release".into(),
        version: None,
        project: first.id(),
        name: "deploy".into(),
    });
    host.engine.set_spaces(vec![other.clone(), first.clone()]);
    host.engine.loaded(&other.root);
    for (args, empty) in [
        (json!({"action":"list"}), json!({"runs":[]})),
        (json!({"action":"questions"}), json!({"questions":[]})),
        (json!({"action":"store"}), json!({"entries":[]})),
        (json!({"action":"hooks"}), json!({"hooks":[]})),
    ] {
        assert_eq!(read(&host, &actor, args).unwrap(), empty);
    }
    assert!(
        read(
            &host,
            &actor,
            json!({"action":"read","runId":initial["run"]["runId"]})
        )
        .is_err()
    );
    let new = call(&host, &actor, begin, |review| {
        assert_eq!(review.project, other.root);
        Ok(())
    })
    .unwrap();
    assert_ne!(initial["run"]["runId"], new["run"]["runId"]);
    let abandoned = call(&host, &actor, set, |_| {
        host.engine.set_spaces(vec![first.clone()]);
        Ok(())
    });
    assert!(abandoned.is_err());
    host.engine.set_spaces(vec![other, first]);
    assert_eq!(
        read(&host, &actor, json!({"action":"store"})).unwrap(),
        json!({"entries":[]})
    );
}
