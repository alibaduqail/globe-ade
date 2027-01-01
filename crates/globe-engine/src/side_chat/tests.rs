use crate::{
    accounts::Provider,
    archive::Worker,
    engine::Engine,
    history::{History, Record, Source, Visibility, WorkspaceChoice},
    models::Model,
    thread::{Action, Message, Thread},
};
use globe_core::{
    runtime::{InteractionMode, Permissions, Update},
    session::{BlockContent, BlockKind, Command, Event, SessionId},
};

#[test]
fn a_live_parent_keeps_its_session_and_draft_while_the_side_chat_gets_only_public_context() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let engine = Engine::new(Some(Worker::start(root.path().join("archive"))));
    let mut record = Record::new_in_workspace(project.clone(), WorkspaceChoice::Project);
    let model = Model {
        provider: Provider::Codex,
        id: Some("example-model".into()),
        backend: Some("local".into()),
    };
    record.model = Some(model.clone());
    record.permissions = Permissions::Edits;
    record.interaction = InteractionMode::Plan;
    record.effort = Some("high".into());
    record.session.import_exchange(
        "Keep this constraint.".into(),
        "Use the local cache.".into(),
    );
    record.sources.insert(
        0,
        Source {
            session: Some(SessionId::new("private-session")),
            model: model.clone(),
            ..Default::default()
        },
    );
    record
        .session
        .import_exchange("API_KEY=private-value".into(), "private-echo".into());
    record.history_off = false;
    let parent = engine.adopt(record, Model::default());
    engine.sync();
    parent.desk(Action::SetInstructions(Some(false))).unwrap();
    parent.feed([
        Update::Event(Event::Sent(Command::Prompt(
            "Explain the data flow.".into(),
        ))),
        Update::Event(Event::BlockCompleted {
            block: serde_json::from_value(9.into()).unwrap(),
            content: BlockContent::Thinking("private-thought".into()),
            aborted: false,
        }),
        Update::Event(Event::BlockStarted {
            block: serde_json::from_value(10.into()).unwrap(),
            kind: BlockKind::Text,
        }),
        Update::Event(Event::BlockDelta {
            block: serde_json::from_value(10.into()).unwrap(),
            text: "private-incomplete-fragment".into(),
        }),
    ]);
    parent
        .desk(Action::KeepDraft("private-unsent".into()))
        .unwrap();
    engine.sync();
    let initial = parent.record();
    assert!(parent.busy());
    let draft = Message::from("> Use the local cache.\n\nHow do I evict a key?");
    let side = parent.start_side_chat(draft.clone()).unwrap();
    assert_ne!(parent.id(), side.id());
    assert!(parent.busy());
    assert_eq!(parent.record().draft, "private-unsent");
    assert_eq!(
        parent.record().session.event_count(),
        initial.session.event_count()
    );
    assert!(parent.queue().is_empty());
    let child = side.record();
    assert_eq!(child.project, project);
    assert_eq!(child.side_chat_parent(), Some(parent.id()));
    assert_eq!(child.draft_message(), draft);
    assert_eq!(child.model, Some(model.clone()));
    assert_eq!(child.effort.as_deref(), Some("high"));
    assert_eq!(child.permissions, Permissions::Edits);
    assert_eq!(child.interaction, InteractionMode::Plan);
    assert_eq!(side.read(Thread::instructions), Some(false));
    assert!(child.resume(&model).is_none());
    assert!(child.unsent());
    assert!(!side.busy());
    assert!(side.start_side_chat(Message::default()).is_err());
    assert!(
        side.desk(Action::SetWorkspace(WorkspaceChoice::NewWorktree))
            .is_err()
    );
    side.save_draft(draft.clone()).unwrap();
    let history = History::new(root.path().join("archive"));
    let saved = history
        .load(&project)
        .unwrap()
        .into_iter()
        .find(|r| r.id == child.id)
        .unwrap();
    assert_eq!(saved.side_chat_parent(), Some(parent.id()));
    assert_eq!(saved.draft_message(), draft);
    let restarted = Thread::new(saved, None, Model::default());
    let context = restarted.handoff().unwrap();
    for text in [
        "Keep this constraint.",
        "Use the local cache.",
        "Explain the data flow.",
    ] {
        assert!(context.contains(text), "{text} missing");
    }
    assert!(!context.contains("private-"));
    assert!(!context.contains("How do I evict a key?"));
    assert!(
        !serde_json::to_string(restarted.record())
            .unwrap()
            .contains("private-")
    );
    engine.shutdown();
}

