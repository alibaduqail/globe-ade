//! The window's end of a link. Its threads are copies: they read like any
//! thread, every change goes to the engine as data, and comes back to them.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::link::{self, Down, Has, Hold, LinkError, Noted, Sent, Up, Update, Wire};
use super::{By, Engine, Feed, Left, Notice, Space, ThreadHandle, lock, spaces::Review};
use crate::{
    archive::Worker,
    history::Record,
    thread::{Acted, Action, Done, Message, Refusal, Thread},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use std::{
    collections::{HashMap, VecDeque},
    io::{self, BufReader},
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// The longest the window's thread waits for an answer. Then the link counts as
/// lost.
const WAIT: Duration = Duration::from_secs(2);
/// The longest a save may take to reach the disk. Nothing on screen waits for it.
const SAVING: Duration = Duration::from_secs(30);
/// The lines the engine may fall behind by. A launch holds every saved thread
/// at once.
const BACKLOG: usize = 1 << 16;
/// The longest one write may wait.
const STUCK: Duration = Duration::from_secs(5);
const LOST: &str = "Globe lost its connection to its engine. Nothing was changed.";
/// The engine can have done it just before the link went.
const UNSURE: &str = "Globe lost its connection to its engine before it heard back. \
    See what the thread shows before you try again.";
/// The longest the engine may take to read every space before a link counts.
const LOADING: Duration = Duration::from_secs(60);
/// The number of the question that says the engine has read them. No action of a
/// window's gets as far.
const READY: u64 = u64::MAX;
/// The one that says every copy the window held at the start of a link is current.
const CAUGHT_UP: u64 = u64::MAX - 1;

/// A link that the engine has answered, for [`Engine::link`]. See [`greet`].
pub struct Greeted {
    stream: UnixStream,
    input: BufReader<UnixStream>,
    early_host: Vec<serde_json::Value>,
    run: String,
    working: usize,
    crashed: bool,
}

impl Greeted {
    /// The turns the engine had under way when it answered.
    pub fn working(&self) -> usize {
        self.working
    }

    /// The engine before this one ended without quitting, which cut off its
    /// replies. Said once.
    pub fn crashed(&self) -> bool {
        self.crashed
    }
}

/// The first half of linking, which waits for the engine, so give it a thread
/// of its own. `build` must be the engine's. The engine has read the threads of
/// `spaces` once this returns.
pub fn greet(stream: UnixStream, build: &str, spaces: Vec<Space>) -> Result<Greeted, LinkError> {
    greet_with(stream, build, || Ok(spaces))
}

/// After Welcome the previous window can no longer commit a profile. Resolve
/// any missing save receipt here, before publishing the first list of projects.
pub fn greet_with(
    stream: UnixStream,
    build: &str,
    spaces: impl FnOnce() -> io::Result<Vec<Space>>,
) -> Result<Greeted, LinkError> {
    let broken = || LinkError::Broken("no greeting".into());
    stream.set_read_timeout(Some(LOADING))?;
    stream.set_write_timeout(Some(STUCK))?;
    let build = build.into();
    link::write(&mut &stream, &Up::Hello { build })?;
    let mut input = BufReader::new(stream.try_clone()?);
    let (run, working, crashed) = match link::read::<Down>(&mut input)? {
        Some(Down::Welcome {
            run,
            working,
            crashed,
        }) => (run, working, crashed),
        Some(Down::Refused(why)) => return Err(why),
        _ => return Err(broken()),
    };
    link::write(&mut &stream, &Up::Spaces(spaces()?))?;
    link::write(&mut &stream, &Up::Ping { ask: READY })?;
    // The engine offers new threads again when the window says which it holds.
    // The host sends a notification click only once.
    let mut early_host = Vec::new();
    loop {
        match link::read::<Down>(&mut input)? {
            Some(Down::Acted { ask: READY, .. }) => break,
            Some(Down::Host(value)) => early_host.push(value),
            Some(_) => {}
            None => return Err(broken()),
        }
    }
    Ok(Greeted {
        stream,
        input,
        early_host,
        run,
        working,
        crashed,
    })
}

/// What only a window's engine has.
#[derive(Default)]
pub(super) struct Linked {
    /// Gone while there is no link.
    conn: Mutex<Option<Arc<Conn>>>,
    asks: AtomicU64,
}

pub(super) struct Conn {
    wire: Wire<Up>,
    writer: Mutex<Option<JoinHandle<()>>>,
    run: String,
    waiting: Mutex<HashMap<u64, mpsc::SyncSender<Option<Acted>>>>,
    /// The threads whose folder is being checked, and what came for them since.
    checking: Mutex<HashMap<String, VecDeque<Update>>>,
    caught_up: AtomicBool,
}

/// What a copy knows about its link.
#[derive(Default)]
pub(super) struct Mirror {
    /// The notices this link has brought.
    got: u64,
    /// The actions this link has been sent.
    actions: u64,
    /// The engine run whose events the copy holds.
    run: Option<String>,
    /// The unsent text this window typed.
    draft: Option<Message>,
    /// Some of it was typed with no link, so nobody has saved it.
    unsaved: bool,
    /// The window asked for the transcript.
    wants: bool,
}

impl Linked {
    pub(super) fn current(&self, conn: &Arc<Conn>) -> bool {
        !conn.wire.ended()
            && lock(&self.conn)
                .as_ref()
                .is_some_and(|now| Arc::ptr_eq(now, conn))
    }

    pub(super) fn save_spaces(
        &self,
        engine: &Engine,
        conn: &Arc<Conn>,
        bytes: &[u8],
        spaces: Vec<Space>,
        registration: Option<&Review>,
    ) -> io::Result<()> {
        let snapshot = BASE64_STANDARD.encode(bytes);
        let reply = self.ask(conn, SAVING, |ask| Up::SaveSpaces {
            ask,
            snapshot,
            spaces: spaces.clone(),
            registration: registration.cloned().map(Box::new),
        });
        match reply.flatten() {
            Some(Ok(Done::Yes)) => {
                let current = lock(&self.conn);
                if !current.as_ref().is_some_and(|now| Arc::ptr_eq(now, conn)) {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "The previous host saved this profile. Globe has since reconnected.",
                    ));
                }
                engine.publish_spaces(spaces);
                Ok(())
            }
            Some(Err(Refusal::Failed(error))) => Err(io::Error::other(error)),
            _ => {
                conn.wire.end();
                Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "Globe lost the host's reply. The profile may have been saved.",
                ))
            }
        }
    }

    /// Sends a line that the engine answers, and waits for the answer. Nothing
    /// when none comes.
    fn ask(
        &self,
        conn: &Conn,
        wait: Duration,
        line: impl FnOnce(u64) -> Up,
    ) -> Option<Option<Acted>> {
        self.ask_until(conn, wait, None, line)
    }

    fn ask_until(
        &self,
        conn: &Conn,
        wait: Duration,
        stop: Option<&globe_core::git::Stop>,
        line: impl FnOnce(u64) -> Up,
    ) -> Option<Option<Acted>> {
        let ask = self.asks.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = mpsc::sync_channel(1);
        lock(&conn.waiting).insert(ask, answer);
        // Losing the link ends the wire first, then forgets who waits.
        if conn.wire.ended() {
            return None;
        }
        conn.wire.push(line(ask));
        let answer = if let Some(stop) = stop {
            let until = std::time::Instant::now() + wait;
            let mut cancelling = false;
            loop {
                let remaining = until.saturating_duration_since(std::time::Instant::now());
                if !cancelling && (stop.stopped() || remaining.is_zero()) {
                    conn.wire.push(Up::CancelRepository { ask });
                    cancelling = true;
                }
                if remaining.is_zero() {
                    lock(&conn.waiting).remove(&ask);
                    break None;
                }
                match answered.recv_timeout(remaining.min(Duration::from_millis(100))) {
                    Ok(value) => break Some(value),
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                }
            }
        } else {
            answered.recv_timeout(wait).ok()
        };
        #[cfg(feature = "test-support")]
        if test_pair::wanted() {
            conn.folders_checked();
        }
        answer
    }
}

