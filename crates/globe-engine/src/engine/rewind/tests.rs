use crate::{
    archive::Worker,
    engine::{Engine, Space, Start, ThreadHandle},
    history::{History, Record, Source},
    models::Model,
    thread::Action,
};
use globe_core::session::{Command, Event, Picture, SessionId};
use std::path::Path;

fn conversation(project: &Path) -> Record {
    let mut record = Record::new(project.to_owned());
    for (i, text) in ["first", "edit me", "discarded"].into_iter().enumerate() {
        record
            .session
            .import_exchange(text.into(), format!("reply {i}"));
        record.sources.insert(
            i,
            Source {
                session: Some(SessionId::new("old-session")),
                ..Default::default()
            },
        );
    }
    record.touch();
    record
}

fn ready(thread: &ThreadHandle) -> crate::thread::rewind::Request {
    let review = thread.read(|t| t.review_rewind(1)).unwrap();
    thread
        .desk(Action::KeepDraft(review.prompt().clone()))
        .unwrap();
    review.keep_files()
}

#[test]
fn rewind_replaces_the_transcript_under_the_same_id_even_after_archive_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path();
    let data = project.join("data");
    let engine = Engine::new(Some(Worker::start(data.clone())));
    let thread = engine.adopt(conversation(project), Model::default());
    thread.desk(Action::Save).unwrap();
    thread.drain_saves();
    let before = thread.watch(None).unwrap();
    let selected = Model {
        provider: crate::accounts::Provider::Codex,
        id: Some("chosen".into()),
        backend: None,
    };
    thread.desk(Action::SetModel(selected.clone())).unwrap();
    let request = ready(&thread);
    thread.rewind(request.clone()).unwrap();
    assert!(thread.rewind(request).is_err());
    assert!(
        matches!(thread.watch(Some(&before.cursor)).unwrap().start, Start::Snapshot(ref turns) if turns.len() == 1)
    );
    thread.read(|t| {
        assert_eq!(t.record().turn_count(), 1);
        assert_eq!(t.record().draft, "edit me");
        assert_eq!(t.record().sources.len(), 1);
        assert_eq!(t.choice(), &selected);
        assert!(t.record().resume(&Model::default()).is_none());
        let history = t.handoff().unwrap();
        assert!(history.contains("reply 0"));
        assert!(!history.contains("reply 1") && !history.contains("discarded"));
    });
    thread.desk(Action::Archive).unwrap();
    thread.desk(Action::Unarchive).unwrap();
    thread.drain_saves();
    let saved = History::new(data).load(project).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].id, thread.id());
    assert_eq!(saved[0].session.turns()[0].prompt.as_deref(), Some("first"));
    assert_eq!(saved[0].turn_count(), 1);
    assert_eq!(saved[0].model.as_ref(), Some(&selected));
    assert_eq!(saved[0].draft, "edit me");
}

#[test]
fn a_replacement_cannot_claim_the_previous_output_receipt_at_the_same_index() {
    use crate::{
        history::{LaunchOutput, SubmittedOutput},
        thread::Thread,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut record = conversation(dir.path());
    record.launch_output = Some(Box::new(LaunchOutput {
        schema: serde_json::json!({"type":"null"}),
        submitted: Some(SubmittedOutput {
            by_turn: 1,
            by_revision: None,
            json: "null".into(),
            saving: false,
        }),
        outside_grant: None,
    }));
    let mut original = Thread::new(record.clone(), None, Model::default());
    assert!(matches!(
        original.save_launch_output(1, "null".into()),
        Ok(None)
    ));
    record.session = record.session.rewound_before(1);
    record.session.import_exchange("new".into(), "new".into());
    let mut replacement = Thread::new(record, None, Model::default());
    assert!(replacement.save_launch_output(1, "null".into()).is_err());
}

#[test]
fn rewound_run_ids_survive_reopen_and_repeated_edits_of_a_partial_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path();
    let history = History::new(project.join("data"));
    let mut record = conversation(project);
    let first = record.run_id(0);
    let old = record.run_id(1);
    let tail = record.run_id(2);
    assert_eq!(old, format!("orbit:{}:run:1", record.id));
    record.session = record.session.rewound_before(1);
    record
        .session
        .import_exchange("edit me".into(), "new".into());
    let replacement = record.run_id(1);
    assert_ne!(replacement, old);
    history.save(&record).unwrap();
    let outline = history.list(project).unwrap().records.pop().unwrap();
    assert!(!outline.opened());
    assert_eq!(outline.run_id(1), replacement);
    let mut reopened = history.load(project).unwrap().pop().unwrap();
    assert_eq!(reopened.turn_for_run(&replacement), Some(1));
    assert_eq!(reopened.turn_for_run(&old), None);

    reopened.session = reopened.session.rewound_before(1);
    for prompt in ["edit me", "discarded", "first use"] {
        reopened
            .session
            .import_exchange(prompt.into(), "new".into());
    }
    assert_eq!(reopened.run_id(0), first);
    assert_ne!(reopened.run_id(1), replacement);
    assert_eq!(reopened.turn_for_run(&old), None);
    assert_eq!(reopened.turn_for_run(&tail), None);
    assert_eq!(reopened.run_id(3), format!("orbit:{}:run:3", record.id));
    let kept = reopened.run_id(1);
    reopened.session = reopened.session.rewound_before(2);
    assert_eq!(reopened.run_id(1), kept);
    reopened.session = reopened.session.rewound_before(0);
    reopened
        .session
        .import_exchange("first".into(), "new".into());
    assert_eq!(reopened.turn_for_run(&first), None);
}

