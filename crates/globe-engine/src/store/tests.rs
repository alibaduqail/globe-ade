use super::{EVENTS, History, LOG, META, Row, SNAPSHOT};
use crate::{
    accounts::Provider,
    history::{Record, Source, Visibility},
    models::Model,
};
use globe_core::{
    claude::{self, Decoder},
    runtime::Permissions,
    session::{
        BlockContent, BlockKind, BlockState, Command, Event, ItemContent, Outcome, Process,
        Session, Status, ToolCallId, TurnState,
    },
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const TEXT: &str = include_str!("../../../../fixtures/claude-code/text.jsonl");
const TOOL: &str = include_str!("../../../../fixtures/claude-code/tool.jsonl");
const PERMISSION: &str = include_str!("../../../../fixtures/claude-code/permission-allow.jsonl");
const DENIED: &str = include_str!("../../../../fixtures/claude-code/permission-deny.jsonl");
const QUESTION: &str = include_str!("../../../../fixtures/claude-code/ask-question.jsonl");
const ALLOWED: &str = include_str!("../../../../fixtures/claude-code/session-rule-1.jsonl");
const HELPERS: &str = include_str!("../../../../fixtures/claude-code/background-agents.jsonl");
const CROSSED: &str = include_str!("../../../../fixtures/claude-code/background-prompt.jsonl");
const INTERRUPT: &str = include_str!("../../../../fixtures/claude-code/interrupt-tool.jsonl");

/// Everything a recorded session did.
fn events(fixture: &str) -> Vec<Event> {
    let mut decoder = Decoder::new();
    let mut events = Vec::new();
    for line in fixture.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        let message = entry["msg"].to_string();
        match entry["dir"].as_str() {
            Some("in") => events.push(Event::Sent(
                claude::parse_host_line(&message).unwrap().command,
            )),
            Some("out") => events.extend(decoder.decode(claude::parse(&message).unwrap())),
            _ => {}
        }
    }
    events
}

/// Data folders that a test can close and open again.
struct Disk(tempfile::TempDir);

impl Disk {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    /// What a new start of Globe finds.
    fn open(&self) -> History {
        History::new(self.0.path().to_owned())
    }

    fn load(&self, project: &Path) -> Vec<Record> {
        self.open().load(project).unwrap()
    }

    fn only(&self, record: &Record) -> Record {
        let mut records = self.load(&record.project);
        assert_eq!(records.len(), 1);
        records.remove(0)
    }

    fn file(&self, record: &Record, name: &str) -> PathBuf {
        self.open().folder(record).join(name)
    }

    fn log(&self, record: &Record) -> String {
        fs::read_to_string(self.file(record, EVENTS)).unwrap_or_default()
    }

    /// Writes the thread as builds before the log did.
    fn write_v1(&self, record: &Record, without: &[&str]) -> PathBuf {
        let mut whole = serde_json::to_value(record).unwrap();
        whole["session"] = serde_json::to_value(&record.session).unwrap();
        for field in without {
            assert!(whole.as_object_mut().unwrap().remove(*field).is_some());
        }
        let folder = self.open().directory("v1", &record.project);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{}.json", record.id));
        fs::write(&path, whole.to_string()).unwrap();
        path
    }
}

fn set_time(path: &Path, time: SystemTime) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

/// Applies events and saves what is new, as a thread does.
struct Writer {
    history: History,
    record: Record,
}

impl Writer {
    fn new(disk: &Disk) -> Self {
        Self {
            history: disk.open(),
            record: Record::new("/a".into()),
        }
    }

    fn apply(&mut self, events: &[Event]) {
        let rows: Vec<_> = events.iter().map(|event| self.row(event)).collect();
        self.history.append(&self.record, &rows).unwrap();
    }

    fn row(&mut self, event: &Event) -> Row {
        let seq = self.record.session.event_count();
        self.record.session.apply(event.clone());
        Row::new(seq, event.clone())
    }
}

/// The session as it is after a restart.
fn restarted(session: &Session) -> Session {
    let mut session = session.clone();
    if session.process() == Process::Running {
        session.apply(Event::ProcessExited { code: None });
    }
    session
}

fn same(loaded: &Session, wanted: &Session) {
    assert_eq!(loaded.turns(), wanted.turns());
    assert_eq!(loaded.info(), wanted.info());
    assert_eq!(loaded.process(), wanted.process());
    assert_eq!(loaded.event_count(), wanted.event_count());
    assert_eq!(loaded.diagnostics(), wanted.diagnostics());
}

#[test]
fn truncating_saved_history_removes_only_the_discarded_answer_files() {
    use globe_core::session::{
        AttachedAnswer, RequestId,
        attachments::{AnswerFile, Media},
    };
    use std::os::unix::fs::DirBuilderExt;
    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    let mut paths = Vec::new();
    for i in 0..2 {
        let file = AnswerFile::new(0, "notes.md".into(), Media::File, vec![1]).unwrap();
        let folder = disk.file(&writer.record, "answers").join(i.to_string());
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)
            .unwrap();
        let path = folder.join(format!("{}.md", file.info.id));
        fs::write(&path, &file.data).unwrap();
        paths.push(path);
        writer.apply(&[
            prompt("Discuss"),
            Event::QuestionAnswered(AttachedAnswer {
                request: RequestId::new("q"),
                opened_at: i,
                answers: vec!["notes.md".into()],
                files: vec![file.info],
            }),
            Event::TurnFinished {
                outcome: Outcome::Completed,
            },
        ]);
    }
    let other = paths[1].with_file_name("unmanaged");
    fs::write(&other, b"keep").unwrap();
    writer.record.session = writer.record.session.before(1);
    writer.history.save(&writer.record).unwrap();
    assert!(paths[0].is_file());
    assert!(!paths[1].exists());
    assert_eq!(fs::read(other).unwrap(), b"keep");
    let mut loaded = disk.only(&writer.record);
    writer.history.open(&mut loaded).unwrap();
    assert_eq!(loaded.session.turns().len(), 1);
}

