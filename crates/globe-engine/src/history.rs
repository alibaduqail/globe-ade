use crate::{accounts::Provider, models::Model, saved_file, thread::Submission};
use globe_core::{
    git::Worktree,
    runtime::Permissions,
    session::{Event, Process, Session, SessionId},
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, VecDeque},
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

const UNTITLED: &str = "New thread";
const SETTLE_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |age| age.as_millis() as u64)
}

/// Names a thread after the first words of its prompt.
fn summary(prompt: &str) -> String {
    prompt
        .split_whitespace()
        .take(12)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(64)
        .collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub model: Model,
    pub session: Option<SessionId>,
    pub resolved: String,
}

/// A change that a remote client asked for, kept so that asking again does not
/// send it again. It is written before the prompt goes to the agent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    /// The turn the prompt started. Without one, nobody knows whether it went.
    #[serde(default)]
    pub turn: Option<usize>,
    pub asked: Delivered,
}

/// What the client was told it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Delivered {
    Prompt,
    /// A prompt that waited in the queue first.
    Queued,
    /// A new thread with its first prompt.
    Thread,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    #[serde(default)]
    pub t3: bool,
    #[serde(default)]
    pub native_ids: Vec<(Provider, String)>,
    pub updated_ms: i64,
    pub turns: usize,
    pub branch: Option<String>,
    pub linked_root: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    pub id: String,
    pub project: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<Worktree>,
    /// Who it is on the space's board: `main`, or the seat that has its task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<String>,
    /// The version of the project memory that its chat was last given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
    pub title: String,
    pub archived: bool,
    #[serde(default)]
    pub pinned: bool,
    /// Done for now. The next prompt reopens the thread.
    #[serde(default)]
    pub settled: bool,
    /// When the thread last sent a prompt, finished a turn or was reopened.
    /// Zero means unknown, and loading replaces it with the file's time.
    #[serde(default)]
    pub updated_ms: u64,
    /// The unsent text of a thread that has no turns yet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft: String,
    /// The prompts that wait for a reply to end. After a restart they wait for
    /// the user.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    pub(crate) queued: VecDeque<Submission>,
    pub session: Session,
    #[serde(default)]
    pub model: Option<Model>,
    /// The effort level chosen for this thread. Without one, the model's own level applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Set in the composer before the first prompt, and kept from then on.
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub sources: BTreeMap<usize, Source>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deliveries: Vec<Delivery>,
    /// When the file this came from was last written.
    #[serde(skip)]
    pub saved: Option<SystemTime>,
}

impl Record {
    pub fn new(project: PathBuf) -> Self {
        Self {
            origin: None,
            id: Uuid::new_v4().to_string(),
            project,
            worktree: None,
            seat: None,
            memory: None,
            title: UNTITLED.into(),
            archived: false,
            pinned: false,
            settled: false,
            updated_ms: 0,
            draft: String::new(),
            queued: VecDeque::new(),
            session: Session::new(),
            model: None,
            effort: None,
            permissions: Permissions::default(),
            sources: BTreeMap::new(),
            deliveries: Vec::new(),
            saved: None,
        }
    }

    pub fn resume(&self, model: &Model) -> Option<SessionId> {
        self.sources
            .values()
            .next_back()
            .filter(|source| source.model.same_provider(model))
            .and_then(|source| source.session.clone())
    }

    pub fn worktree(&self) -> Option<&Worktree> {
        self.worktree.as_ref()
    }

    /// For a record that no chat shows yet. An open chat goes through `Chat::move_to`,
    /// which also closes what still runs in the old folder.
    pub fn in_worktree(mut self, tree: Worktree) -> Self {
        self.worktree = Some(tree);
        self
    }

    /// The change id of the remote message that started this turn.
    pub fn prompt_id(&self, turn: usize) -> Option<&str> {
        let found = self.deliveries.iter().find(|d| d.turn == Some(turn))?;
        Some(&found.id)
    }

    pub fn unsent(&self) -> bool {
        self.session.turns().is_empty()
    }

    pub fn untitled(&self) -> bool {
        self.title == UNTITLED
    }

    pub fn drafted(&self) -> bool {
        self.unsent() && !self.draft.trim().is_empty()
    }

