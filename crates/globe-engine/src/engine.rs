//! The owner of every thread, for the desktop and for other clients at once.
//!
//! A [`ThreadHandle`] keeps one [`Thread`] behind a lock. Nothing waits for an
//! agent, Git or the disk while it holds that lock: what the thread asks for is
//! carried out on the engine's own OS threads.
//!
//! Locks are taken in one order: a thread, or else the lists, then the outcomes
//! of remote changes. The model catalog is read under a thread's lock and written
//! under none. A thread's lock is never taken under the lists. The [`Outfit`] is
//! asked under a thread's lock, so whatever it locks comes last: nobody may take
//! a thread's lock, or wait for anything, while holding that.

mod far;
mod link;
mod remote;
mod serve;
mod watch;
mod window;

pub use far::{Carrier, Computer, Far, Look};
pub use globe_client::{Auth, Reach, Why};
pub use link::LinkError;
pub use remote::{Accepted, Answer, Organize, Pending, Rejection, Settings, Verdict, changes};
pub use serve::{Left, command, end};
pub use watch::{Cursor, ListChange, ListWatch, Push, Start, Status, ThreadWatch, Waiting};
pub use window::{Greeted, greet};

use crate::{
    accounts::Provider,
    archive::{Archive, Saving, Worker},
    history::{Record, millis},
    models::{Catalog, Model},
    saved_file,
    store::Unopened,
    thread::{Acted, Action, Done, Effect, Message, Outfit, Queue, State, Summary, Thread},
};
use async_channel::{Receiver, Sender};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::{
    git::{self, Checked, Stop, Target, Workspace},
    login_shell,
    runtime::Update,
    session::{self, BlockId, Event, Picture, RequestId},
    usage::Limits,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    io::{ErrorKind, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, RwLockReadGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};
use uuid::Uuid;

/// A thread that tries the same thing as another one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Try {
    pub id: String,
    pub title: String,
    /// See [`Summary::outside`].
    pub outside: usize,
}

/// How long an agent's reader rests after a batch, about the length of a frame.
const FRAME: Duration = Duration::from_millis(12);
/// How often a thread that goes on later looks at the clock.
const WAIT_LOOK: Duration = Duration::from_secs(20);
/// How long after a save that failed Globe tries again by itself.
const SAVE_AGAIN: Duration = match cfg!(feature = "test-support") {
    true => Duration::from_millis(200),
    false => Duration::from_secs(30),
};
/// The most updates applied at once.
const BATCH: usize = 2048;

/// A space, as the desktop shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    /// The link to the engine is gone. See [`Engine::connect`].
    Lost,
    /// Something from the process that holds the engine.
    Host(serde_json::Value),
    /// About another computer. See [`Engine::far`].
    Far(Far),
    /// An agent said how much of the user's plan with this provider is used. It
    /// can leave out the limits that did not change.
    Limits(Provider, Limits),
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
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

    /// Adds what a linked engine heard.
    fn merge(&mut self, heard: Self) {
        match heard {
            Self::Nothing => {}
            Self::Text(block) => self.add(Some(block)),
            Self::More => self.add(None),
        }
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
    /// How many turns were put in front of the others, which moves those.
    pub earlier: usize,
    /// Prompts that never went and that no composer has. The draft of the
    /// thread has them too, so a chat that opens takes its news first.
    pub returned: Vec<String>,
}

