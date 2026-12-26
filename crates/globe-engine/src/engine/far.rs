//! An engine whose threads are copies of threads on another computer. One OS
//! thread of its own talks to that computer and fills the copies. The window
//! reads them like any thread, and never waits for the network.
//!
//! `docs/other-computers.md` says who owns what.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod changes;
mod turns;
mod unsent;

use super::{By, Engine, Feed, News, Notice, Space, ThreadHandle, lock};
use crate::{
    history::Record,
    models::{Catalog, Model},
    thread::{
        Acted, Action, Refusal, Thread,
        far::{self, Asks, Line, Wish},
    },
};
use async_channel::{Receiver, Sender};
use changes::Reader;
use futures_lite::future;
use globe_client::{Auth, Client, Out, Outcome, Reach, Told};
use globe_core::{
    runtime::Permissions,
    session::{BlockId, RequestId, Session},
};
use globe_protocol::{
    self as protocol, DeviceId, DeviceKey, ErrorCode, HostId, MessageId, Op, SpaceId, ThreadId,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Instant,
};
use turns::Names;
use unsent::{Kept, Sent, Unsent};
use uuid::Uuid;

/// Carries text messages to another computer and back. When either channel
/// closes, the connection is over. One that has no room left counts as over.
pub struct Carrier {
    pub outgoing: Sender<String>,
    pub incoming: Receiver<String>,
    /// Signals from a sealed carrier that a piece arrived.
    pub activity: Option<Receiver<()>>,
}

/// Another computer, for [`Engine::far`].
pub struct Computer {
    /// Its name here. It never changes, because the ids of the copies are made
    /// from it.
    pub id: String,
    /// What the user calls it.
    pub name: String,
    pub auth: Auth,
    /// Opens a connection. It returns at once, and connects meanwhile.
    pub dial: Box<dyn FnMut() -> Carrier + Send>,
    /// Where unsent text is kept. No other engine may use it.
    pub folder: PathBuf,
}

/// What a window hears about another computer.
pub enum Far {
    /// See [`Engine::reach`].
    Reach,
    /// Any space or thread may differ. Read [`Engine::watch_threads`] again.
    List,
    /// This thread is no longer there.
    Gone(String),
    /// See [`Engine::models`].
    Models,
    /// Save these. The next [`Computer::auth`] is made of them.
    Paired {
        host: HostId,
        device: DeviceId,
        key: DeviceKey,
    },
}

/// What an engine keeps of its driver.
pub(super) struct Port {
    name: String,
    asks: Sender<Ask>,
    reach: Mutex<Reach>,
    /// The computer lets others organize its threads, as far as is known.
    organize: AtomicBool,
    /// It shows what their agents changed.
    changes: AtomicBool,
    /// The spaces there are, by the project of their copies.
    spaces: Mutex<HashMap<PathBuf, SpaceId>>,
    driver: Mutex<Option<JoinHandle<()>>>,
}

/// What the window asks of the driver. Copies go by their id.
enum Ask {
    Wish(String, Wish),
    Look(String, bool),
    Earlier(String),
    Read(String, Reader),
    Retry,
    End,
}

/// Somebody looks at a thread, for as long as this exists. A copy of a thread
/// on another computer is only kept up to date meanwhile.
#[must_use]
pub struct Look(ThreadHandle);

impl Drop for Look {
    fn drop(&mut self) {
        self.0.looks(false);
    }
}

/// Text of the other computer is never part of an id or a path here.
fn made_id(computer: &str, kind: &str, id: &str) -> Uuid {
    let computer = Uuid::new_v5(&Uuid::NAMESPACE_OID, computer.as_bytes());
    let kind = Uuid::new_v5(&computer, kind.as_bytes());
    Uuid::new_v5(&kind, id.as_bytes())
}

/// Stands for a space's folder, which this computer doesn't have. No system can
/// open or make anything below `/dev/null`.
fn project(computer: &str, space: &SpaceId) -> PathBuf {
    let id = made_id(computer, "space", space.as_str());
    PathBuf::from("/dev/null").join(id.to_string())
}

/// The draft with `text` below it, unless it has that paragraph already.
fn joined(draft: &str, text: &str) -> String {
    let whole = |text: &str| format!("\n\n{}\n\n", text.trim());
    match (draft.trim(), text.trim()) {
        ("", _) => text.into(),
        (_, "") => draft.into(),
        _ if whole(draft).contains(&whole(text)) => draft.into(),
        _ => format!("{draft}\n\n{text}"),
    }
}

impl Engine {
    /// An engine for another computer. Its threads are copies: they start no
    /// agent, save nothing and have no folder. It connects by itself, and again
    /// whenever the connection ends.
    ///
    /// Call [`Engine::feed`] before the lists are read, so that nothing is
    /// missed in between.
    pub fn far(computer: Computer) -> Self {
        let (asks, asked) = async_channel::unbounded();
        let engine = Self::start(
            None,
            None,
            None,
            Some(Port {
                name: computer.name.clone(),
                asks,
                reach: Mutex::new(Reach::Off),
                organize: AtomicBool::new(false),
                changes: AtomicBool::new(false),
                spaces: Mutex::default(),
                driver: Mutex::default(),
            }),
        );
        let driven = engine.clone();
        let driver = thread::spawn(move || Driver::new(driven, computer).run(&asked));
        if let Some(port) = &engine.0.far {
            *lock(&port.driver) = Some(driver);
        }
        engine
    }