    /// A new thread the user has not written in, named or pinned. Choosing a
    /// model does not count.
    pub fn bare(&self) -> bool {
        self.unsent()
            && !self.drafted()
            && self.untitled()
            && self.origin.is_none()
            && !self.pinned
            && !self.archived
            && self.permissions == Permissions::Manual
    }

    /// A bare thread that also has no folder of its own, so nothing is lost
    /// with it.
    pub fn vacant(&self) -> bool {
        self.bare() && self.worktree.is_none()
    }

    /// The title. A draft without one goes by its first words.
    pub fn heading(&self) -> Cow<'_, str> {
        if self.untitled() && self.drafted() {
            summary(&self.draft).into()
        } else {
            self.title.as_str().into()
        }
    }

    pub fn name_after(&mut self, prompt: &str) {
        self.title = summary(prompt);
    }

    /// Records activity, which also reopens a settled thread.
    pub fn touch(&mut self) {
        self.settled = false;
        self.updated_ms = millis(SystemTime::now());
    }

    pub fn idle(&self, now_ms: u64) -> bool {
        !self.unsent()
            && !self.pinned
            && !self.archived
            && u128::from(now_ms.saturating_sub(self.updated_ms)) >= SETTLE_AFTER.as_millis()
    }

    /// The record without its session, which a link sends apart.
    pub(crate) fn head(&self) -> Self {
        Self {
            session: Session::new(),
            ..self.clone()
        }
    }

    /// Whether everything but the session is the same.
    pub(crate) fn same_head(&self, other: &Self) -> bool {
        // Every field is named, so that a new one can't be missed.
        let Self {
            origin,
            id,
            project,
            worktree,
            seat,
            memory,
            title,
            archived,
            pinned,
            settled,
            updated_ms,
            draft,
            queued,
            session: _,
            model,
            effort,
            permissions,
            sources,
            deliveries,
            saved: _,
        } = self;
        *origin == other.origin
            && *id == other.id
            && *project == other.project
            && *worktree == other.worktree
            && *seat == other.seat
            && *memory == other.memory
            && *title == other.title
            && *archived == other.archived
            && *pinned == other.pinned
            && *settled == other.settled
            && *updated_ms == other.updated_ms
            && *draft == other.draft
            && *queued == other.queued
            && *model == other.model
            && *effort == other.effort
            && *permissions == other.permissions
            && *sources == other.sources
            && *deliveries == other.deliveries
    }

    /// An agent that was running when this was written is gone.
    pub(crate) fn end_lost_process(&mut self) {
        if self.session.process() == Process::Running {
            self.session.apply(Event::ProcessExited { code: None });
        }
    }

    pub(crate) fn valid_id(&self) -> bool {
        Uuid::try_parse(&self.id).is_ok_and(|id| id.to_string() == self.id)
    }
}

pub struct History {
    root: PathBuf,
}

impl History {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: root.join("threads/v1"),
        }
    }

    fn directory(&self, project: &Path) -> PathBuf {
        let key = Uuid::new_v5(&Uuid::NAMESPACE_URL, project.as_os_str().as_encoded_bytes());
        self.root.join(key.to_string())
    }

    pub fn save(&self, record: &Record) -> Result<(), String> {
        if !record.valid_id() {
            return Err("Invalid thread id".into());
        }
        let directory = self.directory(&record.project);
        let path = directory.join(format!("{}.json", record.id));
        write_snapshot(&directory, &path, record)
            .map_err(|error| format!("Couldn’t save thread at {}: {error}", path.display()))
    }

    pub fn import(&self, record: &Record, updated_ms: i64) -> io::Result<bool> {
        if !record.valid_id() {
            return Err(io::Error::other("Invalid thread id"));
        }
        let directory = self.directory(&record.project);
        let path = directory.join(format!("{}.json", record.id));
        if path.try_exists()? {
            return Ok(false);
        }
        let temp = snapshot(&directory, record)?;
        if updated_ms > 0
            && let Some(time) = UNIX_EPOCH.checked_add(Duration::from_millis(updated_ms as u64))
        {
            temp.as_file().set_modified(time)?;
        }
        match temp.persist_noclobber(path) {
            Ok(_) => Ok(true),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e.error),
        }
    }

    pub fn load(&self, project: &Path) -> Result<Vec<Record>, String> {
        self.list(project).map(|listing| listing.records)
    }

    /// Like `load`, and also counts what it left out.
    pub fn list(&self, project: &Path) -> Result<Listing, String> {
        let directory = self.directory(project);
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Listing::default()),
            Err(error) => return Err(format!("Couldn’t open {}: {error}", directory.display())),
        };
        let mut records = Vec::new();
        let mut unreadable = 0;
        for entry in entries {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(error) => {
                    eprintln!("Couldn’t read entry in {}: {error}", directory.display());
                    unreadable += 1;
                    continue;
                }
            };
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            match read_snapshot(&path, project) {
                Ok(saved) => records.push(saved),
                Err(error) => {
                    eprintln!("Couldn’t load thread at {}: {error}", path.display());
                    unreadable += 1;
                }
            }
        }
        records.sort_unstable_by(|(a, left), (b, right)| {
            b.cmp(a).then_with(|| left.id.cmp(&right.id))
        });
        Ok(Listing {
            records: records.into_iter().map(|(_, record)| record).collect(),
            unreadable,
            folder: directory,
        })
    }
}

