//! A lease owns at most four PTYs. A session keeps its shell, history and
//! one event stream on a dedicated thread. Only its mailbox crosses threads.
pub(crate) mod metadata;
mod process;
mod registry;
#[cfg(test)]
mod tests;
pub(crate) mod wire;

use crate::{Fault, Shared};
use async_channel::{Receiver, Sender, bounded};
use registry::Scope;
use serde_json::Value;
use std::{
    sync::{Arc, Mutex, PoisonError},
    thread::{self, JoinHandle},
};

const MAX_SESSIONS: usize = 4;
const MAX_COMMANDS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Method {
    Open,
    Attach,
    Observe,
    Write,
    Resize,
    Clear,
    Close,
}

pub(crate) struct Request {
    pub thread: String,
    pub id: String,
    pub action: Action,
}

pub(crate) enum Action {
    Attach {
        cwd: Option<String>,
        worktree: Option<String>,
        resume: bool,
        cols: u16,
        rows: u16,
        history: usize,
    },
    Observe {
        history: usize,
    },
    Write {
        expected_pid: u32,
        data: String,
    },
    Resize {
        cols: u16,
        rows: u16,
    },
    Clear,
    Close,
}

pub(crate) enum Reply {
    Done,
    Attached {
        snapshot: Value,
        events: Receiver<Value>,
    },
}

struct Call {
    action: Action,
    response: Sender<Result<Reply, Fault>>,
}

struct Worker {
    thread: String,
    id: String,
    commands: Sender<Call>,
    stopped: Receiver<Result<Reply, Fault>>,
    job: JoinHandle<()>,
}

#[derive(Default)]
struct Jobs {
    workers: Vec<Worker>,
    closed: bool,
}

#[derive(Default)]
pub(crate) struct Pool {
    jobs: Mutex<Jobs>,
    pub(crate) metadata: Arc<metadata::Index>,
}

struct Pending {
    result: Receiver<Result<Reply, Fault>>,
    commands: Sender<Call>,
    starting: bool,
}

impl Pool {
    fn submit(&self, scope: &Scope, request: Request) -> Result<Pending, Fault> {
        let Request { thread, id, action } = request;
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        if jobs.closed {
            return Err(Fault::Unavailable);
        }
        let worker = jobs
            .workers
            .iter()
            .find(|w| w.id == id && w.thread == thread);
        let (response, result) = bounded(1);
        let starting = worker.is_none();
        let commands = if let Action::Attach {
            resume: false,
            cols,
            rows,
            history,
            ..
        } = action
            && starting
        {
            if jobs.workers.len() >= MAX_SESSIONS {
                return Err(Fault::Busy);
            }
            let (commands, inbox) = bounded(MAX_COMMANDS);
            let (finished, stopped) = bounded(1);
            let owner = scope.clone();
            let terminal = id.clone();
            // Publish the handle under the same lock as the reservation, so
            // even an in-progress start belongs to finish().
            let job = thread::Builder::new()
                .name("globe-t3-terminal".into())
                .spawn(move || {
                    let result = async_io::block_on(registry::run(
                        owner,
                        terminal,
                        (cols, rows),
                        history,
                        response,
                        &inbox,
                    ));
                    inbox.close();
                    while inbox.try_recv().is_ok() {}
                    let _ = finished.try_send(result.map(|()| Reply::Done));
                })
                .map_err(|_| Fault::Unavailable)?;
            jobs.workers.push(Worker {
                thread,
                id,
                commands: commands.clone(),
                stopped,
                job,
            });
            commands
        } else {
            let worker = worker.ok_or(Fault::Missing)?;
            if matches!(action, Action::Close) {
                // Closing the mailbox preempts queued work, even when full.
                if !worker.commands.close() {
                    return Err(Fault::Stale);
                }
                return Ok(Pending {
                    result: worker.stopped.clone(),
                    commands: worker.commands.clone(),
                    starting: false,
                });
            }
            worker
                .commands
                .try_send(Call { action, response })
                .map_err(|error| {
                    if error.is_full() {
                        Fault::Busy
                    } else {
                        Fault::Stale
                    }
                })?;
            worker.commands.clone()
        };
        Ok(Pending {
            result,
            commands,
            starting,
        })
    }

    // A close or failed start waits for this exact worker, even if another
    // peer has already reused the thread and terminal IDs.
    fn reap(&self, stopped: Option<&Sender<Call>>) {
        let done: Vec<_> = self
            .jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .workers
            .extract_if(.., |w| {
                w.job.is_finished() || stopped.is_some_and(|s| s.same_channel(&w.commands))
            })
            .collect();
        for worker in done {
            let _ = worker.job.join();
        }
    }

    pub(crate) fn finish(&self) {
        let workers = {
            let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
            jobs.closed = true;
            std::mem::take(&mut jobs.workers)
        };
        for worker in &workers {
            worker.commands.close();
        }
        for worker in workers {
            let _ = worker.job.join();
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.finish();
    }
}

pub(crate) async fn execute(shared: &Arc<Shared>, request: Request) -> Result<Reply, Fault> {
    if !shared.access.terminal {
        return Err(Fault::Denied);
    }
    let scope = Scope::select(shared, &request.thread)?;
    let close = matches!(request.action, Action::Close);
    if let Action::Attach {
        cwd,
        worktree,
        resume,
        ..
    } = &request.action
    {
        scope.paths(cwd.as_deref(), worktree.as_deref(), *resume)?;
    }
    shared.terminals.reap(None);
    let pending = shared.terminals.submit(&scope, request)?;
    let result = pending.result.recv().await.unwrap_or(Err(Fault::Stale));
    if close || (pending.starting && result.is_err()) {
        shared.terminals.reap(Some(&pending.commands));
    }
    let reply = result?;
    scope.current()?;
    Ok(reply)
}