#[test]
fn rewinding_after_a_log_restore_keeps_the_restore_and_revises_the_new_run() {
    let disk = Disk::new();
    let history = disk.open();
    let mut record = Record::new("/a".into());
    history.save(&record).unwrap();
    say(&history, &mut record, "First");
    say(&history, &mut record, "Second");
    let old_run = record.run_id(1);
    // A sidebar save has no transcript. It must not forget the writer's stamps.
    let mut listed = history.list(&record.project).unwrap().records.remove(0);
    assert!(!listed.opened());
    listed.title = "Renamed".into();
    history.save(&listed).unwrap();
    record.title = listed.title;
    let path = disk.file(&record, EVENTS);
    let original = disk.log(&record);
    let restored = original.replace("Second", "Edited");
    assert_ne!(restored, original);
    assert_eq!(restored.len(), original.len());
    let replacement = path.with_file_name("restored");
    fs::write(&replacement, &restored).unwrap();
    set_time(
        &replacement,
        fs::metadata(&path).unwrap().modified().unwrap(),
    );
    fs::rename(replacement, &path).unwrap();

    record.session = record.session.rewound_before(1);
    history.save(&record).unwrap();
    assert_eq!(prompts(&disk.only(&record)), ["First"]);
    let kept = disk.file(&record, "events.jsonl.kept-1");
    assert_eq!(fs::read_to_string(&kept).unwrap(), restored);
    say(&history, &mut record, "Replacement");
    let listed = disk.open().list(&record.project).unwrap().records.remove(0);
    assert!(!listed.opened());
    assert_ne!(listed.run_id(1), old_run);
    let opened = disk.only(&record);
    assert_eq!(prompts(&opened), ["First", "Replacement"]);
    assert_eq!(opened.turn_for_run(&old_run), None);
    assert_eq!(opened.turn_for_run(&listed.run_id(1)), Some(1));
    assert_eq!(fs::read_to_string(kept).unwrap(), restored);
}

#[test]
fn a_thread_reads_back_the_same_after_any_save_of_a_recorded_session() {
    for fixture in [
        TEXT, TOOL, PERMISSION, DENIED, QUESTION, ALLOWED, INTERRUPT, HELPERS, CROSSED,
    ] {
        for batch in [1, 7] {
            let disk = Disk::new();
            let mut writer = Writer::new(&disk);
            writer.apply(&[]);
            for events in events(fixture).chunks(batch) {
                writer.apply(events);
                let loaded = disk.only(&writer.record);
                same(&loaded.session, &restarted(&writer.record.session));
                assert!(loaded.session.requests().is_empty());
            }
            assert!(
                !disk.log(&writer.record).is_empty(),
                "it never used the log"
            );
        }
    }
}

#[test]
fn a_save_adds_only_what_is_new_until_the_log_is_long() {
    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    let started = events(TEXT);
    let first = started
        .iter()
        .position(|e| matches!(e, Event::BlockDelta { .. }));
    let (start, delta) = (&started[..first.unwrap()], &started[first.unwrap()]);
    writer.apply(start);
    let snapshot = || fs::read(disk.file(&writer.record, SNAPSHOT)).unwrap();
    let before = snapshot();
    let log = disk.log(&writer.record);
    writer.apply(std::slice::from_ref(delta));
    let longer = disk.log(&writer.record);
    assert_eq!(longer.strip_prefix(&log).unwrap().lines().count(), 1);
    let kept = fs::read(disk.file(&writer.record, SNAPSHOT)).unwrap();
    assert_eq!(kept, before);

    // Only the title changed, so the transcript stays as it is.
    writer.record.title = "Renamed".into();
    writer.apply(&[]);
    assert_eq!(disk.log(&writer.record), longer);
    assert_eq!(disk.only(&writer.record).title, "Renamed");

    let Event::BlockDelta { block, .. } = delta else {
        unreachable!()
    };
    let text = "words ".repeat(1000);
    let mut longest = 0;
    for _ in 0..40 {
        let (block, text) = (*block, text.clone());
        writer.apply(&[Event::BlockDelta { block, text }]);
        longest = longest.max(disk.log(&writer.record).len() as u64);
    }
    let size = fs::metadata(disk.file(&writer.record, SNAPSHOT))
        .unwrap()
        .len();
    assert!(size > LOG, "the log never became a snapshot");
    assert!(longest <= size.max(LOG), "{longest} bytes over {size}");
    same(
        &disk.only(&writer.record).session,
        &restarted(&writer.record.session),
    );
}

#[test]
fn a_save_that_misses_events_writes_the_whole_transcript() {
    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    let events = events(TEXT);
    writer.apply(&events[..4]);
    // A save failed, and took these with it.
    for event in &events[4..6] {
        let _ = writer.row(event);
    }
    writer.apply(&events[6..8]);
    assert_eq!(disk.log(&writer.record), "");
    same(
        &disk.only(&writer.record).session,
        &restarted(&writer.record.session),
    );
}

#[test]
fn a_log_that_something_else_changed_is_not_continued() {
    for change in ["", "{\"seq\":3}\n"] {
        let disk = Disk::new();
        let mut writer = Writer::new(&disk);
        let events = events(TEXT);
        writer.apply(&events[..2]);
        writer.apply(&events[2..5]);
        fs::write(disk.file(&writer.record, EVENTS), change).unwrap();
        writer.apply(&events[5..7]);
        assert_eq!(disk.log(&writer.record), "");
        same(
            &disk.only(&writer.record).session,
            &restarted(&writer.record.session),
        );
    }
}

