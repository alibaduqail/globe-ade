//! Bounded workers for file access and saved changes. File I/O and Git
//! never run in a socket's event loop or under the engine lock.
use crate::{Fault, Shared, changes, files, projection};
use async_io::Timer;
use futures_lite::FutureExt;
use globe_core::git::Stop;
use globe_engine::engine::Space;
use serde_json::{Value, json};
use std::{
    sync::{Mutex, PoisonError},
    thread::{self, JoinHandle},
};

/// Includes cancelled jobs that are still winding down. The limit applies
/// across all peers using the listener.
const CONCURRENT: usize = 3;

#[derive(Default)]
pub(super) struct Readers(Mutex<Vec<JoinHandle<()>>>);

struct Cancel(Stop);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.now();
    }
}

impl Readers {
    pub(crate) async fn perform<T: Send + 'static>(
        &self,
        inspect: impl FnOnce(&Stop) -> Result<T, Fault> + Send + 'static,
    ) -> Result<T, Fault> {
        let (tx, rx) = async_channel::bounded(1);
        let cancel = Cancel(Stop::default());
        {
            let mut jobs = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            jobs.retain(|job| !job.is_finished());
            if jobs.len() >= CONCURRENT {
                return Err(Fault::Busy);
            }
            let stop = cancel.0.clone();
            let worker = thread::Builder::new()
                .name("globe-t3-workspace".into())
                .spawn(move || {
                    if !stop.stopped() {
                        let _ = tx.try_send(inspect(&stop));
                    }
                })
                .map_err(|_| Fault::Unavailable)?;
            jobs.push(worker);
        }
        // A timeout, RPC interrupt or lease close drops the guard here.
        rx.recv().await.map_err(|_| Fault::Unavailable)?
    }

    pub(super) fn finish(&self) {
        let jobs = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        for job in jobs {
            let _ = job.join();
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Read {
    Files(files::Method),
    Issues,
    Turn,
    Whole,
}

impl Read {
    pub(crate) async fn run(
        self,
        shared: &Shared,
        space: Space,
        payload: Value,
        edits: Option<files::Edits>,
    ) -> Result<Value, Fault> {
        let project = space.clone();
        let result = match self {
            Self::Issues => crate::issues::browse(shared, project, payload).await?,
            Self::Files(method) => {
                if !shared.access.read_files() {
                    return Err(Fault::Denied);
                }
                let engine = shared.engine.clone();
                let work = shared.reads.perform(move |stop| {
                    files::query(&engine, &project, payload, method, edits.as_ref(), stop)
                });
                if matches!(method, files::Method::Contents) {
                    // Bound checkout validation as well as the inner scan.
                    work.or(async {
                        Timer::after(std::time::Duration::from_secs(5)).await;
                        Err(Fault::Unavailable)
                    })
                    .await?
                } else {
                    work.await?
                }
            }
            Self::Turn | Self::Whole => {
                if !shared.access.changes {
                    return Err(Fault::Denied);
                }
                let id = payload["threadId"].as_str().ok_or(Fault::Invalid)?;
                let handle = shared.engine.thread(id).ok_or(Fault::Missing)?;
                // Match the detail subscription's visible set before opening an archive.
                projection::shell(&handle, &space).ok_or(Fault::Missing)?;
                let _ = handle.opened().recv().await;
                if shared.space().as_ref() != Some(&space) {
                    return Err(Fault::Missing);
                }
                shared
                    .reads
                    .perform(move |stop| {
                        changes::diff(
                            &handle,
                            &project,
                            payload,
                            matches!(self, Self::Whole),
                            stop,
                        )
                    })
                    .await?
            }
        };
        if shared.space().as_ref() != Some(&space) {
            return Err(Fault::Missing);
        }
        Ok(result)
    }

    pub(crate) fn failure(self, fault: Fault, message: &str) -> Value {
        let tag = match (self, fault) {
            (Self::Files(_), Fault::Denied) | (Self::Files(files::Method::Metadata), _) => {
                return json!({"_tag":"EnvironmentAuthorizationError","requiredScope":"filesystem:read","message":message});
            }
            (Self::Issues, Fault::Denied) => {
                return json!({"_tag":"EnvironmentAuthorizationError","requiredScope":"issues:read","message":message});
            }
            (Self::Issues, _) => "OrbitIssuesError",
            (Self::Files(files::Method::Read), _) => "ProjectReadFileError",
            (Self::Files(files::Method::Search), _) => "ProjectSearchEntriesError",
            (Self::Files(files::Method::Contents), _) => "ProjectSearchContentsError",
            (Self::Files(files::Method::List), _) => "ProjectListEntriesError",
            (Self::Turn, _) => "OrchestrationGetTurnDiffError",
            (Self::Whole, _) => "OrchestrationGetFullThreadDiffError",
        };
        json!({"_tag":tag,"message":message})
    }
}

#[cfg(test)]
mod tests {
    use super::{CONCURRENT, Fault, Readers};
    use async_io::block_on;
    use futures_lite::future::poll_once;
    use serde_json::Value;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn cancelling_a_read_signals_git_and_keeps_the_slot_until_the_worker_finishes() {
        let readers = Readers::default();
        let (announce, started) = mpsc::channel();
        let (unlock, barrier) = async_channel::bounded::<()>(1);
        let mut calls = Vec::new();
        let mut jobs = Vec::new();
        for _ in 0..CONCURRENT {
            let hello = announce.clone();
            let wait = barrier.clone();
            let mut job = Box::pin(readers.perform(move |stop| {
                hello.send(stop.clone()).unwrap();
                let _ = wait.recv_blocking();
                Ok(Value::Null)
            }));
            assert!(block_on(poll_once(job.as_mut())).is_none());
            jobs.push(started.recv_timeout(Duration::from_secs(5)).unwrap());
            calls.push(job);
        }
        drop(calls);
        assert!(jobs.iter().all(|stop| stop.stopped()));
        assert_eq!(
            block_on(readers.perform(|_| Ok(Value::Null))),
            Err(Fault::Busy)
        );
        unlock.close();
        readers.finish();
        assert!(block_on(readers.perform(|_| Ok(Value::Null))).is_ok());
        readers.finish();
    }
}