impl Engine {
    pub(super) fn request_copy(
        &self,
        project: String,
        copy: globe_core::portable::ThreadCopy,
    ) -> super::remote::Verdict {
        use super::{Accepted, Rejection};
        let (Some(linked), Some(conn)) = (&self.0.linked, self.conn()) else {
            return Err(Rejection::NotFound);
        };
        let reply = linked.ask(&conn, SAVING, |ask| Up::CopyThread { project, ask, copy });
        match reply.flatten() {
            Some(Ok(Done::Copied(id))) => Ok(Accepted::ThreadStarted(id)),
            Some(Err(Refusal::NotOpen)) => Err(Rejection::NotFound),
            Some(Err(_)) => Err(Rejection::CouldNotSave),
            _ => Err(Rejection::OutcomeUnknown),
        }
    }

    /// A window's engine. Each of its threads is a copy of one that an engine
    /// in another process owns. [`Engine::connect`] links the two. `worker` is
    /// for reading saved threads: the copies save nothing.
    pub fn linked(worker: Option<Worker>) -> Self {
        let archive = worker.as_ref().map(|worker| worker.archive.clone());
        Self::start(worker, archive, Some(Linked::default()))
    }

    /// Links to the engine at the other end of `stream`, or links again after
    /// the link was lost. The copies stay, and catch up. `build` must be the
    /// engine's. Blocks until the engine has answered: [`greet`] and
    /// [`Engine::link`] keep that wait off the window's thread.
    pub fn connect(&self, stream: UnixStream, build: &str) -> Result<(), LinkError> {
        self.link(greet(stream, build, self.spaces())?)
    }