#[test]
fn an_equal_length_edit_is_kept_and_never_mixed_into_a_reply() {
    for name in [EVENTS, SNAPSHOT] {
        for atomic in [false, true] {
            let disk = Disk::new();
            let mut writer = Writer::new(&disk);
            if name == EVENTS {
                writer.apply(&[]);
            }
            let block = serde_json::from_str("1").unwrap();
            let delta = |text: &str| Event::BlockDelta {
                block,
                text: text.into(),
            };
            writer.apply(&[
                prompt("Say AC"),
                Event::BlockStarted {
                    block,
                    kind: BlockKind::Text,
                },
                delta("A"),
            ]);
            // Keep the writer alive during both kinds of restore. Reopening
            // the thread here would finish the reply before its last delta.
            let path = disk.file(&writer.record, name);
            let before = fs::read_to_string(&path).unwrap();
            let other = before.replace(r#""A""#, r#""B""#);
            assert_ne!(before, other);
            assert_eq!(before.len(), other.len());
            let kept = path.with_file_name(format!("{name}.kept-1"));
            fs::write(&kept, "earlier backup").unwrap();
            if atomic {
                let time = fs::metadata(&path).unwrap().modified().unwrap();
                let replacement = path.with_file_name("restored");
                fs::write(&replacement, &other).unwrap();
                set_time(&replacement, time);
                fs::rename(replacement, &path).unwrap();
            } else {
                fs::write(&path, &other).unwrap();
                // Two writes can fall in the same tick on a coarse filesystem.
                set_time(&path, SystemTime::UNIX_EPOCH);
            }
            writer.apply(&[delta("C")]);
            let reopened = disk.only(&writer.record);
            assert_eq!(
                reopened.session.turns()[0].items[0].content,
                ItemContent::Text("AC".into())
            );
            same(&reopened.session, &restarted(&writer.record.session));
            assert_eq!(fs::read_to_string(kept).unwrap(), "earlier backup");
            assert_eq!(
                fs::read_to_string(path.with_file_name(format!("{name}.kept-2"))).unwrap(),
                other
            );
        }
    }
}

/// Files that a released build wrote have to load in every later one. If this
/// fails, give the new name a default or an alias instead of changing the line.
#[test]
fn the_names_of_events_on_disk_never_change() {
    let lines = include_str!("format.jsonl");
    let mut kinds = std::collections::BTreeSet::new();
    for line in lines.lines() {
        let event: Event = serde_json::from_str(line).unwrap_or_else(|e| panic!("{line}: {e}"));
        assert_eq!(serde_json::to_string(&event).unwrap(), line);
        let kind = match event {
            Event::Sent(_) => "Sent",
            Event::QuestionAnswered(_) => "QuestionAnswered",
            Event::TurnStarted { .. } => "TurnStarted",
            Event::BlockStarted { .. } => "BlockStarted",
            Event::BlockDelta { .. } => "BlockDelta",
            Event::BlockCompleted { .. } => "BlockCompleted",
            Event::ToolFinished { .. } => "ToolFinished",
            Event::RequestOpened { .. } => "RequestOpened",
            Event::RequestWithdrawn { .. } => "RequestWithdrawn",
            Event::TurnFinished { .. } => "TurnFinished",
            Event::ResumeFailed => "ResumeFailed",
            Event::ProcessStarted => "ProcessStarted",
            Event::ProcessExited { .. } => "ProcessExited",
            Event::Unrecognized { .. } => "Unrecognized",
            Event::CutOff { .. } => "CutOff",
            Event::SubagentBlock { .. } => "SubagentBlock",
            Event::Background { .. } => "Background",
            Event::TurnUnprompted => "TurnUnprompted",
            Event::Stopped => "Stopped",
            Event::Attached { .. } => "Attached",
            Event::Retrying(_) => "Retrying",
            Event::ContextUsed { .. } => "ContextUsed",
            Event::GoalChanged(_) => "GoalChanged",
        };
        kinds.insert(kind);
    }
    assert_eq!(kinds.len(), 23, "a line for every event: {kinds:?}");
}

#[test]
fn a_thread_goes_on_after_a_crash_cut_its_log_short() {
    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    let events = events(TEXT);
    writer.apply(&events[..2]);
    writer.apply(&events[2..9]);
    let log = disk.log(&writer.record);
    let last = log.lines().last().unwrap().len();
    fs::write(
        disk.file(&writer.record, EVENTS),
        &log[..log.len() - last / 2 - 1],
    )
    .unwrap();

    let loaded = disk.only(&writer.record);
    assert_eq!(
        loaded.session.turns()[0].state,
        TurnState::Finished(Outcome::Abandoned)
    );
    // Reading changed nothing, and the next save leaves no half row behind.
    let history = disk.open();
    let mut record = history.load(&loaded.project).unwrap().remove(0);
    let event = Event::Sent(Command::Prompt("Again".into()));
    let seq = record.session.event_count();
    record.session.apply(event.clone());
    history.append(&record, &[Row::new(seq, event)]).unwrap();
    same(&disk.only(&record).session, &restarted(&record.session));
    assert_eq!(disk.log(&record), "");
}

#[test]
fn a_damaged_log_is_kept_and_the_rest_of_the_thread_loads() {
    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    let events = events(TEXT);
    writer.apply(&events[..2]);
    writer.apply(&events[2..9]);
    let path = disk.file(&writer.record, EVENTS);
    let damaged = disk.log(&writer.record).replacen("\"seq\"", "\"sea\"", 1);
    fs::write(&path, &damaged).unwrap();

    let history = disk.open();
    let record = history.load(&writer.record.project).unwrap().remove(0);
    assert_eq!(record.session.diagnostics().unrecognized, 1);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        damaged,
        "reading changed it"
    );
    history.save(&record).unwrap();
    assert!(!path.exists());
    let kept = disk.file(&record, "events.jsonl.kept-1");
    assert_eq!(fs::read_to_string(kept).unwrap(), damaged);
    same(&disk.only(&record).session, &record.session);
}

#[test]
fn a_file_of_an_earlier_build_is_copied_and_never_changed() {
    let disk = Disk::new();
    let mut record = Record::new("/a".into());
    record.title = "From before".into();
    for event in events(TOOL) {
        record.session.apply(event);
    }
    let source = Source {
        model: Model::default(),
        session: record.session.info().map(|info| info.id.clone()),
        resolved: "opus".into(),
        ..Source::default()
    };
    record.sources.insert(0, source);
    let old = disk.write_v1(&record, &["updated_ms", "settled", "workspace_choice"]);
    let written = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    set_time(&old, written);
    let original = fs::read(&old).unwrap();

    let history = disk.open();
    let first = history.load(&record.project).unwrap().remove(0);
    same(&first.session, &restarted(&record.session));
    assert_eq!(first.sources[&0].resolved, "opus");
    assert_eq!(first.updated_ms, 1_700_000_000_000);
    assert_eq!(
        first.workspace_choice,
        crate::thread::WorkspaceChoice::NewWorktree
    );
    assert!(!first.settled);
    assert!(history.convert_one());
    assert!(!history.convert_one(), "there was only one");
    assert!(disk.file(&record, META).exists());

    let history = disk.open();
    let mut copied = history.load(&record.project).unwrap().remove(0);
    assert!(!history.convert_one(), "it was copied before");
    assert_eq!(copied.updated_ms, 1_700_000_000_000);
    same(&copied.session, &first.session);
    assert_eq!(copied.sources[&0].resolved, "opus");
    copied.title = "Renamed".into();
    history.save(&copied).unwrap();
    assert_eq!(disk.only(&record).title, "Renamed");
    assert_eq!(fs::read(&old).unwrap(), original);
}

/// A build that was never released saved the queue in the file of `threads/v1`,
/// under another name. Somebody used it every day.
#[test]
fn prompts_that_waited_in_an_unreleased_build_wait_on() {
    let disk = Disk::new();
    let mut record = Record::new("/a".into());
    record.draft = "Unsent".into();
    let file = disk.write_v1(&record, &[]);
    let mut whole: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let model = serde_json::json!({"provider": "Claude", "id": "opus", "backend": null});
    whole["queued"] = serde_json::json!([
        {"leaving": true, "id": null, "chosen": null, "text": "And a tag?",
         "model": model, "effort": "high", "permissions": "manual"},
        {"id": ["change", "Queued"], "chosen": "low", "text": "And a branch?",
         "model": model, "effort": "low", "permissions": "auto"},
    ]);
    fs::write(&file, whole.to_string()).unwrap();

    let waits = |loaded: Record| {
        let prompts = loaded.queue.prompts();
        let prompts: Vec<_> = prompts.map(|(id, message)| (id, &*message.text)).collect();
        let wanted = [(None, "And a tag?"), (Some("change"), "And a branch?")];
        assert_eq!(prompts, wanted);
        assert!(loaded.queue.paused());
        assert!(loaded.queue.may_have_gone());
        assert_eq!(loaded.draft, "Unsent");
    };
    waits(disk.only(&record));
    start(&disk);
    assert!(disk.file(&record, META).exists());
    waits(disk.only(&record));
}

