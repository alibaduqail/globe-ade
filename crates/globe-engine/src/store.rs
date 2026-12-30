//! Threads on disk. Each has a folder with three files:
//!
//! - `meta.json`: everything about the thread but its transcript
//! - `snapshot.json`: the transcript as of some event
//! - `events.jsonl`: the events since, which most saves only add to
//!
//! What its prompts show is in `pictures`, a file for each.
//! Each attached answer owns a private folder in `answers`.
//!
//! Builds before this one wrote a file for each thread, in `threads/v1`. Those
//! are read, copied into a folder, and never changed.

use crate::{
    history::{Outline, Record, millis},
    saved_file,
};
use globe_core::session::{Event, Process, Session};
pub use log::Row;
use serde::Serialize;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    hash::{DefaultHasher, Hasher},
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::SystemTime,
};
use tempfile::NamedTempFile;
use uuid::Uuid;

mod log;
#[cfg(test)]
mod tests;
mod v1;

const META: &str = "meta.json";
const SNAPSHOT: &str = "snapshot.json";
const EVENTS: &str = "events.jsonl";

/// A log may grow this long, or as long as its snapshot if that is longer.
const LOG: u64 = 64 << 10;

/// A project's threads, and how many of its files couldn't be read into one.
#[derive(Default)]
pub struct Listing {
    /// The one used last comes first.
    pub records: Vec<Record>,
    /// Those files stay where they are, in `folder`.
    pub unreadable: usize,
    pub folder: PathBuf,
}

/// What `meta.json` holds.
#[derive(Serialize)]
struct Meta<'a> {
    #[serde(flatten)]
    record: &'a Record,
    outline: Outline,
}

impl<'a> Meta<'a> {
    fn new(record: &'a Record) -> Self {
        Self {
            record,
            outline: record.outlined(),
        }
    }
}

/// A restore can keep the length and modification time. A rename changes
/// the inode, and an in-place edit changes the file's status time.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    length: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    fn at(path: &Path) -> io::Result<Self> {
        let file = fs::symlink_metadata(path)?;
        if !file.is_file() {
            return Err(invalid("Expected a regular file"));
        }
        Ok(Self::of(&file))
    }

    fn of(file: &fs::Metadata) -> Self {
        Self {
            device: file.dev(),
            inode: file.ino(),
            length: file.len(),
            modified: (file.mtime(), file.mtime_nsec()),
            changed: (file.ctime(), file.ctime_nsec()),
        }
    }
}

/// What this left on disk for a thread.
#[derive(Clone, Copy)]
struct Stored {
    /// What `meta.json` holds, in short. Streamed text doesn't change it.
    meta: Option<u64>,
    snapshot: Stamp,
    log: Option<Stamp>,
    /// The number of the first event that isn't there.
    next: u64,
    turns: usize,
}

