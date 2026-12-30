use super::{
    Action, Call, Reply, metadata,
    process::{History, Notice, Shell},
};
use crate::{Fault, Shared, projection};
use async_channel::{Receiver, Sender, WeakReceiver, bounded};
use async_io::Timer;
use futures_lite::FutureExt;
use globe_core::{git::Workspace, workspace_files::open_physical_root};
use globe_engine::engine::{ListChange, Space, ThreadHandle};
use jiff::Timestamp;
use serde_json::{Value, json};
use std::{
    fs::File,
    os::unix::fs::MetadataExt,
    sync::Arc,
    time::{Duration, Instant},
};

const HISTORY_BYTES: usize = 512 * 1024;
const EVENTS: usize = 16;
const DETACHED_LIMIT: Duration = Duration::from_secs(5 * 60);
// Allow an in-flight acknowledgement or disconnect to reach the worker.
const VIEWER_GRACE: Duration = Duration::from_millis(250);

// Keep the original handle so an identically named replacement cannot
// inherit the shell. The worker holds no reference back to Shared or Pool.
#[derive(Clone)]
pub(super) struct Scope {
    space: Space,
    handle: ThreadHandle,
    workspace: Workspace,
    metadata: Arc<metadata::Index>,
}

fn visible(handle: &ThreadHandle, space: &Space) -> Option<Workspace> {
    handle.read_open(|thread| {
        if projection::visible(thread, space) {
            thread.workspace()
        } else {
            None
        }
    })?
}

impl Scope {
    pub(super) fn select(shared: &Shared, thread: &str) -> Result<Self, Fault> {
        let space = shared.space().ok_or(Fault::Missing)?;
        let handle = shared.engine.thread(thread).ok_or(Fault::Missing)?;
        let workspace = visible(&handle, &space).ok_or(Fault::Missing)?;
        Ok(Self {
            space,
            handle,
            workspace,
            metadata: shared.terminals.metadata.clone(),
        })
    }

    pub(super) fn paths(
        &self,
        cwd: Option<&str>,
        worktree: Option<&str>,
        resume: bool,
    ) -> Result<(), Fault> {
        if resume && cwd.is_none() {
            return if worktree.is_none() {
                Ok(())
            } else {
                Err(Fault::Invalid)
            };
        }
        let published = self.workspace.path();
        let path = published.to_str().ok_or(Fault::Stale)?;
        let tree = matches!(self.workspace, Workspace::Worktree(_)).then_some(path);
        if cwd != Some(path) || worktree != tree {
            return Err(Fault::Stale);
        }
        Ok(())
    }

    pub(super) fn current(&self) -> Result<(), Fault> {
        if !self
            .handle
            .engine()
            .spaces()
            .iter()
            .any(|s| s.root == self.space.root)
            || visible(&self.handle, &self.space).as_ref() != Some(&self.workspace)
        {
            return Err(Fault::Stale);
        }
        Ok(())
    }

    fn directory(&self) -> Result<File, Fault> {
        // Worktree roots may contain the profile's /var alias. Require the
        // published subdirectory even if Git would fall back to its parent.
        let path = match &self.workspace {
            Workspace::Project(path) => path.clone(),
            Workspace::Repository(_) => return Err(Fault::Stale),
            Workspace::Worktree(target) => target
                .root
                .parent()
                .ok_or(Fault::Stale)?
                .canonicalize()
                .map_err(|_| Fault::Stale)?
                .join(target.root.file_name().ok_or(Fault::Stale)?)
                .join(&target.tree.subdir),
        };
        open_physical_root(&path).map_err(|_| Fault::Stale)
    }
}

struct Watch {
    scope: Scope,
    changes: Receiver<ListChange>,
    directory: File,
}

impl Watch {
    fn open(scope: Scope) -> Result<Self, Fault> {
        let directory = scope.directory()?;
        let changes = scope.handle.engine().watch_threads().changes;
        Ok(Self {
            scope,
            changes,
            directory,
        })
    }