#[test]
fn what_an_earlier_build_wrote_later_wins_and_the_copy_is_kept() {
    let disk = Disk::new();
    let mut record = Record::new("/a".into());
    record.title = "Before".into();
    disk.write_v1(&record, &[]);
    let history = disk.open();
    history.load(&record.project).unwrap();
    assert!(history.convert_one());

    record.title = "Went back".into();
    let old = disk.write_v1(&record, &[]);
    set_time(&old, SystemTime::now() + Duration::from_secs(60));
    let history = disk.open();
    let loaded = history.load(&record.project).unwrap().remove(0);
    assert_eq!(loaded.title, "Went back");
    history.save(&loaded).unwrap();
    assert_eq!(disk.only(&record).title, "Went back");
    let kept = disk.open().folder(&record).with_extension("kept-1");
    let meta = fs::read_to_string(kept.join(META)).unwrap();
    assert!(meta.contains("Before"), "{meta}");
}

#[test]
fn files_from_before_models_resume_only_on_claude_even_in_a_codex_space() {
    let disk = Disk::new();
    let mut legacy = Record::new("/previous".into());
    for event in events(TEXT) {
        legacy.session.apply(event);
    }
    disk.write_v1(&legacy, &["model", "sources", "pinned"]);
    let restored = disk.only(&legacy);
    assert_eq!(restored.session.turns(), legacy.session.turns());
    assert_eq!(restored.model, Some(Model::default()));
    assert_eq!(
        restored.resume(&Model::default()),
        Some(legacy.session.info().unwrap().id.clone().into())
    );
    let codex = Model {
        provider: Provider::Codex,
        ..Model::default()
    };
    assert!(restored.resume(&codex).is_none());
    assert!(!restored.pinned);
}

#[test]
fn history_transfer_requires_consent_and_keeps_each_choice_after_restart() {
    use crate::{
        models::Catalog,
        thread::{Action, Thread},
    };

    let disk = Disk::new();
    let mut record = Record::new("/a".into());
    assert!(!Thread::new(record.clone(), None, Model::default()).shares_history());
    record
        .session
        .import_exchange("Earlier".into(), "Reply".into());
    record.sources.insert(0, Source::default());
    let old = disk.write_v1(&record, &["history_off"]);
    let original = fs::read(&old).unwrap();
    let history = start(&disk);
    let mut thread = Thread::new(disk.only(&record), None, Model::default());
    assert!(!thread.shares_history());
    for enabled in [true, false] {
        let before = thread.record().head();
        thread
            .perform(
                &Catalog::loading(),
                Action::SetHistory { index: 0, enabled },
            )
            .unwrap();
        let changed = thread.record().head();
        assert!(!before.same_head(&changed));
        let wire = serde_json::to_value(&changed).unwrap();
        assert_eq!(wire["history_off"], !enabled);
        assert!(changed.same_head(&serde_json::from_value(wire).unwrap()));
        history.save(thread.record()).unwrap();
        thread = Thread::new(disk.only(&record), None, Model::default());
        assert_eq!(thread.shares_history(), enabled);
        assert_eq!(prompts(thread.record()), ["Earlier"]);
    }
    assert_eq!(fs::read(old).unwrap(), original);
}

#[test]
fn a_globe_comparison_keeps_its_reviewed_copy_across_an_upgrade() {
    let disk = Disk::new();
    let pin = serde_json::json!({
        "branch": "main", "commit": "a".repeat(40),
        "project": "/a", "repository": [12, 34]
    });
    let model = Model {
        provider: Provider::Codex,
        id: Some("review".into()),
        backend: Some("local".into()),
    };
    let mut draft = Record::comparison_draft(
        "/a".into(),
        "Compare".into(),
        model.clone(),
        Some("high".into()),
        serde_json::from_value(pin.clone()).unwrap(),
    );
    draft.updated_ms = 7;
    // Globe wrote this before workspace selection, interaction mode and visibility.
    let legacy = serde_json::json!({
        "id": draft.id, "project": "/a", "comparison": pin, "title": "New thread",
        "archived": false, "pinned": false, "settled": false, "updated_ms": 7,
        "draft": "Compare", "model": model, "effort": "high", "permissions": "manual",
        "sources": {}, "outline": {"turns": 0, "last": null}
    });
    let folder = disk.open().folder(&draft);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(META), legacy.to_string()).unwrap();
    fs::write(
        folder.join(SNAPSHOT),
        serde_json::to_vec(&Session::new()).unwrap(),
    )
    .unwrap();

    let history = disk.open();
    let mut listed = history.list(&draft.project).unwrap().records.remove(0);
    assert!(!listed.opened());
    assert!(listed.history_off);
    assert!(draft.same_head(&listed));
    assert_eq!(listed.permissions, Permissions::Manual);
    assert_eq!(
        listed.workspace_choice,
        crate::history::WorkspaceChoice::NewWorktree
    );
    listed.draft.clear();
    history.save(&listed).unwrap();
    let mut restored = disk.only(&draft);
    assert_eq!(restored.comparison, draft.comparison);
    assert!(!restored.vacant());
    let pinned = restored.head();
    restored.comparison = None;
    assert!(!pinned.same_head(&restored));
    assert!(restored.vacant());
}

#[test]
fn an_import_keeps_its_identity_when_the_provider_session_is_forgotten() {
    use crate::{history::Origin, thread::Thread};
    use globe_core::session::SessionId;

    let disk = Disk::new();
    let history = disk.open();
    let mut record = Record::new("/a".into());
    let model = Model {
        provider: Provider::Codex,
        backend: Some("local".into()),
        ..Model::default()
    };
    let id = "11111111-1111-4111-8111-111111111111";
    record.origin = Some(Origin {
        t3: true,
        native_ids: vec![(Provider::Codex, id.into())],
        updated_ms: 12,
        turns: 1,
        branch: None,
        linked_root: None,
    });
    record
        .session
        .import_exchange("Before".into(), "Done".into());
    record.sources.insert(
        0,
        Source {
            model: model.clone(),
            session: Some(SessionId::new(id)),
            ..Source::default()
        },
    );
    assert!(history.import(&record).unwrap());
    let mut imported = disk.only(&record);
    assert_eq!(imported.resume(&model), Some(SessionId::new(id).into()));
    let builtin = Model {
        backend: None,
        ..model.clone()
    };
    assert!(imported.resume(&builtin).is_none());
    let source = imported.sources.get_mut(&0).unwrap();
    source.external_author = Some("External".into());
    assert!(imported.resume(&model).is_none());
    let mut thread = Thread::new(disk.only(&record), None, model.clone());
    thread.start_fresh(0).unwrap();
    history.save(thread.record()).unwrap();
    assert!(!history.import(&record).unwrap());
    let restored = disk.only(&record);
    assert_eq!(restored.origin, record.origin);
    assert!(restored.resume(&model).is_none());
    assert_eq!(prompts(&restored), ["Before"]);
}