    /// Whether the other computer can be reached. `None` for an engine whose
    /// threads are on this one.
    pub fn reach(&self) -> Option<Reach> {
        Some(lock(&self.0.far.as_ref()?.reach).clone())
    }

    /// Connects now, also after a refusal. Call it when the network comes back,
    /// when this computer wakes and when the user asks.
    pub fn retry(&self) {
        self.ask_driver(Ask::Retry);
    }

    fn ask_driver(&self, ask: Ask) {
        if let Some(port) = &self.0.far {
            let _ = port.asks.try_send(ask);
        }
    }

    /// Ends the connection, once unsent text is saved. Waits for the disk and
    /// never for the network.
    pub(super) fn end_driver(&self) {
        self.ask_driver(Ask::End);
        let driver = self.0.far.as_ref();
        let driver = driver.and_then(|port| lock(&port.driver).take());
        if let Some(driver) = driver {
            let _ = driver.join();
        }
        lock(&self.0.lists).watchers.clear();
    }

    /// A new thread for the other computer, which only this window has until
    /// its first prompt is there. Of the record, only what the user chose
    /// counts.
    pub(super) fn adopt_far(&self, record: Record, default_model: Model) -> ThreadHandle {
        if let Some(held) = self.thread(&record.id) {
            return held;
        }
        let mut new = Record::new(record.project.clone());
        if record.valid_id() {
            new.id.clone_from(&record.id);
        }
        new.draft = record.draft;
        new.model = record.model.filter(|model| model.validate().is_ok());
        new.effort = record.effort;
        new.permissions = record.permissions;
        self.take_in(new, default_model, By::Desk, |_| ())
    }

    fn take_in(
        &self,
        record: Record,
        default_model: Model,
        by: By,
        change: impl FnOnce(&mut Thread),
    ) -> ThreadHandle {
        let slot = {
            let mut lists = lock(&self.0.lists);
            self.insert(&mut lists, record, default_model)
        };
        let handle = self.handle(slot);
        handle.act(by, |inner| change(&mut inner.thread));
        handle
    }
}

impl ThreadHandle {
    /// Says that somebody looks at this thread. Hold what it returns for as long
    /// as the thread is on screen.
    pub fn look(&self) -> Look {
        self.looks(true);
        Look(self.clone())
    }

    fn looks(&self, on: bool) {
        let mut inner = self.lock();
        let Some(far) = inner.thread.far_mut() else {
            return;
        };
        let before = far.looks;
        far.looks = match on {
            true => before.saturating_add(1),
            false => before.saturating_sub(1),
        };
        if (before == 0) != (far.looks == 0) {
            // Asked under the lock, so that two looks can't cross.
            self.engine.ask_driver(Ask::Look(self.id().into(), on));
        }
    }

    /// Asks for the turns before the first one, if there are any that aren't
    /// here. They come as news, in front of the others. Returns whether to wait
    /// for them.
    pub fn load_earlier(&self) -> bool {
        let more = self.read(|thread| thread.earlier() && thread.current());
        if more {
            self.engine.ask_driver(Ask::Earlier(self.id().into()));
        }
        more
    }

    /// Whether this thread can do this kind of thing at all. One on another
    /// computer lacks what the Globe there doesn't offer, so hide its buttons.
    /// Ask again after [`Far::Reach`], as that Globe may be another version.
    pub fn allows(&self, action: &Action) -> bool {
        let Some(port) = &self.engine.0.far else {
            return true;
        };
        let organize = port.organize.load(Ordering::Relaxed);
        !action.elsewhere(self.read(Thread::exists_elsewhere), organize)
    }

    /// Takes an action on a copy, and asks the computer for the rest of it.
    pub(super) fn ask_far(&self, port: &Port, action: Action, if_heard: bool) -> Option<Acted> {
        let mut inner = self.lock();
        if if_heard && !inner.news.notices.is_empty() {
            return None;
        }
        if inner.closed {
            return Some(Err(Refusal::Elsewhere));
        }
        let line = Line {
            connected: *lock(&port.reach) == Reach::Connected,
            organize: port.organize.load(Ordering::Relaxed),
            space: lock(&port.spaces)
                .get(&inner.thread.record().project)
                .cloned(),
            name: &port.name,
        };
        let mut wishes = Vec::new();
        let acted = inner
            .thread
            .perform_far(&self.engine.catalog(), action, &line, &mut wishes);
        for wish in wishes {
            let _ = port.asks.try_send(Ask::Wish(self.id().into(), wish));
        }
        self.carry_out(&mut inner, By::Desk);
        Some(acted)
    }