    // A settle followed by an immediate reopen still ends the session.
    fn change(&self, change: ListChange) -> Result<(), Fault> {
        let id = self.scope.handle.id();
        let revoked = match change {
            ListChange::Thread(row) => row.id == id && !row.summary.open(),
            ListChange::ThreadRemoved(removed) => removed == id,
            ListChange::SpaceRemoved(removed) => removed == self.scope.space.id(),
            ListChange::Space(_) => false,
        };
        if revoked { Err(Fault::Stale) } else { Ok(()) }
    }

    fn verify(&self) -> Result<(), Fault> {
        let before = self.directory.metadata().map_err(|_| Fault::Stale)?;
        let now = self
            .scope
            .directory()?
            .metadata()
            .map_err(|_| Fault::Stale)?;
        if (before.dev(), before.ino()) != (now.dev(), now.ino()) {
            return Err(Fault::Stale);
        }
        for _ in 0..self.changes.len() {
            self.change(self.changes.try_recv().map_err(|_| Fault::Stale)?)?;
        }
        if self.changes.is_closed() {
            return Err(Fault::Stale);
        }
        self.scope.current()
    }
}

enum Viewer {
    Attached {
        send: Sender<Value>,
        queued: WeakReceiver<Value>,
    },
    Detached(Instant),
}

impl Viewer {
    fn subscribe(&mut self) -> Receiver<Value> {
        let (send, events) = bounded(EVENTS);
        *self = Self::Attached {
            send,
            queued: events.downgrade(),
        };
        events
    }

    async fn send(&mut self, event: Value) {
        let Self::Attached { send, .. } = self else {
            return;
        };
        // A PTY can echo an entire paste in one-byte reads. A full mailbox
        // for one scheduler turn is not evidence that the viewer is stalled.
        // Hold one frame and let the PTY supply backpressure until the next
        // Ack or a short deadline, whichever comes first.
        let sent = async { send.send(event).await.is_ok() }
            .or(async {
                Timer::after(VIEWER_GRACE).await;
                false
            })
            .await;
        if !sent {
            self.detach();
        }
    }

    fn active(&self) -> bool {
        matches!(self, Self::Attached { send, .. } if !send.is_closed())
    }

    async fn wait_for_detach(&self) -> Result<(), Fault> {
        let Self::Attached { send, .. } = self else {
            return Ok(());
        };
        // A new connection can complete its handshake while the old one's
        // Interrupt is still in flight. Never evict another live viewer.
        async {
            send.closed().await;
            Ok(())
        }
        .or(async {
            Timer::after(VIEWER_GRACE).await;
            Err(Fault::Busy)
        })
        .await
    }

    fn detach(&mut self) {
        if let Self::Attached { queued, .. } = self {
            if let Some(events) = queued.upgrade() {
                while events.try_recv().is_ok() {}
            }
            *self = Self::Detached(Instant::now());
        }
    }

    fn expired(&mut self) -> bool {
        if !self.active() {
            self.detach();
        }
        matches!(self, Self::Detached(since) if since.elapsed() >= DETACHED_LIMIT)
    }
}

enum Status {
    Running(Box<Shell>),
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
    },
}

struct Session {
    thread: String,
    id: String,
    status: Status,
    label: String,
    grid: (u16, u16),
    updated: Timestamp,
    history: History,
    sequence: u64,
    viewer: Viewer,
    metadata: metadata::Entry,
    busy: bool,
}

impl Session {
    fn open(
        watch: &Watch,
        id: String,
        grid: (u16, u16),
        inbox: &Receiver<Call>,
    ) -> Result<Self, Fault> {
        let checked = watch.scope.workspace.check().map_err(|_| Fault::Stale)?;
        watch.verify()?;
        if inbox.is_closed() {
            return Err(Fault::Stale);
        }
        let shell = Shell::spawn(checked, grid.0, grid.1)?;
        watch.verify()?;
        let metadata = watch.scope.metadata.register(watch.scope.handle.id(), &id);
        Ok(Self {
            thread: watch.scope.handle.id().to_owned(),
            id,
            label: shell.label.clone(),
            status: Status::Running(Box::new(shell)),
            grid,
            updated: Timestamp::now(),
            history: History::default(),
            sequence: 0,
            viewer: Viewer::Detached(Instant::now()),
            metadata,
            busy: false,
        })
    }

