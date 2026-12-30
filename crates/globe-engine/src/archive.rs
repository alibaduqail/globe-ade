use crate::{
    branch,
    history::{History, Listing, Record},
    roster::{self, Roster},
    store::{Opened, Row, Unopened},
    usage::{self, Entry, Ledger},
};
use async_channel::{Receiver, Sender, TryRecvError};
use globe_core::{
    runtime::Started,
    session::{Picture, Session},
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    thread,
};

type Reply<T> = Sender<Result<T, String>>;

enum Job {
    /// With the thread to read the transcript of, if it is there.
    Load(PathBuf, Option<String>, Reply<Listing>),
    Opened(Opened),
    /// The events are the ones since the last save.
    Save(Box<Record>, Vec<Row>, Reply<()>),
    DiscardOnSave(String, Picture),
    Spent(Entry),
    Usage(Reply<Ledger>),
}

#[derive(Clone)]
pub struct Archive {
    queue: Sender<Job>,
    root: PathBuf,
    /// For a copy of a thread, which must write nothing.
    reads_only: bool,
    /// Without a registry the archive can still save drafts, but cannot launch agents.
    roster: Option<Roster>,
}

pub struct Worker {
    pub archive: Archive,
    /// The last Globe to use this folder ended without quitting.
    pub crashed: bool,
    handle: Option<thread::JoinHandle<()>>,
}

impl Worker {
    /// Takes charge of a data folder. Agents that a crash left running have ended
    /// when this returns, so that no thread can resume a session they still use.
    pub fn start(root: PathBuf) -> Self {
        let crashed = roster::end_leftovers(&root);
        let roster = Roster::open(&root)
            .inspect_err(|error| eprintln!("Couldn’t list agents in {}: {error}", root.display()))
            .ok();
        branch::clear_unfinished(&root);
        Self::open(root, crashed, roster, false)
    }

    /// Lists the threads of a data folder that another process is in charge of.
    /// It starts no agent, saves nothing and copies no old thread.
    pub fn read_only(root: PathBuf) -> Self {
        Self::open(root, false, None, true)
    }

    fn open(root: PathBuf, crashed: bool, roster: Option<Roster>, reads_only: bool) -> Self {
        let (tx, rx) = async_channel::unbounded();
        let history = History::new(root.clone());
        let folder = root.clone();
        let handle = thread::spawn(move || {
            let mut discarded = HashMap::<String, Vec<Picture>>::new();
            loop {
                let job = match rx.try_recv() {
                    Ok(job) => job,
                    // Nothing waits, so there is time for older work.
                    Err(TryRecvError::Empty) if !reads_only && history.convert_one() => continue,
                    Err(_) => match rx.recv_blocking() {
                        Ok(job) => job,
                        Err(_) => break,
                    },
                };
                match job {
                    Job::Load(project, open, reply) => {
                        let mut listing = history.list(&project);
                        if let Ok(listing) = &mut listing
                            && let Some(record) = listing
                                .records
                                .iter_mut()
                                .find(|record| Some(&record.id) == open.as_ref())
                        {
                            // Opening it on screen tries again, and says why not.
                            let _ = history.open(record);
                        }
                        let _ = reply.try_send(listing);
                    }
                    Job::Opened(opened) => history.opened(opened),
                    Job::Save(record, rows, reply) => {
                        let result = history.append(&record, &rows);
                        // A retry can put the picture back in the draft or queue.
                        if result.is_ok()
                            && let Some(pictures) = discarded.remove(&record.id)
                        {
                            let folder = history.pictures_folder(&record);
                            for picture in pictures {
                                if record.unused_picture(&picture)
                                    && let Some(file) = picture.path(&folder)
                                    && let Err(error) = std::fs::remove_file(&file)
                                {
                                    eprintln!("Couldn’t delete {}: {error}", file.display());
                                }
                            }
                        }
                        let _ = reply.try_send(result);
                    }
                    Job::DiscardOnSave(id, picture) => {
                        discarded.entry(id).or_default().push(picture);
                    }
                    Job::Spent(entry) => {
                        if let Err(error) = usage::append(&folder, &entry) {
                            eprintln!("Couldn’t count a turn in {}: {error}", folder.display());
                        }
                    }
                    Job::Usage(reply) => {
                        let _ = reply.try_send(usage::read(&folder).map_err(|e| e.to_string()));
                    }
                }
            }
        });
        Self {
            archive: Archive {
                queue: tx,
                root,
                reads_only,
                roster,
            },
            crashed,
            handle: Some(handle),
        }
    }

