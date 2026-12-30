//! The engine's end of a link. It owns the threads, and tells the window what
//! its copies need. It never waits for the window while a thread is locked.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::link::{self, Down, Has, Hold, LinkError, Noted, Sent, Up, Update, Wire};
use super::{By, Engine, Heard, Inner, Notice, Space, ThreadHandle, lock};
use crate::{
    history::Record,
    models::{Group, Model, State},
    store,
    thread::{Acted, Action, Done, Live, Message, Refusal},
};
use async_io::{Timer, block_on};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use futures_lite::future::FutureExt;
use globe_core::{
    login_shell,
    session::{Event, Status},
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::retry_on_intr,
};
use std::{
    collections::{HashMap, HashSet},
    io::{self, BufReader},
    os::unix::net::UnixStream,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};

type Checkouts = Arc<Mutex<HashMap<u64, globe_core::git::Stop>>>;

/// The lines a window may fall behind by before it is dropped, a few seconds of
/// ten agents streaming.
const BACKLOG: usize = 4096;
/// How far behind it may be when the engine reads what it says next.
const BEHIND: usize = 256;
/// How long a window has to greet.
const GREETING: Duration = Duration::from_secs(2);
/// The longest one write may wait, so that a stopped window is let go even when
/// nothing streams.
const STOPPED: Duration = Duration::from_secs(30);

/// The prompts a thread remembers having told its window of. A window that is
/// further behind than this has to look at the transcript.
const SENT: usize = 8;

/// How a connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    /// One command completed, independently of the window.
    Command,
    /// Without a word, as a window that crashed does, or one that fell behind.
    Lost,
    /// The window closed.
    Bye,
    /// Asked to end the engine. `now` doesn't wait for the running turns.
    End { now: bool },
}

/// Asks the engine at the other end of `stream` to end, without linking to it,
/// so a window of any build can. See [`Left::End`].
pub fn end(mut stream: UnixStream, now: bool) -> Result<(), LinkError> {
    stream.set_write_timeout(Some(GREETING))?;
    stream.set_read_timeout(Some(GREETING))?;
    link::write(&mut stream, &Up::End { now })?;
    // Stays until the other end closes, which can't tell who asks once the
    // asker is gone.
    let _ = std::io::Read::read(&mut stream, &mut [0]);
    Ok(())
}

/// Sends only the build. Wait for the host's reply before sending any options.
pub fn request_service(mut stream: UnixStream, build: String) -> io::Result<BufReader<UnixStream>> {
    stream.set_write_timeout(Some(GREETING))?;
    link::write(&mut stream, &Up::Service { build })?;
    Ok(BufReader::new(stream))
}

pub(super) type Service = dyn Fn(&Engine, BufReader<UnixStream>) + Send + Sync;

/// The engine's way to write to its window.
pub(super) type Port = Wire<Down>;

/// What the window has been told about a thread it holds.
pub(super) struct Told {
    port: Arc<Port>,
    head: Record,
    live: Live,
    /// What the copy has of the transcript. An outline does until the window
    /// wants more, or until something happens in the thread.
    has: Has,
    wants: bool,
    /// The copy's transcript is known to be the engine's.
    sure: bool,
    /// The notices sent over this link.
    notices: u64,
    /// The last of them that said a prompt went out, by their number.
    sent: Vec<(u64, Message)>,
    /// The window's actions read over this link.
    actions: u64,
    /// The window changed something, so its copy may differ.
    again: bool,
    /// The transcript was replaced outside the incremental event stream.
    pub(super) edited: bool,
}

impl Told {
    /// Whether the window needs the transcript now, in place of these events.
    /// From then on it gets each event.
    fn needs_all(&mut self, record: &Record, events: &[Event]) -> bool {
        if std::mem::take(&mut self.edited) {
            self.sure = false;
        }
        if self.sure || !record.opened() {
            return false;
        }
        let session = &record.session;
        let rests = events.is_empty() && matches!(session.status(), Status::Idle | Status::Exited);
        let same = match self.has {
            Has::Outline if rests && !self.wants => return false,
            Has::Outline => false,
            Has::All(as_of) => as_of == Some((session.event_count(), session.process())),
        };
        self.has = Has::All(None);
        self.sure = true;
        !(same && events.is_empty())
    }
}

