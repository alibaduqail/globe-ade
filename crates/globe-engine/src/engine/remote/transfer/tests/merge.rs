use super::*;
use crate::{
    engine::{Accepted, SupervisedAction},
    models::Catalog,
};
use async_io::{Timer, block_on};
use futures_lite::FutureExt;
use globe_core::session::{ImportedItem, Outcome};
use std::{fs, time::Duration};

fn open(space: &Space, data: &Path) -> Engine {
    let engine = Engine::new(Some(Worker::start(data.join("profile"))));
    engine.set_spaces(vec![space.clone()]);
    engine.set_models(Catalog::sample());
    engine.use_program(data.join("replay"));
    engine.load(&space.root, space.model.clone()).unwrap();
    engine
}

fn fork(engine: &Engine, space: &Space, parent: &Record) -> ThreadHandle {
    let args = json!({"action":"fork","threadId":parent.id,"clientRequestId":"branch"});
    let receipt = engine
        .transfer_supervised(space, OWNER, args, || true)
        .unwrap();
    engine
        .thread(receipt["targetThreadId"].as_str().unwrap())
        .unwrap()
}

fn merge(child: &ThreadHandle, parent: &Record, turn: usize) -> Value {
    json!({"action":"merge_back","threadId":child.id(),"targetThreadId":parent.id,
        "sourcePoint":{"type":"run","runId":child.record().run_id(turn)},
        "clientRequestId":"return"})
}

fn send(target: &ThreadHandle, space: &Space, message: &str) {
    let id = SupervisedId {
        project: space.id(),
        command: format!("send-{message}"),
        message: Some(message.to_owned()),
        fingerprint: [0; 32],
        launch: false,
        launched_by: None,
        images: Vec::new(),
    };
    let watch = target.watch(None).unwrap();
    let sent = target.act_supervised_from(space, &id, vec![], Some(OWNER), |thread, catalog| {
        Ok(SupervisedAction::Send {
            text: message,
            model: thread.model(catalog),
        })
    });
    block_on(
        async {
            assert_eq!(sent.recv().await.unwrap(), Ok(Accepted::Started));
            while target.state() != State::Done {
                assert_ne!(target.state(), State::Error, "{:?}", target.error());
                watch.pushes.recv().await.unwrap();
            }
        }
        .or(async {
            Timer::after(Duration::from_secs(10)).await;
            panic!("Scripted send stalled at {:?}", target.state());
        }),
    );
}

