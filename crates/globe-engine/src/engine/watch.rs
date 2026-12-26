//! What a client sees: the spaces and threads as one list, and one thread at a
//! time. The engine never waits for a watcher. One that falls behind is
//! dropped, which closes its channel.

use super::{Engine, Inner, Listed, Space, ThreadHandle, lock};
use crate::{
    models::{Catalog, Model},
    thread::{Change, Message, State, Thread},
};
use async_channel::{Receiver, Sender};
use globe_core::{
    runtime::Permissions,
    session::{Request, Turn},
};
use std::sync::Arc;

/// The changes a watcher of the list may fall behind by.
const LIST_BACKLOG: usize = 1024;
/// The batches a watcher of a thread may fall behind by, a few seconds of a
/// streaming reply.
const THREAD_BACKLOG: usize = 256;

/// One change to the list. It replaces an entry, or removes it.
#[derive(Clone, Debug, PartialEq)]
pub enum ListChange {
    Space(Space),
    SpaceRemoved(String),
    Thread(Listed),
    ThreadRemoved(String),
}

/// The list as it is now, then every change to it.
pub struct ListWatch {
    pub spaces: Vec<Space>,
    pub threads: Vec<Listed>,
    pub changes: Receiver<ListChange>,
}

/// Where a client's copy of a thread ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// New each time the engine starts.
    pub run: String,
    pub seq: u64,
}

/// What a watch starts from.
#[derive(Debug)]
pub enum Start {
    /// Every turn, in place of what the client holds, each with the change id of
    /// the remote prompt that started it.
    Snapshot(Vec<(Option<String>, Arc<Turn>)>),
    /// What the client missed since its cursor.
    Changes(Vec<Change>),
}

/// Everything about a thread that is not its turns. Each one replaces the last.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub state: State,
    pub error: Option<String>,
    /// A paused queue waits until somebody resumes it.
    pub paused: bool,
    pub queue: Vec<Waiting>,
    /// The one request that can be answered now.
    pub request: Option<Request>,
    /// Whether a decline takes its reason to the agent. Otherwise the reason is
    /// queued as the next prompt.
    pub decline_carries_reply: bool,
    /// What the next prompt runs with, as a client sends it back.
    pub model: Model,
    pub effort: Option<String>,
    pub permissions: Permissions,
    /// The running reply's, when they differ from `permissions`.
    pub running_permissions: Option<Permissions>,
    /// The running agent holds something the person at the computer allowed for
    /// the session.
    pub allowed_for_session: bool,
    pub unread: bool,
    /// The turn to name in [`Organize::StartFresh`](super::Organize::StartFresh),
    /// once the agent can't resume its session.
    pub lost: Option<usize>,
}

/// One prompt in the queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// See [`Queue::names`](crate::thread::Queue::names).
    pub name: String,
    /// The change id of a remote client's.
    pub change: Option<String>,
    pub message: Message,
}

impl Status {
    fn of(thread: &Thread, catalog: &Catalog) -> Self {
        let record = thread.record();
        let summary = thread.summary();
        let waiting = summary.needs_attention;
        // A client has no word for this mode, and reads that it answers each request.
        let edits = record.permissions == Permissions::Edits;
        Self {
            state: summary.state,
            error: thread.error().map(str::to_owned),
            paused: thread.queue().paused() && thread.goes_on_ms().is_none(),
            queue: thread
                .queue()
                .names()
                .zip(thread.queue().prompts())
                .map(|(name, (change, message))| Waiting {
                    name: name.to_owned(),
                    change: change.map(str::to_owned),
                    message: message.clone(),
                })
                .collect(),
            request: waiting
                .then(|| record.session.requests().first().cloned())
                .flatten(),
            decline_carries_reply: thread.decline_carries_reply(),
            model: thread.model(catalog),
            effort: thread.level(catalog),
            permissions: record.permissions,
            running_permissions: thread.still_running_on(),
            allowed_for_session: !thread.allowed().is_empty() || edits,
            unread: summary.unread,
            lost: record
                .sources
                .last_key_value()
                .filter(|_| thread.session_lost())
                .map(|(turn, _)| *turn),
        }
    }
}