    /// The second half of [`Engine::connect`], on the thread that makes the
    /// window's actions.
    ///
    /// [`Feed::Lost`] says when this link is gone. Until the next one, the
    /// copies refuse changes.
    pub fn link(&self, greeted: Greeted) -> Result<(), LinkError> {
        let Some(linked) = &self.0.linked else {
            return Err(LinkError::Broken("this engine owns its threads".into()));
        };
        self.unlink();
        let Greeted {
            stream,
            input,
            early_host,
            run,
            ..
        } = greeted;
        stream.set_read_timeout(None)?;
        let (wire, writer) = Wire::new(&stream, BACKLOG)?;
        let conn = Arc::new(Conn {
            wire,
            writer: Mutex::new(Some(writer)),
            run,
            waiting: Mutex::default(),
            checking: Mutex::default(),
            caught_up: AtomicBool::new(false),
        });
        *lock(&linked.conn) = Some(conn.clone());
        let (engine, follower) = (self.clone(), conn.clone());
        thread::spawn(move || {
            for value in early_host {
                engine.tell_desk(Feed::Host(value));
            }
            engine.follow(&follower, input);
        });

        conn.wire
            .push(Up::ThreadGroups(self.thread_groups_enabled()));
        conn.wire.push(Up::Models(self.models()));
        let (spaces, loaded) = {
            let lists = lock(&self.0.lists);
            (lists.spaces.clone(), lists.loaded.clone())
        };
        conn.wire.push(Up::Spaces(spaces));
        for slot in self.slots() {
            self.handle(slot).hold_copy();
        }
        for project in loaded {
            conn.wire.push(Up::Loaded(project));
        }
        conn.wire.push(Up::Ping { ask: CAUGHT_UP });
        Ok(())
    }

    /// Asks something of the process that holds the engine. Answers, if there
    /// are any, come as [`Feed::Host`].
    pub fn ask_host(&self, value: serde_json::Value) {
        self.tell_engine(|| Up::Host(value));
    }

    /// Says how the window goes, then ends the link: it closes, or everything
    /// is to stop.
    pub fn leave(&self, how: Left) {
        let message = match how {
            Left::End { now } => Up::End { now },
            Left::Bye | Left::Lost => Up::Bye,
            Left::Command => return,
        };
        self.tell_engine(|| message);
        self.shutdown();
    }

    /// Whether the copies show what the agents do now. Not without a link, and
    /// not for a moment after it is made.
    pub fn caught_up(&self) -> bool {
        let current = |conn: Arc<Conn>| conn.caught_up.load(Ordering::Relaxed);
        self.0.linked.is_none() || self.conn().is_some_and(current)
    }