/// Whether the window is still at the other end. One that got no answer in time
/// cuts the link and tells the user that nothing happened, so nothing may. Its
/// lines can still be here to read.
pub(super) fn there(stream: &UnixStream) -> bool {
    let mut end = [PollFd::new(stream, PollFlags::IN)];
    let looked = retry_on_intr(|| poll(&mut end, Some(&Timespec::default())));
    looked.is_ok() && !end.iter().any(|end| end.revents().contains(PollFlags::HUP))
}

fn gone() -> Refusal {
    Refusal::Failed("Globe no longer has this thread.".into())
}

impl Engine {
    /// Serves one window over `stream`, until it goes or falls behind. Blocks,
    /// so give each connection a thread. The threads must have been read
    /// before: see [`Engine::load`].
    pub fn serve(&self, stream: UnixStream, build: &str) -> Result<Left, LinkError> {
        stream.set_read_timeout(Some(GREETING))?;
        stream.set_write_timeout(Some(STOPPED))?;
        let mut input = BufReader::new(stream.try_clone()?);
        let theirs = match link::greeting::<Up>(&mut input)? {
            Some(Up::Service { build: client }) => {
                if client != build {
                    return Err(LinkError::Build {
                        engine: build.into(),
                    });
                }
                let service = lock(&self.0.service).clone();
                if let Some(service) = service {
                    service(self, input);
                }
                return Ok(Left::Command);
            }
            Some(Up::Command { build: client }) => {
                self.serve_command(input, client == build)?;
                return Ok(Left::Command);
            }
            Some(Up::Hello { build }) => build,
            Some(Up::End { now }) => return Ok(Left::End { now }),
            _ => return Err(LinkError::Broken("no greeting".into())),
        };
        let (port, writer) = Wire::new(&stream, BACKLOG)?;
        let port = Arc::new(port);
        // Counted first, because a thread's lock is never taken under this one.
        let working = self.working();
        let refusal = if theirs != build {
            let engine = build.into();
            Some(LinkError::Build { engine })
        } else {
            let mut served = lock(&self.0.served);
            match &*served {
                Some(other) if !other.ended() => Some(LinkError::Taken),
                _ => {
                    // While nobody else can write to it, so that this comes first.
                    port.push(Down::Welcome {
                        run: self.0.run.clone(),
                        working,
                        crashed: self.0.crashed.swap(false, Ordering::Relaxed),
                    });
                    *served = Some(port.clone());
                    None
                }
            }
        };
        if let Some(why) = refusal {
            port.push(Down::Refused(why.clone()));
            port.close();
            let _ = writer.join();
            return Err(why);
        }
        // A bug in what a line leads to must still let go of the window, or no
        // other one could link.
        let checkouts = Checkouts::default();
        let ended = catch_unwind(AssertUnwindSafe(|| {
            stream.set_read_timeout(None)?;
            self.listen(&mut input, &port, &checkouts)
        }))
        .unwrap_or_else(|_| Err(LinkError::Broken("Globe hit a bug".into())));
        for stop in lock(&checkouts).values() {
            stop.now();
        }
        self.release(&port);
        port.end();
        let _ = writer.join();
        ended
    }