#[test]
fn outside_merge_reloads_and_reaches_only_the_next_supervised_prompt() {
    let project = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let space = space(project.path());
    let mut parent = launched(&space);
    parent
        .session
        .import_exchange("Omit this".into(), "Bearer hidden".into());
    parent
        .session
        .import_exchange("Last".into(), "Answer".into());
    parent.sources.insert(2, Source::default());
    parent.sources.insert(3, Source::default());
    History::new(data.path().join("profile"))
        .save(&parent)
        .unwrap();
    replay(data.path());
    let engine = open(&space, data.path());
    let child = fork(&engine, &space, &parent);
    assert_eq!(child.record().turn_count(), 3);
    let selected = child.desk_with(|thread| {
        let record = thread.record_mut();
        record
            .sources
            .insert(record.turn_count(), Source::default());
        record.session.import_turn(
            "No final answer".into(),
            [
                ImportedItem::Text("Private commentary".into()),
                ImportedItem::Tool {
                    name: "Read".into(),
                    input: json!({"argument":"Private tool input"}),
                    result: None,
                },
            ],
            Outcome::Completed,
        );
        for (prompt, reply) in [
            ("Hidden prompt", "Zero\u{2060}width"),
            ("Private prompt", "secret token"),
            ("Fork only", "Selected reply"),
            ("Later prompt", "Later reply"),
        ] {
            append(record, prompt, reply);
        }
        record.turn_count() - 2
    });
    child.desk(Action::Save).unwrap();
    child.drain_saves();
    let args = merge(&child, &parent, selected);
    let before = engine.thread(&parent.id).unwrap().record();
    let request = || engine.merge_supervised(&space, OWNER, args.clone(), || true);
    let receipt = request().unwrap();
    assert_eq!(
        receipt,
        json!({"sequence":before.session.event_count(),"targetThreadId":parent.id})
    );
    assert_eq!(request(), Ok(receipt.clone()));
    let mut other = args.clone();
    other["clientRequestId"] = json!("duplicate");
    assert!(
        engine
            .merge_supervised(&space, OWNER, other, || true)
            .is_err()
    );
    let mut rows = status(&engine, &space, child.id());
    assert_eq!(rows["transfers"].as_array().unwrap().len(), 2);
    let row = &rows["transfers"][0];
    assert!(
        row["id"]
            .as_str()
            .unwrap()
            .starts_with("orbit.transfer.outside.merge.v1:")
    );
    assert_eq!(
        *row,
        json!({"id":row["id"],"sourceThreadId":child.id(),"targetThreadId":parent.id,
        "status":"pending","sourcePoint":args["sourcePoint"]})
    );
    assert_eq!(rows, status(&engine, &space, &parent.id));
    assert!(!rows.to_string().contains(OWNER));
    assert_eq!(engine.thread(&parent.id).unwrap().record().turn_count(), 4);
    assert_eq!(child.record().turn_count(), selected + 2);
    assert!(!space.root.join("received").exists());
    engine.shutdown();

    let engine = open(&space, data.path());
    let retry = || engine.merge_supervised(&space, OWNER, args.clone(), || true);
    assert_eq!(retry(), Ok(receipt.clone()));
    assert_eq!(status(&engine, &space, &parent.id), rows);
    assert_eq!(
        engine.merge_supervised(&space, OWNER, merge(&child, &parent, selected + 1), || true),
        Err(Rejection::SettingsChanged)
    );
    let target = engine.thread(&parent.id).unwrap();
    send(&target, &space, "First follow-up");
    rows["transfers"][0]["status"] = json!("consumed");
    assert_eq!(status(&engine, &space, child.id()), rows);
    assert_eq!(retry(), Ok(receipt.clone()));
    send(&target, &space, "Another follow-up");
    let wire = fs::read_to_string(space.root.join("received")).unwrap();
    assert_eq!(wire.lines().count(), 2);
    let first = wire.lines().next().unwrap();
    for included in ["Fork only", "Selected reply", "First follow-up"] {
        assert!(first.contains(included), "{wire}");
        assert_eq!(wire.matches(included).count(), 1, "{wire}");
    }
    for excluded in [
        "Private",
        "No final answer",
        "Hidden prompt",
        "secret token",
        "Later prompt",
        "Later reply",
        OWNER,
    ] {
        assert!(!wire.contains(excluded), "{wire}");
    }
    assert_eq!(
        target.record().session.turns()[4].prompt.as_deref(),
        Some("First follow-up")
    );
    engine.shutdown();

    let engine = open(&space, data.path());
    assert_eq!(status(&engine, &space, &parent.id), rows);
    assert_eq!(
        engine.merge_supervised(&space, OWNER, args, || true),
        Ok(receipt)
    );
    engine.shutdown();
}

fn append(record: &mut Record, prompt: &str, reply: &str) {
    record
        .sources
        .insert(record.turn_count(), Source::default());
    record.session.import_exchange(prompt.into(), reply.into());
}

fn status(engine: &Engine, space: &Space, id: &str) -> Value {
    engine
        .transfer_supervised(
            space,
            OWNER,
            json!({"action":"status","threadId":id}),
            || true,
        )
        .unwrap()
}

fn replay(data: &Path) {
    globe_testing::script(
        &data.join("replay"),
        r#"#!/bin/sh
set -eu
while IFS= read -r line; do
    case "$line" in
        *'"type":"user"'*)
            printf '%s\n' "$line" >> received
            echo '{"type":"system","subtype":"init","session_id":"fixture","model":"mock","cwd":"/"}'
            echo '{"type":"assistant","message":{"id":"answer","content":[{"type":"text","text":"Done"}]}}'
            echo '{"type":"result","result":"Done"}' ;;
    esac
done
"#,
    );
}

