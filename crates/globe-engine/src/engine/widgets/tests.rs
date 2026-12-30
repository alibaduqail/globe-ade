use crate::{
    archive::Worker,
    engine::{Engine, Space, ThreadHandle},
    history::{Record, Visibility},
};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::MetadataExt, path::Path};

fn project(root: &Path) -> Space {
    Space {
        root: root.to_owned(),
        name: "Demo".into(),
        symbol: "D".into(),
        colors: (0, 0),
        model: Default::default(),
        instructions: None,
    }
}

fn host(dir: &Path, spaces: &[Space]) -> Engine {
    let worker = Worker::start(dir.join("profile"));
    let archive = worker.archive.clone();
    let engine = Engine::start(Some(worker), Some(archive), None);
    engine.set_spaces(spaces.to_vec());
    for space in spaces {
        engine.loaded(&space.root);
    }
    engine
}

fn writer(engine: &Engine, space: &Space) -> ThreadHandle {
    let mut record = Record::new(space.root.clone());
    record
        .session
        .import_exchange("Sent".into(), "Reply".into());
    engine.adopt(record, space.model.clone())
}

fn notes() -> Value {
    json!({"title":" Notes ", "elements":[{"type":"text","text":" Ready ","style":"metric"}]})
}

#[test]
fn replacements_keep_identity_move_to_the_front_and_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let space = project(&dir.path().join("project"));
    let project = &space.id();
    let engine = host(dir.path(), std::slice::from_ref(&space));
    let first = writer(&engine, &space);
    let second = writer(&engine, &space);
    let changes = engine.watch_home_widgets();
    assert_eq!(engine.home_widgets(project).unwrap(), json!({"widgets":[]}));
    assert!(changes.is_empty());
    let saved = engine
        .set_home_widget(project, first.id(), notes())
        .unwrap();
    assert_eq!(saved["threadId"], first.id());
    assert_eq!(saved["title"], "Notes");
    assert_eq!(saved["elements"][0]["text"], "Ready");
    assert_eq!(saved["createdAt"], saved["updatedAt"]);
    let id = saved["id"].as_str().unwrap();
    assert!(id.starts_with("home-widget:"));
    let other = engine
        .set_home_widget(project, first.id(), notes())
        .unwrap();
    let updated = engine
        .set_home_widget(
            project,
            second.id(),
            json!({
                "id":id, "title":"Open PRs",
                "elements":[{"type":"gauge","label":"Passing","value":0.5,"valueText":"1 of 2"}]
            }),
        )
        .unwrap();
    assert_eq!(updated["id"], id);
    assert_eq!(updated["threadId"], second.id());
    assert_eq!(updated["createdAt"], saved["createdAt"]);
    assert!(updated["updatedAt"].as_str().unwrap() > saved["updatedAt"].as_str().unwrap());
    assert_eq!(changes.try_recv(), Ok(()));
    assert!(changes.is_empty());
    let file = dir
        .path()
        .join("profile")
        .join(format!("home-widgets-{project}.json"));
    assert_eq!(fs::metadata(file).unwrap().mode() & 0o777, 0o600);
    let records = [first.record(), second.record()];
    engine.shutdown();

    let reopened = host(dir.path(), std::slice::from_ref(&space));
    for record in records {
        reopened.adopt(record, space.model.clone());
    }
    assert_eq!(
        reopened.home_widgets(project).unwrap(),
        json!({"widgets":[updated, other]})
    );
    let changes = reopened.watch_home_widgets();
    assert_eq!(
        reopened.delete_home_widget(project, id).unwrap(),
        json!({"id":id})
    );
    assert_eq!(changes.try_recv(), Ok(()));
    assert!(reopened.delete_home_widget(project, id).is_err());
    assert!(changes.is_empty());
    assert_eq!(
        reopened.home_widgets(project).unwrap(),
        json!({"widgets":[other]})
    );
    reopened.shutdown();
}