/// Keep an unexpected file under a second name. The original must stay in
/// place until the new snapshot has been synced and renamed over the old one.
fn keep_if_changed(folder: &Path, name: &str, expected: Option<Stamp>) -> io::Result<bool> {
    let path = folder.join(name);
    match Stamp::at(&path) {
        Ok(stamp) if Some(stamp) == expected => return Ok(false),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(expected.is_some()),
        Err(error) => return Err(error),
    }
    for n in 1..=u64::MAX {
        match fs::hard_link(&path, folder.join(format!("{name}.kept-{n}"))) {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn digest(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

/// How to go on saving a transcript that was read.
#[derive(Clone, Copy)]
enum Place {
    At(Stored),
    /// The log ends in the middle of a line, so nothing may follow it.
    Cut,
    /// The log holds lines that couldn't be read.
    Damaged,
}

/// Reads a transcript. Slow for a long one.
fn read_transcript(folder: &Path) -> io::Result<(Session, Place)> {
    let (snapshot, snapshot_stamp) = read_stamped(&folder.join(SNAPSHOT))?;
    let mut session: Session = serde_json::from_slice(&snapshot)?;
    let (log, log_stamp) = match read_stamped(&folder.join(EVENTS)) {
        Ok((bytes, stamp)) => (bytes, Some(stamp)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (Vec::new(), None),
        Err(error) => return Err(error),
    };
    let found = log::replay(&mut session, &log);
    let place = if found.damaged {
        eprintln!("Some saved events are unreadable in {}", folder.display());
        Place::Damaged
    } else if found.length < log.len() {
        Place::Cut
    } else {
        Place::At(Stored {
            meta: None,
            snapshot: snapshot_stamp,
            log: log_stamp,
            next: session.event_count(),
            turns: session.turns().len(),
        })
    };
    settle(&mut session);
    Ok((session, place))
}

/// A transcript that is only on disk. Reading it needs nothing else, so it
/// waits for no save and no worktree.
pub struct Unopened {
    folder: PathBuf,
}

/// What [`History::opened`] has to know before the thread is saved again.
pub(crate) struct Opened {
    folder: PathBuf,
    place: Place,
}

impl Unopened {
    /// The transcript of a record in this data folder.
    pub(crate) fn of(root: &Path, record: &Record) -> Self {
        Self {
            folder: History::new(root.to_owned()).folder(record),
        }
    }

    /// The transcript as it is on disk now, for a search. The thread stays as it
    /// is, so whoever opens it later reads it again. Slow for a long one.
    pub(crate) fn peek(self) -> Result<Session, String> {
        self.read().map(|(session, _)| session)
    }

    pub(crate) fn read(self) -> Result<(Session, Opened), String> {
        let (session, place) = read_transcript(&self.folder).map_err(|error| {
            let folder = self.folder.display();
            format!("Couldn’t read this conversation. Its files are still in {folder}. {error}")
        })?;
        let folder = self.folder;
        Ok((session, Opened { folder, place }))
    }
}

/// Reading changes nothing on disk, because another Globe may be writing there.
pub struct History {
    root: PathBuf,
    // Legacy imports can share a thread id across projects. The v2 folder
    // identifies the transcript even before a v1 file has been copied there.
    /// The threads that this has read in full or written.
    stored: RefCell<HashMap<PathBuf, Stored>>,
    /// The threads whose log holds lines that couldn't be read.
    damaged: RefCell<HashSet<PathBuf>>,
    /// Files of earlier builds that have no folder yet, by thread.
    old: RefCell<BTreeMap<PathBuf, Old>>,
}

struct Old {
    project: PathBuf,
    file: PathBuf,
    /// When the file was written, as far as the record that came from it knows.
    written: Option<u64>,
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// Whether the record belongs in this place.
fn check(record: &Record, project: &Path, id: Option<&str>) -> io::Result<()> {
    let placed = record.project == project
        && record.valid_id()
        && id == Some(&record.id)
        && record.worktree().is_none_or(|tree| {
            let mut parts = tree.subdir.components();
            parts.all(|part| matches!(part, std::path::Component::Normal(_)))
                && project.ends_with(&tree.subdir)
        });
    if placed {
        Ok(())
    } else {
        Err(invalid("Thread id or project path mismatch"))
    }
}

/// Gives an agent that a crash or a quit cut off its end.
pub(crate) fn settle(session: &mut Session) {
    if session.process() == Process::Running {
        session.apply(Event::ProcessExited { code: None });
    }
}

/// A complete file that is on disk, to be renamed to `path`.
fn ready(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<NamedTempFile> {
    let folder = path.parent().ok_or_else(|| invalid("No folder"))?;
    let file = saved_file::prepare(folder, |file| write(file))?;
    file.as_file().sync_all()?;
    Ok(file)
}

fn ready_snapshot(path: &Path, record: &Record) -> io::Result<NamedTempFile> {
    ready(path, |file| {
        Ok(serde_json::to_writer(file, &record.session)?)
    })
}

/// Follows no link, so that a file here can't stand for one elsewhere.
fn read(path: &Path) -> io::Result<Vec<u8>> {
    read_stamped(path).map(|(bytes, _)| bytes)
}

fn read_stamped(path: &Path) -> io::Result<(Vec<u8>, Stamp)> {
    let stamp = Stamp::at(path)?;
    Ok((fs::read(path)?, stamp))
}

impl History {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: root.join("threads"),
            stored: RefCell::default(),
            damaged: RefCell::default(),
            old: RefCell::default(),
        }
    }

    fn directory(&self, version: &str, project: &Path) -> PathBuf {
        let key = Uuid::new_v5(&Uuid::NAMESPACE_URL, project.as_os_str().as_encoded_bytes());
        self.root.join(version).join(key.to_string())
    }

    /// Takes note of a transcript that was read, so that saves can add to it.
    pub(crate) fn opened(&self, Opened { folder, place }: Opened) {
        match place {
            Place::At(stored) => {
                self.stored.borrow_mut().insert(folder, stored);
            }
            Place::Damaged => {
                self.damaged.borrow_mut().insert(folder);
            }
            Place::Cut => {}
        }
    }

    /// Reads the transcript of a listed thread.
    pub(crate) fn open(&self, record: &mut Record) -> Result<(), String> {
        if !record.opened() {
            let unopened = Unopened {
                folder: self.folder(record),
            };
            let (session, opened) = unopened.read()?;
            self.opened(opened);
            record.open_with(session);
        }
        Ok(())
    }

    fn folder(&self, record: &Record) -> PathBuf {
        self.directory("v2", &record.project).join(&record.id)
    }

    // The caller holds the live session guards here. Copying files and writing
    // the transcript already finished in a private directory on this volume.
    pub(crate) fn publish_fork(&self, record: &Record, staged: &Path) -> io::Result<()> {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        if !record.valid_id() {
            return Err(invalid("Invalid fork id"));
        }
        let source = History::new(staged.to_owned()).folder(record);
        let parent = self.directory("v2", &record.project);
        fs::create_dir_all(&parent)?;
        renameat_with(
            CWD,
            source,
            CWD,
            parent.join(&record.id),
            RenameFlags::NOREPLACE,
        )?;
        Ok(())
    }

    pub(crate) fn discard_unused_side_chat(&self, record: &Record) -> io::Result<()> {
        if !record.valid_id() || record.side_chat_parent().is_none() || !record.unsent() {
            return Err(invalid("Only an unused side chat can be discarded."));
        }
        let folder = self.folder(record);
        if !folder.try_exists()? {
            return Ok(());
        }
        let saved = self.read_folder(&folder, &record.project)?;
        // A crash can leave a first turn on disk before the outline catches up.
        let (session, place) = read_transcript(&folder)?;
        if saved.side_chat_parent() != record.side_chat_parent()
            || !saved.unsent()
            || !saved.queue.is_empty()
            || !session.turns().is_empty()
            || !matches!(place, Place::At(_))
        {
            return Err(invalid("This side chat has saved work."));
        }
        fs::remove_dir_all(&folder)?;
        self.stored.borrow_mut().remove(&folder);
        Ok(())
    }

    /// A client-supplied ID can collide with the history of a project that
    /// isn't currently loaded. An incomplete folder reserves its name too.
    pub(crate) fn contains_thread_id(&self, id: &str) -> io::Result<bool> {
        for version in ["v2", "v1"] {
            let projects = match fs::read_dir(self.root.join(version)) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in projects {
                let project = entry?;
                if !project.file_type()?.is_dir() {
                    continue;
                }
                let path = if version == "v2" {
                    project.path().join(id)
                } else {
                    v1::path(&project.path(), id)
                };
                match path.symlink_metadata() {
                    Ok(_) => return Ok(true),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(false)
    }

    /// Whether a thread of this project was saved under this id.
    pub(crate) fn has(&self, project: &Path, id: &str) -> bool {
        let folder = self.directory("v2", project).join(id);
        folder.join(META).exists()
    }

    /// Where the files of a thread's pictures are. The transcript only names them.
    pub(crate) fn pictures_folder(&self, record: &Record) -> PathBuf {
        self.folder(record).join("pictures")
    }

    /// Saves the whole thread.
    pub fn save(&self, record: &Record) -> Result<(), String> {
        self.append(record, &[])
    }

    /// Saves a thread of which these events may not be on disk yet.
    pub fn append(&self, record: &Record, rows: &[Row]) -> Result<(), String> {
        if !record.valid_id() {
            return Err("Invalid thread id".into());
        }
        let folder = self.folder(record);
        let stored = self
            .write(&folder, record, rows)
            .map_err(|error| format!("Couldn’t save thread at {}: {error}", folder.display()))?;
        if let Some(stored) = stored {
            self.stored.borrow_mut().insert(folder, stored);
        }
        Ok(())
    }

    fn write(&self, folder: &Path, record: &Record, rows: &[Row]) -> io::Result<Option<Stored>> {
        // An earlier build wrote this thread after it was copied, and the record
        // comes from what it wrote. A thread that was open before stays as it is.
        if let Some(old) = self.old.borrow_mut().remove(folder)
            && old.written == record.copied_ms
            && folder.join(META).exists()
            && v1::copied(folder) != old.written
        {
            saved_file::set_aside(folder)?;
        }
        // If keeping a file fails, a retry still needs to know what changed.
        let mut stored = self.stored.borrow().get(folder).copied();
        if record.opened()
            && let Some(previous) = stored
        {
            let snapshot = keep_if_changed(folder, SNAPSHOT, Some(previous.snapshot))?;
            let log = keep_if_changed(folder, EVENTS, previous.log)?;
            if snapshot || log {
                stored = None;
            }
        }
        // Ready before the transcript changes, so that only a rename comes
        // between a turn and what goes with it, such as the queue it left.
        let bytes = serde_json::to_vec(&Meta::new(record))?;
        let meta = Some(digest(&bytes));
        let new = if stored.is_some_and(|stored| stored.meta == meta) {
            None
        } else {
            Some(ready(&folder.join(META), |file| file.write_all(&bytes))?)
        };
        // A list row changes only metadata. Keep any transcript stamps and
        // turn count that an earlier open or save established.
        if !record.opened() {
            if let Some(new) = new {
                new.persist(folder.join(META))?;
            }
            return Ok(stored.map(|known| Stored { meta, ..known }));
        }
        // Once a transcript write starts, a failure must force a full save.
        self.stored.borrow_mut().remove(folder);
        let next = record.session.event_count();
        let turns = record.session.turns().len();
        // A fork retains its sequence counter. A shorter transcript can have
        // the same next event as the original, even after removing whole turns.
        let replacing = stored.is_some_and(|stored| stored.turns > turns);
        let previous = if replacing {
            let (session, place) = read_transcript(folder)?;
            matches!(place, Place::At(_)).then_some(session)
        } else {
            None
        };
        let stored = match stored {
            Some(_) if replacing => self.replace(folder, record)?,
            Some(stored) if stored.next == next => stored,
            Some(stored) => match self.extend(folder, rows, next, stored)? {
                Some(longer) => longer,
                None => self.replace(folder, record)?,
            },
            None => self.replace(folder, record)?,
        };
        if let Some(new) = new {
            new.persist(folder.join(META))?;
        }
        if let Some(previous) = previous {
            for turn in previous.turns().iter().skip(turns) {
                for answer in &turn.question_answers {
                    crate::thread::AnswerTarget::discard_saved(folder, answer);
                }
            }
        }
        Ok(Some(Stored {
            meta,
            turns,
            ..stored
        }))
    }

    /// Adds to the log, if that brings it up to date and leaves it short enough.
    fn extend(
        &self,
        folder: &Path,
        rows: &[Row],
        next: u64,
        stored: Stored,
    ) -> io::Result<Option<Stored>> {
        let new = rows.partition_point(|row| row.seq < stored.next);
        let rows = &rows[new..];
        let complete = rows.first().is_some_and(|row| row.seq == stored.next)
            && stored.next + rows.len() as u64 == next;
        if !complete {
            return Ok(None);
        }
        let lines = log::lines(rows)?;
        let length = stored.log.map_or(0, |log| log.length) + lines.len() as u64;
        if length > stored.snapshot.length.max(LOG) {
            return Ok(None);
        }
        let path = folder.join(EVENTS);
        saved_file::append(&path, &lines)?;
        Ok(Some(Stored {
            log: Some(Stamp::at(&path)?),
            next,
            ..stored
        }))
    }

    /// Writes the whole transcript. The log ends after the snapshot is in place,
    /// and until then its events are numbered below the snapshot's next one.
    fn replace(&self, folder: &Path, record: &Record) -> io::Result<Stored> {
        let path = folder.join(SNAPSHOT);
        let file = ready_snapshot(&path, record)?;
        let snapshot = Stamp::of(&file.persist(path)?.metadata()?);
        let log = folder.join(EVENTS);
        if self.damaged.borrow().contains(folder) && log.exists() {
            // Nothing else has what couldn't be read.
            saved_file::set_aside(&log)?;
        }
        self.damaged.borrow_mut().remove(folder);
        match fs::remove_file(log) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        Ok(Stored {
            meta: None,
            snapshot,
            log: None,
            turns: record.session.turns().len(),
            next: record.session.event_count(),
        })
    }

    /// Adds a thread that came from another app, unless it is here already.
    pub fn import(&self, record: &Record) -> io::Result<bool> {
        if !record.valid_id() {
            return Err(invalid("Invalid thread id"));
        }
        let folder = self.folder(record);
        let old = self.directory("v1", &record.project);
        if folder.join(META).try_exists()? || v1::path(&old, &record.id).try_exists()? {
            return Ok(false);
        }
        if folder.try_exists()? && !folder.symlink_metadata()?.is_dir() {
            return Err(invalid("Expected a thread folder"));
        }
        if folder.join(EVENTS).try_exists()? {
            return Err(invalid("Saved events are missing their thread metadata"));
        }
        let path = folder.join(META);
        let meta = ready(&path, |file| {
            Ok(serde_json::to_writer(file, &Meta::new(record))?)
        })?;
        // Publish the snapshot without overwriting another import. A crash
        // between the two renames can leave this exact snapshot to finish.
        let snapshot = folder.join(SNAPSHOT);
        let file = ready_snapshot(&snapshot, record)?;
        if let Err(error) = file.persist_noclobber(&snapshot) {
            if error.error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error.error);
            }
            if read(&snapshot)? != fs::read(error.file.path())? {
                return Err(invalid(
                    "A different conversation is missing its thread metadata",
                ));
            }
        }
        match meta.persist_noclobber(path) {
            Ok(_) => Ok(true),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e.error),
        }
    }

    /// Finds every thread of a project, and counts what it left out. Only a
    /// thread whose first turn might be missing from its outline needs opening.
    pub fn list(&self, project: &Path) -> Result<Listing, String> {
        let directory = self.directory("v2", project);
        let mut listing = Listing {
            folder: directory.clone(),
            ..Listing::default()
        };
        let mut found = HashMap::new();
        let mut unreadable = HashSet::new();
        for path in v1::entries(&directory)? {
            let name = path.file_name().and_then(|name| name.to_str());
            // A folder that was set aside has a longer name.
            let Some(id) = name.filter(|name| Uuid::try_parse(name).is_ok()) else {
                continue;
            };
            match self.read_folder(&path, project) {
                Ok(record) => {
                    found.insert(record.id.clone(), record);
                }
                Err(error) => {
                    eprintln!("Couldn’t load thread at {}: {error}", path.display());
                    // An import or a copy that a crash cut short left no thread. That is
                    // certain only if the system lets us look, and nothing was ever added.
                    let never = |name| matches!(path.join(name).try_exists(), Ok(false));
                    if !(never(META) && never(EVENTS)) {
                        listing.unreadable += 1;
                        unreadable.insert(id.to_owned());
                    }
                }
            }
        }
        let old = self.directory("v1", project);
        for path in v1::entries(&old)? {
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let id = path.file_stem().and_then(|id| id.to_str());
            // The folder has turns that this file doesn't, so the file must not
            // stand in for it.
            if id.is_some_and(|id| unreadable.contains(id)) {
                continue;
            }
            let known = id.and_then(|id| found.get(id));
            if known.is_some_and(|known| !v1::newer(&path, known, &self.folder(known))) {
                continue;
            }
            let last_used = known.map_or(0, |known| known.updated_ms);
            match v1::read(&path, project) {
                // Only its time is newer, as after a backup was put back.
                Ok(record) if record.updated_ms < last_used => {}
                Ok(record) => {
                    let folder = self.folder(&record);
                    self.stored.borrow_mut().remove(&folder);
                    let old = Old {
                        project: project.to_owned(),
                        file: path,
                        written: record.copied_ms,
                    };
                    self.old.borrow_mut().insert(folder, old);
                    found.insert(record.id.clone(), record);
                }
                Err(error) => {
                    eprintln!("Couldn’t load thread at {}: {error}", path.display());
                    if listing.unreadable == 0 {
                        listing.folder = old.clone();
                    }
                    listing.unreadable += 1;
                }
            }
        }
        listing.records = found.into_values().collect();
        for record in &mut listing.records {
            record.saved = true;
        }
        listing.records.sort_unstable_by(|a, b| {
            let latest = b.updated_ms.cmp(&a.updated_ms);
            latest.then_with(|| a.id.cmp(&b.id))
        });
        Ok(listing)
    }

    fn read_folder(&self, folder: &Path, project: &Path) -> io::Result<Record> {
        if !fs::symlink_metadata(folder)?.is_dir() {
            return Err(invalid("Expected a folder"));
        }
        let mut record: Record = serde_json::from_slice(&read(&folder.join(META))?)?;
        check(
            &record,
            project,
            folder.file_name().and_then(|n| n.to_str()),
        )?;
        record.settle_archived();
        record.queue.release(&record.deliveries);
        if record.updated_ms == 0 {
            record.updated_ms = v1::modified(&folder.join(META))?;
        }
        // Without one, an empty transcript could be saved over the real one.
        let outline = record.outline.take().ok_or_else(|| invalid("No outline"))?;
        // Nobody has seen how that ended.
        record.unread |= outline.cut_off();
        if outline.cut_off()
            || record
                .visibility
                .wake_time()
                .is_some_and(|at| at <= millis(SystemTime::now()))
        {
            record.wake();
        }
        record.outline = Some(outline.settled());
        // A crash can leave a first turn on disk before the outline says so.
        // A large turn goes straight into the snapshot, leaving no log.
        if record.unsent()
            && (folder.join(EVENTS).exists()
                || folder.join(SNAPSHOT).symlink_metadata()?.len()
                    > serde_json::to_vec(&Session::new())?.len() as u64)
        {
            self.open(&mut record).map_err(io::Error::other)?;
        }
        Ok(record)
    }

    /// Copies one thread of an earlier build into a folder of its own. Returns
    /// whether there was one left. Call it when no other work waits.
    pub fn convert_one(&self) -> bool {
        let Some((folder, old)) = self.old.borrow_mut().pop_first() else {
            return false;
        };
        let copied = v1::read(&old.file, &old.project)
            .map_err(|error| error.to_string())
            .and_then(|record| {
                if v1::copied(&folder) == old.written {
                    // Another Globe has copied it, and may have gone on with it.
                    return Ok(());
                }
                self.old.borrow_mut().insert(folder, old);
                self.save(&record)
            });
        if let Err(error) = copied {
            // The file is still there, and the next start tries again.
            eprintln!("Couldn’t copy a thread of an earlier version: {error}");
        }
        true
    }
}

#[cfg(feature = "test-support")]
impl History {
    /// The threads alone, with their transcripts.
    pub fn load(&self, project: &Path) -> Result<Vec<Record>, String> {
        let mut records = self.list(project)?.records;
        for record in &mut records {
            self.open(record)?;
        }
        Ok(records)
    }
}