    pub fn finish(&mut self) {
        self.archive.queue.close();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        // Unwinding from a panic also comes through here, and that is a crash.
        if let Some(roster) = &self.archive.roster
            && !thread::panicking()
        {
            roster.close();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.finish();
    }
}

impl Archive {
    /// The same folders, for a holder that saves and creates nothing. The
    /// engine is the only writer of saved threads.
    pub(crate) fn read_only(&self) -> Self {
        Self {
            reads_only: true,
            ..self.clone()
        }
    }

    /// Lists an agent that starts, until Globe quits.
    pub(crate) fn note_agent(&self) -> Result<Started, String> {
        self.roster.clone().map(Roster::note).ok_or_else(|| {
            format!(
                "Globe couldn’t create the agent registry in {}. Check the folder and restart Globe. Nothing was sent.",
                self.root.join("running").display()
            )
        })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub fn worktree_root(&self, record: &Record) -> PathBuf {
        record
            .origin
            .as_ref()
            .and_then(|o| o.linked_root.clone())
            .unwrap_or_else(|| self.root.join("worktrees").join(&record.id))
    }

    /// Lists a project's threads. The one that will be on screen can come with
    /// its transcript, so that the first frame shows it.
    pub fn load(
        &self,
        project: PathBuf,
        open: Option<String>,
    ) -> Receiver<Result<Listing, String>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.queue.try_send(Job::Load(project, open, tx));
        rx
    }

    /// Reads a listed thread's transcript, on the thread that calls it. The
    /// worker knows where it ends before anyone can save the thread again.
    pub fn open(&self, transcript: Unopened) -> Result<Session, String> {
        let (session, opened) = transcript.read()?;
        let _ = self.queue.try_send(Job::Opened(opened));
        Ok(session)
    }

    pub(crate) fn unopened(&self, record: &Record) -> Unopened {
        Unopened::of(&self.root, record)
    }

    /// What Globe keeps of the threads' copies, to go back to. Each has a folder there.
    pub(crate) fn kept_folder(&self) -> PathBuf {
        self.root.join("kept")
    }

    pub(crate) fn pictures_folder(&self, record: &Record) -> PathBuf {
        History::new(self.root.clone()).pictures_folder(record)
    }

    /// Keep the file until this thread's next successful save.
    pub(crate) fn discard_on_save(&self, record: &Record, picture: &Picture) -> bool {
        !self.reads_only
            && self
                .queue
                .try_send(Job::DiscardOnSave(record.id.clone(), picture.clone()))
                .is_ok()
    }

    /// Counts what a turn used, for good. Nobody waits for it, and a disk that is
    /// full costs only the count.
    pub(crate) fn spent(&self, entry: Entry) {
        if !self.reads_only {
            let _ = self.queue.try_send(Job::Spent(entry));
        }
    }

    /// Reads what every turn has used.
    pub fn usage(&self) -> Receiver<Result<Ledger, String>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.queue.try_send(Job::Usage(tx));
        rx
    }

    /// Without every event since the last save, this writes the whole transcript.
    pub fn save(&self, record: &Record, rows: Vec<Row>) -> Receiver<Result<(), String>> {
        let (tx, rx) = async_channel::bounded(1);
        if !self.reads_only {
            let _ = self
                .queue
                .try_send(Job::Save(Box::new(record.clone()), rows, tx));
        }
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::{History, Record, Worker};

    #[test]
    fn reopening_a_project_and_quitting_both_drain_pending_saves() {
        let root = tempfile::tempdir().unwrap();
        let mut worker = Worker::start(root.path().to_owned());
        let mut record = Record::new("/a".into());
        drop(worker.archive.save(&record, Vec::new()));
        record.title = "Renamed".into();
        drop(worker.archive.save(&record, Vec::new()));
        let reply = worker.archive.load(record.project.clone(), None);
        let records = reply.recv_blocking().unwrap().unwrap().records;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].title, record.title);

        record.settled = true;
        drop(worker.archive.save(&record, Vec::new()));
        worker.finish();
        let reopened = History::new(root.path().to_owned());
        let records = reopened.load(&record.project).unwrap();
        assert_eq!(records.len(), 1);
        assert!(records[0].settled);
    }
}