    /// Whether text would be lost if the window went now: it was typed with no
    /// link, and only the next one can save it.
    pub fn holds_unsaved(&self) -> bool {
        self.slots().iter().any(|slot| {
            let inner = lock(&slot.inner);
            let empty = |draft: &Message| draft.text.is_empty() && draft.pictures.is_empty();
            inner.mirror.unsaved && !inner.mirror.draft.as_ref().is_none_or(empty)
        })
    }

    pub(super) fn conn(&self) -> Option<Arc<Conn>> {
        lock(&self.0.linked.as_ref()?.conn).clone()
    }

    pub(super) fn tell_engine(&self, line: impl FnOnce() -> Up) {
        if let Some(conn) = self.conn() {
            conn.wire.push(line());
        }
    }

    /// Ends the link on purpose, once what is queued has gone.
    pub(super) fn unlink(&self) {
        let Some(linked) = &self.0.linked else {
            return;
        };
        let conn = lock(&linked.conn).take();
        if let Some(conn) = conn {
            conn.wire.close();
            if let Some(writer) = lock(&conn.writer).take() {
                let _ = writer.join();
            }
            conn.wire.end();
            lock(&conn.waiting).clear();
        }
    }

    /// The link is gone. The copies stay as they are.
    fn lose(&self, conn: &Arc<Conn>) {
        let Some(linked) = &self.0.linked else {
            return;
        };
        let current = lock(&linked.conn).take_if(|held| Arc::ptr_eq(held, conn));
        conn.wire.end();
        lock(&conn.waiting).clear();
        if current.is_some() {
            self.tell_desk(Feed::Lost);
        }
    }

    /// Reads what the engine says until the link ends.
    fn follow(&self, conn: &Arc<Conn>, mut input: BufReader<UnixStream>) {
        while let Ok(Some(line)) = link::read::<Down>(&mut input) {
            match line {
                Down::Thread(update) => self.arrive(conn, *update),
                Down::Acted { ask: CAUGHT_UP, .. } => {
                    conn.caught_up.store(true, Ordering::Relaxed);
                }
                Down::Acted { ask, acted } => {
                    if let Some(waiting) = lock(&conn.waiting).remove(&ask) {
                        let _ = waiting.try_send(acted);
                    }
                }
                Down::Created(sent) => self.created(sent.record()),
                Down::Visuals { thread } => self.tell_desk(Feed::Visuals { thread }),
                Down::DesktopTool { id, thread, action } => {
                    self.tell_desk(Feed::DesktopTool { id, thread, action })
                }
                Down::Host(value) => self.tell_desk(Feed::Host(value)),
                Down::Limits(provider, limits) => self.tell_desk(Feed::Limits(provider, limits)),
                Down::Welcome { .. } | Down::Refused(_) => break,
            }
        }
        self.lose(conn);
    }

    /// Brings a copy up to date, in the order in which the updates came. Git has
    /// to check a folder that is ready, which can take long, and every answer
    /// comes in on this thread. So that thread's updates go on by themselves.
    fn arrive(&self, conn: &Arc<Conn>, update: Update) {
        let id = update.thread.clone();
        let mut checking = lock(&conn.checking);
        if let Some(behind) = checking.get_mut(&id) {
            behind.push_back(update);
            return;
        }
        if !update.notices.iter().any(|n| matches!(n, Noted::Ready)) {
            drop(checking);
            return self.apply(conn, update);
        }
        checking.insert(id.clone(), VecDeque::new());
        drop(checking);
        let (engine, link) = (self.clone(), conn.clone());
        let check = thread::Builder::new().name("folder check".into());
        let started = check.spawn(move || {
            let mut next = Some(update);
            while let Some(update) = next {
                engine.apply(&link, update);
                let mut checking = lock(&link.checking);
                next = checking.get_mut(&id).and_then(VecDeque::pop_front);
                if next.is_none() {
                    checking.remove(&id);
                }
            }
        });
        if started.is_err() {
            // The next link brings the copy up to date.
            self.lose(conn);
        }
    }