/// What happened to a thread since the last push.
#[derive(Clone, Debug)]
pub struct Push {
    pub cursor: Cursor,
    /// To apply in order.
    pub changes: Vec<Change>,
    /// Present when it differs from the last one.
    pub status: Option<Status>,
}

/// One thread as it is now, then everything that happens to it.
pub struct ThreadWatch {
    pub cursor: Cursor,
    pub start: Start,
    pub status: Status,
    pub pushes: Receiver<Push>,
}

/// Who watches a thread, and how far they have all been told.
pub(super) struct Watched {
    pushes: Vec<Sender<Push>>,
    seq: u64,
    status: Status,
}

impl Engine {
    /// Watches every space and thread, including those other clients start.
    pub fn watch_threads(&self) -> ListWatch {
        let (sender, changes) = async_channel::bounded(LIST_BACKLOG);
        let mut lists = lock(&self.0.lists);
        lists.watchers.push(sender);
        ListWatch {
            spaces: lists.spaces.clone(),
            threads: lists.listed.values().cloned().collect(),
            changes,
        }
    }
}

impl ThreadHandle {
    /// Watches this thread. With the cursor of an earlier watch, it starts with
    /// only what that one missed, if the engine still has it. A thread that was
    /// shut down pushes nothing and its channel is closed. There is nothing to
    /// watch before [`ThreadHandle::opened`].
    pub fn watch(&self, after: Option<&Cursor>) -> Option<ThreadWatch> {
        let (sender, pushes) = async_channel::bounded(THREAD_BACKLOG);
        let run = &self.engine.0.run;
        let mut inner = self.lock();
        if !inner.thread.record().opened() {
            return None;
        }
        inner.thread.start_log();
        let record = inner.thread.record();
        let seq = record.session.event_count();
        let missed = after
            .filter(|cursor| cursor.run == *run)
            .and_then(|cursor| inner.thread.changes_since(cursor.seq));
        let start = match missed {
            Some(changes) => Start::Changes(changes),
            None => Start::Snapshot(
                record
                    .session
                    .turns()
                    .iter()
                    .enumerate()
                    .map(|(i, turn)| (record.prompt_id(i).map(str::to_owned), turn.clone()))
                    .collect(),
            ),
        };
        let status = Status::of(&inner.thread, &self.engine.catalog());
        if !inner.closed {
            // Every mutation is published before its lock opens, so whoever
            // watches already is as far as this.
            let watched = inner.watched.get_or_insert_with(|| Watched {
                pushes: Vec::new(),
                seq,
                status: status.clone(),
            });
            watched.pushes.push(sender);
        }
        Some(ThreadWatch {
            cursor: Cursor {
                run: run.clone(),
                seq,
            },
            start,
            status,
            pushes,
        })
    }

    /// Tells this thread's watchers what is new. Runs under its lock.
    pub(super) fn publish(&self, inner: &mut Inner) {
        if let Some(mut watched) = inner.watched.take() {
            // Nothing is trimmed before the watchers have it. If something were,
            // the watches would end here, and each client would start over.
            if let Some(changes) = inner.thread.changes_since(watched.seq) {
                let seq = inner.thread.record().session.event_count();
                let status = Status::of(&inner.thread, &self.engine.catalog());
                let status = (status != watched.status).then(|| {
                    watched.status = status.clone();
                    status
                });
                watched.seq = seq;
                if !changes.is_empty() || status.is_some() {
                    let push = Push {
                        cursor: Cursor {
                            run: self.engine.0.run.clone(),
                            seq,
                        },
                        changes,
                        status,
                    };
                    watched
                        .pushes
                        .retain(|sender| sender.try_send(push.clone()).is_ok());
                }
                if !watched.pushes.is_empty() {
                    inner.watched = Some(watched);
                }
            }
        }
        inner.thread.trim_log();
    }
}
