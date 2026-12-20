//! One ordered queue for disk access. Reopening a folder sees all earlier
//! saves, even if a thread was just archived and the space removed.
use crate::history::{History, Record};
use async_channel::{Receiver, Sender};
use std::{path::PathBuf, thread};

type Reply<T> = Sender<Result<T, String>>;

enum Job {
    Load(PathBuf, Reply<Vec<Record>>),
    Save(Box<Record>, Reply<()>),
}

#[derive(Clone)]
pub(crate) struct Archive(Sender<Job>);

pub(crate) struct Worker {
    pub archive: Archive,
    handle: Option<thread::JoinHandle<()>>,
}

impl Worker {
    pub fn start(root: PathBuf) -> Self {
        let (tx, rx) = async_channel::unbounded();
        let handle = thread::spawn(move || {
            let history = History::new(root);
            while let Ok(job) = rx.recv_blocking() {
                match job {
                    Job::Load(project, reply) => {
                        let _ = reply.try_send(history.load(&project));
                    }
                    Job::Save(record, reply) => {
                        let _ = reply.try_send(history.save(&record));
                    }
                }
            }
        });
        Self {
            archive: Archive(tx),
            handle: Some(handle),
        }
    }

    pub fn finish(&mut self) {
        self.archive.0.close();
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
    pub fn load(&self, project: PathBuf) -> Receiver<Result<Vec<Record>, String>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Job::Load(project, tx));
        rx
    }

    pub fn save(&self, record: &Record) -> Receiver<Result<(), String>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Job::Save(Box::new(record.clone()), tx));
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
        let records = reply.recv_blocking().unwrap().unwrap();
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