#[test]
fn only_supported_content_and_this_projects_actions_reach_the_phone() {
    use crate::engine::cli::schedules::{Destination, Schedule, Spec, State, Task};
    let dir = tempfile::tempdir().unwrap();
    let a = project(&dir.path().join("a"));
    let b = project(&dir.path().join("b"));
    let engine = host(dir.path(), &[a.clone(), b.clone()]);
    let owner = writer(&engine, &a);
    let other = writer(&engine, &b);
    let task = Task {
        id: uuid::Uuid::new_v4().to_string(),
        created_ms: Some(1_700_000_000_000),
        revision: 1,
        state: State::Paused,
        spec: Spec {
            title: "Review".into(),
            prompt: "Review changes".into(),
            project: a.id(),
            model: Default::default(),
            destination: Destination::New {
                worktree: false,
                plan: false,
            },
            schedule: Schedule::Interval { minutes: 60 },
        },
        history: vec![],
    };
    let content = json!({"title":"Repo","elements":[
        {"type":"row","items":[
            {"type":"button","label":"Read","action":{"type":"url","url":"https://example.org/notes"}},
            {"type":"button","label":"Ask","action":{"type":"prompt","text":"Review"}},
            {"type":"button","label":"Run","action":{"type":"runTask","scheduledTaskId":task.id}}
        ]},
        {"type":"gauge","label":"Review","value":1,"tone":"success"},
        {"type":"counter","label":"Waiting","value":-2,"step":2},
        {"type":"list","items":[{"text":"Read","detail":"Today's notes","done":true}]}
    ]});
    let task_id = task.id.clone();
    let profile = dir.path().join("profile");
    let saved = crate::saved_file::prepare(&profile, |writer| {
        serde_json::to_writer(writer, &[task]).map_err(std::io::Error::other)
    })
    .unwrap();
    saved.persist(profile.join("scheduled-tasks.json")).unwrap();
    engine.enable_schedules();
    assert!(
        engine
            .set_home_widget(&b.id(), other.id(), content.clone())
            .is_err()
    );
    let saved = engine
        .set_home_widget(&a.id(), owner.id(), content.clone())
        .unwrap();
    assert_eq!(saved["elements"], content["elements"]);
    assert!(engine.widget_task_guard(&a.id(), &task_id).is_some());
    assert!(engine.widget_task_guard(&b.id(), &task_id).is_none());
    owner.desk_with(|t| t.record_mut().visibility = Visibility::Archived);
    assert!(engine.widget_task_guard(&a.id(), &task_id).is_none());
    owner.desk_with(|t| t.record_mut().visibility = Visibility::Visible);

    let changes = engine.watch_home_widgets();
    let invalid = |input| {
        let error = engine
            .set_home_widget(&a.id(), owner.id(), input)
            .unwrap_err();
        assert!(!error.contains("private"));
    };
    for url in [
        "http://example.com",
        "javascript:private",
        "https:///bad",
        "https://private@example.com",
        "https://example.com/?token=private",
        "https://example.com\\other",
        "https://example.com/\nprivate",
        "https://[invalid",
    ] {
        invalid(
            json!({"title":"Bad","elements":[{"type":"button","label":"Open","action":{"type":"url","url":url}}]}),
        );
    }
    for element in [
        json!({"type":"script","text":"private"}),
        json!({"type":"text","text":"\u{feff} "}),
        json!({"type":"text","text":"ok","tone":"loud"}),
        json!({"type":"text","text":"ok","style":null}),
        json!({"type":"gauge","label":"x","value":1.1}),
        json!({"type":"list","items":[{"text":"x","done":1}]}),
        json!({"type":"list","items":vec![json!({"text":"x"});9]}),
        json!({"type":"counter","label":"x","value":1,"step":0}),
        json!({"type":"counter","label":"x","value":9007199254740992_i64}),
        json!({"type":"button","label":"x","action":{"type":"url","url":"https://example.org","fileId":"private"}}),
        json!({"type":"row","items":[{"type":"counter","label":"x","value":0}]}),
        json!({"type":"row","items":[{"type":"row","items":[{"type":"text","text":"x"}]}]}),
    ] {
        invalid(json!({"title":"Bad","elements":[element]}));
    }
    invalid(json!({"title":"x","elements":[]}));
    invalid(json!({"title":"x","elements":[{"type":"text","text":"🔴".repeat(101)}]}));
    invalid(json!({"title":"☀️".repeat(31),"elements":[{"type":"text","text":"x"}]}));
    invalid(json!({"title":"x","elements":vec![json!({"type":"text","text":"x"});13]}));
    invalid(json!({"title":"x","threadId":other.id(),"elements":[{"type":"text","text":"x"}]}));
    assert!(changes.is_empty());
    assert_eq!(
        engine.home_widgets(&a.id()).unwrap(),
        json!({"widgets":[saved]})
    );
    let path = dir
        .path()
        .join(format!("profile/home-widgets-{}.json", a.id()));
    let mut file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    file["widgets"][0]["elements"][0]["items"][2]["action"]["fileId"] = json!("private");
    fs::write(path, serde_json::to_vec(&file).unwrap()).unwrap();
    assert!(engine.widget_task_guard(&a.id(), &task_id).is_none());
    engine.shutdown();
}

