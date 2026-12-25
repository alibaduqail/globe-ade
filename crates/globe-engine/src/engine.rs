//! The owner of every thread, for the desktop and for other clients at once.
//!
//! A [`ThreadHandle`] keeps one [`Thread`] behind a lock. Nothing waits for an
//! agent, Git or the disk while it holds that lock: what the thread asks for is
//! carried out on the engine's own OS threads.
//!
//! Locks are taken in one order: a thread, or else the lists, then the outcomes
//! of remote changes. The model catalog is read under a thread's lock and written
//! under none. A thread's lock is never taken under the lists.

mod remote;
mod watch;

pub use remote::{Accepted, Answer, Pending, Rejection, Settings, Verdict};
pub use watch::{Cursor, ListChange, ListWatch, Push, Start, Status, ThreadWatch};

use crate::{
    archive::{Archive, Worker},
    history::Record,
    models::{Catalog, Model},
    store::Unopened,
    thread::{Acted, Action, Effect, Message, Queue, State, Summary, Thread},
};
use async_channel::{Receiver, Sender};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::{
    git::{Checked, Workspace},
    login_shell,
    runtime::Update,
    session::{BlockId, Event, RequestId},
};
use std::{
    collections::{HashMap, HashSet},
    panic::{AssertUnwindSafe, catch_unwind},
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
    /// Whether agents here get the project's own instructions, if the user has said.
    pub instructions: Option<bool>,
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
    /// Another client started this thread.
    Created(ThreadHandle),
}

/// What the desktop has to do on screen about its own thread.
pub enum Notice {
    /// See [`Effect::Taken`].
    Taken { queued: bool },
    /// The agent has the prompt the desktop sent.
    Sent(Message),
    /// The agent has the desktop's decline.
    Declined(String),
    /// The transcript is here now, or the thread has an error that says why not.
    Opened,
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
    /// Another client.
    Client,
}

enum Reply {
    Save(Receiver<Result<(), String>>),
    Record(Receiver<Result<(), String>>),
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
    watchers: Vec<Sender<ListChange>>,
    /// Shutting down: no client starts a thread now.
    closed: bool,
}

impl Lists {
    /// A watcher with no room left is dropped, which ends its watch.
    fn push(&mut self, change: ListChange) {
        self.watchers
            .retain(|watcher| watcher.try_send(change.clone()).is_ok());
    }
}

struct Shared {
    /// New for each engine, so that an old cursor cannot name new events.
    run: String,
    outcomes: Mutex<remote::Outcomes>,
    #[cfg(feature = "test-support")]
    program: Mutex<Option<PathBuf>>,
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
    /// What another client sent, until the agent has it. The desktop is not
    /// told of it, so that its composer keeps the same words.
    theirs: Option<String>,
    watched: Option<watch::Watched>,
    /// Who waits for the transcript.
    openers: Vec<Sender<()>>,
    #[cfg(feature = "test-support")]
    trip: bool,
}

struct Slot {
    id: String,
    /// The space it is in, which never changes.
    space: String,
    inner: Mutex<Inner>,
}

