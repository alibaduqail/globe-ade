use crate::history::{History, Listing, Record};
use async_channel::{Receiver, Sender};
use globe_core::git::{self, Worktree};
use std::{path::PathBuf, thread};

type Reply<T> = Sender<Result<T, String>>;

/// Says when a record is on the disk, or why it isn't.
pub type Saving = Receiver<Result<(), String>>;

enum Job {
    Load(PathBuf, Reply<Listing>),
    Save(Box<Record>, Reply<()>),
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
    worktrees: PathBuf,
    /// For a copy of a thread, which must write nothing.
    reads_only: bool,
}

pub struct Worker {
    pub archive: Archive,
    handle: Option<thread::JoinHandle<()>>,
}

impl Worker {
    pub fn start(root: PathBuf) -> Self {
        let (tx, rx) = async_channel::unbounded();
        let worktrees = root.join("worktrees");
        let handle = thread::spawn(move || {
            let history = History::new(root);
            while let Ok(job) = rx.recv_blocking() {
                match job {
                    Job::Load(project, reply) => {
                        let _ = reply.try_send(history.list(&project));
                    }
                    Job::Save(record, reply) => {
                        let _ = reply.try_send(history.save(&record));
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
                worktrees,
                reads_only: false,
            },
            handle: Some(handle),
        }
    }

    pub fn finish(&mut self) {
        self.archive.queue.close();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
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

    pub fn worktree_root(&self, record: &Record) -> PathBuf {
        record
            .origin
            .as_ref()
            .and_then(|o| o.linked_root.clone())
            .unwrap_or_else(|| self.worktrees.join(&record.id))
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

    pub fn load(&self, project: PathBuf) -> Receiver<Result<Listing, String>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.queue.try_send(Job::Load(project, tx));
        rx
    }

    pub fn save(&self, record: &Record) -> Saving {
        let (tx, rx) = async_channel::bounded(1);
        if !self.reads_only {
            let _ = self.queue.try_send(Job::Save(Box::new(record.clone()), tx));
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
        drop(worker.archive.save(&record));
        record.title = "Renamed".into();
        drop(worker.archive.save(&record));
        let reply = worker.archive.load(record.project.clone());
        let records = reply.recv_blocking().unwrap().unwrap().records;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].title, record.title);

        record.archived = true;
        drop(worker.archive.save(&record));
        worker.finish();
        let reopened = History::new(root.path().to_owned());
        let records = reopened.load(&record.project).unwrap();
        assert_eq!(records.len(), 1);
        assert!(records[0].archived);
    }
}