#[test]
fn hidden_writers_cannot_publish_or_be_reassigned_even_with_a_known_id() {
    let dir = tempfile::tempdir().unwrap();
    let a = project(&dir.path().join("a"));
    let b = project(&dir.path().join("b"));
    let engine = host(dir.path(), &[a.clone(), b.clone()]);
    let owner = writer(&engine, &a);
    let next = writer(&engine, &a);
    let foreign = writer(&engine, &b);
    let draft = engine.adopt(Record::new(a.root.clone()), a.model.clone());
    let mut board = Record::new(a.root.clone());
    board.board_agent = Some(crate::board::Agent::Main);
    board
        .session
        .import_exchange("Private".into(), "Board".into());
    let board = engine.adopt(board, a.model.clone());
    let mut side = Record::new(a.root.clone());
    side.session
        .import_exchange("Question".into(), "Answer".into());
    side.parent = Some(crate::history::Parent {
        thread: owner.id().into(),
        turn: 0,
        first: side.id.clone(),
        delegation: None,
        side_context: None,
        side_chat: Some(crate::side_chat::SideChat {
            shared_root: None,
            archived_with_parent: false,
        }),
    });
    let side = engine.adopt(side, a.model.clone());
    let project = &a.id();
    let saved = engine
        .set_home_widget(
            project,
            owner.id(),
            json!({
                "title":"Score", "elements":[{"type":"counter","label":"Home","value":1}]
            }),
        )
        .unwrap();
    let id = saved["id"].as_str().unwrap();
    let mut update = notes();
    update["id"] = json!(id);
    let taps = json!({"id":id,"items":[],"counters":[{"element":0,"label":"Home","value":7}]});
    let changes = engine.watch_home_widgets();
    for invalid in [
        draft.id(),
        foreign.id(),
        side.id(),
        board.id(),
        "",
        "../private",
    ] {
        assert!(engine.set_home_widget(project, invalid, notes()).is_err());
    }
    assert!(
        engine
            .set_home_widget_if(project, next.id(), update.clone(), || false)
            .is_err()
    );
    assert!(engine.delete_home_widget_if(project, id, || false).is_err());
    assert!(
        engine
            .set_home_widget_if(project, next.id(), update.clone(), || {
                owner.desk_with(|t| t.record_mut().visibility = Visibility::Archived);
                true
            })
            .is_err()
    );
    assert!(engine.home_widgets("../private").is_err());
    assert!(engine.delete_home_widget(project, "../private").is_err());
    let denied = |project: &str, thread: &str| {
        assert_eq!(engine.home_widgets(project).unwrap(), json!({"widgets":[]}));
        assert!(
            engine
                .set_home_widget(project, thread, update.clone())
                .is_err()
        );
        assert!(engine.delete_home_widget(project, id).is_err());
        assert_eq!(
            engine.edit_home_widget(project, taps.clone()).unwrap(),
            json!({"applied":0})
        );
    };
    denied(&b.id(), foreign.id());
    assert!(
        engine
            .set_home_widget(project, owner.id(), notes())
            .is_err()
    );
    denied(project, next.id());
    owner.desk_with(|thread| thread.record_mut().visibility = Visibility::Visible);
    assert_eq!(
        engine.home_widgets(project).unwrap(),
        json!({"widgets":[saved]})
    );
    assert!(changes.is_empty());
    engine.set_spaces(vec![b.clone()]);
    assert!(engine.home_widgets(project).is_err());
    assert!(engine.delete_home_widget(project, id).is_err());
    engine.set_spaces(vec![a.clone(), b.clone()]);
    assert!(engine.home_widgets(project).is_err());
    engine.loaded(&a.root);
    assert_eq!(
        engine.home_widgets(project).unwrap(),
        json!({"widgets":[saved]})
    );
    engine.shutdown();
    assert!(
        engine
            .set_home_widget(&b.id(), foreign.id(), notes())
            .is_err()
    );
}

