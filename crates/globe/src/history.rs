//! Local thread snapshots. Each thread has its own file so a failed save or
//! an unreadable transcript leaves the rest of the project's history intact.

use globe_core::session::{Event, Process, Session};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};
use tempfile::NamedTempFile;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Record {
    /// Stable before the agent has assigned a session id.
    pub id: String,
    pub project: PathBuf,
    pub title: String,
    pub archived: bool,
    pub session: Session,
}

impl Record {
    pub fn new(project: PathBuf) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            project,
            title: "New thread".into(),
            archived: false,
            session: Session::new(),
        }
    }

    fn valid_id(&self) -> bool {
        Uuid::try_parse(&self.id).is_ok_and(|id| id.to_string() == self.id)
    }
}

pub(crate) struct History {
    root: PathBuf,
}

impl History {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: root.join("threads/v1"),
        }
    }

    // Project roots are canonicalized when opened. Key by the full path so
    // folders with the same name never share their thread list.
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

    pub fn load(&self, project: &Path) -> Result<Vec<Record>, String> {
        let directory = self.directory(project);
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("Couldn’t open {}: {error}", directory.display())),
        };
        let mut records = Vec::new();
        for entry in entries {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(error) => {
                    eprintln!("Couldn’t read entry in {}: {error}", directory.display());
                    continue;
                }
            };
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            match read_snapshot(&path, project) {
                Ok(saved) => records.push(saved),
                Err(error) => eprintln!("Couldn’t load thread at {}: {error}", path.display()),
            }
        }
        records.sort_unstable_by(|(a, left), (b, right)| {
            b.cmp(a).then_with(|| left.id.cmp(&right.id))
        });
        Ok(records.into_iter().map(|(_, record)| record).collect())
    }
}

fn write_snapshot(directory: &Path, path: &Path, record: &Record) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    // The private temporary file is on the same volume as the destination.
    // Only replace the previous snapshot once the new one is fully written.
    let mut temp = NamedTempFile::new_in(directory)?;
    {
        let mut writer = BufWriter::new(&mut temp);
        serde_json::to_writer(&mut writer, record)?;
        writer.flush()?;
    }
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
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
    {
        return Err(io::Error::other("Thread id or project mismatch"));
    }
    // Even if Globe quit mid-stream, keep the partial reply and its session
    // id. The next prompt can resume it, but no previous process is alive.
    if record.session.process() == Process::Running {
        record.session.apply(Event::ProcessExited { code: None });
    }
    Ok((metadata.modified()?, record))
}

#[cfg(test)]
mod tests {
    use super::{History, Record};
    use globe_core::{
        claude::{self, Decoder},
        session::{BlockState, Command, Event, Outcome, Process, Session, Status, TurnState},
    };
    use serde_json::Value;
    use std::{fs, path::Path, time::SystemTime};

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