    /// Takes a thread that only this window has off every list. What the other
    /// computer has stays, because it says which threads there are.
    pub(super) fn close_far(&self) {
        {
            let mut inner = self.lock();
            if inner.thread.far().is_some_and(|far| far.there.is_some()) {
                return;
            }
            inner.closed = true;
        }
        lock(&self.engine.0.lists).threads.remove(self.id());
        self.engine.list(self.id(), None, false);
    }
}

/// What the driver knows about one copy.
struct Copy {
    there: Option<ThreadId>,
    space: SpaceId,
    names: Names,
    /// What the list last said, for a copy that takes over from this one.
    listed: Option<protocol::Thread>,
}

/// A change whose result is not known yet.
enum Awaited {
    Prompt {
        copy: String,
        text: String,
        /// No composer has the text, so it comes back if the prompt didn't go.
        lost: bool,
        /// The window has heard that it is there.
        told: bool,
        /// What the thread says since nobody can tell whether it went.
        unsure: Option<String>,
    },
    Stop(String),
    Answer {
        copy: String,
        request: RequestId,
        declined: Option<String>,
    },
    Read,
    /// The copy.
    Organize(String),
    Take {
        copy: String,
        text: String,
    },
}

struct Driver {
    engine: Engine,
    computer: Computer,
    client: Client,
    carrier: Option<Carrier>,
    copies: HashMap<String, Copy>,
    /// The copy of each thread there.
    by_name: HashMap<ThreadId, String>,
    /// Each space ever seen, by the project of its copies.
    spaces: HashMap<PathBuf, SpaceId>,
    /// What a new thread of each runs with.
    models: HashMap<PathBuf, Model>,
    awaited: HashMap<MessageId, Awaited>,
    reading: HashMap<MessageId, Reader>,
    /// The new threads whose first prompt is on its way.
    starting: HashSet<String>,
    /// Threads that may be one of those.
    unclear: HashMap<ThreadId, protocol::Thread>,
    unsent: Unsent,
}

enum Event {
    Asked(Ask),
    Heard(String),
    Activity,
    /// The connection is over.
    Over,
    Due,
}

/// What comes next. The window goes first, and what the computer sends last, so
/// that no flood of messages keeps the others waiting.
async fn next(asked: &Receiver<Ask>, carrier: Option<&Carrier>, due: Option<Instant>) -> Event {
    let ask = async {
        asked
            .recv()
            .await
            .map_or(Event::Asked(Ask::End), Event::Asked)
    };
    let due = async {
        match due {
            Some(due) => drop(async_io::Timer::at(due).await),
            None => future::pending().await,
        }
        Event::Due
    };
    let heard = async {
        match carrier {
            Some(carrier) => carrier
                .incoming
                .recv()
                .await
                .map_or(Event::Over, Event::Heard),
            None => future::pending().await,
        }
    };
    let activity = async {
        if let Some(activity) = carrier.and_then(|carrier| carrier.activity.as_ref())
            && activity.recv().await.is_ok()
        {
            return Event::Activity;
        }
        future::pending().await
    };
    future::or(ask, future::or(activity, future::or(due, heard))).await
}

impl Driver {
    fn new(engine: Engine, computer: Computer) -> Self {
        let unsent = Unsent::load(&computer.folder);
        Self {
            engine,
            client: Client::new(computer.auth.clone()),
            computer,
            carrier: None,
            copies: HashMap::new(),
            by_name: HashMap::new(),
            spaces: HashMap::new(),
            models: HashMap::new(),
            awaited: HashMap::new(),
            reading: HashMap::new(),
            starting: HashSet::new(),
            unclear: HashMap::new(),
            unsent,
        }
    }

    fn run(mut self, asked: &Receiver<Ask>) {
        self.recall();
        self.client.retry(Instant::now());
        loop {
            self.follow_client();
            let due = self.client.deadline();
            let event = future::block_on(next(asked, self.carrier.as_ref(), due));
            let now = Instant::now();
            match event {
                Event::Asked(Ask::End) => break,
                Event::Asked(ask) => self.asked(ask),
                Event::Heard(text) => self.client.received(now, &text),
                Event::Activity => self.client.heard(now),
                Event::Over => {
                    self.carrier = None;
                    self.client.closed(now);
                }
                Event::Due => self.client.tick(now),
            }
        }
        self.keep_dirty();
        self.client.stop();
        self.follow_client();
    }

    /// Does what the client wants, until it wants nothing more.
    fn follow_client(&mut self) {
        while let Some(out) = self.client.take() {
            match out {
                Out::Open => self.carrier = Some((self.computer.dial)()),
                Out::Close => self.carrier = None,
                Out::Send(text) => {
                    let gone = match &self.carrier {
                        Some(carrier) => carrier.outgoing.try_send(text).is_err(),
                        None => false,
                    };
                    if gone {
                        self.carrier = None;
                        self.client.closed(Instant::now());
                    }
                }
                Out::Told(told) => self.told(told),
            }
        }
    }

    // What an earlier start left.

