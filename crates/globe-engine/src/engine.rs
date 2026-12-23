//! The owner of every thread, for the desktop and for other clients at once.
//!
//! A [`ThreadHandle`] keeps one [`Thread`] behind a lock. Nothing waits for an
//! agent, Git or the disk while it holds that lock: what the thread asks for is
//! carried out on the engine's own OS threads.
//!
//! Locks are taken in one order: a thread, then the lists. The model catalog is
//! read under a thread's lock and written under none.

use crate::{
    archive::{Archive, Created, Worker},
    history::Record,
    models::{Catalog, Model},
    thread::{Effect, Queue, State, Summary, Thread},
};
use async_channel::{Receiver, Sender};
use globe_core::{
    git::{Checked, Workspace},
    runtime::Update,
    session::{BlockId, RequestId},
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard},
    thread::{self, JoinHandle},
    time::Duration,
};
use uuid::Uuid;

/// How long an agent's reader rests after a batch, about the length of a frame.
const FRAME: Duration = Duration::from_millis(12);
/// The most updates applied at once.
const BATCH: usize = 2048;

/// A space, as the desktop shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Space {
    pub root: PathBuf,
    pub name: String,
    pub symbol: String,
    /// The two ends of its gradient, each as `0xrrggbb`.
    pub colors: (u32, u32),
    /// The model a new thread here starts with.
    pub model: Model,
}

impl Space {
    pub fn id(&self) -> String {
        space_id(&self.root)
    }
}

fn space_id(root: &Path) -> String {
    let bytes = root.as_os_str().as_encoded_bytes();
    Uuid::new_v5(&Uuid::NAMESPACE_URL, bytes).to_string()
}

/// What a list of threads shows about one, and where it belongs.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub id: String,
    pub space: String,
    pub summary: Summary<'static>,
    /// Last activity, in milliseconds since 1970. Zero when unknown.
    pub active_ms: u64,
}

/// What the desktop hears about without watching a thread.
pub enum Feed {
    /// What a list shows about this thread changed.
    Thread(String),
}

/// What the desktop has to do on screen about its own thread.
pub enum Notice {
    /// See [`Effect::Taken`].
    Taken { queued: bool },
    /// The agent has the prompt the desktop sent.
    Sent(String),
    /// The agent has the desktop's decline.
    Declined(String),
    /// The thread changed folder.
    Moved,
    /// The folder the desktop asked to open is checked.
    Ready(Checked),
}

/// How much the agent said since the desktop last asked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Heard {
    #[default]
    Nothing,
    /// Only the text of this block grew.
    Text(BlockId),
    More,
}

impl Heard {
    fn add(&mut self, streamed: Option<BlockId>) {
        *self = match (*self, streamed) {
            (Self::Nothing, Some(block)) => Self::Text(block),
            (Self::Text(before), Some(block)) if before == block => *self,
            _ => Self::More,
        };
    }
}

/// What happened to a thread since the desktop last took it. It stays small
/// however long the desktop takes.
#[derive(Default)]
pub struct News {
    /// A list, or what is on screen, may differ.
    pub changed: bool,
    pub notices: Vec<Notice>,
    pub heard: Heard,
}

impl News {
    pub fn is_empty(&self) -> bool {
        !self.changed && self.notices.is_empty() && self.heard == Heard::Nothing
    }
}

/// Who asked for a change.
#[derive(Clone, Copy, PartialEq)]
enum By {
    Desk,
    Engine,
}

enum Reply {
    Save(Receiver<Result<(), String>>),
    Record(Receiver<Result<(), String>>),
    Create(Receiver<Result<Created, String>>),
}

#[derive(Default)]
struct Lists {
    spaces: Vec<Space>,
    /// The projects whose saved threads are all here.
    loaded: HashSet<PathBuf>,
    threads: HashMap<String, Arc<Slot>>,
    /// What every thread last showed in a list. An empty new one is absent.
    listed: HashMap<String, Listed>,
    desk: Option<Sender<Feed>>,
}

struct Shared {
    archive: Option<Archive>,
    worker: Mutex<Option<Worker>>,
    catalog: RwLock<Catalog>,
    lists: Mutex<Lists>,
    /// Waits, in order, for what the archive answers.
    replies: Sender<(ThreadHandle, Reply)>,
    #[cfg(feature = "test-support")]
    gate: Mutex<Option<Receiver<()>>>,
}

/// Every thread and what they share. Cheap to clone and to send between threads.
#[derive(Clone)]
pub struct Engine(Arc<Shared>);