#[test]
fn a_new_provider_receives_the_original_context_and_the_childs_own_exchanges_once() {
    let root = tempfile::tempdir().unwrap();
    let engine = Engine::new(Some(Worker::start(root.path().join("archive"))));
    let mut source = Record::new(root.path().join("project"));
    source
        .session
        .import_exchange("Main constraint".into(), "Safe reply".into());
    source.history_off = false;
    let parent = engine.adopt(source, Model::default());
    engine.sync();
    let side = parent.start_side_chat("/goal".into()).unwrap();
    let mut child = side.record();
    assert!(
        Thread::new(child.clone(), None, Model::default())
            .handoff()
            .is_none()
    );
    child
        .session
        .import_exchange("Child question".into(), "Its own reply".into());
    child.sources.insert(0, Source::default());
    child.draft = "Follow-up".into();
    let fresh = Thread::new(child.clone(), None, Model::default());
    let context = fresh.handoff().unwrap();
    for text in [
        "Main constraint",
        "Safe reply",
        "Child question",
        "Its own reply",
    ] {
        assert_eq!(context.matches(text).count(), 1, "{text} in {context}");
    }
    child.draft = format!("{context}Follow-up");
    assert!(
        Thread::new(child.clone(), None, Model::default())
            .handoff()
            .is_none()
    );
    child.draft = "Follow-up".into();
    child.id = uuid::Uuid::new_v4().to_string();
    let private = engine.adopt(child, Model::default());
    engine.sync();
    private
        .desk(Action::SetHistory {
            index: 0,
            enabled: false,
        })
        .unwrap();
    let manual = private.read(Thread::handoff).expect("manual last exchange");
    assert!(manual.contains("Child question") && manual.contains("Its own reply"));
    assert!(!manual.contains("Main constraint") && !manual.contains("Safe reply"));
    engine.shutdown();
}

#[test]
fn side_chat_shares_the_real_checkout_and_never_deletes_the_parents_worktree() {
    let root = tempfile::tempdir().unwrap();
    let engine = Engine::new(Some(Worker::start(root.path().join("archive"))));
    let mut source =
        Record::new(root.path().join("project/frontend")).in_worktree(globe_core::git::Worktree {
            branch: "feature".into(),
            base: Some("main".into()),
            start: "HEAD".into(),
            subdir: "frontend".into(),
            sparse: None,
            companions: Vec::new(),
            from_remote: false,
        });
    source
        .session
        .import_exchange("Main task".into(), "Ready".into());
    let checkout = engine
        .archive()
        .unwrap()
        .worktree_root(&source)
        .join("frontend");
    std::fs::create_dir_all(&checkout).unwrap();
    let sentinel = checkout.join("edits.txt");
    std::fs::write(&sentinel, b"parent edit").unwrap();
    source.history_off = false;
    let parent = engine.adopt(source, Model::default());
    engine.sync();
    let child = parent.start_side_chat("question".into()).unwrap();
    assert_eq!(child.read(Thread::target), parent.read(Thread::target));
    assert_eq!(child.read(Thread::working_directory), checkout);
    assert!(
        child
            .desk(Action::SetWorkspace(WorkspaceChoice::Project))
            .is_err()
    );
    child.discard_unused_side_chat("question".into()).unwrap();
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"parent edit");
    engine.shutdown();
}

#[test]
fn archive_and_restore_follow_only_the_side_chats_that_belong_to_this_parent() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("repo");
    let data = root.path().join("archive");
    let engine = Engine::new(Some(Worker::start(data.clone())));
    let mut source = Record::new(project.clone());
    source
        .session
        .import_exchange("main".into(), "answer".into());
    source.history_off = false;
    let parent = engine.adopt(source, Model::default());
    engine.sync();
    let child = parent.start_side_chat("saved draft".into()).unwrap();
    let independent = parent.start_side_chat("archived earlier".into()).unwrap();
    let mut other = Record::new(project.clone());
    other
        .session
        .import_exchange("unrelated".into(), "another answer".into());
    other.history_off = false;
    let other = engine.adopt(other, Model::default());
    let sibling = other.start_side_chat("unrelated draft".into()).unwrap();
    independent.desk(Action::Archive).unwrap();
    parent.desk(Action::Archive).unwrap();
    assert_eq!(child.record().visibility, Visibility::Archived);
    assert_eq!(sibling.record().visibility, Visibility::Visible);
    let id = parent.id().to_owned();
    let child_id = child.id().to_owned();
    let archived_id = independent.id().to_owned();
    let _ = parent.desk(Action::Save);
    engine.shutdown();

    let engine = Engine::new(Some(Worker::start(data)));
    engine.load(&project, Model::default()).unwrap();
    engine.sync();
    let parent = engine.thread(&id).unwrap();
    parent.desk(Action::Unarchive).unwrap();
    let child = engine.thread(&child_id).unwrap().record();
    assert_eq!(child.visibility, Visibility::Visible);
    assert_eq!(child.draft, "saved draft");
    assert_eq!(
        engine.thread(&archived_id).unwrap().record().visibility,
        Visibility::Archived
    );
    engine.shutdown();
}