#[test]
fn only_the_last_matching_tap_per_toggle_or_counter_applies() {
    let dir = tempfile::tempdir().unwrap();
    let space = project(dir.path());
    let engine = host(dir.path(), std::slice::from_ref(&space));
    let writer = writer(&engine, &space);
    let project = &space.id();
    let saved = engine
        .set_home_widget(
            project,
            writer.id(),
            json!({
                "title":"Game", "elements":[
                    {"type":"counter","label":"Home","value":1,"step":3},
                    {"type":"list","toggleable":true,"items":[{"text":"Warm up"},{"text":"Play"}]},
                    {"type":"list","items":[{"text":"Final"}]}
                ]
            }),
        )
        .unwrap();
    let id = &saved["id"];
    let changes = engine.watch_home_widgets();
    let result = engine
        .edit_home_widget(
            project,
            json!({"id":id, "items":[
                {"element":1,"item":0,"text":"Warm up","done":false},
                {"element":1,"item":0,"text":"Warm up","done":true},
                {"element":1,"item":1,"text":"Stretch","done":true},
                {"element":2,"item":0,"text":"Final","done":true}
            ],"counters":[
                {"element":0,"label":"Home","value":4},
                {"element":0,"label":"Home","value":7},
                {"element":0,"label":"Away","value":9}
            ]}),
        )
        .unwrap();
    let updated = &engine.home_widgets(project).unwrap()["widgets"][0];
    assert_eq!(
        result,
        json!({"applied":2,"updatedAt":updated["updatedAt"]})
    );
    assert!(updated["updatedAt"].as_str().unwrap() > saved["updatedAt"].as_str().unwrap());
    assert_eq!(
        updated["elements"],
        json!([
            {"type":"counter","label":"Home","value":7,"step":3},
            {"type":"list","toggleable":true,"items":[{"text":"Warm up","done":true},{"text":"Play"}]},
            {"type":"list","items":[{"text":"Final"}]}
        ])
    );
    assert_eq!(changes.try_recv(), Ok(()));
    let stale = json!({"id":id,"items":[{"element":1,"item":0,"text":"Play","done":true}],
        "counters":[{"element":0,"label":"Away","value":20}]});
    assert_eq!(
        engine.edit_home_widget(project, stale).unwrap(),
        json!({"applied":0})
    );
    for bad in [
        json!({"id":id,"items":[],"counters":[{"element":0,"label":"Home","value":1.5}]}),
        json!({"id":id,"items":[{"element":1,"item":0,"text":"Warm up","done":false}],
            "counters":[{"element":0,"label":"Home","value":9007199254740992_i64}]}),
        json!({"id":id,"items":[],"counters":[],"threadId":writer.id()}),
        json!({"id":"../private","items":[],"counters":[]}),
    ] {
        assert!(engine.edit_home_widget(project, bad).is_err());
    }
    assert!(changes.is_empty());
    assert_eq!(
        engine.home_widgets(project).unwrap()["widgets"][0],
        *updated
    );
    engine.shutdown();
}

#[test]
fn a_failed_save_does_not_publish_or_replace_the_last_good_version() {
    let dir = tempfile::tempdir().unwrap();
    let space = project(&dir.path().join("project"));
    let project = &space.id();
    let engine = host(dir.path(), std::slice::from_ref(&space));
    let author = writer(&engine, &space);
    let saved = engine
        .set_home_widget(project, author.id(), notes())
        .unwrap();
    let id = saved["id"].as_str().unwrap();
    let profile = dir.path().join("profile");
    let file = profile.join(format!("home-widgets-{project}.json"));
    let bytes = fs::read(&file).unwrap();
    let changes = engine.watch_home_widgets();

    // Move the directory after the private temp file is synced, before the rename.
    let moved = dir.path().join("moved");
    let delete = engine.delete_home_widget_if(project, id, || {
        fs::rename(&profile, &moved).unwrap();
        true
    });
    assert!(delete.is_err());
    fs::rename(moved, &profile).unwrap();
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert_eq!(
        engine.home_widgets(project).unwrap(),
        json!({"widgets":[saved]})
    );

    let original = profile.join("original");
    fs::rename(&file, &original).unwrap();
    std::os::unix::fs::symlink(&original, &file).unwrap();
    assert!(engine.home_widgets(project).is_err());
    assert!(engine.delete_home_widget(project, id).is_err());
    assert!(file.is_symlink());
    fs::remove_file(&file).unwrap();
    fs::hard_link(&original, &file).unwrap();
    assert!(
        engine
            .set_home_widget(project, author.id(), notes())
            .is_err()
    );
    assert_eq!(fs::read(&original).unwrap(), bytes);
    fs::remove_file(&file).unwrap();
    fs::rename(original, &file).unwrap();

    fs::write(&file, b"{unfinished").unwrap();
    let error = engine
        .set_home_widget(project, author.id(), notes())
        .unwrap_err();
    assert!(!error.contains(&profile.display().to_string()));
    assert_eq!(fs::read(&file).unwrap(), b"{unfinished");
    assert!(changes.is_empty());
    engine.shutdown();
}