struct Inner {
    thread: Thread,
    news: News,
    wake: Sender<()>,
    woken: Receiver<()>,
    /// Reads the running agent.
    pump: Option<JoinHandle<()>>,
    /// Shut down: it takes nothing more.
    closed: bool,
}

struct Slot {
    id: String,
    inner: Mutex<Inner>,
}

/// One thread. Cheap to clone and to send between threads.
///
/// Reads are short. Don't call a handle from inside [`ThreadHandle::read`] or
/// [`ThreadHandle::desk`]: its lock is held there.
#[derive(Clone)]
pub struct ThreadHandle {
    engine: Engine,
    slot: Arc<Slot>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere must not take every thread with it.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Engine {
    pub fn new(worker: Option<Worker>) -> Self {
        let archive = worker.as_ref().map(|worker| worker.archive.clone());
        Self::start(worker, archive)
    }

    /// An engine over a worker that the test keeps.
    #[cfg(feature = "test-support")]
    pub fn with_archive(archive: Option<Archive>) -> Self {
        Self::start(None, archive)
    }

    fn start(worker: Option<Worker>, archive: Option<Archive>) -> Self {
        let (replies, waiting) = async_channel::unbounded::<(ThreadHandle, Reply)>();
        // It ends once the engine is gone, which closes the channel.
        thread::spawn(move || {
            while let Ok((handle, reply)) = waiting.recv_blocking() {
                handle.replied(reply);
            }
        });
        Self(Arc::new(Shared {
            archive,
            worker: Mutex::new(worker),
            catalog: RwLock::new(Catalog::loading()),
            lists: Mutex::default(),
            replies,
            #[cfg(feature = "test-support")]
            gate: Mutex::default(),
        }))
    }

    pub fn archive(&self) -> Option<Archive> {
        self.0.archive.clone()
    }

    fn catalog(&self) -> RwLockReadGuard<'_, Catalog> {
        let catalog = self.0.catalog.read();
        catalog.unwrap_or_else(PoisonError::into_inner)
    }

    /// The model lists the desktop read.
    pub fn set_models(&self, catalog: Catalog) {
        let held = self.0.catalog.write();
        *held.unwrap_or_else(PoisonError::into_inner) = catalog;
    }

    /// The desktop's spaces, in its order.
    pub fn set_spaces(&self, spaces: Vec<Space>) {
        let mut lists = lock(&self.0.lists);
        // One that comes back has its threads to load again.
        lists
            .loaded
            .retain(|root| spaces.iter().any(|space| space.root == *root));
        lists.spaces = spaces;
    }

    /// Every saved thread of this project has been adopted.
    pub fn loaded(&self, project: &Path) {
        lock(&self.0.lists).loaded.insert(project.to_owned());
    }

    /// Takes a thread in. One that is here already stays as it is, so that a
    /// record never has two writers.
    pub fn adopt(&self, record: Record, default_model: Model) -> ThreadHandle {
        let mut lists = lock(&self.0.lists);
        if let Some(slot) = lists.threads.get(&record.id) {
            return self.handle(slot.clone());
        }
        let id = record.id.clone();
        let (wake, woken) = async_channel::bounded(1);
        let thread = Thread::new(record, self.0.archive.clone(), default_model);
        let slot = Arc::new(Slot {
            id: id.clone(),
            inner: Mutex::new(Inner {
                thread,
                news: News::default(),
                wake,
                woken,
                pump: None,
                closed: false,
            }),
        });
        lists.threads.insert(id, slot.clone());
        drop(lists);
        let handle = self.handle(slot);
        handle.act(By::Desk, |_| ());
        handle
    }

    fn handle(&self, slot: Arc<Slot>) -> ThreadHandle {
        ThreadHandle {
            engine: self.clone(),
            slot,
        }
    }

    pub fn thread(&self, id: &str) -> Option<ThreadHandle> {
        let slot = lock(&self.0.lists).threads.get(id).cloned()?;
        Some(self.handle(slot))
    }

    /// What the desktop hears about threads it does not watch. Only the latest
    /// caller hears it.
    pub fn feed(&self) -> Receiver<Feed> {
        let (sender, receiver) = async_channel::unbounded();
        lock(&self.0.lists).desk = Some(sender);
        receiver
    }

    /// `tell` is false for what the desktop did itself and already knows.
    fn list(&self, id: &str, listed: Option<Listed>, tell: bool) {
        let mut lists = lock(&self.0.lists);
        match listed {
            Some(listed) if lists.listed.get(id) != Some(&listed) => {
                lists.listed.insert(id.into(), listed);
            }
            None if lists.listed.remove(id).is_some() => {}
            _ => return,
        }
        if let Some(desk) = &lists.desk
            && tell
        {
            let _ = desk.try_send(Feed::Thread(id.into()));
        }
    }

