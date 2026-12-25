use super::{EVENTS, History, LOG, META, Row, SNAPSHOT};
use crate::{
    accounts::Provider,
    history::{Record, Source},
    models::Model,
};
use globe_core::{
    claude::{self, Decoder},
    runtime::Permissions,
    session::{
        BlockContent, BlockState, Command, Event, ItemContent, Outcome, Process, Session, Status,
        ToolCallId, TurnState,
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
fn a_thread_reads_back_the_same_after_any_save_of_a_recorded_session() {
    for fixture in [TEXT, TOOL, PERMISSION, DENIED, QUESTION, ALLOWED, INTERRUPT] {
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
        };
        kinds.insert(kind);
    }
    assert_eq!(kinds.len(), 13, "a line for every event: {kinds:?}");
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
    };
    record.sources.insert(0, source);
    let old = disk.write_v1(&record, &["updated_ms", "settled"]);
    let written = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    set_time(&old, written);
    let original = fs::read(&old).unwrap();

    let history = disk.open();
    let first = history.load(&record.project).unwrap().remove(0);
    same(&first.session, &restarted(&record.session));
    assert_eq!(first.sources[&0].resolved, "opus");
    assert_eq!(first.updated_ms, 1_700_000_000_000);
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
        restored.resume(&Model::default()).as_ref(),
        Some(&legacy.session.info().unwrap().id)
    );
    let codex = Model {
        provider: Provider::Codex,
        ..Model::default()
    };
    assert!(restored.resume(&codex).is_none());
    assert!(!restored.pinned);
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
    for permissions in [Permissions::Auto, Permissions::Bypass] {
        let mut record = Record::new(project.to_owned());
        record.permissions = permissions;
        disk.open().save(&record).unwrap();
    }
    let records = disk.load(project);
    assert_eq!(records.len(), 2);
    for record in records {
        assert_ne!(record.permissions, Permissions::Manual);
        assert!(!record.vacant());
        assert!(!record.bare());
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
    first.archived = true;
    first.updated_ms = 3;
    history.save(&first).unwrap();

    let records = disk.load(project);
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].id, first.id);
    assert_eq!(records[0].title, first.title);
    assert!(records[0].archived);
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
    let written = writer.history.write(&folder, &writer.record, &[row], None);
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
    assert_eq!(listing.unreadable, 3);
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