#[test]
fn an_interrupted_import_can_finish_without_replacing_saved_work() {
    let disk = Disk::new();
    let history = disk.open();
    let mut original = Record::new("/a".into());
    original
        .session
        .import_exchange("Original".into(), "Reply".into());
    original
        .session
        .apply(Event::ProcessExited { code: Some(0) });
    assert!(history.import(&original).unwrap());
    let meta = disk.file(&original, META);
    let snapshot = disk.file(&original, SNAPSHOT);
    let before = fs::read(&snapshot).unwrap();
    fs::remove_file(&meta).unwrap();

    let mut another = original.clone();
    another
        .session
        .import_exchange("New".into(), "Other".into());
    assert!(history.import(&another).is_err());
    assert!(!meta.exists());
    assert_eq!(fs::read(&snapshot).unwrap(), before);
    assert!(history.import(&original).unwrap());
    assert_eq!(prompts(&disk.only(&original)), ["Original"]);

    // The snapshot still matches the import, but this chat has since acquired a log.
    let mut saved = history.load(&original.project).unwrap().remove(0);
    history.save(&saved).unwrap();
    say(&history, &mut saved, "Local");
    let log = disk.log(&saved);
    assert!(!log.is_empty());
    assert_eq!(fs::read(snapshot).unwrap(), before);
    fs::remove_file(&meta).unwrap();
    assert!(history.import(&original).is_err());
    assert_eq!(disk.log(&saved), log);
    assert!(!meta.exists());
}

#[test]
fn an_import_never_replaces_a_thread() {
    let disk = Disk::new();
    let mut record = Record::new("/a".into());
    record.title = "Mine".into();
    disk.open().save(&record).unwrap();
    let mut old = Record::new("/a".into());
    old.title = "Older".into();
    disk.write_v1(&old, &[]);
    for known in [&mut record, &mut old] {
        known.title = "Imported".into();
        assert!(!disk.open().import(known).unwrap());
    }
    let new = Record::new("/a".into());
    assert!(disk.open().import(&new).unwrap());
    let records = disk.load(Path::new("/a"));
    assert_eq!(records.len(), 3);
    assert!(records.iter().all(|record| record.title != "Imported"));
}

#[test]
fn an_unsent_permission_choice_survives_a_save_and_is_not_vacant() {
    let disk = Disk::new();
    let project = Path::new("/a/globe");
    let all = [
        Permissions::Plan,
        Permissions::Edits,
        Permissions::Auto,
        Permissions::Bypass,
    ];
    for permissions in all {
        let mut record = Record::new(project.to_owned());
        record.permissions = permissions;
        disk.open().save(&record).unwrap();
    }
    let records = disk.load(project);
    for permissions in all {
        assert!(records.iter().any(|r| r.permissions == permissions));
    }
    assert_eq!(records.len(), 4);
    for record in records {
        assert_ne!(record.permissions, Permissions::Manual);
        assert!(!record.vacant());
        assert!(!record.bare());
    }
    // The space started this one on it, so nobody has chosen anything.
    let mut record = Record::new("/b".into());
    record.permissions = Permissions::Auto;
    record.started_on = Permissions::Auto;
    disk.open().save(&record).unwrap();
    let mut record = disk.only(&record);
    assert!(record.vacant());
    record.permissions = Permissions::Manual;
    assert!(!record.vacant());
}

#[test]
fn an_expired_snooze_returns_at_its_deadline_and_an_unknown_visibility_is_left_alone() {
    let disk = Disk::new();
    let mut record = Record::new("/a".into());
    record.draft = "The next task".into();
    record.updated_ms = 10;
    record.visibility = Visibility::Snoozed { until_ms: Some(20) };
    disk.open().save(&record).unwrap();
    let path = disk.file(&record, META);
    let original = fs::read(&path).unwrap();
    for _ in 0..2 {
        let listed = disk.open().list(&record.project).unwrap();
        assert_eq!(listed.records[0].visibility, Visibility::Visible);
        assert_eq!(listed.records[0].updated_ms, 20);
        assert_eq!(listed.records[0].draft, "The next task");
        assert_eq!(fs::read(&path).unwrap(), original);
    }
    let mut unknown: Value = serde_json::from_slice(&original).unwrap();
    unknown["visibility"] = "Future".into();
    let bytes = serde_json::to_vec(&unknown).unwrap();
    fs::write(&path, &bytes).unwrap();
    let listed = disk.open().list(&record.project).unwrap();
    assert!(listed.records.is_empty());
    assert_eq!(listed.unreadable, 1);
    assert_eq!(fs::read(path).unwrap(), bytes);
}

/// The legacy archived flag still means settled.
#[test]
fn a_thread_that_an_earlier_version_archived_is_settled() {
    let mut record = Record::new("/a".into());
    record.title = "Put away".into();
    record.archived = true;
    // Nothing showed that, so nobody can have cleared it.
    record.unread = true;
    let old = Disk::new();
    old.write_v1(&record, &["visibility"]);
    let new = Disk::new();
    new.open().save(&record).unwrap();
    for disk in [old, new] {
        let mut loaded = disk.only(&record);
        assert!(loaded.settled && !loaded.archived && !loaded.unread);
        assert_eq!(loaded.visibility, Visibility::Visible);
        loaded.touch();
        disk.open().save(&loaded).unwrap();
        assert!(!disk.only(&record).settled);
        // Version 0.3.0 can't read a thread without the key.
        let meta = fs::read(disk.file(&record, META)).unwrap();
        let meta: serde_json::Value = serde_json::from_slice(&meta).unwrap();
        assert_eq!(meta["archived"], false);
    }
}

#[test]
fn legacy_imports_with_the_same_id_upgrade_and_keep_separate_logs() {
    let disk = Disk::new();
    let history = disk.open();
    let mut a = Record::new("/a".into());
    let mut b = Record::new("/b".into());
    b.id.clone_from(&a.id);
    for record in [&mut a, &mut b] {
        disk.write_v1(record, &[]);
        *record = history.load(&record.project).unwrap().remove(0);
    }
    while history.convert_one() {}
    for record in [&a, &b] {
        assert!(disk.file(record, META).is_file());
    }
    for text in ["First", "Second"] {
        say(&history, &mut a, text);
        say(&history, &mut b, "Other");
    }
    assert_eq!(prompts(&disk.only(&a)), ["First", "Second"]);
    assert_eq!(prompts(&disk.only(&b)), ["Other", "Other"]);
    for record in [&a, &b] {
        assert!(!disk.log(record).is_empty());
        assert!(!disk.file(record, "snapshot.json.kept-1").exists());
    }
}