    fn wait_while_held(&self) {
        #[cfg(feature = "test-support")]
        {
            let gate = lock(&self.0.gate).clone();
            if let Some(gate) = gate {
                let _ = gate.recv_blocking();
            }
        }
    }

    /// Stops every agent, keeps all they said and waits for the last save.
    pub fn shutdown(&self) {
        let slots: Vec<_> = lock(&self.0.lists).threads.values().cloned().collect();
        for slot in slots {
            self.handle(slot).shutdown();
        }
        self.finish_saving();
    }

    /// Waits until every save asked for so far is on disk. Nothing saves after.
    pub fn finish_saving(&self) {
        let worker = lock(&self.0.worker).take();
        drop(worker);
    }

    /// Holds every worktree step until the returned sender is closed or
    /// dropped, so that a test can act while one is under way.
    #[cfg(feature = "test-support")]
    pub fn hold_worktree_steps(&self) -> Sender<()> {
        let (sender, receiver) = async_channel::bounded(1);
        *lock(&self.0.gate) = Some(receiver);
        sender
    }
}

/// Reads that the desktop asks for often. [`ThreadHandle::read`] gives the rest.
macro_rules! reads {
    ($($name:ident: $type:ty = |$thread:ident| $body:expr;)*) => {
        impl ThreadHandle {
            $(pub fn $name(&self) -> $type {
                self.read(|$thread| $body)
            })*
        }
    };
}

reads! {
    agent: Option<u64> = |t| t.agent();
    archived: bool = |t| t.archived();
    busy: bool = |t| t.busy();
    can_queue: bool = |t| t.can_queue();
    choice: Model = |t| t.choice().clone();
    error: Option<String> = |t| t.error().map(str::to_owned);
    preparing: Option<&'static str> = |t| t.preparing();
    queue: Queue = |t| t.queue().clone();
    record: Record = |t| t.record().clone();
    repository: bool = |t| t.repository();
    request_id: Option<RequestId> = |t| t.request_id();
    settled: bool = |t| t.settled();
    state: State = |t| t.state();
    stopping: bool = |t| t.stopping();
}