/// One thread. Cheap to clone and to send between threads.
///
/// Reads are short. Don't call a handle from inside [`ThreadHandle::read`]: its
/// lock is held there.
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
            run: Uuid::new_v4().to_string(),
            outcomes: Mutex::default(),
            #[cfg(feature = "test-support")]
            program: Mutex::default(),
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
        {
            let held = self.0.catalog.write();
            *held.unwrap_or_else(PoisonError::into_inner) = catalog;
        }
        // The settings of a watched thread can read differently now, and lists come
        // after an install.
        for slot in self.slots() {
            let handle = self.handle(slot);
            let mut inner = handle.lock();
            if inner.thread.look_for_provider() {
                handle.carry_out(&mut inner, By::Engine);
            } else {
                handle.publish(&mut inner);
            }
        }
    }

    pub fn models(&self) -> Catalog {
        self.catalog().clone()
    }

    fn slots(&self) -> Vec<Arc<Slot>> {
        lock(&self.0.lists).threads.values().cloned().collect()
    }

    /// The desktop's spaces, in its order.
    pub fn set_spaces(&self, spaces: Vec<Space>) {
        login_shell::set_projects(spaces.iter().map(|space| space.root.clone()).collect());
        let mut lists = lock(&self.0.lists);
        // One that comes back has its threads to load again.
        lists
            .loaded
            .retain(|root| spaces.iter().any(|space| space.root == *root));
        let old = std::mem::replace(&mut lists.spaces, spaces.clone());
        for gone in &old {
            if !spaces.iter().any(|space| space.root == gone.root) {
                lists.push(ListChange::SpaceRemoved(gone.id()));
            }
        }
        for space in spaces {
            if !old.contains(&space) {
                lists.push(ListChange::Space(space));
            }
        }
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
        let slot = self.insert(&mut lists, record, default_model);
        drop(lists);
        let handle = self.handle(slot);
        handle.act(By::Desk, |_| ());
        handle
    }

    fn insert(&self, lists: &mut Lists, record: Record, default_model: Model) -> Arc<Slot> {
        lock(&self.0.outcomes).remember(&record);
        let id = record.id.clone();
        let space = space_id(&record.project);
        let (wake, woken) = async_channel::bounded(1);
        let thread = Thread::new(record, self.0.archive.clone(), default_model);
        #[cfg(feature = "test-support")]
        let thread = self.with_program(thread);
        let slot = Arc::new(Slot {
            id: id.clone(),
            space,
            inner: Mutex::new(Inner {
                thread,
                news: News::default(),
                wake,
                woken,
                pump: None,
                closed: false,
                theirs: None,
                watched: None,
                openers: Vec::new(),
                #[cfg(feature = "test-support")]
                trip: false,
            }),
        });
        lists.threads.insert(id, slot.clone());
        slot
    }

    fn handle(&self, slot: Arc<Slot>) -> ThreadHandle {
        ThreadHandle {
            engine: self.clone(),
            slot,
        }
    }

    /// The title of another thread whose agent works in the project's own folder
    /// now, where two of them write over each other's files.
    pub fn also_working_in(&self, project: &Path, id: &str) -> Option<String> {
        let space = space_id(project);
        let slots: Vec<_> = lock(&self.0.lists)
            .threads
            .values()
            .filter(|slot| slot.space == space && slot.id != id)
            .cloned()
            .collect();
        slots.into_iter().find_map(|slot| {
            self.handle(slot).read(|thread| {
                let here = thread.at_work() && thread.record().worktree().is_none();
                here.then(|| thread.record().heading().into_owned())
            })
        })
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

    fn tell_desk(&self, told: Feed) {
        if let Some(desk) = &lock(&self.0.lists).desk {
            let _ = desk.try_send(told);
        }
    }

    /// `tell` is false for what the desktop did itself and already knows.
    fn list(&self, id: &str, listed: Option<Listed>, tell: bool) {
        let mut lists = lock(&self.0.lists);
        let change = match listed {
            Some(listed) if lists.listed.get(id) != Some(&listed) => {
                lists.listed.insert(id.into(), listed.clone());
                ListChange::Thread(listed)
            }
            None if lists.listed.remove(id).is_some() => ListChange::ThreadRemoved(id.into()),
            _ => return,
        };
        lists.push(change);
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
        lock(&self.0.lists).closed = true;
        for slot in self.slots() {
            self.handle(slot).shutdown();
        }
        lock(&self.0.lists).watchers.clear();
        self.finish_saving();
    }

    /// Waits until every save asked for so far is on disk. Nothing saves after.
    pub fn finish_saving(&self) {
        let worker = lock(&self.0.worker).take();
        drop(worker);
    }

    /// Runs this program in place of the installed CLI, in every thread taken
    /// in from now on.
    #[cfg(feature = "test-support")]
    pub fn use_program(&self, program: PathBuf) {
        *lock(&self.0.program) = Some(program);
    }

    #[cfg(feature = "test-support")]
    fn with_program(&self, mut thread: Thread) -> Thread {
        if let Some(program) = lock(&self.0.program).clone() {
            thread.use_program(program);
        }
        thread
    }

    /// Holds every worktree step, and the save before a remote prompt, until the
    /// returned sender is closed or dropped, so that a test can act meanwhile.
    #[cfg(feature = "test-support")]
    pub fn hold_steps(&self) -> Sender<()> {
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
    opened_here: bool = |t| t.record().opened();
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
    pub fn desk(&self, action: Action) -> Acted {
        self.act(By::Desk, |inner| {
            inner.thread.perform(&self.engine.catalog(), action)
        })
    }

    /// [`ThreadHandle::desk`], unless the desktop has notices left to hear. Use
    /// it to send what is in the composer: the agent may have it already.
    pub fn desk_if_heard(&self, action: Action) -> Option<Acted> {
        let mut inner = self.lock();
        if !inner.news.notices.is_empty() {
            return None;
        }
        let result = inner.thread.perform(&self.engine.catalog(), action);
        self.carry_out(&mut inner, By::Desk);
        Some(result)
    }

    /// Changes the thread by hand, as [`ThreadHandle::desk`] does with an
    /// [`Action`].
    #[cfg(feature = "test-support")]
    pub fn desk_with<T>(&self, change: impl FnOnce(&mut Thread) -> T) -> T {
        self.act(By::Desk, |inner| change(&mut inner.thread))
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
        if let Some((change, result)) = inner.thread.settle_delivery() {
            let verdict = remote::verdict(&self.slot.id, result);
            self.engine.resolve(&change, verdict);
        }
        for effect in inner.thread.take_effects() {
            let notice = match effect {
                Effect::Changed => {
                    inner.news.changed = true;
                    continue;
                }
                // The desktop's composer had no part in another client's change.
                Effect::Taken { .. } if by == By::Client => continue,
                Effect::Taken { queued } => Notice::Taken { queued },
                Effect::Sent(Message { text, .. }) | Effect::Declined(text)
                    if inner.theirs.take_if(|theirs| *theirs == text).is_some() =>
                {
                    continue;
                }
                Effect::Sent(message) => Notice::Sent(message),
                Effect::Declined(message) => Notice::Declined(message),
                Effect::Opened => {
                    inner.openers.clear();
                    Notice::Opened
                }
                Effect::Open(archive, transcript) => {
                    let handle = self.clone();
                    thread::spawn(move || handle.open(&archive, transcript));
                    continue;
                }
                Effect::Moved => Notice::Moved,
                Effect::Ready(cwd) => Notice::Ready(cwd),
                Effect::Agent(agent, updates) => {
                    let handle = self.clone();
                    inner.pump = Some(thread::spawn(move || handle.follow(agent, updates)));
                    continue;
                }
                Effect::Check(workspace) => {
                    let handle = self.clone();
                    thread::spawn(move || handle.check(workspace));
                    continue;
                }
                Effect::Create(make) => {
                    let handle = self.clone();
                    thread::spawn(move || {
                        let made = make();
                        handle.engine.wait_while_held();
                        handle.act(By::Engine, |inner| inner.thread.created(made));
                    });
                    continue;
                }
                Effect::Look(workspace) => {
                    let handle = self.clone();
                    thread::spawn(move || {
                        // Whatever is wrong with the folder is said when it is used.
                        if let Ok(place) = workspace.check() {
                            handle.act(By::Engine, |inner| inner.thread.looked(&place));
                        }
                    });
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
        if !inner.thread.busy() {
            inner.theirs = None;
        }
        // A queued prompt makes no other news.
        inner.news.changed |= by == By::Client;
        self.publish(inner);
        if !inner.news.is_empty() {
            let _ = inner.wake.try_send(());
        }
        if inner.closed {
            return;
        }
        let thread = &inner.thread;
        let listed = (!thread.vacant()).then(|| Listed {
            id: self.slot.id.clone(),
            space: self.slot.space.clone(),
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
                self.engine.wait_while_held();
                let saved = reply.recv_blocking().unwrap_or_else(stopped);
                self.act(By::Engine, |inner| {
                    inner.thread.recorded(&self.engine.catalog(), saved)
                });
            }
        }
    }

    fn open(&self, archive: &Archive, transcript: Unopened) {
        let opened = catch_unwind(AssertUnwindSafe(|| archive.open(transcript)));
        let opened = opened.unwrap_or_else(|_| Err("Couldn’t read this conversation.".into()));
        let mut inner = self.lock();
        // Nobody is left to tell.
        if !inner.closed {
            inner.thread.opened(&self.engine.catalog(), opened);
            self.carry_out(&mut inner, By::Engine);
        }
    }

    /// Reads the transcript if need be. The channel closes once that is done,
    /// or at once when the transcript is here.
    pub fn opened(&self) -> Receiver<()> {
        let (waiting, opened) = async_channel::bounded(1);
        self.act(By::Client, |inner| {
            if !inner.thread.record().opened() && !inner.closed {
                inner.thread.open_transcript();
                inner.openers.push(waiting);
            }
        });
        opened
    }

    fn check(&self, workspace: Workspace) {
        self.engine.wait_while_held();
        // The agent may be in a folder that only the user's shell knows.
        login_shell::wait();
        let result = workspace.check();
        self.act(By::Engine, |inner| {
            inner.thread.checked(&self.engine.catalog(), result)
        });
    }

    /// [`ThreadHandle::pump`], which ends the reply if it panics. Nobody else
    /// reads the agent, so the thread would wait for it until Globe restarts.
    fn follow(&self, agent: u64, updates: Receiver<Update>) {
        if catch_unwind(AssertUnwindSafe(|| self.pump(agent, updates))).is_err() {
            let error = "Globe lost track of the agent, so the reply was cut off.";
            let end = Event::ProcessExited { code: None };
            self.receive(
                agent,
                [Update::Error(error.into()), Update::Event(end)].into_iter(),
            );
        }
    }

    /// Reads the agent a frame's worth at a time, while the thread still runs it.
    fn pump(&self, agent: u64, updates: Receiver<Update>) {
        while let Some(first) = self.next(&updates) {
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

    /// Waits for the agent. When it goes quiet with text unsaved, saves that first.
    fn next(&self, updates: &Receiver<Update>) -> Option<Update> {
        let due = self.lock().thread.save_due();
        if let Some(due) = due {
            let timer = async {
                Timer::at(due).await;
                None
            };
            if let Some(update) = block_on(async { Some(updates.recv().await) }.or(timer)) {
                return update.ok();
            }
            self.act(By::Engine, |inner| inner.thread.save_if_dirty());
        }
        updates.recv_blocking().ok()
    }

    /// Applies what an agent said. Returns whether the thread still runs it.
    fn receive(&self, agent: u64, updates: impl Iterator<Item = Update>) -> bool {
        self.act(By::Engine, |inner| {
            if inner.thread.agent() != Some(agent) {
                return false;
            }
            #[cfg(feature = "test-support")]
            assert!(!std::mem::take(&mut inner.trip), "a test asked for this");
            let streamed = inner.thread.receive(&self.engine.catalog(), updates);
            inner.news.heard.add(streamed);
            true
        })
    }

    /// Makes the agent's reader panic at the next thing the agent says.
    #[cfg(feature = "test-support")]
    pub fn trip_reader(&self) {
        self.lock().trip = true;
    }

    /// Applies updates as the running agent's would be.
    #[cfg(feature = "test-support")]
    pub fn feed(&self, updates: impl IntoIterator<Item = Update>) {
        self.act(By::Engine, |inner| {
            let streamed = inner.thread.receive(&self.engine.catalog(), updates);
            inner.news.heard.add(streamed);
        });
    }

    fn client<T>(&self, change: impl FnOnce(&mut Inner, &Catalog) -> T) -> T {
        self.act(By::Client, |inner| change(inner, &self.engine.catalog()))
    }

    pub fn take_news(&self) -> News {
        std::mem::take(&mut self.lock().news)
    }

    /// Whether [`Notice::Moved`] waits in the news.
    pub fn moved_unheard(&self) -> bool {
        let notices = &self.lock().news.notices;
        notices.iter().any(|notice| matches!(notice, Notice::Moved))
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
        self.act(By::Engine, |inner| inner.thread.shutdown());
        let mut inner = self.lock();
        inner.watched = None;
        inner.openers.clear();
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