    fn recall(&mut self) {
        for (id, kept) in std::mem::take(&mut self.unsent.threads) {
            // A thread that was started here had another id then.
            let id = match &kept.there {
                Some(there) => made_id(&self.computer.id, "thread", there.as_str()).to_string(),
                None => id,
            };
            match self.unsent.threads.get_mut(&id) {
                Some(held) => {
                    held.draft = joined(&held.draft, &kept.draft);
                    held.sent.extend(kept.sent.iter().cloned());
                }
                None => drop(self.unsent.threads.insert(id.clone(), kept.clone())),
            }
            let space = kept.space.clone();
            let project = project(&self.computer.id, &space);
            self.spaces.insert(project.clone(), space.clone());
            for sent in kept.sent {
                if kept.there.is_none() {
                    self.starting.insert(id.clone());
                }
                let (copy, text) = (id.clone(), sent.text);
                let awaited = match sent.taken {
                    true => Awaited::Take { copy, text },
                    false => Awaited::Prompt {
                        copy,
                        text,
                        lost: true,
                        told: false,
                        unsure: None,
                    },
                };
                self.awaited.insert(sent.id.clone(), awaited);
                self.client
                    .remember(sent.id, kept.there.clone(), sent.queued);
            }
            // One that exists there is taken in once the list has it.
            if kept.there.is_some() {
                continue;
            }
            let mut record = Record::new(project);
            record.id.clone_from(&id);
            record.draft = kept.draft;
            record.model = kept.model.filter(|model| model.validate().is_ok());
            record.effort = kept.effort;
            record.permissions = kept.permissions;
            self.engine
                .take_in(record, Model::default(), By::Engine, |_| ());
            self.copy(&id, space, None);
        }
        self.tell(Far::List);
    }

    // What the window asks.

    fn asked(&mut self, ask: Ask) {
        match ask {
            Ask::Wish(copy, wish) => self.wish(copy, wish),
            Ask::Look(copy, on) => {
                let there = self.copies.get(&copy).and_then(|copy| copy.there.clone());
                // A new thread is watched once it is there.
                let Some(there) = there else { return };
                if on {
                    self.client.watch(there);
                } else {
                    self.client.unwatch(&there);
                    self.act(&copy, |thread| thread.stale_far());
                }
            }
            Ask::Earlier(copy) => {
                let there = self.copies.get(&copy).and_then(|copy| copy.there.as_ref());
                if let Some(there) = there {
                    self.client.load_earlier(there);
                }
            }
            Ask::Read(copy, reader) => self.read(&copy, reader),
            Ask::Retry => self.client.retry(Instant::now()),
            Ask::End => {}
        }
    }

    fn wish(&mut self, copy: String, wish: Wish) {
        let Wish::Send {
            id,
            op,
            asks,
            instead_of,
        } = wish
        else {
            return self.keep(&copy);
        };
        if let Some(old) = instead_of {
            self.client.give_up(&old);
            self.awaited.remove(&old);
            self.unsent.settle(&old);
        }
        let awaited = match asks {
            Asks::Prompt(text) => {
                if let Op::StartThread { space, .. } = &*op {
                    self.copy(&copy, space.clone(), None);
                    self.starting.insert(copy.clone());
                }
                // Nothing goes out before it is written down, so that a later
                // start can ask what became of it.
                if let Err(why) = self.write_down(&copy, &id, &text, false) {
                    self.unsent.settle(&id);
                    self.starting.remove(&copy);
                    let why = format!("{why} Nothing was sent.");
                    return self.act(&copy, |thread| thread.unsent_far(&id, why));
                }
                Awaited::Prompt {
                    copy,
                    text,
                    lost: false,
                    told: false,
                    unsure: None,
                }
            }
            Asks::Stop => Awaited::Stop(copy),
            Asks::Answer { request, declined } => Awaited::Answer {
                copy,
                request,
                declined,
            },
            Asks::Read => Awaited::Read,
            Asks::Organize => Awaited::Organize(copy),
            Asks::Take(text) => {
                // Once it is out of the queue there, only this side has the text.
                if let Err(why) = self.write_down(&copy, &id, &text, true) {
                    self.unsent.settle(&id);
                    let why = format!("{why} The message stays in the queue.");
                    return self.act(&copy, |thread| thread.report(why));
                }
                Awaited::Take { copy, text }
            }
        };
        self.awaited.insert(id.clone(), awaited);
        self.client.change(id, *op);
    }

    // Unsent text.

    /// The entry of a copy in the file. Nothing for one whose space was never
    /// seen, which can't have sent anything.
    fn kept(&mut self, copy: &str) -> Option<&mut Kept> {
        let known = self.copies.get(copy);
        let (there, space) = match known {
            Some(known) => (known.there.clone(), known.space.clone()),
            None => {
                let handle = self.engine.thread(copy)?;
                let project = handle.read(|thread| thread.record().project.clone());
                (None, self.spaces.get(&project)?.clone())
            }
        };
        let kept = self.unsent.threads.entry(copy.into());
        let kept = kept.or_insert_with(|| Kept {
            there: None,
            space,
            draft: String::new(),
            model: None,
            effort: None,
            permissions: Permissions::default(),
            sent: Vec::new(),
        });
        kept.there = there;
        Some(kept)
    }