impl ThreadHandle {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        lock(&self.slot.inner)
    }

    pub fn id(&self) -> &str {
        &self.slot.id
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn read<T>(&self, look: impl FnOnce(&Thread) -> T) -> T {
        look(&self.lock().thread)
    }

    /// What the person at the computer does. Screen work comes back through
    /// [`ThreadHandle::take_news`], and the engine carries out the rest.
    pub fn desk<T>(&self, change: impl FnOnce(&mut Thread) -> T) -> T {
        self.act(By::Desk, |inner| change(&mut inner.thread))
    }

    /// [`ThreadHandle::desk`], unless the desktop has notices left to hear. Use
    /// it to send what is in the composer: the agent may have it already.
    pub fn desk_if_heard<T>(&self, change: impl FnOnce(&mut Thread) -> T) -> Option<T> {
        let mut inner = self.lock();
        if !inner.news.notices.is_empty() {
            return None;
        }
        let result = change(&mut inner.thread);
        self.carry_out(&mut inner, By::Desk);
        Some(result)
    }

    fn act<T>(&self, by: By, change: impl FnOnce(&mut Inner) -> T) -> T {
        let mut inner = self.lock();
        let result = change(&mut inner);
        self.carry_out(&mut inner, by);
        result
    }

    /// Does what the thread asks for, then tells whoever follows it. Nothing
    /// here waits.
    fn carry_out(&self, inner: &mut Inner, by: By) {
        for effect in inner.thread.take_effects() {
            let notice = match effect {
                Effect::Changed => {
                    inner.news.changed = true;
                    continue;
                }
                Effect::Taken { queued } => Notice::Taken { queued },
                Effect::Sent(text) => Notice::Sent(text),
                Effect::Declined(message) => Notice::Declined(message),
                Effect::Moved => Notice::Moved,
                Effect::Ready(cwd) => Notice::Ready(cwd),
                Effect::Agent(agent, updates) => {
                    let handle = self.clone();
                    inner.pump = Some(thread::spawn(move || handle.pump(agent, updates)));
                    continue;
                }
                Effect::Check(workspace) => {
                    let handle = self.clone();
                    thread::spawn(move || handle.check(workspace));
                    continue;
                }
                Effect::Create(reply) => {
                    self.wait_for(Reply::Create(reply));
                    continue;
                }
                Effect::Save(reply) => {
                    self.wait_for(Reply::Save(reply));
                    continue;
                }
                Effect::Record(reply) => {
                    self.wait_for(Reply::Record(reply));
                    continue;
                }
            };
            inner.news.notices.push(notice);
        }
        if !inner.news.is_empty() {
            let _ = inner.wake.try_send(());
        }
        if inner.closed {
            return;
        }
        let thread = &inner.thread;
        let listed = (!thread.vacant()).then(|| Listed {
            id: self.slot.id.clone(),
            space: space_id(&thread.record().project),
            summary: thread.summary().into_owned(),
            active_ms: thread.record().updated_ms,
        });
        self.engine.list(&self.slot.id, listed, by != By::Desk);
    }

    fn wait_for(&self, reply: Reply) {
        let _ = self.engine.0.replies.try_send((self.clone(), reply));
    }

    fn replied(&self, reply: Reply) {
        fn stopped<T>(_: async_channel::RecvError) -> Result<T, String> {
            Err("Globe storage stopped.".into())
        }
        match reply {
            Reply::Save(reply) => {
                let saved = reply.recv_blocking().unwrap_or_else(stopped);
                self.act(By::Engine, |inner| inner.thread.saved(saved.is_ok()));
            }
            Reply::Record(reply) => {
                let saved = reply.recv_blocking().unwrap_or_else(stopped);
                self.act(By::Engine, |inner| {
                    inner.thread.recorded(&self.engine.catalog(), saved)
                });
            }
            Reply::Create(reply) => {
                self.engine.wait_while_held();
                let created = reply.recv_blocking().unwrap_or_else(stopped);
                self.act(By::Engine, |inner| inner.thread.created(created));
            }
        }
    }

    fn check(&self, workspace: Workspace) {
        self.engine.wait_while_held();
        let result = workspace.check();
        self.act(By::Engine, |inner| {
            inner.thread.checked(&self.engine.catalog(), result)
        });
    }

    /// Reads the agent a frame's worth at a time, while the thread still runs it.
    fn pump(&self, agent: u64, updates: Receiver<Update>) {
        while let Ok(first) = updates.recv_blocking() {
            let rest = std::iter::from_fn(|| updates.try_recv().ok());
            let batch = std::iter::once(first).chain(rest).take(BATCH);
            if !self.receive(agent, batch) {
                break;
            }
            if !self.lock().closed {
                thread::sleep(FRAME);
            }
        }
    }

    /// Applies what an agent said. Returns whether the thread still runs it.
    fn receive(&self, agent: u64, updates: impl Iterator<Item = Update>) -> bool {
        self.act(By::Engine, |inner| {
            if inner.thread.agent() != Some(agent) {
                return false;
            }
            let streamed = inner.thread.receive(&self.engine.catalog(), updates);
            inner.news.heard.add(streamed);
            true
        })
    }

    /// Applies updates as the running agent's would be.
    #[cfg(feature = "test-support")]
    pub fn feed(&self, updates: impl IntoIterator<Item = Update>) {
        self.act(By::Engine, |inner| {
            let streamed = inner.thread.receive(&self.engine.catalog(), updates);
            inner.news.heard.add(streamed);
        });
    }

    pub fn take_news(&self) -> News {
        std::mem::take(&mut self.lock().news)
    }

    /// For an operation that needs no window. Its notices stay for
    /// [`ThreadHandle::take_news`].
    pub fn take_changed(&self) -> bool {
        std::mem::take(&mut self.lock().news.changed)
    }

    /// Fires when there is news. It never fills up.
    pub fn wake(&self) -> Receiver<()> {
        self.lock().woken.clone()
    }

    /// Stops the agent and keeps everything it said.
    pub fn shutdown(&self) {
        let (runtime, pump) = {
            let mut inner = self.lock();
            inner.closed = true;
            // Nothing new may start while the last words arrive.
            inner.thread.set_held(true);
            (inner.thread.halt(), inner.pump.take())
        };
        // Joins the writer. What it said is still in the channel, which the
        // reader empties in order before it ends.
        drop(runtime);
        if let Some(pump) = pump {
            let _ = pump.join();
        }
        self.lock().thread.shutdown();
    }

    /// Shuts the thread down and takes it off every list.
    pub fn close(&self) {
        self.shutdown();
        lock(&self.engine.0.lists).threads.remove(&self.slot.id);
        self.engine.list(&self.slot.id, None, false);
    }

    /// Runs this program in place of the installed CLI.
    #[cfg(feature = "test-support")]
    pub fn use_program(&self, program: PathBuf) {
        self.lock().thread.use_program(program);
    }
}

// Every client sends these between its OS threads.
const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<Engine>();
    shared::<ThreadHandle>();
};