/// A project's threads, and how many of its files couldn't be read into one.
#[derive(Default)]
pub struct Listing {
    pub records: Vec<Record>,
    /// Those files stay where they are, in `folder`.
    pub unreadable: usize,
    pub folder: PathBuf,
}

fn write_snapshot(directory: &Path, path: &Path, record: &Record) -> io::Result<()> {
    snapshot(directory, record)?.persist(path)?;
    Ok(())
}

fn snapshot(directory: &Path, record: &Record) -> io::Result<NamedTempFile> {
    let temp = saved_file::prepare(directory, |file| Ok(serde_json::to_writer(file, record)?))?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn read_snapshot(path: &Path, project: &Path) -> io::Result<(SystemTime, Record)> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(io::Error::other("Expected a regular file"));
    }
    let mut record: Record = serde_json::from_slice(&fs::read(path)?)?;
    if record.project != project
        || !record.valid_id()
        || path.file_stem() != Some(record.id.as_ref())
        || record.worktree.as_ref().is_some_and(|tree| {
            !tree
                .subdir
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
                || !project.ends_with(&tree.subdir)
        })
    {
        return Err(io::Error::other("Thread id or project path mismatch"));
    }
    // Snapshots predating model selection contain Claude sessions only.
    if record.sources.is_empty() && !record.session.turns().is_empty() {
        record.model.get_or_insert_with(Model::default);
        if let Some(info) = record.session.info() {
            record.sources.insert(
                record.session.turns().len() - 1,
                Source {
                    model: Model::default(),
                    session: Some(info.id.clone()),
                    resolved: info.model.clone(),
                },
            );
        }
    }
    record.end_lost_process();
    let saved = metadata.modified()?;
    record.saved = Some(saved);
    if record.updated_ms == 0 {
        record.updated_ms = millis(saved);
    }
    Ok((saved, record))
}

#[cfg(test)]
mod tests {
    use super::{History, Record};
    use globe_core::{
        claude::{self, Decoder},
        runtime::Permissions,
        session::{BlockState, Command, Event, Outcome, Process, Session, Status, TurnState},
    };
    use serde_json::Value;
    use std::{
        fs,
        path::Path,
        time::{Duration, SystemTime},
    };

    #[test]
    fn an_unsent_permission_choice_survives_a_save_and_is_not_vacant() {
        let root = tempfile::tempdir().unwrap();
        let history = History::new(root.path().to_owned());
        let project = Path::new("/a/globe");
        for permissions in [Permissions::Auto, Permissions::Bypass] {
            let mut record = Record::new(project.to_owned());
            record.permissions = permissions;
            history.save(&record).unwrap();
        }
        let records = history.load(project).unwrap();
        assert_eq!(records.len(), 2);
        for record in records {
            assert_ne!(record.permissions, Permissions::Manual);
            assert!(!record.vacant());
            assert!(!record.bare());
        }
    }