    /// Writes down what a thread's composer has.
    fn keep(&mut self, copy: &str) {
        self.note(copy);
        if let Err(why) = self.unsent.save() {
            self.act(copy, |thread| thread.report(why));
        }
    }

    /// Takes the unsent text of a thread over, for the next save.
    fn note(&mut self, copy: &str) {
        let Some(handle) = self.engine.thread(copy) else {
            return;
        };
        let (draft, model, effort, permissions) = handle.read(|thread| {
            let record = thread.record();
            (
                record.draft.clone(),
                record.model.clone(),
                record.effort.clone(),
                record.permissions,
            )
        });
        if let Some(kept) = self.kept(copy) {
            kept.draft = draft;
            // The computer keeps the settings of the threads it has.
            if kept.there.is_none() {
                kept.model = model;
                kept.effort = effort;
                kept.permissions = permissions;
            }
        }
    }

    /// Saves what was typed since the last save, at the end.
    fn keep_dirty(&mut self) {
        let mut any = false;
        for slot in self.engine.slots() {
            let handle = self.engine.handle(slot);
            if handle.lock().thread.take_dirty() {
                self.note(handle.id());
                any = true;
            }
        }
        if any && let Err(why) = self.unsent.save() {
            eprintln!("{why}");
        }
    }

    fn write_down(
        &mut self,
        copy: &str,
        id: &MessageId,
        text: &str,
        taken: bool,
    ) -> Result<(), String> {
        self.note(copy);
        let kept = self.kept(copy).ok_or("This space is gone.")?;
        // The same one again after nobody could tell.
        kept.sent.retain(|sent| sent.id != *id);
        kept.sent.push(Sent {
            id: id.clone(),
            text: text.into(),
            queued: false,
            taken,
        });
        self.unsent.save()
    }

    /// Saves after a result. If it fails, the next start asks once more, which
    /// does no harm.
    fn save_results(&mut self) {
        if let Err(why) = self.unsent.save() {
            eprintln!("{why}");
        }
    }

    // What the computer says.

    fn told(&mut self, told: Told) {
        match told {
            Told::Reach(reach) => self.reached(reach),
            Told::Paired { host, device, key } => self.tell(Far::Paired { host, device, key }),
            Told::List { spaces, threads } => self.list(spaces, threads),
            Told::Space(space) => {
                let space = self.space(space);
                let mut spaces = self.engine.spaces();
                match spaces.iter_mut().find(|held| held.root == space.root) {
                    Some(held) => *held = space,
                    None => spaces.push(space),
                }
                self.show_spaces(spaces);
                self.tell(Far::List);
            }
            Told::SpaceGone(gone) => {
                let gone = project(&self.computer.id, &gone);
                let mut spaces = self.engine.spaces();
                spaces.retain(|space| space.root != gone);
                self.show_spaces(spaces);
                self.tell(Far::List);
            }
            Told::Thread(thread) => {
                if let Some(copy) = self.thread(thread, By::Engine)
                    && let Some(handle) = self.engine.thread(&copy)
                {
                    self.engine.tell_desk(Feed::Created(handle));
                }
            }
            Told::ThreadGone(gone) => {
                self.unclear.remove(&gone);
                self.drop_copy(&gone);
            }
            Told::Models(groups) => {
                self.engine.put_models(Catalog::of_computer(groups));
                self.tell(Far::Models);
            }
            Told::Turns {
                thread,
                turns,
                earlier,
            } => self.turns(&thread, |names, session| {
                names.replace(session, turns);
                (Some(earlier), None, 0)
            }),
            Told::Earlier {
                thread,
                turns,
                earlier,
            } => self.turns(&thread, |names, session| {
                (Some(earlier), None, names.put_before(session, turns))
            }),
            Told::Changes { thread, changes } => self.turns(&thread, |names, session| {
                (None, names.apply(session, changes), 0)
            }),
            Told::Forget(thread) => self.turns(&thread, |names, session| {
                *names = Names::default();
                *session = Session::new();
                (Some(false), None, 0)
            }),
            Told::Status {
                thread,
                status,
                early,
            } => {
                let engine = self.engine.clone();
                self.act_there(&thread, |thread| {
                    thread.status_far(&engine.catalog(), status, early);
                });
            }
            Told::NotShown { thread, error } => {
                self.act_there(&thread, |thread| {
                    thread.stale_far();
                    thread.report(error.message);
                });
            }
            Told::Result { id, outcome } => self.result(&id, outcome),
            Told::Read { id, result } => self.read_result(&id, result),
            // Nobody asked who is there.
            Told::Found(_) => {}
        }
    }

    fn tell(&self, far: Far) {
        self.engine.tell_desk(Feed::Far(far));
    }

