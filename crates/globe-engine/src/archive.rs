use crate::{
    history::{History, Listing, Record},
    roster::{self, Roster},
    store::{Opened, Row, Unopened},
};
use async_channel::{Receiver, Sender, TryRecvError};
use globe_core::{
    git::{self, Worktree},
    runtime::Started,
    session::Session,
};
use std::{path::PathBuf, thread};

type Reply<T> = Sender<Result<T, String>>;

enum Job {
    /// With the thread to read the transcript of, if it is there.
    Load(PathBuf, Option<String>, Reply<Listing>),
    Opened(Opened),
    /// The events are the ones since the last save.
    Save(Box<Record>, Vec<Row>, Reply<()>),
    Create {
        record: Box<Record>,
        root: PathBuf,
        branch: String,
        base: Option<String>,
        reply: Reply<Created>,
    },
}

pub struct Created {
    pub tree: Worktree,
    pub save_error: Option<String>,
}

#[derive(Clone)]
pub struct Archive {
    queue: Sender<Job>,
    root: PathBuf,
    /// For a copy of a thread, which must write nothing.
    reads_only: bool,
    /// Missing when its file couldn't be made. Agents then run unlisted.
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
        let handle = thread::spawn(move || {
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
                        let _ = reply.try_send(history.append(&record, &rows));
                    }
                    Job::Create {
                        record,
                        root,
                        branch,
                        base,
                        reply,
                    } => {
                        // A space can close and reopen before the UI receives the checkout.
                        let result = git::create(&record.project, &root, &branch, base.as_deref())
                            .map(|tree| Created {
                                save_error: history.save(&record.in_worktree(tree.clone())).err(),
                                tree,
                            });
                        let _ = reply.try_send(result);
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
    pub(crate) fn note_agent(&self) -> Started {
        roster::note(self.roster.clone())
    }

    pub fn worktree_root(&self, record: &Record) -> PathBuf {
        record
            .origin
            .as_ref()
            .and_then(|o| o.linked_root.clone())
            .unwrap_or_else(|| self.root.join("worktrees").join(&record.id))
    }

    pub fn create(
        &self,
        record: &Record,
        branch: String,
        base: Option<String>,
    ) -> Receiver<Result<Created, String>> {
        let (reply, rx) = async_channel::bounded(1);
        if self.reads_only {
            return rx;
        }
        let _ = self.queue.try_send(Job::Create {
            record: Box::new(record.clone()),
            root: self.worktree_root(record),
            branch,
            base,
            reply,
        });
        rx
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

        record.archived = true;
        drop(worker.archive.save(&record, Vec::new()));
        worker.finish();
        let reopened = History::new(root.path().to_owned());
        let records = reopened.load(&record.project).unwrap();
        assert_eq!(records.len(), 1);
        assert!(records[0].archived);
    }
}