    fn listen(
        &self,
        input: &mut BufReader<UnixStream>,
        port: &Arc<Port>,
        checkouts: &Checkouts,
    ) -> Result<Left, LinkError> {
        // The projects of which this window closed threads.
        let mut closed: HashSet<PathBuf> = HashSet::new();
        while let Some(line) = link::read::<Up>(input)? {
            port.catch_up(BEHIND);
            match line {
                Up::Hello { .. } | Up::Command { .. } | Up::Service { .. } => {
                    return Err(LinkError::Broken("a second greeting".into()));
                }
                Up::DesktopReply { id, result } => self.0.tools.answered(&id, result),
                Up::Host(value) => {
                    let asks = lock(&self.0.asks).clone();
                    if let Some(asks) = asks {
                        asks(value);
                    }
                }
                Up::Bye => return Ok(Left::Bye),
                Up::End { now } => return Ok(Left::End { now }),
                Up::ThreadGroups(enabled) => self.set_thread_groups_enabled(enabled),
                Up::Models(catalog) => {
                    // The user installed a CLI since this process asked their
                    // shell where to look.
                    let here = login_shell::variables().is_some();
                    let lacks = |group: &Group| {
                        group.provider != crate::accounts::Provider::Acp
                            && group.state == State::Ready
                            && group.provider.program().is_none()
                    };
                    if here && catalog.groups().iter().any(lacks) {
                        login_shell::learn();
                    }
                    self.set_models(catalog);
                }
                Up::Spaces(spaces) => {
                    let owner = lock(&self.0.served);
                    if !owner.as_ref().is_some_and(|now| Arc::ptr_eq(now, port)) {
                        return Ok(Left::Lost);
                    }
                    self.publish_spaces(spaces.clone());
                    drop(owner);
                    self.load_spaces(spaces);
                }
                Up::SaveSpaces {
                    ask,
                    snapshot,
                    spaces,
                    registration,
                } => {
                    let save = self.prepare_spaces_save();
                    let port = port.clone();
                    std::thread::spawn(move || {
                        let result = BASE64_STANDARD
                            .decode(snapshot)
                            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
                            .and_then(|bytes| {
                                save.commit_for(Some(&port), bytes, spaces, registration.as_deref())
                            })
                            .map(|()| Done::Yes)
                            .map_err(|error| Refusal::Failed(error.to_string()));
                        port.push(Down::Acted {
                            ask,
                            acted: Some(result),
                        });
                    });
                }
                Up::RepositoriesChanged(root) => self.repositories_changed(&root),
                Up::Hold(hold) => self.hold(port, *hold),
                Up::Loaded(project) => {
                    // A space that was removed and is back. The window reads the
                    // disk by itself, and can have been faster than the last save.
                    if closed.remove(&project) {
                        let _ = self.load(&project, self.model_of(&project));
                    }
                    self.offer_unheld(port, &project);
                }
                Up::Do {
                    thread,
                    ask,
                    heard,
                    action,
                } => {
                    let wanted = || ask.is_none() || there(input.get_ref());
                    let acted = match self.thread(&thread) {
                        Some(handle) => handle.with_side_chats(action, |action| {
                            handle.window_desk(port, action, heard, wanted)
                        }),
                        None => Some(Err(gone())),
                    };
                    if let Some(ask) = ask {
                        port.push(Down::Acted { ask, acted });
                    }
                }
                Up::CopyThread { project, ask, copy } => {
                    let (owner, port) = (self.clone(), port.clone());
                    std::thread::spawn(move || {
                        let space = owner
                            .spaces()
                            .into_iter()
                            .find(|space| space.id() == project);
                        let acted = Some(match space {
                            None => Err(Refusal::NotOpen),
                            Some(space) => match owner.import_copy(&space, copy).recv_blocking() {
                                Ok(Ok(super::Accepted::ThreadStarted(id))) => Ok(Done::Copied(id)),
                                _ => Err(Refusal::Unsaved),
                            },
                        });
                        port.push(Down::Acted { ask, acted });
                    });
                }
                Up::CancelRepository { ask } => {
                    if let Some(stop) = lock(checkouts).get(&ask) {
                        stop.now();
                    }
                }
                Up::Save { thread, ask, what } => {
                    let checkouts = checkouts.clone();
                    let stop = if matches!(&what, link::Save::AddRepository(_)) {
                        let mut running = lock(&checkouts);
                        if running.contains_key(&ask) {
                            return Err(LinkError::Broken("duplicate checkout request".into()));
                        }
                        Some(running.entry(ask).or_default().clone())
                    } else {
                        None
                    };
                    // The window's next action doesn't wait for the disk.
                    let (handle, port) = (self.thread(&thread), port.clone());
                    std::thread::spawn(move || {
                        let acted = Some(match handle {
                            Some(handle) => match what {
                                link::Save::Picture { file, data } => {
                                    handle.save_picture(&file, data)
                                }
                                link::Save::Draft(expected) => handle.save_draft(expected),
                                link::Save::AddRepository(request) => stop
                                    .as_ref()
                                    .ok_or_else(|| "Missing checkout request.".to_owned())
                                    .and_then(|stop| handle.create_repository(&request, stop)),
                                link::Save::ForkTopic { before } => {
                                    handle.inherit_fork_topic(before);
                                    Ok(())
                                }
                                link::Save::Rewind(request) => handle.rewind(*request),
                                link::Save::DiscardSideChat(expected) => {
                                    handle.discard_unused_side_chat(expected)
                                }
                            }
                            .map(|()| Done::Yes)
                            .map_err(Refusal::Failed),
                            None => Err(gone()),
                        });
                        if stop.is_some() {
                            lock(&checkouts).remove(&ask);
                        }
                        port.push(Down::Acted { ask, acted });
                    });
                }
                Up::Close { thread } => {
                    if let Some(handle) = self.thread(&thread) {
                        closed.insert(handle.read(|t| t.record().project.clone()));
                        handle.close();
                    }
                }
                Up::Ping { ask } => {
                    let acted = Some(Ok(Done::Yes));
                    port.push(Down::Acted { ask, acted });
                }
            }
        }
        Ok(Left::Lost)
    }