    fn act(&self, copy: &str, change: impl FnOnce(&mut Thread)) {
        self.act_with(copy, |thread, _| change(thread));
    }

    /// Changes a copy and says so in one step, so that nobody finds a thread
    /// that is done sending and a composer that still has the text.
    fn act_with(&self, copy: &str, change: impl FnOnce(&mut Thread, &mut News)) {
        if let Some(handle) = self.engine.thread(copy) {
            handle.act(By::Engine, |inner| {
                change(&mut inner.thread, &mut inner.news);
                inner.news.changed = true;
            });
        }
    }

    fn act_there(&self, there: &ThreadId, change: impl FnOnce(&mut Thread)) {
        if let Some(copy) = self.by_name.get(there) {
            self.act(copy, change);
        }
    }

    fn reached(&mut self, reach: Reach) {
        let connected = reach == Reach::Connected;
        self.reading_lost();
        if let Some(port) = &self.engine.0.far {
            *lock(&port.reach) = reach;
        }
        if connected {
            if let Some(port) = &self.engine.0.far {
                let organize = self.client.offers(protocol::ORGANIZE);
                port.organize.store(organize, Ordering::Relaxed);
                let changes = self.client.offers(protocol::CHANGES);
                port.changes.store(changes, Ordering::Relaxed);
            }
            self.client.list_models();
        } else {
            for slot in self.engine.slots() {
                let handle = self.engine.handle(slot);
                if handle.read(|thread| thread.far().is_some_and(|far| far.current)) {
                    self.act(handle.id(), |thread| thread.stale_far());
                }
            }
        }
        self.tell(Far::Reach);
    }

