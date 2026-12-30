use crate::{Access, Fault, Shared, operations, projection};
use async_io::block_on;
use globe_engine::{
    archive::Worker,
    engine::{Engine, Space},
    history::{Record, Visibility},
};
use serde_json::{Value, json};

#[test]
fn only_visible_threads_of_the_granted_project_can_be_managed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("project");
    std::fs::create_dir(&project).unwrap();
    let space = Space {
        root: project.clone(),
        name: "Test".into(),
        symbol: "T".into(),
        colors: (0, 0),
        model: Default::default(),
        instructions: None,
    };
    let engine = Engine::new(Some(Worker::start(root.join("state"))));
    engine.set_spaces(vec![space.clone()]);
    engine.loaded(&project);
    let mut record = Record::new(project.clone());
    record
        .session
        .import_exchange("Question".into(), "Answer".into());
    let mut hidden = record.clone();
    hidden.id = uuid::Uuid::new_v4().to_string();
    hidden.visibility = Visibility::Archived;
    let archived = engine.adopt(hidden, space.model.clone());
    let handle = engine.adopt(record, space.model.clone());
    let draft = engine.adopt(Record::new(project.clone()), space.model.clone());
    let mut foreign = Record::new(root.join("elsewhere"));
    foreign
        .session
        .import_exchange("Question".into(), "Answer".into());
    let foreign = engine.adopt(foreign, space.model.clone());
    let session = Shared::new(
        engine.clone(),
        space.id(),
        Access {
            operate: true,
            ..Default::default()
        },
        0,
    );
    let send = |shared: &Shared, id: &str, mut payload: Value| {
        payload["commandId"] = json!(uuid::Uuid::new_v4().to_string());
        payload["threadId"] = json!(id);
        block_on(operations::dispatch(shared, &space, payload))
    };
    let group = json!({"id":"deploy","name":"Deploy","icon":{"kind":"lucide","name":"rocket","color":"blue"}});
    let join = json!({"type":"thread.group.set","group":group,"expectedGroup":null});
    assert_eq!(session.descriptor()["capabilities"]["threadGroups"], true);
    assert_eq!(session.settings()["threadGroupsEnabled"], false);
    assert_eq!(
        send(&session, handle.id(), join.clone()),
        Err(Fault::Unsupported)
    );
    engine.set_thread_groups_enabled(true);
    for thread in [&archived, &draft, &foreign] {
        assert_eq!(
            send(&session, thread.id(), json!({"type":"thread.pin"})),
            Err(Fault::Missing)
        );
        assert!(!thread.read(|t| t.record().pinned));
        assert_eq!(
            send(&session, thread.id(), join.clone()),
            Err(Fault::Missing)
        );
    }
    let mut reader = session.clone();
    reader.access = Default::default();
    assert_eq!(session.descriptor()["capabilities"]["threadGroups"], true);
    assert_eq!(reader.descriptor()["capabilities"]["threadGroups"], false);
    assert_eq!(send(&reader, handle.id(), join.clone()), Err(Fault::Denied));
    assert_eq!(
        send(&reader, handle.id(), json!({"type":"thread.pin"})),
        Err(Fault::Denied)
    );
    for extra in [
        json!({"type":"thread.metadata.update","title":"Bad","branch":"elsewhere"}),
        json!({"type":"thread.metadata.update","title":"Bad","worktreePath":"/"}),
        json!({"type":"thread.metadata.update","title":"Bad\nname"}),
        json!({"type":"thread.visit","visitedAt":"invalid"}),
        json!({"type":"thread.group.set","expectedGroup":null}),
        json!({"type":"thread.group.set","group":{"id":"bad id","name":"Bad"}}),
        json!({"type":"thread.group.set","group":null,"expectedGroup":{"name":"Bad"}}),
        json!({"type":"thread.group.set","group":null,"expectedGroup":{"id":"bad id","name":"Bad"}}),
        json!({"type":"thread.group.set","group":group,"projectId":"elsewhere"}),
    ] {
        assert_eq!(send(&session, handle.id(), extra), Err(Fault::Invalid));
    }
    send(
        &session,
        handle.id(),
        json!({"type":"thread.metadata.update","title":"Renamed"}),
    )
    .unwrap();
    for _ in 0..2 {
        send(&session, handle.id(), json!({"type":"thread.pin"})).unwrap();
    }
    send(
        &session,
        handle.id(),
        json!({"type":"thread.visit","visitedAt":"2026-01-02T03:04:05Z","opened":true}),
    )
    .unwrap();
    let saved = engine
        .archive()
        .unwrap()
        .load(project, None)
        .recv_blocking()
        .unwrap()
        .unwrap();
    let saved = saved.records.iter().find(|r| r.id == handle.id()).unwrap();
    assert!(saved.pinned && saved.title == "Renamed");
    send(&session, handle.id(), join).unwrap();
    let until = "2099-06-05T09:10:11.000Z";
    let sleep = json!({"type":"thread.snooze","snoozedUntil":until});
    let wake = json!({"type":"thread.unsnooze","reason":"user"});
    assert_eq!(session.descriptor()["capabilities"]["threadSnooze"], true);
    assert_eq!(reader.descriptor()["capabilities"]["threadSnooze"], false);
    assert_eq!(
        send(&reader, handle.id(), sleep.clone()),
        Err(Fault::Denied)
    );
    for hidden in [&archived, &draft, &foreign] {
        assert_eq!(
            send(&session, hidden.id(), sleep.clone()),
            Err(Fault::Missing)
        );
    }
    assert_eq!(
        send(
            &session,
            handle.id(),
            json!({"type":"thread.snooze","snoozedUntil":"1999-01-01T00:00:00Z"})
        ),
        Err(Fault::Invalid)
    );
    send(&session, handle.id(), sleep.clone()).unwrap();
    let row = projection::shell_for(&handle, &space, Some(&session)).unwrap();
    assert_eq!(row["snoozedUntil"], until);
    assert!(projection::shell_for(&handle, &space, Some(&reader)).is_none());
    assert_eq!(
        send(
            &session,
            handle.id(),
            json!({"type":"thread.unsnooze","reason":"automatic"})
        ),
        Err(Fault::Invalid)
    );
    assert_eq!(
        send(&session, handle.id(), json!({"type":"thread.unpin"})),
        Err(Fault::Missing)
    );
    send(&session, handle.id(), wake).unwrap();
    assert!(projection::shell(&handle, &space).unwrap()["snoozedUntil"].is_null());

    let mut sibling = Record::new(space.root.clone());
    sibling
        .session
        .import_exchange("Second".into(), "Reply".into());
    let sibling = engine.adopt(sibling, space.model.clone());
    let topic = |deadline: Option<&str>| {
        let mut value = json!({"type":"thread.group.snooze","groupId":"deploy","members":[handle.id(),sibling.id()]});
        if let Some(at) = deadline {
            value["snoozedUntil"] = json!(at);
        }
        value
    };
    assert!(send(&session, handle.id(), topic(Some(until))).is_err());
    assert!(handle.read(|t| t.open()));
    send(
        &session,
        sibling.id(),
        json!({"type":"thread.group.set","group":group}),
    )
    .unwrap();
    send(&session, handle.id(), topic(Some(until))).unwrap();
    assert!(sibling.read(|t| t.record().visibility.snoozed()));
    assert!(handle.read(|t| t.record().visibility.snoozed()));
    engine.set_thread_groups_enabled(false);
    assert_eq!(
        send(&session, handle.id(), topic(None)),
        Err(Fault::Unsupported)
    );
    engine.set_thread_groups_enabled(true);
    send(&session, handle.id(), topic(None)).unwrap();
    assert!(sibling.read(|t| t.open()));
    let shell_group = || projection::shell(&handle, &space).unwrap()["group"].clone();
    assert_eq!(shell_group(), group);
    assert_eq!(
        projection::detail(&handle, &space, reader.access).unwrap()["thread"]["group"],
        group
    );
    engine.set_thread_groups_enabled(false);
    assert!(shell_group().is_null());
    assert!(
        projection::detail(&handle, &space, reader.access).unwrap()["thread"]["group"].is_null()
    );
    assert_eq!(
        send(
            &session,
            handle.id(),
            json!({"type":"thread.group.set","group":null})
        ),
        Err(Fault::Unsupported)
    );
    engine.set_thread_groups_enabled(true);
    assert_eq!(shell_group(), group);
    assert_eq!(
        send(
            &session,
            handle.id(),
            json!({"type":"thread.group.set","group":null,"expectedGroup":null})
        ),
        Err(Fault::Stale)
    );
    let plain = json!({"id":"deploy","name":"Deploy"});
    send(
        &session,
        handle.id(),
        json!({"type":"thread.group.set","group":plain,"expectedGroup":group}),
    )
    .unwrap();
    assert_eq!(shell_group(), plain);
    let qa = json!({"id":"qa","name":"QA"});
    assert_eq!(
        send(
            &session,
            handle.id(),
            json!({"type":"thread.group.set","group":qa,"expectedGroup":{"id":"deploy","name":"Release"}}),
        ),
        Err(Fault::Stale)
    );
    assert_eq!(shell_group(), plain);
    send(
        &session,
        handle.id(),
        json!({"type":"thread.group.set","group":qa,"expectedGroup":plain}),
    )
    .unwrap();
    assert_eq!(shell_group(), qa);
    send(
        &session,
        handle.id(),
        json!({"type":"thread.group.set","group":null}),
    )
    .unwrap();
    assert!(shell_group().is_null());
    send(&session, handle.id(), json!({"type":"thread.unpin"})).unwrap();
    assert!(!handle.read(|thread| thread.record().pinned));
    engine.shutdown();
}