    pub(super) fn load_spaces(&self, spaces: Vec<Space>) {
        for space in spaces {
            if !lock(&self.0.lists).loaded.contains(&space.root) {
                // A project that can't be read stays unloaded, which makes other clients wait.
                let _ = self.load(&space.root, space.model);
            }
        }
    }

    /// Takes up a thread the window holds, and brings its copy up to date.
    fn hold(&self, port: &Arc<Port>, mut hold: Hold) {
        if self
            .0
            .archive
            .as_ref()
            .is_some_and(|archive| archive.deleted(&hold.project, &hold.id))
        {
            return;
        }
        let handle = match (self.thread(&hold.id), hold.record.take()) {
            (Some(handle), _) => handle,
            // A new thread of the window's, or one that an earlier engine
            // never saved.
            (None, Some(record)) => {
                let mut record = record.record();
                if !record.valid_id() || record.id != hold.id {
                    return;
                }
                // Only a turn in flight can have lost its agent. Ending one
                // that wasn't would change a copy that was right.
                if record.session.status() != Status::Idle {
                    store::settle(&mut record.session);
                }
                let handle = self.adopt(record, hold.default_model.clone());
                // No file has it, and taking it up is no change that saves it.
                let mut inner = handle.lock();
                if inner.deleted {
                    return;
                }
                if !inner.thread.vacant() {
                    inner.thread.save();
                }
                drop(inner);
                handle
            }
            // Written since this engine read the project, as an import is.
            (None, None) => {
                let _ = self.load(&hold.project, hold.default_model.clone());
                let Some(handle) = self.thread(&hold.id) else {
                    return;
                };
                handle
            }
        };
        handle.window_hold(port, hold);
    }

    /// The model that a new thread of this project starts with.
    fn model_of(&self, project: &Path) -> Model {
        let lists = lock(&self.0.lists);
        let space = lists.spaces.iter().find(|space| space.root == project);
        space.map(|space| space.model.clone()).unwrap_or_default()
    }

    /// Hands the window the threads of a project that it holds no copy of, which
    /// other clients started while it wasn't looking.
    fn offer_unheld(&self, port: &Arc<Port>, project: &Path) {
        for slot in self.slots() {
            let inner = lock(&slot.inner);
            let held = inner
                .link
                .as_ref()
                .is_some_and(|told| Arc::ptr_eq(&told.port, port));
            let record = inner.thread.record();
            if !held && !inner.closed && record.project == project && !inner.thread.vacant() {
                port.push(Down::Created(Sent::of(record)));
            }
        }
    }

    /// Hands a verified service connection to the host before reserving a window.
    pub fn on_service(
        &self,
        service: impl Fn(&Engine, BufReader<UnixStream>) + Send + Sync + 'static,
    ) {
        *lock(&self.0.service) = Some(Arc::new(service));
    }

    pub fn needs_spaces(&self) -> bool {
        !lock(&self.0.lists).initialized
    }

    /// A remote command must see all of this project's saved receipts.
    pub fn service_ready(&self, project: &str) -> bool {
        let lists = lock(&self.0.lists);
        !lists.closed
            && lists.spaces.iter().any(|space| {
                space.id() == project
                    && lists.loaded.contains(&space.root)
                    && !lists.damaged.contains(&space.root)
            })
    }