    fn summary(&self, scope: &Scope) -> Result<Value, Fault> {
        let (status, pid, code, signal) = match &self.status {
            Status::Running(shell) => ("running", Some(shell.pid), None, None),
            Status::Exited { code, signal } => ("exited", None, *code, *signal),
        };
        let path = scope.workspace.path();
        let cwd = path.to_str().ok_or(Fault::Stale)?;
        let tree = matches!(scope.workspace, Workspace::Worktree(_)).then_some(cwd);
        Ok(json!({
            "threadId":self.thread, "terminalId":self.id,
            "cwd":cwd, "worktreePath":tree, "status":status, "pid":pid,
            "exitCode":code, "exitSignal":signal, "label":self.label,
            "updatedAt":format!("{:.3}", self.updated)
        }))
    }

    fn announce(&mut self, scope: &Scope, busy: bool) -> Result<(), Fault> {
        self.busy = busy;
        let mut summary = self.summary(scope)?;
        summary["hasRunningSubprocess"] = json!(busy);
        self.metadata.update(summary);
        Ok(())
    }

    fn attach(&mut self, scope: &Scope, grid: (u16, u16), history: usize) -> Result<Reply, Fault> {
        if self.viewer.active() {
            return Err(Fault::Busy);
        }
        if matches!(self.status, Status::Running(_)) && self.grid != grid {
            self.resize(grid)?;
        }
        let mut state = self.summary(scope)?;
        state["supportsConditionalWrites"] = json!(true);
        state["history"] = Value::String(self.history.tail(history.min(HISTORY_BYTES)));
        state["sequence"] = json!(self.sequence);
        state["cols"] = json!(self.grid.0);
        state["rows"] = json!(self.grid.1);
        let mut snapshot = json!({"type":"snapshot"});
        snapshot["snapshot"] = state;
        let events = self.viewer.subscribe();
        Ok(Reply::Attached { snapshot, events })
    }

    fn resize(&mut self, grid: (u16, u16)) -> Result<(), Fault> {
        let Status::Running(shell) = &mut self.status else {
            return Err(Fault::Stale);
        };
        shell.resize(grid.0, grid.1)?;
        self.grid = grid;
        self.updated = Timestamp::now();
        Ok(())
    }

    async fn command(&mut self, scope: &Scope, action: Action) -> Result<Reply, Fault> {
        match action {
            Action::Attach {
                cols,
                rows,
                history,
                ..
            } => {
                self.viewer.wait_for_detach().await?;
                return self.attach(scope, (cols, rows), history);
            }
            Action::Observe { history } => {
                self.viewer.wait_for_detach().await?;
                return self.attach(scope, self.grid, history);
            }
            Action::Write { expected_pid, data } => {
                let Status::Running(shell) = &mut self.status else {
                    return Err(Fault::Stale);
                };
                if shell.pid != expected_pid {
                    return Err(Fault::Stale);
                }
                shell.write(expected_pid, &data).await?;
            }
            Action::Resize { cols, rows } => self.resize((cols, rows))?,
            Action::Clear => {
                self.history.clear();
                self.updated = Timestamp::now();
                self.sequence += 1;
                self.publish(json!({"type":"cleared"})).await;
            }
            Action::Close => return Err(Fault::Invalid),
        }
        Ok(Reply::Done)
    }

    async fn publish(&mut self, mut event: Value) {
        event["threadId"] = json!(self.thread);
        event["terminalId"] = json!(self.id);
        event["sequence"] = json!(self.sequence);
        self.viewer.send(event).await;
    }

    async fn next(&mut self) -> Result<Notice, Fault> {
        match &mut self.status {
            Status::Running(shell) => shell.next().await,
            Status::Exited { .. } => std::future::pending().await,
        }
    }