#[test]
fn a_failed_archive_write_keeps_the_full_transcript_and_selected_attachment() {
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let data = dir.path().join("data");
    let mut record = conversation(&project);
    let picture = Picture {
        file: "original.png".into(),
        width: 16,
        height: 16,
        document: None,
    };
    record.session.apply(Event::Attached {
        pictures: vec![picture.clone()],
    });
    record
        .session
        .import_exchange("with a picture".into(), "response".into());
    let engine = Engine::new(Some(Worker::start(data.clone())));
    let handle = engine.adopt(record, Model::default());
    let review = handle.read(|t| t.review_rewind(3)).unwrap();
    handle
        .desk(Action::KeepDraft(review.prompt().clone()))
        .unwrap();
    handle.desk(Action::Save).unwrap();
    handle.drain_saves();
    let threads = data.join("threads");
    let held = data.join("held");
    fs::rename(&threads, &held).unwrap();
    fs::write(&threads, "temporarily unavailable").unwrap();
    assert!(handle.rewind(review.keep_files()).is_err());
    handle.read(|t| {
        assert_eq!(t.record().turn_count(), 4);
        assert_eq!(&t.record().draft_message(), review.prompt());
        assert_eq!(t.record().draft_pictures, std::slice::from_ref(&picture));
        assert!(!t.busy());
    });
    fs::remove_file(&threads).unwrap();
    fs::rename(held, threads).unwrap();
    handle.rewind(review.keep_files()).unwrap();
    let saved = History::new(data).load(&project).unwrap();
    assert_eq!(saved[0].turn_count(), 3);
    assert_eq!(saved[0].draft_pictures, [picture]);
}

#[test]
fn review_is_bound_to_the_thread_prompt_and_draft() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new(Some(Worker::start(dir.path().join("data"))));
    let first = engine.adopt(conversation(dir.path()), Model::default());
    let second = engine.adopt(conversation(dir.path()), Model::default());
    let request = ready(&first);
    let _ = ready(&second);
    assert!(second.rewind(request.clone()).is_err());
    first.desk(Action::KeepDraft("changed".into())).unwrap();
    assert!(first.rewind(request).is_err());
    first.read(|t| {
        assert_eq!(t.record().turn_count(), 3);
        assert_eq!(t.record().draft, "changed");
    });
    let mut busy = conversation(dir.path());
    busy.session
        .apply(Event::Sent(Command::Prompt("ongoing".into())));
    let busy = engine.adopt(busy, Model::default());
    assert!(busy.read(|t| t.review_rewind(1)).is_err());
}