#[test]
fn threads_are_isolated_by_project_and_the_last_used_comes_first() {
    let disk = Disk::new();
    let project = Path::new("/a/globe");
    let other = Path::new("/b/globe");
    assert!(disk.load(project).is_empty());
    let mut first = Record::new(project.to_owned());
    first.updated_ms = 1;
    let mut second = Record::new(project.to_owned());
    second.updated_ms = 2;
    let history = disk.open();
    history.save(&first).unwrap();
    history.save(&second).unwrap();
    history.save(&Record::new(other.to_owned())).unwrap();

    first.title = "Review résumé".into();
    first.settled = true;
    first.updated_ms = 3;
    history.save(&first).unwrap();

    let records = disk.load(project);
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].id, first.id);
    assert_eq!(records[0].title, first.title);
    assert!(records[0].settled);
    assert_eq!(records[1].id, second.id);
    assert_eq!(disk.load(other).len(), 1);
}

#[test]
#[cfg(unix)]
fn a_failed_save_leaves_the_last_one_and_only_the_owner_can_read_it() {
    use std::os::unix::{ffi::OsStringExt, fs::PermissionsExt};

    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    let events = events(TEXT);
    writer.apply(&events[..2]);
    writer.apply(&events[2..5]);
    let folder = disk.open().folder(&writer.record);
    let files = || {
        let mut files: Vec<_> = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let mode = fs::metadata(&path).unwrap().permissions().mode();
                assert_eq!(mode & 0o077, 0, "{}", path.display());
                (path.clone(), fs::read(path).unwrap())
            })
            .collect();
        files.sort();
        files
    };
    let before = files();
    assert_eq!(before.len(), 3);
    // Paths containing invalid UTF-8 cannot be serialized as JSON.
    let project = std::mem::replace(
        &mut writer.record.project,
        std::ffi::OsString::from_vec(vec![0xff]).into(),
    );
    let row = writer.row(&events[5]);
    let written = writer.history.write(&folder, &writer.record, &[row]);
    assert!(written.is_err());
    assert_eq!(files(), before);
    writer.record.project = project;
    writer.apply(&events[6..7]);
    same(
        &disk.only(&writer.record).session,
        &restarted(&writer.record.session),
    );
}

#[test]
fn damaged_threads_do_not_hide_or_lose_the_others() {
    use std::os::unix::fs::PermissionsExt;
    let disk = Disk::new();
    let project = Path::new("/a");
    let mut record = Record::new(project.to_owned());
    let history = disk.open();
    history.save(&record).unwrap();
    let old = disk.write_v1(&Record::new(project.to_owned()), &[]);
    fs::write(&old, "{").unwrap();
    let mut damaged = Vec::new();
    for name in [META, SNAPSHOT] {
        let broken = Record::new(project.to_owned());
        history.save(&broken).unwrap();
        fs::write(disk.file(&broken, name), "{").unwrap();
        damaged.push(disk.file(&broken, name));
    }
    // One without its description, but with what was said in it.
    let lost = Record::new(project.to_owned());
    history.save(&lost).unwrap();
    fs::write(disk.file(&lost, EVENTS), "{}\n").unwrap();
    fs::remove_file(disk.file(&lost, META)).unwrap();
    // An import that a crash cut short is no thread yet.
    let half = Record::new(project.to_owned());
    history.save(&half).unwrap();
    fs::remove_file(disk.file(&half, META)).unwrap();
    // The system doesn't let anybody look into this one, as after a backup came back.
    let closed = Record::new(project.to_owned());
    history.save(&closed).unwrap();
    let folder = disk.file(&closed, META).parent().unwrap().to_owned();
    let closes = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
    closes(0);
    // A thread that says it belongs to another project.
    let moved = Record::new(project.to_owned());
    history.save(&moved).unwrap();
    let foreign = fs::read_to_string(disk.file(&moved, META)).unwrap();
    fs::write(disk.file(&moved, META), foreign.replace("\"/a\"", "\"/b\"")).unwrap();
    let directory = history.directory("v2", project);
    fs::write(directory.join(".tmp"), "partial").unwrap();
    record.id = "../escape".into();
    assert!(history.save(&record).is_err());

    let history = disk.open();
    let mut listing = history.list(project).unwrap();
    closes(0o755);
    assert_eq!(listing.unreadable, 5);
    assert_eq!(listing.folder, directory);
    // A list reads no transcript. The damage shows when that thread is opened.
    assert_eq!(listing.records.len(), 2);
    let opened = |record: &mut Record| {
        assert_eq!(record.project, project);
        history.open(record).is_ok()
    };
    let opened: Vec<_> = listing.records.iter_mut().map(opened).collect();
    assert_eq!(opened.iter().filter(|opened| **opened).count(), 1);
    for path in damaged.iter().chain([&old]) {
        assert_eq!(fs::read_to_string(path).unwrap(), "{");
    }
}

#[test]
fn deeply_nested_tool_input_survives_in_a_snapshot_and_in_the_log() {
    let nested = format!("{}0{}", "[".repeat(120), "]".repeat(120));
    let call = Event::BlockCompleted {
        block: serde_json::from_str("1").unwrap(),
        content: BlockContent::ToolCall {
            call: ToolCallId::new("call"),
            name: "Inspect".into(),
            input: serde_json::from_str(&nested).unwrap(),
        },
        aborted: false,
    };
    for logged in [false, true] {
        let disk = Disk::new();
        let mut writer = Writer::new(&disk);
        if logged {
            writer.apply(&[]);
        }
        writer.apply(std::slice::from_ref(&call));
        assert_eq!(!disk.log(&writer.record).is_empty(), logged);
        same(
            &disk.only(&writer.record).session,
            &restarted(&writer.record.session),
        );
    }
}

#[test]
fn what_was_allowed_for_a_session_is_never_on_disk() {
    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    let mut offered = 0;
    for event in events(ALLOWED) {
        writer.apply(std::slice::from_ref(&event));
        offered += usize::from(format!("{event:?}").contains("grants: [Tool"));
        for name in [META, SNAPSHOT] {
            let file = fs::read_to_string(disk.file(&writer.record, name)).unwrap();
            assert!(!file.contains("grants"));
        }
        assert!(!disk.log(&writer.record).contains("\"grants\":[{"));
    }
    assert!(offered > 0, "the recording offers a rule");
}

#[test]
fn a_listed_thread_says_how_it_ended_without_its_transcript() {
    for (fixture, ended) in [
        (TEXT, Outcome::Completed),
        (INTERRUPT, Outcome::Interrupted),
    ] {
        let disk = Disk::new();
        let mut writer = Writer::new(&disk);
        for event in events(fixture) {
            writer.apply(std::slice::from_ref(&event));
            let history = disk.open();
            let mut record = history.list(Path::new("/a")).unwrap().records.remove(0);
            assert!(!record.opened());
            assert_eq!(record.session.event_count(), 0);
            let listed = (record.unsent(), record.last_turn().cloned());
            history.open(&mut record).unwrap();
            assert!(record.opened());
            assert_eq!((record.unsent(), record.last_turn().cloned()), listed);
        }
        let record = disk.open().list(Path::new("/a")).unwrap().records.remove(0);
        assert_eq!(record.last_turn(), Some(&TurnState::Finished(ended)));
    }
}