    /// Brings a copy up to date.
    fn apply(&self, conn: &Arc<Conn>, update: Update) {
        let Some(handle) = self.thread(&update.thread) else {
            return;
        };
        // Lines of an earlier link can still be on their way in when the next
        // one says what each copy holds. Asked under the thread's lock, so that
        // none is applied after that.
        let over = || !self.conn().is_some_and(|now| Arc::ptr_eq(&now, conn));
        // A copy that already agrees has nothing new to draw, as most do when
        // they are first held.
        let mut differs = update.whole.is_some() || !update.events.is_empty();
        if differs || update.head.is_some() {
            handle.act(By::Engine, |inner| {
                if over() {
                    return;
                }
                inner.mirror.run = Some(conn.run.clone());
                // What the engine said before it read the window's latest
                // action would undo it. A newer update is on its way.
                let stale = update.actions < inner.mirror.actions;
                let mine = stale.then(|| Box::new(inner.thread.record().head()));
                if let Some(sent) = update.whole {
                    inner.thread.mirror_whole(sent.record());
                }
                if let Some(outline) = update.outline {
                    differs |= inner.thread.mirror_outline(outline);
                }
                if let Some(head) = mine.or(update.head) {
                    differs |= !inner.thread.record().same_head(&head);
                    inner.thread.mirror_head(*head);
                }
                if let Some(live) = &update.live {
                    inner.thread.mirror_pending_capture(live);
                    if !stale {
                        inner.thread.mirror_queue(live);
                    }
                }
                for event in update.events {
                    inner.thread.mirror_event(event);
                }
            });
        }
        // The engine checked this folder, so that the window can open something
        // in it. Proof of a check can't cross the link, so the window checks it
        // too, before the thread stops being busy.
        let mut checked = None;
        if update.notices.iter().any(|n| matches!(n, Noted::Ready)) {
            let workspace = handle.read(Thread::workspace);
            checked = workspace.map(|workspace| workspace.check());
        }
        handle.act(By::Engine, |inner| {
            if over() {
                return;
            }
            if let Some(passing) = update.passing {
                differs |= inner.thread.record().session.passing() != passing;
                inner.thread.mirror_passing(passing);
            }
            if let Some(live) = update.live
                && update.actions >= inner.mirror.actions
            {
                differs |= inner.thread.live() != *live;
                inner.thread.set_live(*live);
            }
            if differs {
                inner.news.changed |= update.changed;
                inner.news.heard.merge(update.heard);
            }
            for noted in update.notices {
                inner.mirror.got = inner.mirror.got.saturating_add(1);
                let notice = match noted {
                    Noted::Taken { queued } => Notice::Taken { queued },
                    Noted::Sent(message) => Notice::Sent(message),
                    Noted::Declined(text) => Notice::Declined(text),
                    Noted::Opened => Notice::Opened,
                    Noted::Moved => Notice::Moved,
                    Noted::Ready => match checked.take() {
                        Some(Ok(folder)) => Notice::Ready(folder),
                        Some(Err(error)) => {
                            let why = format!("Couldn’t verify the worktree. {error}");
                            inner.thread.report(why);
                            inner.news.changed = true;
                            continue;
                        }
                        None => continue,
                    },
                };
                inner.news.notices.push(notice);
            }
        });
    }

    /// Takes in a thread that another client started.
    fn created(&self, record: Record) {
        if self.thread(&record.id).is_some() {
            return;
        }
        let (model, instructions) = {
            let lists = lock(&self.0.lists);
            let space = lists.spaces.iter().find(|s| s.root == record.project);
            space
                .map(|space| (space.model.clone(), space.instructions))
                .unwrap_or_default()
        };
        let handle = self.adopt(record, model);
        if instructions.is_some() {
            let _ = handle.ask_engine(Action::SetInstructions(instructions), false);
        }
        self.tell_desk(Feed::Created(handle));
    }
}