#[test]
fn outside_merge_requires_a_separate_grant_and_the_exact_owned_pair_and_run() {
    let project = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let space = space(project.path());
    let parent = launched(&space);
    History::new(data.path().join("profile"))
        .save(&parent)
        .unwrap();
    let engine = open(&space, data.path());
    let child = fork(&engine, &space, &parent);
    let target = engine.thread(&parent.id).unwrap();
    let old = child.desk_with(|thread| {
        let record = thread.record_mut();
        append(record, "Discarded", "Old");
        let old = record.run_id(2);
        record.session = record.session.rewound_before(2);
        append(record, "New", "Updated");
        append(record, "Sensitive", "Bearer confidential");
        old
    });

    let args = merge(&child, &parent, 2);
    let call = |args| engine.merge_supervised(&space, OWNER, args, || true);
    assert_eq!(
        engine.transfer_supervised(&space, OWNER, args.clone(), || true),
        Err(INVALID)
    );
    assert_eq!(
        engine.merge_supervised(&space, "mcp:other", args.clone(), || true),
        Err(Rejection::NotFound)
    );
    let mut extra = args.clone();
    extra["sourcePoint"]["checkpointId"] = json!("not-allowed");
    assert!(call(extra).is_err());
    for (field, value) in [
        ("sourcePoint", json!({"type":"latest_stable"})),
        ("title", Value::Null),
        ("clientRequestId", json!(" ")),
        ("targetThreadId", json!(child.id())),
        (
            "targetThreadId",
            json!(engine.adopt(launched(&space), space.model.clone()).id()),
        ),
    ] {
        let mut changed = args.clone();
        changed[field] = value;
        assert!(call(changed).is_err(), "{field}");
    }
    for field in [
        "sourcePoint",
        "threadId",
        "targetThreadId",
        "clientRequestId",
    ] {
        let mut missing = args.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert!(call(missing).is_err(), "{field}");
    }
    for run in [
        old,
        child.record().run_id(1),
        child.record().run_id(3),
        parent.run_id(1),
    ] {
        let mut bad = args.clone();
        bad["sourcePoint"]["runId"] = json!(run);
        bad["clientRequestId"] = json!(run);
        assert_eq!(call(bad), Err(UNSTABLE));
    }
    for handle in [&child, &target] {
        handle.desk(Action::KeepDraft("Unsent".into())).unwrap();
        assert_eq!(call(args.clone()), Err(Rejection::NotFound));
        handle.desk(Action::KeepDraft("".into())).unwrap();
    }
    let active = std::cell::Cell::new(true);
    assert_eq!(
        engine.merge_supervised(&space, OWNER, args.clone(), || active.replace(false)),
        Err(Rejection::NotFound)
    );
    assert_eq!(
        status(&engine, &space, child.id())["transfers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    target.desk_with(|thread| {
        let record = thread.record_mut();
        record.session = record.session.rewound_before(1);
        append(record, "Next", "Answer");
    });
    let mut replaced = args;
    replaced["clientRequestId"] = json!("replaced");
    assert_eq!(call(replaced), Err(Rejection::SettingsChanged));
    assert_eq!(
        status(&engine, &space, child.id())["transfers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    engine.shutdown();
}

#[test]
fn outside_merge_can_still_read_a_source_after_a_reader_panics() {
    let project = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let space = space(project.path());
    let parent = launched(&space);
    History::new(data.path().join("profile"))
        .save(&parent)
        .unwrap();
    let engine = open(&space, data.path());
    let child = fork(&engine, &space, &parent);
    child.desk_with(|thread| append(thread.record_mut(), "Fork context", "Ready"));
    let args = merge(&child, &parent, 2);

    let reader = child.clone();
    let interrupted = std::thread::spawn(move || reader.read(|_| panic!("interrupted read")));
    assert!(interrupted.join().is_err());
    assert!(child.slot.inner.is_poisoned());
    let receipt = engine
        .merge_supervised(&space, OWNER, args, || true)
        .unwrap();
    assert_eq!(receipt["targetThreadId"], parent.id);
    engine.shutdown();
}

#[test]
fn outside_merge_cannot_deliver_to_a_replacement_model_or_be_rearmed_by_retry() {
    let project = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let space = space(project.path());
    let parent = launched(&space);
    History::new(data.path().join("profile"))
        .save(&parent)
        .unwrap();
    replay(data.path());
    let engine = open(&space, data.path());
    let child = fork(&engine, &space, &parent);
    child.desk_with(|thread| append(thread.record_mut(), "Fork context", "For original model"));
    let args = merge(&child, &parent, 2);
    let submit = || engine.merge_supervised(&space, OWNER, args.clone(), || true);
    let receipt = submit().unwrap();
    let target = engine.thread(&parent.id).unwrap();
    let mut model = target.choice();
    model.id = Some("replacement".into());
    target.desk(Action::SetModel(model)).unwrap();
    send(&target, &space, "Continue");
    assert_eq!(
        status(&engine, &space, &parent.id)["transfers"][0]["status"],
        "superseded"
    );
    assert_eq!(submit(), Ok(receipt));
    let wire = fs::read_to_string(space.root.join("received")).unwrap();
    assert!(wire.contains("Continue"));
    assert!(!wire.contains("Fork context"));
    assert!(!wire.contains("For original model"));
    engine.shutdown();
}