    #[test]
    fn threads_are_isolated_by_project_and_sorted_by_last_save() {
        let root = tempfile::tempdir().unwrap();
        let history = History::new(root.path().to_owned());
        let project = Path::new("/a/globe");
        let other = Path::new("/b/globe");
        assert!(history.load(project).unwrap().is_empty());
        let mut first = Record::new(project.to_owned());
        let second = Record::new(project.to_owned());
        history.save(&first).unwrap();
        history.save(&second).unwrap();
        history.save(&Record::new(other.to_owned())).unwrap();

        // Make the ordering independent of filesystem timestamp precision.
        let second_path = history
            .directory(project)
            .join(format!("{}.json", second.id));
        fs::File::options()
            .write(true)
            .open(second_path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        first.title = "Review résumé".into();
        first.archived = true;
        history.save(&first).unwrap();

        let reopened = History::new(root.path().to_owned());
        let records = reopened.load(project).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].id, first.id);
        assert_eq!(records[0].title, first.title);
        assert!(records[0].archived);
        assert_eq!(records[1].id, second.id);
        assert_eq!(reopened.load(other).unwrap().len(), 1);
    }

    #[test]
    fn snapshots_without_an_activity_time_take_it_from_the_file() {
        let root = tempfile::tempdir().unwrap();
        let history = History::new(root.path().to_owned());
        let record = Record::new("/a".into());
        let mut data = serde_json::to_value(&record).unwrap();
        for field in ["settled", "updated_ms"] {
            assert!(data.as_object_mut().unwrap().remove(field).is_some());
        }
        let directory = history.directory(&record.project);
        let path = directory.join(format!("{}.json", record.id));
        fs::create_dir_all(&directory).unwrap();
        fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        let written = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(written).unwrap();

        let load = || history.load(&record.project).unwrap().remove(0);
        let mut restored = load();
        assert_eq!(restored.updated_ms, 1_700_000_000_000);
        assert!(!restored.settled);
        // Saving again changes the file's time but not the activity.
        restored.settled = true;
        history.save(&restored).unwrap();
        assert_eq!(load().updated_ms, 1_700_000_000_000);
        assert!(load().settled);
    }

    #[test]
    #[cfg(unix)]
    fn a_failed_replacement_preserves_the_last_private_snapshot() {
        use std::os::unix::{ffi::OsStringExt, fs::PermissionsExt};

        let root = tempfile::tempdir().unwrap();
        let history = History::new(root.path().to_owned());
        let mut record = Record::new("/a".into());
        history.save(&record).unwrap();
        let directory = history.directory(&record.project);
        let path = directory.join(format!("{}.json", record.id));
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        let before = fs::read(&path).unwrap();
        // Paths containing invalid UTF-8 cannot be serialized as JSON.
        record.project = std::ffi::OsString::from_vec(vec![0xff]).into();
        assert!(super::write_snapshot(&directory, &path, &record).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
    }

    #[test]
    fn bad_snapshots_do_not_hide_or_overwrite_valid_threads() {
        let root = tempfile::tempdir().unwrap();
        let history = History::new(root.path().to_owned());
        let project = Path::new("/a");
        let mut record = Record::new(project.to_owned());
        history.save(&record).unwrap();
        let directory = history.directory(project);
        fs::write(directory.join("broken.json"), "{").unwrap();
        fs::write(directory.join(".tmp"), "partial").unwrap();
        let foreign = Record::new("/b".into());
        fs::write(
            directory.join(format!("{}.json", foreign.id)),
            serde_json::to_vec(&foreign).unwrap(),
        )
        .unwrap();
        record.id = "../escape".into();
        assert!(history.save(&record).is_err());
        let records = history.load(project).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].project, project);
        assert_eq!(
            fs::read_to_string(directory.join("broken.json")).unwrap(),
            "{"
        );
    }

    fn replay_until(record: &mut Record, fixture: &str, stop: impl Fn(&Event) -> bool) {
        let mut decoder = Decoder::new();
        for line in fixture.lines() {
            let entry: Value = serde_json::from_str(line).unwrap();
            let message = entry["msg"].to_string();
            let events = match entry["dir"].as_str() {
                Some("in") => vec![Event::Sent(
                    claude::parse_host_line(&message).unwrap().command,
                )],
                Some("out") => decoder.decode(claude::parse(&message).unwrap()),
                _ => continue,
            };
            for event in events {
                let done = stop(&event);
                record.session.apply(event);
                if done {
                    return;
                }
            }
        }
        panic!("missing target event");
    }

    fn round_trip(record: &Record) -> Session {
        let root = tempfile::tempdir().unwrap();
        let history = History::new(root.path().to_owned());
        history.save(record).unwrap();
        history
            .load(&record.project)
            .unwrap()
            .pop()
            .unwrap()
            .session
    }

    #[test]
    fn deeply_nested_tool_input_survives_a_thread_snapshot() {
        use globe_core::session::{BlockContent, ToolCallId};

        let mut record = Record::new("/a".into());
        let nested = format!("{}0{}", "[".repeat(120), "]".repeat(120));
        record.session.apply(Event::BlockCompleted {
            block: serde_json::from_str("1").unwrap(),
            content: BlockContent::ToolCall {
                call: ToolCallId::new("call"),
                name: "Inspect".into(),
                input: serde_json::from_str(&nested).unwrap(),
            },
            aborted: false,
        });
        record.session.apply(Event::TurnFinished {
            outcome: Outcome::Completed,
        });
        assert_eq!(round_trip(&record).turns(), record.session.turns());
    }

    #[test]
    fn preserves_completed_tool_results_and_agent_identity_for_resume() {
        let mut record = Record::new("/a".into());
        replay_until(
            &mut record,
            include_str!("../../../fixtures/claude-code/tool.jsonl"),
            |e| matches!(e, Event::TurnFinished { .. }),
        );
        let last = record.session.apply(Event::ProcessExited { code: Some(0) });
        let mut restored = round_trip(&record);
        assert_eq!(restored.info(), record.session.info());
        assert_eq!(restored.turns(), record.session.turns());
        assert_eq!(restored.process(), Process::Exited { code: Some(0) });
        assert!(restored.apply(Event::ProcessStarted) > last);
        assert_eq!(restored.status(), Status::Idle);
    }

    #[test]
    fn legacy_threads_resume_only_on_claude_even_in_a_codex_space() {
        use crate::{accounts::Provider, models::Model};
        let root = tempfile::tempdir().unwrap();
        let history = History::new(root.path().to_owned());
        let mut legacy = Record::new("/previous".into());
        replay_until(
            &mut legacy,
            include_str!("../../../fixtures/claude-code/text.jsonl"),
            |e| matches!(e, Event::TurnFinished { .. }),
        );
        let mut data = serde_json::to_value(&legacy).unwrap();
        for field in ["model", "sources", "pinned"] {
            data.as_object_mut().unwrap().remove(field);
        }
        let dir = history.directory(&legacy.project);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(format!("{}.json", legacy.id)),
            serde_json::to_vec(&data).unwrap(),
        )
        .unwrap();
        let restored = history.load(&legacy.project).unwrap().remove(0);
        assert_eq!(restored.session.turns(), legacy.session.turns());
        assert_eq!(restored.model, Some(Model::default()));
        assert_eq!(
            restored.resume(&Model::default()).as_ref(),
            Some(&legacy.session.info().unwrap().id)
        );
        assert!(
            restored
                .resume(&Model {
                    provider: Provider::Codex,
                    ..Model::default()
                })
                .is_none()
        );
        assert!(!restored.pinned);
    }

    #[test]
    fn an_unexpected_quit_abandons_work_and_discards_stale_permissions() {
        let mut record = Record::new("/a".into());
        replay_until(
            &mut record,
            include_str!("../../../fixtures/claude-code/permission-allow.jsonl"),
            |e| matches!(e, Event::RequestOpened { .. }),
        );
        assert_eq!(record.session.status(), Status::WaitingOnUser);
        record
            .session
            .apply(Event::Sent(Command::Prompt("next".into())));
        let restored = round_trip(&record);
        assert_eq!(restored.status(), Status::Exited);
        assert!(restored.requests().is_empty());
        assert_eq!(restored.turns().len(), 2);
        assert!(
            restored
                .turns()
                .iter()
                .all(|turn| turn.state == TurnState::Finished(Outcome::Abandoned))
        );
        assert_eq!(restored.info(), record.session.info());
    }

    #[test]
    fn quitting_mid_reply_keeps_the_streamed_text() {
        let mut record = Record::new("/a".into());
        replay_until(
            &mut record,
            include_str!("../../../fixtures/claude-code/text.jsonl"),
            |e| matches!(e, Event::BlockDelta { .. }),
        );
        let restored = round_trip(&record);
        let partial = &restored.turns()[0].items[0];
        assert_eq!(partial.state, BlockState::Aborted);
        assert_eq!(partial.content, record.session.turns()[0].items[0].content);
    }
}