impl ThreadHandle {
    /// Tells the engine that the window has this copy, and how far it goes.
    pub(super) fn hold_copy(&self) {
        let Some(conn) = self.engine.conn() else {
            return;
        };
        let mut inner = self.lock();
        let other_run = inner.mirror.run.as_ref().is_some_and(|r| *r != conn.run);
        let again = inner.mirror.run.is_some() && !other_run;
        let heard = again.then_some(inner.mirror.got);
        inner.mirror.got = 0;
        inner.mirror.actions = 0;
        inner.mirror.unsaved = false;
        let record = inner.thread.record();
        let session = &record.session;
        let as_of = (!other_run).then(|| (session.event_count(), session.process()));
        let hold = Hold {
            id: record.id.clone(),
            project: record.project.clone(),
            default_model: inner.thread.default_model().clone(),
            instructions: inner.thread.instructions(),
            has: match record.opened() {
                true => Has::All(as_of),
                false => Has::Outline,
            },
            wants: inner.mirror.wants && !record.opened(),
            record: (!record.saved).then(|| Sent::of(record)),
            draft: inner.mirror.draft.clone(),
            heard,
        };
        conn.wire.push(Up::Hold(Box::new(hold)));
    }

    /// Changes a copy's thread. Nothing comes back when `if_heard` and there
    /// are notices to take first.
    ///
    /// An action whose result the caller reads waits for the engine, and what
    /// it changed is in the copy before this returns. A [quiet](Action::quiet)
    /// one changes the copy at once, goes to the engine and does not wait.
    pub(super) fn ask_engine(&self, action: Action, if_heard: bool) -> Option<Acted> {
        let heard = if if_heard {
            let inner = self.lock();
            if !inner.news.notices.is_empty() {
                return None;
            }
            Some(inner.mirror.got)
        } else {
            None
        };
        let (Some(linked), Some(conn)) = (&self.engine.0.linked, self.engine.conn()) else {
            return Some(self.refuse(&action, LOST));
        };
        let thread = self.id().to_owned();
        if action.quiet() {
            let acted = self.act(By::Desk, |inner| {
                inner.mirror.actions = inner.mirror.actions.saturating_add(1);
                match &action {
                    Action::KeepDraft(draft) => inner.mirror.draft = Some(draft.clone()),
                    Action::OpenTranscript => inner.mirror.wants = true,
                    _ => {}
                }
                inner.thread.perform(&self.engine.catalog(), action.clone())
            });
            conn.wire.push(Up::Do {
                thread,
                ask: None,
                heard: None,
                action,
            });
            return Some(acted);
        }
        {
            let mut inner = self.lock();
            inner.mirror.actions = inner.mirror.actions.saturating_add(1);
        }
        let answer = linked.ask(&conn, WAIT, |ask| Up::Do {
            thread,
            ask: Some(ask),
            heard,
            action: action.clone(),
        });
        answer.unwrap_or_else(|| {
            self.engine.lose(&conn);
            Some(self.refuse(&action, UNSURE))
        })
    }

    pub(super) fn request_save(&self, what: link::Save) -> Result<(), String> {
        self.save_with_stop(what, None)
    }

    pub(super) fn save_with_stop(
        &self,
        what: link::Save,
        stop: Option<&globe_core::git::Stop>,
    ) -> Result<(), String> {
        let (Some(linked), Some(conn)) = (&self.engine.0.linked, self.engine.conn()) else {
            return Err(LOST.into());
        };
        let timeout = if stop.is_some() {
            Duration::from_secs(660)
        } else {
            SAVING
        };
        let answer = linked.ask_until(&conn, timeout, stop, |ask| Up::Save {
            thread: self.id().to_owned(),
            ask,
            what,
        });
        match answer.flatten() {
            Some(Ok(_)) => Ok(()),
            Some(Err(Refusal::Failed(why))) => Err(why),
            _ => Err(LOST.into()),
        }
    }