#[test]
fn an_older_host_lists_known_elements_without_losing_or_editing_newer_ones() {
    let dir = tempfile::tempdir().unwrap();
    let space = project(&dir.path().join("project"));
    let project = &space.id();
    let engine = host(dir.path(), std::slice::from_ref(&space));
    let author = writer(&engine, &space);
    let saved = engine
        .set_home_widget(project, author.id(), notes())
        .unwrap();
    let file = dir
        .path()
        .join(format!("profile/home-widgets-{project}.json"));
    let mut future: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let new_element = json!({"type":"from-a-newer-host","extra":"preserved"});
    future["widgets"][0]["elements"]
        .as_array_mut()
        .unwrap()
        .push(new_element.clone());
    fs::write(&file, serde_json::to_vec(&future).unwrap()).unwrap();
    assert_eq!(
        engine.home_widgets(project).unwrap(),
        json!({"widgets":[saved]})
    );
    assert!(
        engine
            .edit_home_widget(project, json!({"id":saved["id"],"items":[],"counters":[]}))
            .is_err()
    );
    engine
        .set_home_widget(project, author.id(), notes())
        .unwrap();
    let after: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(after["widgets"][0]["elements"][1], new_element);
    engine.shutdown();
}

#[test]
fn a_mirror_cannot_change_the_profile_even_with_a_writable_archive() {
    let dir = tempfile::tempdir().unwrap();
    let space = project(&dir.path().join("project"));
    let project = &space.id();
    let path = dir.path().join("mirror");
    let mirror = Engine::linked(Some(Worker::start(path.clone())));
    mirror.set_spaces(vec![space.clone()]);
    mirror.loaded(&space.root);
    let author = writer(&mirror, &space);
    assert!(
        mirror
            .set_home_widget(project, author.id(), notes())
            .is_err()
    );
    assert!(mirror.home_widgets(project).is_err());
    assert!(!path.join(format!("home-widgets-{project}.json")).exists());
    mirror.shutdown();
}

#[test]
fn concurrent_creates_share_the_last_slot_and_a_full_project_can_still_replace() {
    let dir = tempfile::tempdir().unwrap();
    let a = project(&dir.path().join("a"));
    let b = project(&dir.path().join("b"));
    let engine = host(dir.path(), &[a.clone(), b.clone()]);
    let author = writer(&engine, &a);
    let other = writer(&engine, &b);
    let project = &a.id();
    let saved = engine
        .set_home_widget(project, author.id(), notes())
        .unwrap();
    let file = dir
        .path()
        .join(format!("profile/home-widgets-{project}.json"));
    let mut rows = vec![saved.clone()];
    for _ in 1..49 {
        let mut row = saved.clone();
        row["id"] = json!(format!("home-widget:{}", uuid::Uuid::new_v4()));
        rows.push(row);
    }
    fs::write(
        &file,
        serde_json::to_vec(&json!({"project":project,"widgets":rows})).unwrap(),
    )
    .unwrap();
    let create = || engine.set_home_widget(project, author.id(), notes());
    std::thread::scope(|scope| {
        let first = scope.spawn(create);
        let second = create();
        assert_ne!(first.join().unwrap().is_ok(), second.is_ok());
    });
    let mut update = notes();
    update["id"] = saved["id"].clone();
    engine
        .set_home_widget(project, author.id(), update)
        .unwrap();
    assert_eq!(
        engine.home_widgets(project).unwrap()["widgets"]
            .as_array()
            .unwrap()
            .len(),
        50
    );
    engine
        .set_home_widget(&b.id(), other.id(), notes())
        .unwrap();
    engine.shutdown();
}