#[test]
fn saving_a_listed_thread_leaves_its_transcript_alone() {
    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    let events = events(TEXT);
    writer.apply(&events[..4]);
    writer.apply(&events[4..]);
    let transcript =
        || [SNAPSHOT, EVENTS].map(|name| fs::read(disk.file(&writer.record, name)).unwrap());
    let before = transcript();
    let history = disk.open();
    let mut record = history.list(Path::new("/a")).unwrap().records.remove(0);
    record.title = "Renamed".into();
    history.save(&record).unwrap();
    assert_eq!(transcript(), before);

    // Opened later, it goes on from where the log ends.
    history.open(&mut record).unwrap();
    assert_eq!(record.title, "Renamed");
    let event = Event::Sent(Command::Prompt("More".into()));
    let seq = record.session.event_count();
    record.session.apply(event.clone());
    history.append(&record, &[Row::new(seq, event)]).unwrap();
    let loaded = disk.only(&record);
    assert_eq!(loaded.title, "Renamed");
    same(&loaded.session, &restarted(&record.session));
}

#[test]
fn a_resumed_session_goes_on_from_what_was_saved() {
    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    writer.apply(&events(TOOL));
    writer.apply(&[Event::ProcessExited { code: Some(0) }]);
    let mut restored = disk.only(&writer.record).session;
    assert_eq!(restored.process(), Process::Exited { code: Some(0) });
    let last = writer.record.session.event_count();
    restored.apply(Event::ProcessStarted);
    assert!(restored.event_count() > last);
    assert_eq!(restored.status(), Status::Idle);
}

#[test]
fn an_unexpected_quit_abandons_work_and_discards_stale_permissions() {
    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    let events = events(PERMISSION);
    let opened = events
        .iter()
        .position(|e| matches!(e, Event::RequestOpened { .. }));
    writer.apply(&events[..=opened.unwrap()]);
    assert_eq!(writer.record.session.status(), Status::WaitingOnUser);
    writer.apply(&[Event::Sent(Command::Prompt("next".into()))]);
    let restored = disk.only(&writer.record).session;
    assert_eq!(restored.status(), Status::Exited);
    assert!(restored.requests().is_empty());
    assert_eq!(restored.turns().len(), 2);
    let abandoned = TurnState::Finished(Outcome::Abandoned);
    assert!(restored.turns().iter().all(|turn| turn.state == abandoned));
    assert_eq!(restored.info(), writer.record.session.info());
}

#[test]
fn quitting_mid_reply_keeps_the_streamed_text() {
    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    let events = events(TEXT);
    let streamed = events
        .iter()
        .position(|e| matches!(e, Event::BlockDelta { .. }));
    writer.apply(&events[..=streamed.unwrap()]);
    let restored = disk.only(&writer.record).session;
    let partial = &restored.turns()[0].items[0];
    assert_eq!(partial.state, BlockState::Aborted);
    assert!(matches!(&partial.content, ItemContent::Text(text) if !text.is_empty()));
    let live = &writer.record.session.turns()[0].items[0];
    assert_eq!(partial.content, live.content);
}

fn prompt(text: &str) -> Event {
    Event::Sent(Command::Prompt(text.into()))
}

fn prompts(record: &Record) -> Vec<&str> {
    let turns = record.session.turns().iter();
    turns.filter_map(|turn| turn.prompt.as_deref()).collect()
}

/// Adds a turn to a thread and saves it.
fn say(history: &History, record: &mut Record, text: &str) {
    let outcome = Outcome::Completed;
    let rows = [prompt(text), Event::TurnFinished { outcome }].map(|event| {
        let seq = record.session.event_count();
        record.session.apply(event.clone());
        Row::new(seq, event)
    });
    record.touch();
    history.append(record, &rows).unwrap();
}

/// A thread of an earlier build that this one copied and went on with, and the
/// file it came from.
fn upgraded(disk: &Disk) -> (Record, PathBuf) {
    let mut record = Record::new("/a".into());
    record.model = Some(Model::default());
    record.updated_ms = 1;
    record.session.import_exchange("before".into(), "".into());
    let old = disk.write_v1(&record, &[]);
    let history = disk.open();
    let mut copied = history.load(&record.project).unwrap().remove(0);
    assert!(history.convert_one());
    say(&history, &mut copied, "after");
    (copied, old)
}

/// What a start of Globe does with threads of an earlier build.
fn start(disk: &Disk) -> History {
    let history = disk.open();
    history.list(Path::new("/a")).unwrap();
    while history.convert_one() {}
    history
}

#[test]
fn an_older_file_never_stands_in_for_a_thread_that_cannot_be_read() {
    let disk = Disk::new();
    let (record, _) = upgraded(&disk);
    let meta = disk.file(&record, META);
    let readable = fs::read_to_string(&meta).unwrap();
    // A later build saved a provider that this one doesn't know.
    let later = readable.replace("\"Claude\"", "\"Gemini\"");
    assert_ne!(later, readable);
    fs::write(&meta, &later).unwrap();
    for _ in 0..2 {
        let listing = start(&disk).list(&record.project).unwrap();
        assert!(listing.records.is_empty());
        assert_eq!(listing.unreadable, 1);
        assert_eq!(fs::read_to_string(&meta).unwrap(), later);
    }
    fs::write(&meta, readable).unwrap();
    assert_eq!(prompts(&disk.only(&record)), ["before", "after"]);
}

#[test]
fn a_file_with_only_a_newer_time_does_not_win() {
    let disk = Disk::new();
    let (record, old) = upgraded(&disk);
    set_time(&old, SystemTime::now() + Duration::from_secs(60));
    start(&disk);
    assert_eq!(prompts(&disk.only(&record)), ["before", "after"]);
}

#[test]
fn a_second_globe_does_not_undo_what_the_first_one_copied() {
    let disk = Disk::new();
    let mut record = Record::new("/a".into());
    record.session.import_exchange("before".into(), "".into());
    disk.write_v1(&record, &[]);
    let (first, second) = (disk.open(), disk.open());
    let mut copied = first.load(&record.project).unwrap().remove(0);
    second.list(&record.project).unwrap();
    assert!(first.convert_one());
    say(&first, &mut copied, "after");
    while second.convert_one() {}
    assert_eq!(prompts(&disk.only(&record)), ["before", "after"]);
}