    /// What happens to an action that no engine has answered, and `why`.
    fn refuse(&self, action: &Action, why: &str) -> Acted {
        // What was typed is kept, and goes with the next link.
        if let Action::KeepDraft(draft) = action {
            let kept = self.act(By::Desk, |inner| {
                inner.mirror.draft = Some(draft.clone());
                inner.mirror.unsaved = true;
                inner.thread.keep_draft(draft.clone())
            });
            return Ok(if kept { Done::Yes } else { Done::No });
        }
        // So are the settings of the space, which a window sets before it has a link.
        if matches!(
            action,
            Action::SetDefault(_)
                | Action::StartOn(_)
                | Action::StartWorkspace(_)
                | Action::SetInstructions(_)
        ) {
            return self.act(By::Desk, |inner| {
                let catalog = self.engine.catalog();
                inner.thread.perform(&catalog, action.clone())
            });
        }
        // So is what is on screen without its transcript, which says that it opens.
        if *action == Action::OpenTranscript {
            self.act(By::Desk, |inner| {
                inner.mirror.wants = true;
                inner.thread.open_transcript();
            });
            return Ok(Done::Yes);
        }
        if action.by_hand() {
            self.act(By::Desk, |inner| {
                inner.thread.report(why.into());
                inner.news.changed = true;
            });
        }
        Err(Refusal::Failed(why.into()))
    }

    /// Takes the copy off every list, and has the engine close the thread. Does
    /// not wait: the window closes empty threads by itself, at launch too.
    pub(super) fn close_copy(&self) {
        self.lock().closed = true;
        let parent = self.read(|t| t.record().side_chat_parent().map(str::to_owned));
        lock(&self.engine.0.lists).remove_thread(self.id(), parent.as_deref());
        if let Some(conn) = self.engine.conn() {
            let thread = self.slot.id.clone();
            conn.wire.push(Up::Close { thread });
        }
        self.engine.list(&self.slot.id, None, false);
    }
}

/// A window and its engine in this process, so that the desktop's tests can run
/// over a link.
#[cfg(feature = "test-support")]
pub(super) mod test_pair {
    use super::{Engine, Linked, Up, WAIT, Worker, lock};
    use crate::{archive::Archive, engine::Shared};
    use std::{
        cell::RefCell,
        os::unix::net::UnixStream,
        sync::{Arc, Weak},
        thread::{self, JoinHandle},
        time::Duration,
    };

    /// The engine a test's window is linked to.
    pub struct Peer {
        engine: Engine,
        serving: Option<JoinHandle<()>>,
    }

    pub fn wanted() -> bool {
        std::env::var_os("GLOBE_TEST_LINKED").is_some()
    }

    #[allow(clippy::expect_used)]
    pub fn open(worker: Option<Worker>, archive: Option<Archive>) -> Engine {
        let engine = Engine::start(worker, archive.clone(), None);
        let window = Engine::start(None, archive, Some(Linked::default()));
        let (near, far) = UnixStream::pair().expect("a pair of sockets");
        let serving = engine.clone();
        let serving = thread::spawn(move || {
            let _ = serving.serve(far, "test");
        });
        window.connect(near, "test").expect("a link");
        *lock(&window.0.peer) = Some(Peer {
            engine,
            serving: Some(serving),
        });
        OPEN.with(|open| open.0.borrow_mut().push(Arc::downgrade(&window.0)));
        window
    }

    /// A test view can retain both engines after the test thread exits.
    /// Ending only the socket leaves their reply workers waiting forever.
    struct Open(RefCell<Vec<Weak<Shared>>>);

    thread_local! {
        static OPEN: Open = const { Open(RefCell::new(Vec::new())) };
    }

    impl Drop for Open {
        fn drop(&mut self) {
            for window in self.0.take().iter().filter_map(Weak::upgrade) {
                Engine(window).shutdown();
            }
        }
    }

    impl super::Conn {
        /// A folder is checked on a thread of its own. The desktop's tests click
        /// what that opens right after they asked for it.
        pub(super) fn folders_checked(&self) {
            while !lock(&self.checking).is_empty() {
                thread::sleep(Duration::from_millis(1));
            }
        }
    }

    impl Engine {
        pub(in crate::engine) fn peer(&self) -> Option<Engine> {
            lock(&self.0.peer).as_ref().map(|peer| peer.engine.clone())
        }