    fn space(&mut self, space: protocol::Space) -> Space {
        let root = project(&self.computer.id, &space.id);
        self.spaces.insert(root.clone(), space.id);
        let color = |text: &String| {
            let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6);
            digits
                .and_then(|digits| u32::from_str_radix(digits, 16).ok())
                .unwrap_or(0x80_8080)
        };
        let [from, to] = &space.colors;
        let model = far::model(&space.model).unwrap_or_default();
        self.models.insert(root.clone(), model.clone());
        Space {
            root,
            name: space.name,
            symbol: space.symbol,
            colors: (color(from), color(to)),
            model,
            // Its user says so there.
            instructions: None,
        }
    }

    fn show_spaces(&self, spaces: Vec<Space>) {
        if let Some(port) = &self.engine.0.far {
            let named = spaces.iter().filter_map(|space| {
                let id = self.spaces.get(&space.root)?;
                Some((space.root.clone(), id.clone()))
            });
            *lock(&port.spaces) = named.collect();
        }
        self.engine.put_spaces(spaces);
    }

    fn list(&mut self, spaces: Vec<protocol::Space>, threads: Vec<protocol::Thread>) {
        let spaces = spaces.into_iter().map(|space| self.space(space)).collect();
        self.show_spaces(spaces);
        let there: HashSet<&ThreadId> = threads.iter().map(|thread| &thread.id).collect();
        let gone = self.by_name.keys().filter(|name| !there.contains(name));
        for gone in gone.cloned().collect::<Vec<_>>() {
            self.drop_copy(&gone);
        }
        self.unclear.clear();
        for thread in threads {
            self.thread(thread, By::Desk);
        }
        self.tell(Far::List);
    }

    /// The driver's own entry for a copy.
    fn copy(&mut self, id: &str, space: SpaceId, there: Option<ThreadId>) {
        if let Some(there) = &there {
            self.by_name.insert(there.clone(), id.into());
        }
        self.copies.entry(id.into()).or_insert_with(|| Copy {
            there,
            space,
            names: Names::default(),
            listed: None,
        });
    }

    /// Takes one entry of the list. Returns the id of a copy that is new.
    fn thread(&mut self, listed: protocol::Thread, by: By) -> Option<String> {
        if let Some(copy) = self.by_name.get(&listed.id).cloned() {
            let moved = self
                .copies
                .get(&copy)
                .is_some_and(|c| c.space != listed.space);
            if !moved {
                if let Some(copy) = self.copies.get_mut(&copy) {
                    copy.listed = Some(listed.clone());
                }
                let handle = self.engine.thread(&copy)?;
                handle.act(by, |inner| inner.thread.listed_far(&listed));
                return None;
            }
            // A copy never changes its space.
            self.drop_copy(&listed.id);
        }
        // It may be the one a new thread here is about to become.
        let starting = self.starting.iter().filter_map(|id| self.copies.get(id));
        if starting.into_iter().any(|copy| copy.space == listed.space) {
            self.unclear.insert(listed.id.clone(), listed);
            return None;
        }
        let id = made_id(&self.computer.id, "thread", listed.id.as_str()).to_string();
        let mut record = Record::new(project(&self.computer.id, &listed.space));
        record.id.clone_from(&id);
        if let Some(kept) = self.unsent.threads.get(&id) {
            record.draft.clone_from(&kept.draft);
        }
        let model = self.models.get(&record.project).cloned();
        let model = model.unwrap_or_default();
        self.copy(&id, listed.space.clone(), Some(listed.id.clone()));
        // The results can come before the list.
        let unsure = self
            .awaited
            .iter()
            .find_map(|(sent, awaited)| match awaited {
                Awaited::Prompt {
                    copy,
                    text,
                    unsure: Some(why),
                    ..
                } if *copy == id => Some((sent, text.clone(), why.clone())),
                _ => None,
            });
        self.engine.take_in(record, model, by, |thread| {
            thread.listed_far(&listed);
            if let Some((sent, text, why)) = unsure {
                thread.unsure_far(sent, text, why);
            }
        });
        if let Some(copy) = self.copies.get_mut(&id) {
            copy.listed = Some(listed);
        }
        Some(id)
    }

    /// The thread is gone there. What was typed for it stays in the file.
    fn drop_copy(&mut self, there: &ThreadId) -> Option<Copy> {
        let id = self.by_name.remove(there)?;
        self.client.forget(there);
        if let Some(handle) = self.engine.thread(&id) {
            let dirty = {
                let mut inner = handle.lock();
                inner.closed = true;
                inner.thread.take_dirty()
            };
            if dirty {
                self.keep(&id);
            }
            lock(&self.engine.0.lists).threads.remove(&id);
            self.engine.list(&id, None, false);
        }
        let copy = self.copies.remove(&id);
        self.tell(Far::Gone(id));
        copy
    }

    /// Changes the turns of a copy. `change` returns whether there are earlier
    /// ones, if that is known now, then the block when only its text grew, and
    /// how many turns it put in front.
    fn turns(
        &mut self,
        there: &ThreadId,
        change: impl FnOnce(&mut Names, &mut Session) -> (Option<bool>, Option<BlockId>, usize),
    ) {
        let Some(id) = self.by_name.get(there) else {
            return;
        };
        let (Some(copy), Some(handle)) = (self.copies.get_mut(id), self.engine.thread(id)) else {
            return;
        };
        handle.act(By::Engine, |inner| {
            let session = &mut inner.thread.edit_far().session;
            // Requests come with the status, which is not part of the turns.
            let requests = session.requests().to_vec();
            let (earlier, grew, put) = change(&mut copy.names, session);
            if session.requests().len() != requests.len() {
                *session = std::mem::take(session).with_requests(requests);
            }
            let turn = copy.names.running(session);
            if let Some(far) = inner.thread.far_mut() {
                far.turn = turn;
                far.earlier = earlier.unwrap_or(far.earlier);
            }
            inner.news.heard.add(grew);
            inner.news.earlier = inner.news.earlier.saturating_add(put);
            inner.news.changed |= grew.is_none();
        });
    }

    // What became of a change.

    fn result(&mut self, id: &MessageId, outcome: Outcome) {
        let name = &self.computer.name;
        let why = match &outcome {
            Outcome::Refused(error) => Some(match error.code {
                // The words of these are for a phone.
                ErrorCode::ProviderMissing => {
                    format!("The agent’s program isn’t installed on {name}.")
                }
                ErrorCode::CouldNotSave => format!("{name} couldn’t save this. Nothing was sent."),
                ErrorCode::Archived => "This thread is archived. Restore it first.".into(),
                _ => error.message.clone(),
            }),
            Outcome::NotSent => Some(format!("{name} can’t be reached. Nothing was sent.")),
            Outcome::Unknown => Some(format!(
                "Globe can’t tell whether {name} got this. Look at the thread before you send it again."
            )),
            _ => None,
        };
        match self.awaited.remove(id) {
            Some(Awaited::Prompt {
                copy,
                text,
                lost,
                told,
                ..
            }) => self.prompt_result(id, (copy, text, lost, told), outcome, why),
            // Whatever it was, the thread shows what it does now.
            Some(Awaited::Stop(copy)) => {
                let late =
                    matches!(&outcome, Outcome::Refused(e) if e.code == ErrorCode::TurnEnded);
                let why = why.filter(|_| !late);
                self.act(&copy, |thread| thread.stopped_far(why));
            }
            Some(Awaited::Answer {
                copy,
                request,
                declined,
            }) => {
                let declined = declined.filter(|_| why.is_none());
                self.act_with(&copy, |thread, news| {
                    thread.answered_far(&request, why);
                    news.notices.extend(declined.map(Notice::Declined));
                });
            }
            Some(Awaited::Organize(copy)) => {
                if let Some(why) = self.organize_error(&outcome, why) {
                    self.act(&copy, |thread| thread.report(why));
                }
            }
            Some(Awaited::Take { copy, text }) => {
                self.unsent.settle(id);
                self.client.give_up(id);
                let why = self.organize_error(&outcome, why);
                // Better twice than nowhere. Give back the text with its result.
                if matches!(outcome, Outcome::Done | Outcome::Unknown) {
                    self.give_back(&copy, &text, why);
                } else if let Some(why) = why {
                    self.act(&copy, |thread| thread.report(why));
                }
                self.save_results();
            }
            Some(Awaited::Read) | None => {}
        }
    }

    fn organize_error(&self, outcome: &Outcome, why: Option<String>) -> Option<String> {
        let name = &self.computer.name;
        match outcome {
            // The queue has moved on, or the thread is gone. Both show.
            Outcome::Refused(error) if error.code == ErrorCode::NotFound => None,
            Outcome::NotSent => Some(format!("{name} can’t be reached. Nothing was changed.")),
            Outcome::Unknown => Some(format!(
                "Globe can’t tell whether {name} did this. Look at the thread."
            )),
            _ => why,
        }
    }

    fn prompt_result(
        &mut self,
        id: &MessageId,
        (copy, text, lost, told): (String, String, bool, bool),
        outcome: Outcome,
        why: Option<String>,
    ) {
        let mut copy = copy;
        let started = match &outcome {
            Outcome::ThreadStarted(there) => Some(there.clone()),
            _ => None,
        };
        // Before the other threads are shown, so that none shows twice.
        let was_starting = self.starting.remove(&copy);
        if let Some(there) = started {
            copy = self.become_copy(copy, there, &text);
        }
        let awaited = |lost, told, unsure| Awaited::Prompt {
            copy: copy.clone(),
            text: text.clone(),
            lost,
            told,
            unsure,
        };
        match (&outcome, why) {
            (Outcome::Queued, _) => {
                self.awaited.insert(id.clone(), awaited(true, true, None));
                for kept in self.unsent.threads.values_mut() {
                    for sent in kept.sent.iter_mut().filter(|sent| sent.id == *id) {
                        sent.queued = true;
                    }
                }
            }
            (Outcome::Unknown, Some(why)) => {
                // One that was queued is unsent text again from here on.
                let unsure = awaited(false, told && !lost, Some(why.clone()));
                self.awaited.insert(id.clone(), unsure);
                let words = text.clone();
                self.act(&copy, |thread| thread.unsure_far(id, words, why));
            }
            (_, Some(why)) => {
                self.unsent.settle(id);
                self.act(&copy, |thread| thread.unsent_far(id, why));
            }
            (_, None) => self.unsent.settle(id),
        }
        let there = !matches!(
            outcome,
            Outcome::Unknown | Outcome::Refused(_) | Outcome::NotSent
        );
        if there {
            self.act_with(&copy, |thread, news| {
                thread.sent_far(id);
                // The window has heard of one that waited in the queue.
                if !told {
                    let draft = &mut thread.edit_far().draft;
                    if *draft == text {
                        draft.clear();
                    }
                    news.notices.push(Notice::Sent(text.into()));
                }
            });
            self.note(&copy);
        } else if lost {
            self.give_back(&copy, &text, None);
        }
        if was_starting {
            for thread in std::mem::take(&mut self.unclear).into_values() {
                self.told(Told::Thread(thread));
            }
        }
        self.save_results();
    }

    /// Puts the text of a prompt that didn't go where the user finds it.
    fn give_back(&mut self, copy: &str, text: &str, why: Option<String>) {
        if let Some(handle) = self.engine.thread(copy) {
            handle.act(By::Engine, |inner| {
                let draft = &mut inner.thread.edit_far().draft;
                let whole = joined(draft, text);
                if *draft != whole {
                    *draft = whole;
                    inner.news.returned.push(text.into());
                }
                if let Some(why) = why {
                    inner.thread.report(why);
                }
            });
            self.note(copy);
        } else if let Some(kept) = self.unsent.threads.get_mut(copy) {
            // The thread isn't in the list now. It gets the text when it is.
            kept.draft = joined(&kept.draft, text);
        }
    }

    /// The new thread has a name there, and is its copy from now on. Returns
    /// the id of the copy.
    fn become_copy(&mut self, id: String, there: ThreadId, text: &str) -> String {
        let mut listed = self.unclear.remove(&there);
        if self.engine.thread(&id).is_none() {
            // The window closed it. The list brings the thread.
            if let Some(kept) = self.unsent.threads.get_mut(&id) {
                kept.there = Some(there);
            }
            if let Some(listed) = listed {
                self.told(Told::Thread(listed));
            }
            return id;
        }
        // It may have come with the list while nobody could tell.
        if let Some(known) = self.by_name.get(&there)
            && *known != id
        {
            listed = self.drop_copy(&there).and_then(|copy| copy.listed);
        }
        self.by_name.insert(there.clone(), id.clone());
        if let Some(copy) = self.copies.get_mut(&id) {
            copy.there = Some(there.clone());
            copy.listed.clone_from(&listed);
        }
        let mut watched = false;
        self.act(&id, |thread| {
            let record = thread.edit_far();
            if record.untitled() {
                record.name_after(text);
            }
            if let Some(far) = thread.far_mut() {
                far.there = Some(there.clone());
                watched = far.looks > 0;
            }
            if let Some(listed) = &listed {
                thread.listed_far(listed);
            }
        });
        self.note(&id);
        if watched {
            self.client.watch(there);
        }
        id
    }
}