#[test]
fn a_thread_that_is_listed_already_keeps_its_transcript() {
    let disk = Disk::new();
    let (record, old) = upgraded(&disk);
    let history = disk.open();
    let mut listed = history.list(&record.project).unwrap().records.remove(0);
    // An earlier build goes on with its own copy, and the space opens again.
    let mut elsewhere = record.clone();
    elsewhere.updated_ms += 1000;
    disk.write_v1(&elsewhere, &[]);
    set_time(&old, SystemTime::now() + Duration::from_secs(60));
    history.list(&record.project).unwrap();
    listed.title = "Renamed".into();
    history.save(&listed).unwrap();
    history.open(&mut listed).unwrap();
    assert_eq!(prompts(&listed), ["before", "after"]);
}

#[test]
fn a_thread_without_an_outline_is_not_taken_for_an_empty_one() {
    let disk = Disk::new();
    let (record, _) = upgraded(&disk);
    let meta = disk.file(&record, META);
    let mut value: Value = serde_json::from_slice(&fs::read(&meta).unwrap()).unwrap();
    assert!(value.as_object_mut().unwrap().remove("outline").is_some());
    fs::write(&meta, value.to_string()).unwrap();
    let listing = start(&disk).list(&record.project).unwrap();
    assert!(listing.records.is_empty());
    assert_eq!(listing.unreadable, 1);
}

#[test]
fn a_new_thread_is_listed_when_only_its_first_events_were_saved() {
    for first in [
        "first".to_owned(),
        "x".repeat(64 << 10),
        "y".repeat(65 << 10),
    ] {
        let disk = Disk::new();
        let history = disk.open();
        let mut record = Record::new("/a".into());
        // Choosing a model saves an empty thread, which no list shows.
        record.model = Some(Model::default());
        history.save(&record).unwrap();
        let list = || disk.open().list(Path::new("/a")).unwrap().records.remove(0);
        let empty = list();
        assert!(empty.vacant());
        assert!(!empty.opened());
        let meta = fs::read(disk.file(&record, META)).unwrap();
        say(&history, &mut record, &first);
        assert!(!list().opened());
        // The transcript made it to disk, but the new outline didn't.
        fs::write(disk.file(&record, META), meta).unwrap();
        let listed = list();
        assert!(!listed.vacant());
        assert_eq!(prompts(&listed), [first]);
    }
}

#[test]
fn a_refusal_is_remembered_when_a_snapshot_came_before_the_answer() {
    use globe_core::session::{Ask, Decision, RequestId};
    let disk = Disk::new();
    let mut writer = Writer::new(&disk);
    writer.apply(&[prompt("Write it")]);
    let (call, request) = (ToolCallId::new("c"), RequestId::new("r"));
    let input = serde_json::json!({"content": "line of code\n".repeat(6000)});
    let content = BlockContent::ToolCall {
        call: call.clone(),
        name: "Write".into(),
        input: input.clone(),
    };
    let ask = Ask::Permission {
        tool: "Write".into(),
        input,
        description: None,
        grants: vec![],
        why: Default::default(),
    };
    writer.apply(&[
        Event::BlockCompleted {
            block: serde_json::from_str("0").unwrap(),
            content,
            aborted: false,
        },
        Event::RequestOpened {
            request: request.clone(),
            call,
            ask,
        },
    ]);
    assert_eq!(disk.log(&writer.record), "", "it is too long for the log");
    let message = "No".into();
    let decision = Decision::Deny { message };
    writer.apply(&[Event::Sent(Command::Answer { request, decision })]);
    let loaded = disk.only(&writer.record).session;
    same(&loaded, &restarted(&writer.record.session));
    let tool = &loaded.turns()[0].items[0].content;
    assert!(matches!(tool, ItemContent::ToolCall(call) if call.declined));
}

/// Saves at random, and cuts each save off everywhere it can be cut off.
#[test]
fn a_crash_at_any_point_of_a_save_loses_only_that_save() {
    struct Random(u64);
    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit as u64) as usize
        }
    }
    type Files = [Option<Vec<u8>>; 3];
    const NAMES: [&str; 3] = [META, SNAPSHOT, EVENTS];
    let put = |folder: &Path, files: &Files| {
        for (name, bytes) in NAMES.iter().zip(files) {
            match bytes {
                Some(bytes) => fs::write(folder.join(name), bytes).unwrap(),
                None => drop(fs::remove_file(folder.join(name))),
            }
        }
    };

    let source: Vec<_> = [TEXT, TOOL, PERMISSION, DENIED, HELPERS, INTERRUPT]
        .iter()
        .flat_map(|fixture| events(fixture))
        .collect();
    let mut source = source.iter().cycle();
    let (mut cut_logs, mut cut_snapshots) = (0, 0);
    for seed in 1..=3_u64 {
        let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let disk = Disk::new();
        let mut writer = Writer::new(&disk);
        writer.apply(&[]);
        let folder = writer.history.folder(&writer.record);
        let read = || NAMES.map(|name| fs::read(folder.join(name)).ok());
        // Restoring a crash point over the writer's files would itself be an
        // external change and force every later save to replace the snapshot.
        let crashed = Disk::new();
        let copy = crashed.open().folder(&writer.record);
        fs::create_dir_all(&copy).unwrap();
        for _ in 0..12 {
            let before = read();
            let turns = writer.record.session.turns().len();
            let mut new: Vec<_> = (0..random.below(12))
                .map(|_| source.next().unwrap().clone())
                .collect();
            if random.below(4) == 0 {
                new.push(prompt(&"long ".repeat(random.below(20_000))));
            }
            if random.below(6) == 0 {
                // A save failed, and took these with it.
                for event in new.drain(..) {
                    let _ = writer.row(&event);
                }
                writer.history = disk.open();
            }
            writer.apply(&new);
            let after = read();
            let mut points: Vec<Files> = Vec::new();
            if after[1] != before[1] {
                cut_snapshots += 1;
                let [meta, _, log] = before.clone();
                points.push([meta.clone(), after[1].clone(), log]);
                points.push([meta, after[1].clone(), None]);
            } else if let Some(longer) = &after[2] {
                cut_logs += 1;
                let had = before[2].as_ref().map_or(0, Vec::len);
                let cut = had + random.below(longer.len() - had + 1);
                for end in [cut, longer.len()] {
                    let log = Some(longer[..end].to_vec());
                    points.push([before[0].clone(), after[1].clone(), log]);
                }
            }
            for point in points {
                put(&copy, &point);
                let next = crashed.open();
                let mut found = next.load(&writer.record.project).unwrap().remove(0);
                let saved = restarted(&writer.record.session);
                assert_eq!(found.session.diagnostics().unrecognized, 0);
                assert!((turns..=saved.turns().len()).contains(&found.session.turns().len()));
                if point[1..] == after[1..] {
                    assert_eq!(found.session.turns(), saved.turns());
                }
                // It goes on from there.
                say(&next, &mut found, "after the crash");
                assert_eq!(crashed.only(&found).session.turns(), found.session.turns());
            }
        }
    }
    assert!(
        cut_logs > 5 && cut_snapshots > 5,
        "{cut_logs} {cut_snapshots}"
    );
}