        /// Waits until the engine has done everything asked before, and the
        /// copies have it. Does nothing without a link.
        pub fn sync(&self) {
            if let (Some(linked), Some(conn)) = (&self.0.linked, self.conn()) {
                let _ = linked.ask(&conn, WAIT, |ask| Up::Ping { ask });
                conn.folders_checked();
            }
        }

        /// Quits the engine at the other end of a test's link.
        pub(in crate::engine) fn stop_peer(&self) {
            let peer = lock(&self.0.peer).take();
            if let Some(mut peer) = peer {
                if let Some(serving) = peer.serving.take() {
                    let _ = serving.join();
                }
                peer.engine.shutdown();
                // Drain queued replies even if a view keeps a sender alive.
                peer.engine.0.replies.close();
                self.0.replies.close();
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::Heard;
    use super::{Down, Engine, Feed, Update, link};
    use crate::{history::Record, models::Model};
    use globe_core::session::{Command, Event};
    use std::{net::Shutdown, os::unix::net::UnixStream, path::PathBuf};

    /// Links to an engine that only greets.
    fn greeted(window: &Engine, before_ready: &[Down]) -> UnixStream {
        let (near, far) = UnixStream::pair().unwrap();
        let run = "one".into();
        link::write(
            &mut &far,
            &Down::Welcome {
                run,
                working: 0,
                crashed: false,
            },
        )
        .unwrap();
        for line in before_ready {
            link::write(&mut &far, line).unwrap();
        }
        let (ask, acted) = (super::READY, None);
        link::write(&mut &far, &Down::Acted { ask, acted }).unwrap();
        window.connect(near, "test").unwrap();
        far
    }

    #[test]
    fn a_linked_test_ends_both_engines_while_views_still_hold_them() {
        let held = std::thread::spawn(|| {
            let window = super::test_pair::open(None, None);
            let host = window.test_owner();
            assert!(host.has_window());
            [window, host].map(|engine| (engine.feed(), engine))
        })
        .join()
        .unwrap();

        for (feed, engine) in held {
            assert!(feed.is_closed(), "a view is still listening");
            assert!(
                engine.0.replies.is_closed(),
                "a reply worker is still waiting"
            );
        }
    }

    #[test]
    fn notification_clicks_during_linking_arrive_once_in_order() {
        let window = Engine::linked(None);
        let feed = window.feed();
        let click = |id: &str| serde_json::json!({ "Open": id });
        let early = ["one", "two"].map(|id| Down::Host(click(id)));
        let far = greeted(&window, &early);
        link::write(&mut &far, &Down::Host(click("three"))).unwrap();
        far.shutdown(Shutdown::Write).unwrap();

        for id in ["one", "two", "three"] {
            assert!(matches!(feed.recv_blocking(), Ok(Feed::Host(value)) if value == click(id)));
        }
        assert!(matches!(feed.recv_blocking(), Ok(Feed::Lost)));
    }

    /// The next link starts from what the copy held, so an event from the last
    /// one would be in it twice.
    #[test]
    fn a_line_of_an_earlier_link_changes_nothing() {
        let window = Engine::linked(None);
        let record = Record::new(PathBuf::from("/project"));
        let copy = window.adopt(record, Model::default());
        let update = || Update {
            thread: copy.id().to_owned(),
            whole: None,
            head: None,
            outline: None,
            events: vec![Event::Sent(Command::Prompt("Hello".into()))],
            passing: None,
            live: None,
            changed: true,
            notices: Vec::new(),
            heard: Heard::More,
            actions: 0,
        };
        let count = || copy.read(|thread| thread.record().session.event_count());

        let _engine = greeted(&window, &[]);
        let earlier = window.conn().unwrap();
        let queued = window.prepare_spaces_save();
        assert!(queued.available());
        window.apply(&earlier, update());
        assert_eq!(count(), 1);

        let _engine = greeted(&window, &[]);
        assert!(!queued.available());
        assert!(queued.commit(b"{}".to_vec(), vec![], None).is_err());
        window.apply(&earlier, update());
        assert_eq!(count(), 1, "the event was applied again");
        window.apply(&window.conn().unwrap(), update());
        assert_eq!(count(), 2);
    }
}