#[test]
fn forking_a_side_reply_keeps_the_context_without_forking_the_archive_relationship() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let data = root.path().join("archive");
    let engine = Engine::new(Some(Worker::start(data)));
    engine.set_thread_groups_enabled(true);
    let mut source = Record::new(project);
    source
        .session
        .import_exchange("Original constraint".into(), "Main reply".into());
    source.history_off = false;
    let parent = engine.adopt(source, Model::default());
    engine.sync();
    let child = parent.start_side_chat(Message::default()).unwrap();
    let mut completed = child.record();
    completed
        .session
        .import_exchange("Side question".into(), "Side reply".into());
    completed.sources.insert(0, Source::default());
    let completed = Thread::new(completed, engine.archive(), Model::default());
    let branch = completed.fork_after(0, &[]).unwrap();
    let record = branch
        .make(&engine, &globe_core::git::Stop::default())
        .unwrap();
    assert!(record.group.is_none());
    assert!(child.record().group.is_none());
    assert_eq!(record.parent().unwrap().thread, child.id());
    assert!(record.side_chat_parent().is_none());
    assert_eq!(record.side_context().unwrap().thread, parent.id());
    let fork = engine.adopt(record, Model::default());
    engine.sync();
    let handoff = fork.read(Thread::handoff).unwrap();
    assert!(handoff.contains("Original constraint"));
    assert!(handoff.contains("Side reply"));
    parent.desk(Action::Archive).unwrap();
    assert_eq!(child.record().visibility, Visibility::Archived);
    assert_eq!(fork.record().visibility, Visibility::Visible);
    engine.shutdown();
}

#[test]
fn saved_thread_lists_only_expose_side_chats_on_request_with_their_parent() {
    use crate::engine::{Space, cli};
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let data = root.path().join("archive");
    let engine = Engine::new(Some(Worker::start(data.clone())));
    let mut record = Record::new(project.clone());
    record
        .session
        .import_exchange("Main task".into(), "Reply".into());
    record.history_off = false;
    let parent = engine.adopt(record, Model::default());
    parent.desk(Action::Save).unwrap();
    engine.sync();
    let child = parent.start_side_chat("My side question".into()).unwrap();
    engine.shutdown();
    let spaces = [Space {
        root: project,
        name: "Local".into(),
        symbol: String::new(),
        colors: (0, 0),
        model: Model::default(),
        instructions: None,
    }];
    let list = |all| {
        let result = cli::Command::Threads { project: None, all }
            .saved(&data, &spaces, false)
            .unwrap();
        let cli::Reply::Threads(rows) = result else {
            panic!("expected a thread list")
        };
        rows
    };
    let ordinary = list(false);
    assert_eq!(ordinary.len(), 1);
    assert_eq!(ordinary[0].thread_id, parent.id());
    let all = list(true);
    assert_eq!(all.len(), 2);
    let side = all.iter().find(|row| row.thread_id == child.id()).unwrap();
    let value = serde_json::to_value(side).unwrap();
    assert_eq!(value["parentThreadId"], parent.id());
    assert_eq!(value["sideChat"], true);
    assert!(value.get("context").is_none());
}

#[test]
fn closing_an_unused_side_chat_never_discards_a_changed_draft_or_a_saved_exchange() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let data = root.path().join("profile");
    let engine = Engine::new(Some(Worker::start(data.clone())));
    let mut source = Record::new(project.clone());
    source
        .session
        .import_exchange("main".into(), "answer".into());
    source.history_off = false;
    let parent = engine.adopt(source, Model::default());
    parent.desk(Action::Save).unwrap();
    engine.sync();
    let child = parent.start_side_chat("one".into()).unwrap();
    child.desk(Action::KeepDraft("two".into())).unwrap();
    child.save_draft("two".into()).unwrap();
    assert!(child.discard_unused_side_chat("one".into()).is_err());
    assert!(parent.discard_unused_side_chat(Message::default()).is_err());
    assert_eq!(child.record().draft, "two");
    let mut answered = child.record();
    answered.id = uuid::Uuid::new_v4().to_string();
    answered
        .session
        .import_exchange("earlier".into(), "saved".into());
    let answered = engine.adopt(answered, Model::default());
    answered.desk(Action::Save).unwrap();
    assert!(answered.discard_unused_side_chat("two".into()).is_err());
    child.discard_unused_side_chat("two".into()).unwrap();
    assert!(engine.thread(child.id()).is_none());
    assert_eq!(parent.side_chats().len(), 1);
    engine.shutdown();
    let saved = History::new(data).load(&project).unwrap();
    assert_eq!(saved.len(), 2);
    assert!(saved.iter().all(|record| record.turn_count() == 1));
}