    async fn notice(&mut self, notice: Notice) {
        self.updated = Timestamp::now();
        match notice {
            Notice::Output(data) => {
                self.sequence += 1;
                self.history.append(&data);
                if self.viewer.active() {
                    self.publish(json!({"type":"output","data":data})).await;
                }
            }
            Notice::Exited { code, signal } => {
                self.status = Status::Exited { code, signal };
                self.publish(json!({"type":"exited","exitCode":code,"exitSignal":signal}))
                    .await;
            }
        }
    }
}

enum Wake {
    Tick,
    Change(Option<ListChange>),
    Command(Option<Call>),
    Notice(Result<Notice, Fault>),
}

async fn serve(session: &mut Session, watch: &Watch, inbox: &Receiver<Call>) -> Result<(), Fault> {
    let mut tick = Timer::interval(Duration::from_secs(1));
    loop {
        let wake = async {
            (&mut tick).await;
            Wake::Tick
        }
        .or(async { Wake::Change(watch.changes.recv().await.ok()) })
        .or(async { Wake::Command(inbox.recv().await.ok()) }
            .race(async { Wake::Notice(session.next().await) }))
        .await;
        if inbox.is_closed() {
            watch.verify()?;
            session.publish(json!({"type":"closed"})).await;
            return Ok(());
        }
        match wake {
            Wake::Tick => {
                watch.verify()?;
                if session.viewer.expired() {
                    return Err(Fault::Stale);
                }
                if let Status::Running(shell) = &session.status {
                    let busy = shell.foreground_job();
                    if busy != session.busy {
                        session.announce(&watch.scope, busy)?;
                    }
                }
            }
            Wake::Change(Some(change)) => {
                watch.change(change)?;
                watch.scope.current()?;
            }
            Wake::Command(Some(call)) => {
                if !call.response.is_closed() {
                    watch.verify()?;
                    let result = session.command(&watch.scope, call.action).await;
                    watch.verify()?;
                    let _ = call.response.try_send(result);
                }
            }
            Wake::Notice(notice) => {
                session.notice(notice?).await;
                if matches!(session.status, Status::Exited { .. }) {
                    watch.verify()?;
                    session.announce(&watch.scope, false)?;
                }
            }
            Wake::Change(None) | Wake::Command(None) => return Err(Fault::Stale),
        }
    }
}

pub(super) async fn run(
    scope: Scope,
    id: String,
    grid: (u16, u16),
    history: usize,
    response: Sender<Result<Reply, Fault>>,
    inbox: &Receiver<Call>,
) -> Result<(), Fault> {
    let start = || {
        let watch = Watch::open(scope)?;
        let mut session = Session::open(&watch, id, grid, inbox)?;
        let initial = session.attach(&watch.scope, grid, history)?;
        session.announce(&watch.scope, false)?;
        Ok((watch, session, initial))
    };
    if inbox.is_closed() {
        return Ok(());
    }
    if response.is_closed() {
        return Err(Fault::Stale);
    }
    let (watch, mut session, initial) = match start() {
        Ok(opened) => opened,
        Err(fault) => {
            let _ = response.try_send(Err(fault));
            return if inbox.is_closed() {
                Ok(())
            } else {
                Err(fault)
            };
        }
    };
    if inbox.is_closed() {
        return Ok(());
    }
    if response.try_send(Ok(initial)).is_err() {
        return Err(Fault::Stale);
    }
    drop(response);
    let result = serve(&mut session, &watch, inbox).await;
    if result.is_err() {
        session.viewer.detach();
    }
    result
}

#[test]
fn overflow_discards_only_the_slow_viewers_queue_and_detachment_expires() {
    let mut viewer = Viewer::Detached(Instant::now());
    let slow = viewer.subscribe();
    for number in 0..=EVENTS {
        async_io::block_on(viewer.send(json!(number)));
    }
    assert!(slow.is_closed());
    assert!(slow.is_empty());
    assert!(!viewer.expired());
    let fresh = viewer.subscribe();
    async_io::block_on(viewer.send(json!("fresh")));
    assert_eq!(fresh.try_recv().unwrap(), "fresh");
    assert!(slow.try_recv().is_err());
    drop(fresh);
    assert!(!viewer.active());
    let mut old = Viewer::Detached(Instant::now() - DETACHED_LIMIT);
    assert!(old.expired());
}