    /// Read the selected project once while the controller holds the startup
    /// claim. Adopting a queue with a deadline would run it or mark it missed.
    pub fn seed_service(
        &self,
        space: super::Space,
        controller: &UnixStream,
    ) -> Result<(), &'static str> {
        const FAILED: &str =
            "Could not read this project's complete history. Check it in Globe ADE.";
        let archive = self.0.archive.as_ref().ok_or(FAILED)?;
        let records = archive.load(space.root.clone(), None);
        let listing = block_on(async {
            let read = async { records.recv().await.ok()?.ok() };
            read.or(async {
                Timer::after(STOPPED).await;
                None
            })
            .await
        })
        .ok_or(FAILED)?;
        if listing.unreadable != 0 {
            return Err(FAILED);
        }
        if listing
            .records
            .iter()
            .any(|record| record.goes_on_ms.is_some())
        {
            return Err("Open this project in Globe ADE first. It has scheduled work.");
        }
        // A controller that went away during the read may have let a window in.
        let window = lock(&self.0.served);
        if window.is_some()
            || !self.needs_spaces()
            || lock(&self.0.lists).closed
            || !there(controller)
        {
            return Err("The host changed during startup. Try again.");
        }
        self.set_spaces(vec![space.clone()]);
        drop(window);
        for record in listing.records {
            self.adopt(record, space.model.clone());
        }
        self.loaded(&space.root);
        Ok(())
    }

    /// Carries out what a window asks of the process that holds this engine.
    pub fn on_window_ask(&self, asks: impl Fn(serde_json::Value) + Send + Sync + 'static) {
        *lock(&self.0.asks) = Some(Arc::new(asks));
    }

    /// Tells the window something of that process's, if one is linked.
    pub fn tell_window_of_host(&self, value: serde_json::Value) {
        self.tell_linked(|| Down::Host(value));
    }

    /// Tells the window of a thread another client started.
    pub(super) fn offer(&self, handle: &ThreadHandle) {
        self.tell_linked(|| Down::Created(Sent::of(&handle.record())));
    }

    /// Sends a line to the window that is linked to this engine, if one is.
    pub(super) fn tell_linked(&self, line: impl FnOnce() -> Down) {
        let port = lock(&self.0.served).clone();
        if let Some(port) = port {
            port.push(line());
        }
    }

    /// Lets go of what only a window can hold. Agents, queues and open requests
    /// stay.
    fn release(&self, port: &Arc<Port>) {
        if lock(&self.0.served)
            .take_if(|served| Arc::ptr_eq(served, port))
            .is_some()
        {
            self.0.tools.disconnect();
        }
        // Letting a held prompt go would start an agent in an engine that is
        // quitting.
        let quitting = lock(&self.0.lists).closed;
        for slot in self.slots() {
            self.handle(slot).act(By::Engine, |inner| {
                let link = inner.link.take_if(|told| Arc::ptr_eq(&told.port, port));
                if let Some(told) = link {
                    inner.sent = told.sent;
                    // Should this window come back, it hasn't heard of these.
                    inner.news.notices.retain(|n| matches!(n, Notice::Sent(_)));
                    if !quitting {
                        inner.thread.release_window();
                    }
                }
            });
        }
    }
}

impl ThreadHandle {
    fn window_hold(&self, port: &Arc<Port>, hold: Hold) {
        let mut inner = self.lock();
        if inner.closed {
            return;
        }
        inner.thread.set_default(hold.default_model);
        // A copy made for another client's thread doesn't know the answer yet, and
        // an answer never becomes none again.
        if hold.instructions.is_some() {
            inner.thread.set_instructions(hold.instructions);
        }
        // Those from before this link were for another window. Only what readies
        // a new worktree still has to happen, and no window has done it yet. One
        // that comes back also has to hear which of its prompts went out.
        let before = std::mem::take(&mut inner.news).notices;
        let told = inner.link.take().map(|told| told.sent);
        let told = told.unwrap_or_else(|| std::mem::take(&mut inner.sent));
        inner.sent.clear();
        let mut moved = false;
        let mut sent = Vec::new();
        if let Some(heard) = hold.heard {
            let unheard = told.into_iter().filter(|(number, _)| *number > heard);
            sent.extend(unheard.map(|(_, prompt)| prompt));
        }
        for notice in before {
            match notice {
                Notice::Moved => moved = true,
                Notice::Sent(prompt) if hold.heard.is_some() => sent.push(prompt),
                _ => {}
            }
        }
        inner.news.notices.extend(moved.then_some(Notice::Moved));
        let mut draft = hold.draft;
        for prompt in sent {
            // Written back, it would go out a second time.
            if let Some(rest) = draft.as_ref().and_then(|draft| prompt.since(draft)) {
                draft = Some(rest);
            }
            inner.news.notices.push(Notice::Sent(prompt));
        }
        if let Some(draft) = draft
            && inner.thread.keep_draft(draft)
        {
            inner.thread.save_if_dirty();
        }
        inner.thread.tap(true);
        // Without its own transcript the engine can't tell whether the copy's is
        // still the same.
        if hold.wants || hold.has != Has::Outline {
            inner.thread.open_transcript();
        }
        inner.link = Some(Box::new(Told {
            port: port.clone(),
            head: inner.thread.record().head(),
            live: inner.thread.live(),
            has: hold.has,
            wants: hold.wants,
            sure: false,
            notices: 0,
            sent: Vec::new(),
            actions: 0,
            // Everything goes over once.
            again: true,
            edited: false,
        }));
        self.carry_out(&mut inner, By::Engine);
    }