fn reviewed_copy(root: &Path, name: &str) -> (ThreadHandle, std::path::PathBuf) {
    use globe_core::git::{self, Stop, Target};
    use std::fs;
    let root = root.canonicalize().unwrap();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    git::init(&project).unwrap();
    let worker = Worker::start(root.join("data"));
    let mut record = conversation(&project);
    let copy = worker.archive.worktree_root(&record);
    let stores = worker.archive.kept_folder();
    let stop = Stop::default();
    let tree = git::create(&project, &copy, "edit-test", None, &stop).unwrap();
    let target = Target {
        root: copy.clone(),
        project: project.clone(),
        tree: tree.clone(),
    };
    record = record.in_worktree(tree);
    let path = copy.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let commit = |message: &str| {
        fs::write(&path, message).unwrap();
        let mut changes = git::changes(&target).unwrap();
        changes.files.retain(|file| file.area == git::Area::Working);
        git::stage(&target, &changes.files).unwrap();
        git::commit(&target, message, &git::changes(&target).unwrap(), &stop).unwrap();
        git::keep(&target, &stores, &record.id, false, &stop).unwrap()
    };
    let before = commit("before");
    let after = commit("after");
    record.sources.get_mut(&1).unwrap().kept = Some(before);
    record.sources.get_mut(&1).unwrap().after = Some(after.clone());
    record.sources.get_mut(&2).unwrap().kept = Some(after.clone());
    record.sources.get_mut(&2).unwrap().after = Some(after);
    let engine = Engine::new(Some(worker));
    engine.set_spaces(vec![Space {
        root: project.clone(),
        name: "workspace".into(),
        symbol: "W".into(),
        colors: (0, 0),
        model: Model::default(),
        instructions: None,
    }]);
    let thread = engine.adopt(record, Model::default());
    engine.loaded(&project);
    let _ = ready(&thread);
    (thread, path)
}

#[test]
fn a_reused_checkpoint_ordinal_cannot_select_the_replacement_reply() {
    let dir = tempfile::tempdir().unwrap();
    let (thread, _) = reviewed_copy(dir.path(), "app/page");
    let mut record = thread.read(|t| t.record().clone());
    let old = record.checkpoint_id(1).unwrap();
    assert_eq!(record.turn_for_checkpoint(&old), Some(1));
    assert!(record.checkpoint_id(0).is_none());
    for bad in ["0", "02", "noscope:2", "1", "2.0"] {
        let key = format!("orbit:{}:checkpoint-scope:{bad}", record.id);
        assert!(record.turn_for_checkpoint(&key).is_none());
    }
    record.session = record.session.rewound_before(1);
    record
        .session
        .import_exchange("replacement".into(), "new reply".into());
    assert_eq!(record.turn_for_checkpoint(&old), None);
    let new = record.checkpoint_id(1).unwrap();
    assert_ne!(new, old);
    assert_eq!(record.turn_for_checkpoint(&new), Some(1));
    thread.engine.shutdown();
}

#[test]
fn a_new_repository_inside_a_reviewed_path_keeps_its_files_and_allows_transcript_only() {
    use std::{fs, process::Command};
    let dir = tempfile::tempdir().unwrap();
    let (thread, path) = reviewed_copy(dir.path(), "app/page");
    let review = thread.read(|t| t.review_rewind(1)).unwrap();
    let requested = thread.review_rewind_files(&review).unwrap();
    assert_eq!(requested.paths, ["app/page"]);
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(path.parent().unwrap())
            .status()
            .unwrap()
            .success()
    );
    let result = thread.rewind(requested.request);
    assert_eq!(fs::read_to_string(&path).unwrap(), "after");
    assert!(result.is_err());
    assert_eq!(thread.read(|t| t.record().turn_count()), 3);
    assert!(thread.review_rewind_files(&review).is_err());
    thread.rewind(review.keep_files()).unwrap();
    assert_eq!(thread.read(|t| t.record().turn_count()), 1);
    assert_eq!(fs::read_to_string(path).unwrap(), "after");
}

#[test]
fn a_shared_or_edited_checkout_cannot_follow_an_earlier_opt_in() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let (thread, path) = reviewed_copy(dir.path(), "page");
    assert!(thread.start_side_chat(Default::default()).is_err());
    thread
        .desk(Action::SetHistory {
            index: 2,
            enabled: true,
        })
        .unwrap();
    let review = thread.read(|t| t.review_rewind(1)).unwrap();
    let requested = thread.review_rewind_files(&review).unwrap();
    assert_eq!(requested.paths, ["page"]);
    fs::write(&path, "personal").unwrap();
    assert!(thread.rewind(requested.request).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "personal");
    assert_eq!(thread.read(|t| t.record().turn_count()), 3);
    fs::write(&path, "after").unwrap();
    let requested = thread.review_rewind_files(&review).unwrap();
    let side = thread.start_side_chat(Default::default()).unwrap();
    assert!(thread.rewind(requested.request).is_err());
    assert!(thread.review_rewind_files(&review).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "after");
    side.discard_unused_side_chat(Default::default()).unwrap();
    let final_review = thread.review_rewind_files(&review).unwrap();
    thread.rewind(final_review.request).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "before");
    assert_eq!(thread.read(|t| t.record().turn_count()), 1);
}