impl News {
    pub fn is_empty(&self) -> bool {
        !self.changed
            && self.notices.is_empty()
            && self.heard == Heard::Nothing
            && self.earlier == 0
            && self.returned.is_empty()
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

type Asks = dyn Fn(serde_json::Value) + Send + Sync;
type Commands = dyn Fn(
        serde_json::Value,
        &std::os::unix::net::UnixStream,
        &mut dyn FnMut(serde_json::Value) -> bool,
    ) + Send
    + Sync;

struct Shared {
    /// New for each engine, so that an old cursor cannot name new events.
    run: String,
    outcomes: Mutex<remote::Outcomes>,
    jobs: changes::Jobs,
    remote_prompts: Mutex<()>,
    #[cfg(feature = "test-support")]
    program: Mutex<Option<PathBuf>>,
    archive: Option<Archive>,
    worker: Mutex<Option<Worker>>,
    catalog: RwLock<Catalog>,
    /// Somebody read the catalog since [`Engine::models_read`].
    models_read: AtomicBool,
    lists: Mutex<Lists>,
    /// Waits, in order, for what the archive answers.
    replies: Sender<(ThreadHandle, Reply)>,
    #[cfg(feature = "test-support")]
    gate: Mutex<Option<Receiver<()>>>,
    /// What carries out a window's asks of this process.
    asks: Mutex<Option<Arc<Asks>>>,
    commands: Mutex<Option<Arc<Commands>>>,
    /// What the agents get. A window's engine starts none and has none.
    outfit: OnceLock<Arc<dyn Outfit>>,
    /// The last run of this engine ended without quitting, and no window has
    /// heard of it yet.
    crashed: AtomicBool,
    /// The window this engine serves.
    served: Mutex<Option<Arc<serve::Port>>>,
    /// Present in a window's engine, whose threads are copies.
    linked: Option<window::Linked>,
    /// Present when the threads are copies of another computer's.
    far: Option<far::Port>,
    #[cfg(feature = "test-support")]
    peer: Mutex<Option<window::test_pair::Peer>>,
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
    /// What the window this engine serves was told, if it holds this thread.
    link: Option<Box<serve::Told>>,
    /// The prompts that window was told have gone out, once its link is over.
    sent: Vec<(u64, Message)>,
    /// [`ThreadHandle::save_until_it_works`] runs.
    saves_again: bool,
    /// Kept by a copy.
    mirror: window::Mirror,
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
    /// Held while something writes to the thread's store of kept files.
    keeping: Mutex<()>,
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
        #[cfg(feature = "test-support")]
        if window::test_pair::wanted() {
            return window::test_pair::open(worker, archive);
        }
        Self::start(worker, archive, None, None)
    }

    /// An engine over a worker that the test keeps.
    #[cfg(feature = "test-support")]
    pub fn with_archive(archive: Option<Archive>) -> Self {
        if window::test_pair::wanted() {
            return window::test_pair::open(None, archive);
        }
        Self::start(None, archive, None, None)
    }

    fn start(
        worker: Option<Worker>,
        archive: Option<Archive>,
        linked: Option<window::Linked>,
        far: Option<far::Port>,
    ) -> Self {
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
            jobs: changes::Jobs::default(),
            remote_prompts: Mutex::default(),
            #[cfg(feature = "test-support")]
            program: Mutex::default(),
            archive,
            crashed: AtomicBool::new(worker.as_ref().is_some_and(|worker| worker.crashed)),
            worker: Mutex::new(worker),
            catalog: RwLock::new(Catalog::loading()),
            models_read: AtomicBool::new(false),
            lists: Mutex::default(),
            replies,
            #[cfg(feature = "test-support")]
            gate: Mutex::default(),
            asks: Mutex::default(),
            commands: Mutex::default(),
            outfit: OnceLock::new(),
            served: Mutex::default(),
            linked,
            far,
            #[cfg(feature = "test-support")]
            peer: Mutex::default(),
        }))
    }

    /// Gives every agent its role, its tools and the project memory from now on.
    /// Call it once, before any thread is taken in.
    pub fn set_outfit(&self, outfit: Arc<dyn Outfit>) {
        let _ = self.0.outfit.set(outfit);
    }

    /// Whether the threads are copies, which another engine owns.
    fn copies(&self) -> bool {
        self.0.linked.is_some() || self.0.far.is_some()
    }

    pub fn archive(&self) -> Option<Archive> {
        self.0.archive.clone()
    }

    fn catalog(&self) -> RwLockReadGuard<'_, Catalog> {
        let catalog = self.0.catalog.read();
        catalog.unwrap_or_else(PoisonError::into_inner)
    }

    /// The model lists the desktop read. Another computer has its own.
    pub fn set_models(&self, catalog: Catalog) {
        if self.0.far.is_none() {
            self.put_models(catalog);
        }
    }

    fn put_models(&self, catalog: Catalog) {
        self.tell_engine(|| link::Up::Models(catalog.clone()));
        let own = catalog.own();
        {
            let held = self.0.catalog.write();
            *held.unwrap_or_else(PoisonError::into_inner) = catalog;
        }
        let now = self.models();
        // The settings of a watched thread can read differently now, and lists come
        // after an install.
        for slot in self.slots() {
            let handle = self.handle(slot);
            let mut inner = handle.lock();
            // What waits was written for the user's setup too, and each row has to say
            // whether it still goes out.
            let waits = inner.thread.may_go_on();
            if waits {
                inner.thread.stay_if_changed(&now);
            }
            // Also what an idle agent was given and may no longer have.
            if inner.thread.retire_setup(own) | inner.thread.look_for_provider() | waits {
                handle.carry_out(&mut inner, By::Engine);
            } else {
                handle.publish(&mut inner);
            }
        }
    }

    pub fn models(&self) -> Catalog {
        self.0.models_read.store(true, Ordering::Relaxed);
        self.catalog().clone()
    }

    /// Whether a client was told the models since the last call. A host with no
    /// window reads them again when they are old.
    pub fn models_read(&self) -> bool {
        self.0.models_read.swap(false, Ordering::Relaxed)
    }

    fn slots(&self) -> Vec<Arc<Slot>> {
        lock(&self.0.lists).threads.values().cloned().collect()
    }

    /// Holds remote submissions while the server checks and removes a project.
    pub fn with_project_threads<T>(
        &self,
        root: &Path,
        change: impl FnOnce(Vec<ThreadHandle>) -> T,
    ) -> T {
        let _prompts = lock(&self.0.remote_prompts);
        let project = space_id(root);
        let threads = self
            .slots()
            .into_iter()
            .filter(|slot| slot.space == project)
            .map(|slot| self.handle(slot))
            .collect();
        change(threads)
    }

    /// The desktop's spaces, in its order. Another computer has its own.
    pub fn set_spaces(&self, spaces: Vec<Space>) {
        if self.0.far.is_none() {
            login_shell::set_projects(spaces.iter().map(|space| space.root.clone()).collect());
            self.put_spaces(spaces);
        }
    }

    fn put_spaces(&self, spaces: Vec<Space>) {
        self.tell_engine(|| link::Up::Spaces(spaces.clone()));
        // Another computer can have a thousand of them.
        let roots: HashSet<&Path> = spaces.iter().map(|space| &*space.root).collect();
        let mut lists = lock(&self.0.lists);
        // One that comes back has its threads to load again.
        lists.loaded.retain(|root| roots.contains(&**root));
        let old = std::mem::replace(&mut lists.spaces, spaces.clone());
        for gone in &old {
            if !roots.contains(&*gone.root) {
                lists.push(ListChange::SpaceRemoved(gone.id()));
            }
        }
        let old: HashMap<&Path, &Space> = old.iter().map(|space| (&*space.root, space)).collect();
        for space in &spaces {
            if old.get(&*space.root) != Some(&space) {
                lists.push(ListChange::Space(space.clone()));
            }
        }
    }

    /// The spaces, as last set.
    pub fn spaces(&self) -> Vec<Space> {
        lock(&self.0.lists).spaces.clone()
    }

    /// Every saved thread of this project has been adopted.
    pub fn loaded(&self, project: &Path) {
        lock(&self.0.lists).loaded.insert(project.to_owned());
        self.tell_engine(|| link::Up::Loaded(project.to_owned()));
    }

    /// Reads a project's saved threads and takes them in. A process with no
    /// window to read them for it calls this for each space it knows. Returns how
    /// many files couldn't be read. They stay where they are.
    pub fn load(&self, project: &Path, default_model: Model) -> Result<usize, String> {
        let Some(archive) = &self.0.archive else {
            return Ok(0);
        };
        // The window lists them too, and says which files it couldn't read.
        let listing = archive.load(project.to_owned(), None).recv_blocking();
        let listing = listing.map_err(|_| "Globe storage stopped.".to_owned())??;
        for record in listing.records {
            self.adopt(record, default_model.clone());
        }
        self.loaded(project);
        Ok(listing.unreadable)
    }

    /// Takes a thread in. One that is here already stays as it is, so that a
    /// record never has two writers.
    pub fn adopt(&self, record: Record, default_model: Model) -> ThreadHandle {
        if self.0.far.is_some() {
            return self.adopt_far(record, default_model);
        }
        let mut lists = lock(&self.0.lists);
        if let Some(slot) = lists.threads.get(&record.id) {
            return self.handle(slot.clone());
        }
        let slot = self.insert(&mut lists, record, default_model);
        drop(lists);
        let handle = self.handle(slot);
        handle.act(By::Desk, |_| ());
        handle.hold_copy();
        handle
    }

    fn insert(&self, lists: &mut Lists, record: Record, default_model: Model) -> Arc<Slot> {
        lock(&self.0.outcomes).remember(&record);
        let id = record.id.clone();
        let space = space_id(&record.project);
        // Also in a copy of a thread that another client started, since a copy
        // tells the engine what the window knows.
        let known = lists.spaces.iter().find(|s| s.root == record.project);
        let instructions = known.and_then(|space| space.instructions);
        let (wake, woken) = async_channel::bounded(1);
        // The engine that owns a thread is the only writer of its file.
        let archive = self.0.archive.as_ref().map(|archive| match self.0.linked {
            Some(_) => archive.read_only(),
            None => archive.clone(),
        });
        let mut thread = Thread::new(record, archive, default_model);
        thread.set_instructions(instructions);
        if let Some(outfit) = self.0.outfit.get() {
            thread.set_outfit(outfit.clone());
        }
        if self.0.far.is_some() {
            thread.make_far(None);
        }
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
                link: None,
                sent: Vec::new(),
                saves_again: false,
                mirror: window::Mirror::default(),
                openers: Vec::new(),
                #[cfg(feature = "test-support")]
                trip: false,
            }),
            keeping: Mutex::default(),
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

    /// The threads of a project whose work isn't in it yet, the one used last first,
    /// each with how many files. A new thread starts without them. Several tries at the
    /// same thing count once, and those of this thread don't: it is one of them.
    pub fn left_outside(&self, project: &Path, id: &str) -> Vec<(String, usize)> {
        let space = space_id(project);
        let family = |thread: &Thread| thread.record().family().to_owned();
        let own = self.thread(id).map(|thread| thread.read(family));
        let slots = self.slots().into_iter();
        let mut outside: Vec<_> = slots
            .filter(|slot| slot.space == space && slot.id != id)
            .filter_map(|slot| {
                self.handle(slot).read(|thread| {
                    let summary = thread.summary();
                    let waits = summary.outside > 0 && summary.open();
                    waits.then(|| {
                        let (used, files) = (summary.used_ms, summary.outside);
                        (used, summary.title.into_owned(), files, family(thread))
                    })
                })
            })
            .collect();
        outside.sort_by_key(|(used, ..)| std::cmp::Reverse(*used));
        let mut seen: HashSet<String> = own.into_iter().collect();
        outside.retain(|(.., family)| seen.insert(family.clone()));
        let named = outside
            .into_iter()
            .map(|(_, title, files, _)| (title, files));
        named.collect()
    }

    /// The other open threads that were begun from this one or from the same one as
    /// this, and that nobody works in now.
    pub fn other_tries(&self, id: &str) -> Vec<Try> {
        let family = |thread: &Thread| thread.record().family().to_owned();
        let Some(own) = self.thread(id).map(|thread| thread.read(family)) else {
            return Vec::new();
        };
        let slots = self.slots().into_iter().filter(|slot| slot.id != id);
        let tries = slots.filter_map(|slot| {
            let id = slot.id.clone();
            self.handle(slot).read(|thread| {
                let same = family(thread) == own && thread.open() && thread.can_settle();
                same.then(|| Try {
                    id,
                    title: thread.record().heading().into_owned(),
                    outside: thread.outside(),
                })
            })
        });
        tries.collect()
    }

    /// How many other threads have finished work that their project lacks.
    pub fn others_to_review(&self, id: &str) -> usize {
        let others = self.slots().into_iter().filter(|slot| slot.id != id);
        let waits = |slot| {
            self.handle(slot)
                .read(|thread| thread.summary().to_review())
        };
        others.filter(|slot| waits(slot.clone())).count()
    }

    /// Counts again what the threads of a project have that it lacks, if their base
    /// branch moved since the last time. A merge or a revert outside of Globe tells
    /// nobody. Slow, so not on the owner's thread.
    fn count_outside(&self, project: &Path) {
        let space = space_id(project);
        let slots = self.slots().into_iter().filter(|slot| slot.space == space);
        let mut tips = HashMap::<Option<String>, Option<String>>::new();
        for handle in slots.map(|slot| self.handle(slot)) {
            let waits = |thread: &Thread| {
                let begun = !thread.record().bare() && thread.open() && !thread.busy();
                let target = thread.target().filter(|_| begun)?;
                Some((target, thread.counted_at().map(str::to_owned)))
            };
            let Some((target, counted)) = handle.read(waits) else {
                continue;
            };
            let tip = tips.entry(target.tree.base.clone());
            let tip = tip.or_insert_with(|| git::base_tip(&target).ok());
            if tip.is_some() && *tip != counted {
                handle.count(&target);
            }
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

    fn tell_desk(&self, told: Feed) {
        if let Feed::Created(handle) = &told {
            self.offer(handle);
        }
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

    /// The threads with a turn that hasn't ended, one on its way, or something
    /// that runs in the background.
    pub fn working(&self) -> usize {
        let slots = self.slots();
        let at_work = |slot: &&Arc<Slot>| lock(&slot.inner).thread.at_work();
        slots.iter().filter(at_work).count()
    }

    /// Whether a turn under way can still end by itself. One that waits for the
    /// user can't, and what runs in the background may go on for ever.
    pub fn progressing(&self) -> bool {
        self.slots().iter().any(|slot| {
            let thread = &lock(&slot.inner).thread;
            let waits = thread.record().session.status() == session::Status::WaitingOnUser;
            thread.busy() && (!waits || thread.pending().is_some())
        })
    }

    /// Whether a thread goes on by itself at some time, which this process has to
    /// be there for.
    ///
    /// Returns the first of these times, in milliseconds since 1970.
    pub fn goes_on_ms(&self) -> Option<u64> {
        let slots = self.slots();
        let times = slots
            .iter()
            .filter_map(|slot| lock(&slot.inner).thread.goes_on_ms());
        times.min()
    }

    /// Whether the newest of a thread is only in the memory of this process, because it
    /// couldn't be written.
    pub fn holds_unwritten(&self) -> bool {
        let failed = |slot: &Arc<Slot>| lock(&slot.inner).thread.save_error().is_some();
        self.slots().iter().any(failed)
    }

    /// Whether a window is linked to this engine.
    pub fn has_window(&self) -> bool {
        lock(&self.0.served).as_ref().is_some_and(|w| !w.ended())
    }

    /// Takes no new prompt and starts no queued one, so that the running turns
    /// are the last. The engine is to be shut down after them.
    pub fn drain(&self) {
        if self.0.far.is_some() {
            return;
        }
        lock(&self.0.lists).closed = true;
        for slot in self.slots() {
            self.handle(slot)
                .act(By::Engine, |inner| inner.thread.retire());
        }
    }

    /// Stops every agent, keeps all they said and waits for the last save. A
    /// window's engine only ends its link: the agents go on. So do those on
    /// another computer.
    pub fn shutdown(&self) {
        lock(&self.0.lists).closed = true;
        if self.0.far.is_some() {
            return self.end_driver();
        }
        if self.0.linked.is_some() {
            self.unlink();
            #[cfg(feature = "test-support")]
            self.stop_peer();
            self.hush();
            return;
        }
        for slot in self.slots() {
            self.handle(slot).shutdown();
        }
        // A window hears how its threads ended, then that the engine is gone.
        let window = lock(&self.0.served).take();
        if let Some(window) = window {
            window.drain();
            window.close();
        }
        lock(&self.0.lists).watchers.clear();
        self.finish_saving();
        self.hush();
    }

    /// Says nothing more to the window. A thread of the engine can still be at work, such
    /// as one that counts files, and GPUI ends the process if a task of a window that is
    /// gone is woken from another thread.
    fn hush(&self) {
        let desk = lock(&self.0.lists).desk.take();
        if let Some(desk) = desk {
            desk.close();
        }
        for slot in self.slots() {
            lock(&slot.inner).wake.close();
        }
    }

    /// Waits until every save asked for so far is on disk. Nothing saves after.
    pub fn finish_saving(&self) {
        // A test's two engines share a worker, which the other one holds. Wait
        // for it rather than end it.
        #[cfg(feature = "test-support")]
        if self.peer().is_some() {
            self.sync();
            if let Some(archive) = self.archive() {
                let _ = archive.load("/none".into(), None).recv_blocking();
            }
            return;
        }
        let worker = lock(&self.0.worker).take();
        drop(worker);
    }

    /// Runs this program in place of the installed CLI, in every thread taken
    /// in from now on.
    #[cfg(feature = "test-support")]
    pub fn use_program(&self, program: PathBuf) {
        if let Some(peer) = self.peer() {
            self.sync();
            peer.use_program(program.clone());
        }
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
        if let Some(peer) = self.peer() {
            return peer.hold_steps();
        }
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
        if let Some(port) = &self.engine.0.far {
            return self.ask_far(port, action, false).unwrap_or(Ok(Done::No));
        }
        if self.engine.0.linked.is_some() {
            // With no notices to wait for, an answer always comes.
            return self.ask_engine(action, false).unwrap_or(Ok(Done::No));
        }
        self.act(By::Desk, |inner| {
            inner.thread.perform(&self.engine.catalog(), action)
        })
    }

    /// Saves the file of a picture for this thread's prompts. A window's engine
    /// hands it to the one that keeps the thread. Slow, so never call it on the
    /// UI thread. An error is for the user.
    pub fn save_picture(&self, file: &str, data: Vec<u8>) -> Result<(), String> {
        if self.engine.0.linked.is_some() {
            return self.send_picture(file, data);
        }
        let folder = self.read(Thread::pictures_folder);
        let folder = folder.ok_or("Globe can’t save files here.")?;
        let picture = Picture {
            file: file.to_owned(),
            width: 0,
            height: 0,
        };
        let path = picture.path(&folder).ok_or("That is no name for a file.")?;
        let save = || {
            let new = saved_file::prepare(&folder, |file| file.write_all(&data))?;
            new.as_file().sync_all()?;
            new.persist(path)?;
            Ok(())
        };
        save().map_err(|error: std::io::Error| error.to_string())
    }

    /// Saves a long text that the user pasted as a file that the agent can read, and
    /// returns its place. A window does this itself, because nothing else is ever
    /// written there. Slow, so never call it on the UI thread. An error is for the user.
    pub fn save_pasted(&self, text: &str) -> Result<PathBuf, String> {
        let folder = self.read(Thread::pasted_folder);
        let folder = folder.ok_or("Globe can’t save files here.")?;
        let save = || {
            let mut new = saved_file::prepare(&folder, |file| file.write_all(text.as_bytes()))?;
            for number in 1.. {
                let path = folder.join(format!("pasted-{number}.txt"));
                match new.persist_noclobber(&path) {
                    Ok(_) => return Ok(path),
                    Err(taken) if taken.error.kind() == ErrorKind::AlreadyExists => {
                        new = taken.file;
                    }
                    Err(other) => return Err(other.error),
                }
            }
            Err(ErrorKind::AlreadyExists.into())
        };
        save().map_err(|error| error.to_string())
    }

    /// [`ThreadHandle::desk`], unless the desktop has notices left to hear. Use
    /// it to send what is in the composer: the agent may have it already.
    pub fn desk_if_heard(&self, action: Action) -> Option<Acted> {
        if let Some(port) = &self.engine.0.far {
            return self.ask_far(port, action, true);
        }
        if self.engine.0.linked.is_some() {
            return self.ask_engine(action, true);
        }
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
        if let Some(peer) = self.peer_thread() {
            let result = peer.desk_with(change);
            self.engine.sync();
            return result;
        }
        self.act(By::Desk, |inner| {
            if let Some(told) = &mut inner.link {
                told.edited = true;
            }
            change(&mut inner.thread)
        })
    }

    /// The thread a test's copy was made from.
    #[cfg(feature = "test-support")]
    fn peer_thread(&self) -> Option<ThreadHandle> {
        let peer = self.engine.peer()?;
        self.engine.sync();
        peer.thread(self.id())
    }

    /// Blocks until the archive has finished every save asked for so far.
    #[cfg(feature = "test-support")]
    pub fn drain_saves(&self) {
        self.engine.sync();
        self.read(Thread::drain_saves);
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
        let copy = self.engine.copies();
        for effect in inner.thread.take_effects() {
            if copy && !matches!(effect, Effect::Changed) {
                continue;
            }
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
                Effect::Check(workspace, keep) => {
                    let handle = self.clone();
                    thread::spawn(move || handle.check(workspace, keep));
                    continue;
                }
                Effect::Keep(target, stores, turn, stop) => {
                    let handle = self.clone();
                    thread::spawn(move || {
                        let kept = handle.keep(&target, &stores, false, &stop);
                        handle.act(By::Engine, |inner| inner.thread.kept_after(turn, kept));
                    });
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
                Effect::Wait(at) => {
                    let handle = self.clone();
                    thread::spawn(move || handle.wait_until(at));
                    continue;
                }
                Effect::Look(workspace) => {
                    let handle = self.clone();
                    thread::spawn(move || {
                        // Whatever is wrong with the folder is said when it is used.
                        if let Ok(place) = workspace.check() {
                            handle.act(By::Engine, |inner| inner.thread.looked(&place));
                        }
                        if let Workspace::Worktree(target) = &workspace {
                            handle.count(target);
                        }
                    });
                    continue;
                }
                Effect::Count(project) => {
                    let engine = self.engine.clone();
                    thread::spawn(move || engine.count_outside(&project));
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
                Effect::Limits(provider, limits) => {
                    self.engine
                        .tell_linked(|| link::Down::Limits(provider, limits.clone()));
                    self.engine.tell_desk(Feed::Limits(provider, limits));
                    continue;
                }
            };
            inner.news.notices.push(notice);
        }
        if inner.thread.save_error().is_some() && !(copy || inner.closed || inner.saves_again) {
            inner.saves_again = true;
            let handle = self.clone();
            thread::spawn(move || handle.save_until_it_works());
        }
        if !inner.thread.busy() {
            inner.theirs = None;
        }
        // A queued prompt makes no other news.
        inner.news.changed |= by == By::Client;
        self.publish(inner);
        self.tell_window(inner);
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

    /// Has the thread go on at this time, unless it was told another one since.
    fn wait_until(&self, at_ms: u64) {
        loop {
            let left = at_ms.saturating_sub(millis(SystemTime::now()));
            if left == 0 {
                break;
            }
            // A clock that only counts stands still while the computer sleeps.
            thread::sleep(WAIT_LOOK.min(Duration::from_millis(left)));
            let inner = self.lock();
            // Taken back, or another wait has its own time.
            if inner.closed || inner.thread.goes_on_ms() != Some(at_ms) {
                return;
            }
        }
        let _ = self.opened().recv_blocking();
        self.act(By::Engine, |inner| {
            let now = millis(SystemTime::now());
            inner.thread.time_is_up(&self.engine.catalog(), now);
        });
    }

    /// A disk that was full may have room again, and nobody has to be there to press
    /// **Retry**.
    fn save_until_it_works(&self) {
        loop {
            thread::sleep(SAVE_AGAIN);
            let mut inner = self.lock();
            if inner.closed || inner.thread.save_error().is_none() {
                inner.saves_again = false;
                return;
            }
            drop(inner);
            self.act(By::Engine, |inner| inner.thread.save_if_dirty());
        }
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
                self.act(By::Engine, |inner| inner.thread.saved(saved));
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

    /// Counts what the thread's copy has and the project doesn't.
    fn count(&self, target: &Target) {
        // Asked first, so that a merge in between is counted the next time.
        let base = git::base_tip(target).ok();
        let work = git::changes(target);
        let missing = work.as_ref().map(|work| git::outside(target, work));
        // Somebody can have deleted the folder while Git read it.
        if !target.root.exists() {
            let committed = git::outside_on_branch(target).unwrap_or_default();
            let kept = self.read(Thread::last_kept);
            let back = kept.is_some_and(|kept| kept.can_come_back(target));
            self.act(By::Engine, |inner| {
                // What wasn't committed can come back too, and only the last count knows
                // how much of it the project has.
                let known = back.then(|| inner.thread.last_count().unwrap_or(1));
                let files = committed.max(known.unwrap_or_default());
                inner.thread.note_outside(files, base);
            });
            return;
        }
        let (Ok(work), Ok(missing)) = (&work, missing) else {
            return;
        };
        let head = self.read(Thread::pull_head);
        let beyond = head.map(|head| (!git::all_in(target, work, &head), head));
        self.act(By::Engine, |inner| {
            if let Ok(missing) = missing {
                inner.thread.note_outside(missing.files, base);
            }
            if let Some((beyond, head)) = beyond {
                inner.thread.note_beyond(&head, beyond);
            }
        });
    }

    fn keep(
        &self,
        target: &Target,
        stores: &Path,
        before: bool,
        stop: &Stop,
    ) -> Result<git::Kept, String> {
        let alone = self.slot.keeping.lock();
        let _alone = alone.unwrap_or_else(PoisonError::into_inner);
        git::keep(target, stores, &self.slot.id, before, stop)
    }

    fn check(&self, workspace: Workspace, keep: Option<(PathBuf, Stop)>) {
        self.engine.wait_while_held();
        // The agent may be in a folder that only the user's shell knows.
        login_shell::wait();
        let kept = match (&workspace, keep) {
            // A prompt goes out also if this fails.
            (Workspace::Worktree(target), Some((stores, stop))) => {
                Some(self.keep(target, &stores, true, &stop))
            }
            _ => None,
        };
        let result = workspace.check();
        self.act(By::Engine, |inner| {
            inner.thread.checked(&self.engine.catalog(), result, kept)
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
        if let Some(peer) = self.peer_thread() {
            peer.feed(updates);
            self.engine.sync();
            return;
        }
        self.act(By::Engine, |inner| {
            let streamed = inner.thread.receive(&self.engine.catalog(), updates);
            inner.news.heard.add(streamed);
        });
    }

    fn client<T>(&self, change: impl FnOnce(&mut Inner, &Catalog) -> T) -> T {
        self.act(By::Client, |inner| change(inner, &self.engine.catalog()))
    }

    /// The agent wrote this version of the project memory itself, so it needs no
    /// message about it.
    pub fn knows_memory(&self, version: String) {
        self.act(By::Engine, |inner| inner.thread.knows_memory(version));
    }

    /// Saves the thread as it is now, for a caller that goes on only once that is
    /// on the disk. Nothing without an archive.
    pub fn store(&self) -> Option<Saving> {
        self.lock().thread.store()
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

    /// Stops the agent and keeps everything it said. A copy has neither.
    pub fn shutdown(&self) {
        if self.engine.copies() {
            return;
        }
        let (runtime, pump) = {
            let mut inner = self.lock();
            inner.closed = true;
            // Nothing new may start while the last words arrive, whatever a window
            // asks for.
            inner.thread.retire();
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
        if self.engine.0.far.is_some() {
            return self.close_far();
        }
        if self.engine.0.linked.is_some() {
            return self.close_copy();
        }
        self.shutdown();
        lock(&self.engine.0.lists).threads.remove(&self.slot.id);
        self.engine.list(&self.slot.id, None, false);
    }

    /// Runs this program in place of the installed CLI.
    #[cfg(feature = "test-support")]
    pub fn use_program(&self, program: PathBuf) {
        if let Some(peer) = self.peer_thread() {
            peer.use_program(program.clone());
        }
        self.lock().thread.use_program(program);
    }
}

// Every client sends these between its OS threads.
const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<Engine>();
    shared::<ThreadHandle>();
};