    /// Performs an action of the window's, if it is still `wanted` once the thread
    /// is free. Nothing comes back while notices are on their way to it.
    fn window_desk(
        &self,
        port: &Arc<Port>,
        action: Action,
        heard: Option<u64>,
        wanted: impl FnOnce() -> bool,
    ) -> Option<Acted> {
        let mut inner = self.lock();
        let closed = inner.closed;
        // The window can have linked again while this waited for the thread.
        let told = inner.link.as_mut();
        let told = told.filter(|told| !closed && Arc::ptr_eq(&told.port, port));
        let Some(told) = told.filter(|_| wanted()) else {
            return Some(Err(gone()));
        };
        told.actions = told.actions.saturating_add(1);
        told.again = true;
        told.wants |= action == Action::OpenTranscript;
        let wait = heard.is_some_and(|heard| heard < told.notices);
        let acted = (!wait).then(|| self.perform_local(&mut inner.thread, action));
        self.carry_out(&mut inner, By::Desk);
        acted
    }

    /// Sends the window what is new, if it holds this thread. Runs under its
    /// lock.
    pub(super) fn tell_window(&self, inner: &mut Inner) {
        let Some(told) = &mut inner.link else {
            return;
        };
        let events = inner.thread.take_tapped();
        let again = std::mem::take(&mut told.again);
        let record = inner.thread.record();
        let head = (again || !record.same_head(&told.head)).then(|| {
            told.head = record.head();
            Box::new(told.head.clone())
        });
        let lacked = told.has == Has::Outline;
        let whole = told.needs_all(record, &events).then(|| Sent::of(record));
        // The whole one has them already.
        let events = if whole.is_some() { Vec::new() } else { events };
        let outline = (again && told.has == Has::Outline).then(|| record.outlined());
        let passing = (again || whole.is_some()).then(|| record.session.passing());
        let live = inner.thread.live();
        let live = (again || live != told.live).then(|| {
            told.live = live.clone();
            Box::new(live)
        });
        let mut news = std::mem::take(&mut inner.news);
        if whole.is_some() {
            news.heard = Heard::More;
            let told = news.notices.iter().any(|n| matches!(n, Notice::Opened));
            if lacked && !told {
                news.notices.push(Notice::Opened);
            }
        }
        let quiet = events.is_empty() && head.is_none() && whole.is_none();
        if quiet && live.is_none() && news.is_empty() {
            return;
        }
        let notices: Vec<_> = news
            .notices
            .into_iter()
            .map(|notice| match notice {
                Notice::Taken { queued } => Noted::Taken { queued },
                Notice::Sent(message) => Noted::Sent(message),
                Notice::Declined(text) => Noted::Declined(text),
                Notice::Opened => Noted::Opened,
                Notice::Moved => Noted::Moved,
                Notice::Ready(_) => Noted::Ready,
            })
            .collect();
        for notice in &notices {
            told.notices = told.notices.saturating_add(1);
            if let Noted::Sent(prompt) = notice {
                told.sent.push((told.notices, prompt.clone()));
            }
        }
        let old = told.sent.len().saturating_sub(SENT);
        told.sent.drain(..old);
        told.port.push(Down::Thread(Box::new(Update {
            thread: record_id(&inner.thread),
            whole,
            head,
            outline,
            events,
            passing,
            live,
            // A copy that differs after the window's own action has to be drawn.
            changed: news.changed || again,
            notices,
            heard: news.heard,
            actions: told.actions,
        })));
    }
}

fn record_id(thread: &crate::thread::Thread) -> String {
    thread.id().to_owned()
}