#[test]
fn side_chat_owns_copies_of_only_its_attachments_and_keeps_parent_files() {
    use globe_core::session::Picture;
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let data = root.path().join("profile with spaces");
    let engine = Engine::new(Some(Worker::start(data)));
    let mut source = Record::new(project);
    source
        .session
        .import_exchange("main".into(), "reply".into());
    source.history_off = false;
    let parent = engine.adopt(source, Model::default());
    engine.sync();
    let first = parent.save_pasted("excluded").unwrap();
    let paste = parent.save_pasted("attached").unwrap();
    let picture = Picture {
        file: "image.png".into(),
        width: 5,
        height: 5,
        document: None,
    };
    parent
        .save_picture(&picture.file, b"saved image".to_vec())
        .unwrap();
    let document = Picture::document(
        "a8bb1714-6027-4815-90b5-3cc54425291f",
        "notes.txt".into(),
        5,
    )
    .unwrap();
    parent.save_document(&document, b"notes").unwrap();
    let draft = Message {
        text: format!("Explain @{}", serde_json::to_string(&paste).unwrap()),
        pictures: vec![picture.clone(), document.clone()],
    };
    let mut command = draft.clone();
    command.text = format!("/side {}", command.text);
    parent.desk(Action::KeepDraft(command.clone())).unwrap();
    let child = parent.start_side_chat(draft).unwrap();
    assert_eq!(parent.record().draft_message(), command);
    let copied = child.record().draft_message();
    let target = child.read(Thread::pictures_folder).unwrap();
    assert_eq!(
        std::fs::read(picture.path(&target).unwrap()).unwrap(),
        b"saved image"
    );
    assert_eq!(document.document_bytes(&target).unwrap(), b"notes");
    let path: std::path::PathBuf =
        serde_json::from_str(copied.text.strip_prefix("Explain @").unwrap()).unwrap();
    assert_eq!(path.parent(), child.read(Thread::pasted_folder).as_deref());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "attached");
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1
    );
    child.discard_unused_side_chat(copied).unwrap();
    assert!(!document.path(&target).unwrap().exists());
    assert_eq!(
        document
            .document_bytes(&parent.read(Thread::pictures_folder).unwrap())
            .unwrap(),
        b"notes"
    );
    assert!(first.is_file() && paste.is_file());
    assert!(
        picture
            .path(&parent.read(Thread::pictures_folder).unwrap())
            .unwrap()
            .is_file()
    );
    assert!(!path.exists());
    std::fs::remove_file(&paste).unwrap();
    let mut missing = command.clone();
    missing.text = missing.text.trim_start_matches("/side ").to_owned();
    assert!(parent.start_side_chat(missing).is_err());
    assert!(parent.side_chats().is_empty());
    assert_eq!(parent.record().draft_message(), command);
    assert!(
        picture
            .path(&parent.read(Thread::pictures_folder).unwrap())
            .unwrap()
            .is_file()
    );
    engine.shutdown();
}

#[test]
fn a_side_chat_cannot_inherit_context_until_the_parent_allows_it() {
    let temporary = tempfile::tempdir().unwrap();
    let engine = Engine::new(Some(Worker::start(temporary.path().join("history"))));
    let mut record = Record::new(temporary.path().join("project"));
    record
        .session
        .import_exchange("Private question".into(), "Private reply".into());
    record.sources.insert(0, Source::default());
    let parent = engine.adopt(record, Model::default());
    engine.sync();
    assert!(parent.start_side_chat("Explain".into()).is_err());
    assert!(parent.read(|thread| !thread.shares_history()));
    parent
        .desk(Action::SetHistory {
            index: 0,
            enabled: true,
        })
        .unwrap();
    let child = parent.start_side_chat("Explain".into()).unwrap();
    assert!(child.read(Thread::shares_history));
    engine.shutdown();
}
