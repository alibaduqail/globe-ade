//! The host owns the board logs. One loop orders window actions, authenticated
//! tool calls and engine receipts. A pending checkout never blocks the loop.

mod cloud;

use crate::{alerts::Alerts, connect::cloud::CloudLink, host, log::Log, notify::Notification};
use globe_connect::{alert::Alert, relay::now};
use globe_core::{
    git::checkout_root,
    session,
    workspace_files::{open_file, open_root},
};
use globe_engine::{
    archive::Saving,
    board::{
        Agent, Board, End, Entry, Fact, Refusal, Say, Seat, Seen, Step, TaskState, Team, Told, Who,
        check_username,
    },
    engine::{
        Accepted, BoardCall, Engine, Pending, Rejection, Settings, Space, ThreadHandle, space_id,
    },
    saved_file,
    thread::{Action, Thread},
};
use globe_remote::boards::{self as phones, Ask, Service, Watches};
use session::{Outcome, RequestId, TurnState};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const LOOK: Duration = Duration::from_secs(1);
const SOON: Duration = Duration::from_millis(50);
const STRANGER: &str = "This agent no longer has access to that board.";
const BUSY: &str = "Globe couldn’t reach the board. Please try again.";
const USERNAME: &str = "username";

enum Message {
    Wake,
    Say(Say),
    Phone(Box<Ask>),
    Call(BoardCall, mpsc::SyncSender<Result<String, String>>),
}

pub(crate) struct Boards {
    pub alerts: Arc<Alerts>,
    pub cloud: Arc<CloudLink>,
    inbox: Mutex<Option<mpsc::SyncSender<Message>>>,
    running: Mutex<Option<JoinHandle<()>>>,
    waiting: AtomicUsize,
    active: AtomicBool,
    open: AtomicBool,
    awake: AtomicBool,
    draining: AtomicBool,
}

impl Boards {
    pub fn start(
        engine: Engine,
        data: &Path,
        log: Log,
        wanted: Arc<AtomicBool>,
        show: impl Fn(Notification) + Send + 'static,
    ) -> io::Result<Arc<Self>> {
        let (inbox, messages) = mpsc::sync_channel(128);
        // Acknowledgements must not compete for the last slot in the bounded
        // request queue. A wake coalesces them, even if the queue is full.
        let (over, receipts) = mpsc::channel();
        let boards = Arc::new_cyclic(|weak: &std::sync::Weak<Self>| Self {
            alerts: Arc::new(Alerts::new({
                let weak = weak.clone();
                move |alert| {
                    if let Some(entry) = alert.entry {
                        let _ = over.send((alert.space, entry, alert.at));
                        if let Some(boards) = weak.upgrade() {
                            boards.wake();
                        }
                    }
                }
            })),
            cloud: Arc::new(CloudLink::new()),
            inbox: Mutex::new(Some(inbox)),
            running: Mutex::default(),
            waiting: AtomicUsize::new(0),
            active: AtomicBool::new(false),
            open: AtomicBool::new(false),
            awake: AtomicBool::new(false),
            draining: AtomicBool::new(false),
        });
        let calls = boards.clone();
        engine.on_board_call(move |call| {
            let (reply, answer) = mpsc::sync_channel(1);
            if !calls.send(Message::Call(call, reply)) {
                return Err(BUSY.into());
            }
            answer.recv_timeout(Duration::from_secs(30)).map_err(|_| {
                "Globe couldn't confirm the request. Check the board before retrying.".to_owned()
            })?
        });
        let folder = data.join("board").join("v1");
        let keeper = Keeper {
            cloud: cloud::Cloud::open(&folder, boards.cloud.clone()),
            watches: Watches::default(),
            receipts,
            username: saved_username(data, &folder, &log),
            engine,
            folder,
            front: boards.clone(),
            log,
            open: HashMap::new(),
            wanted,
            show: Box::new(show),
            refresh: Instant::now(),
        };
        let worker = thread::Builder::new()
            .name("boards".into())
            .spawn(move || keeper.run(&messages))?;
        *boards
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(worker);
        Ok(boards)
    }

    fn send(&self, message: Message) -> bool {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let inbox = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
        let rejected = match inbox.as_ref() {
            Some(inbox) => match inbox.try_send(message) {
                Ok(()) => return true,
                Err(mpsc::TrySendError::Full(m) | mpsc::TrySendError::Disconnected(m)) => m,
            },
            None => message,
        };
        drop(inbox);
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        if let Message::Phone(ask) = rejected {
            ask.busy();
        }
        false
    }

    pub fn service(self: &Arc<Self>) -> Service {
        let boards = self.clone();
        Arc::new(move |ask| {
            boards.send(Message::Phone(Box::new(ask)));
        })
    }

    pub fn say(&self, say: Say) -> Option<Told> {
        let (space, id) = match &say {
            Say::Cloud { space, .. }
            | Say::Team { space, .. }
            | Say::SaveMemory { space, .. }
            | Say::Pause { space }
            | Say::Clear { space, .. } => (space.clone(), None),
            Say::Did { space, id, .. } => (space.clone(), Some(id.clone())),
            Say::Name(_) => (String::new(), None),
        };
        if self.send(Message::Say(say)) {
            return None;
        }
        Some(Told::Refused {
            space,
            id,
            why: BUSY.into(),
        })
    }

    // The host already watches every thread for notifications. Many changes
    // can arrive while we handle a single receipt, so coalesce the wakeups.
    pub fn wake(&self) {
        if self.open.load(Ordering::Relaxed)
            && !self.awake.swap(true, Ordering::Relaxed)
            && !self.send(Message::Wake)
        {
            self.awake.store(false, Ordering::Relaxed);
        }
    }

    pub fn busy(&self) -> bool {
        self.waiting.load(Ordering::SeqCst) > 0 || self.active.load(Ordering::SeqCst)
    }

    pub fn drain(&self) {
        self.draining.store(true, Ordering::SeqCst);
    }

    pub fn shutdown(&self) {
        let worker = self
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(worker) = worker {
            // Closing the only sender lets the keeper finish every accepted
            // message, including those racing a window's final disconnect.
            self.inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let _ = worker.join();
        }
    }
}

/// A step that the engine has.
struct Carrying {
    change: String,
    who: Agent,
    starts: bool,
    /// Known before for a prompt.
    thread: Option<String>,
    stage: Stage,
}

/// How far a step is. The board notes it only once its prompt is in a saved
/// turn. A crash before that brings the step again, and the engine knows by the
/// change id whether the prompt went out.
enum Stage {
    Asked(Pending),
    /// The thread is there, and its worktree may still be made.
    Accepted(String),
    Saving(String, Saving),
    /// What to note. It stays until that is on the disk.
    Known(Result<String, Refusal>),
    /// Nothing for this host. The step comes again in the next one.
    Later,
}

/// How far the board was told of a thread.
struct Followed {
    thread: String,
    /// The turns whose end it was told of.
    ended: usize,
    /// The turns it knows of at all.
    began: usize,
    /// A step was carried out, so a turn has to come of it.
    asked: Option<RequestId>,
    expects: bool,
}

struct Open {
    project: PathBuf,
    board: Board,
    team: Team,
    memory: Option<String>,
    followed: BTreeMap<Agent, Followed>,
    carrying: Vec<Carrying>,
    // Notification receipts may also need to retry after a full disk.
    alerts: Vec<u64>,
    failure: Option<String>,
    /// Threads that an earlier host started and didn't note were looked for.
    searched: bool,
}

impl Open {
    fn threads(&self) -> Vec<(String, Agent)> {
        let state = self.board.state();
        let main = state.main.iter();
        let main = main.map(|main| (main.thread.clone(), Agent::Main));
        let tasks = state.tasks.iter().filter_map(|(id, task)| {
            let agent = Agent::Task(*id);
            if !task.state.open() && !state.running.contains(&agent) {
                return None;
            }
            Some((task.thread.clone()?, agent))
        });
        tasks.chain(main).collect()
    }

    fn owns(&self, who: Agent, thread: &ThreadHandle) -> bool {
        thread.read(|thread| {
            let record = thread.record();
            record.project == self.project && record.board_agent() == Some(who)
        })
    }

    fn recognizes(&self, agent: Agent, thread: &ThreadHandle) -> bool {
        if !self.owns(agent, thread) {
            return false;
        }
        if let Agent::Task(id) = agent
            && self
                .board
                .state()
                .tasks
                .get(&id)
                .is_none_or(|task| !task.state.open())
        {
            return false;
        }
        if self.thread_of(agent).as_deref() == Some(thread.id()) {
            return true;
        }
        // The provider can call back before the first receipt reaches the board.
        thread.read(|t| {
            t.record().deliveries.first().is_some_and(|delivery| {
                self.carrying
                    .iter()
                    .any(|step| step.starts && step.who == agent && step.change == delivery.id)
            })
        })
    }

    fn instructions(&self, who: Agent) -> String {
        self.board
            .brief()
            .instructions(Who::Agent(who), &self.name(who))
    }

    fn name(&self, who: Agent) -> String {
        match who {
            Agent::Main => "main".into(),
            Agent::Task(id) => {
                let task = self.board.state().tasks.get(&id);
                task.map_or(String::new(), |task| task.name.clone())
            }
        }
    }

    fn thread_of(&self, who: Agent) -> Option<String> {
        let state = self.board.state();
        match who {
            Agent::Main => state.main.as_ref().map(|main| main.thread.clone()),
            Agent::Task(id) => state.tasks.get(&id)?.thread.clone(),
        }
    }

    // A question can precede the transcript save of the main agent's first turn.
    fn main_thread(&self) -> Option<String> {
        let starting = self
            .carrying
            .iter()
            .find(|step| step.who == Agent::Main && step.starts);
        match starting.map(|step| &step.stage) {
            Some(Stage::Accepted(id) | Stage::Saving(id, _) | Stage::Known(Ok(id))) => {
                Some(id.clone())
            }
            _ => self.thread_of(Agent::Main),
        }
    }

    fn dropped(&self, who: Agent) -> bool {
        let Agent::Task(id) = who else { return false };
        let task = self.board.state().tasks.get(&id);
        task.is_none_or(|task| task.state == TaskState::Dropped)
    }

    /// The settings for the next prompt of a running agent. The team changes
    /// no permissions of an agent at work, and no provider of a sub-agent, since
    /// only that one knows the task.
    fn settings(&self, who: Agent, seen: &Settings) -> Settings {
        let seat: Option<&Seat> = match who {
            Agent::Main => Some(&self.team.main),
            Agent::Task(id) => {
                let task = self.board.state().tasks.get(&id);
                let seat = |task: &str| self.team.seats.iter().find(|seat| seat.name == task);
                task.and_then(|task| seat(&task.seat))
                    .filter(|seat| seat.model.same_provider(&seen.model))
            }
        };
        let Some(seat) = seat else {
            return seen.clone();
        };
        // A seat with no model of its own stays on the one that runs.
        let same = seat.model.id.is_none() && seat.model.same_provider(&seen.model);
        Settings {
            model: if same { &seen.model } else { &seat.model }.clone(),
            effort: seat.effort.clone(),
            permissions: seen.permissions,
        }
    }
}

/// What a thread shows, as far as a board needs it.
struct Look {
    /// For each turn that the board wasn't told the end of: whether the user
    /// began it, and how it ended.
    turns: Vec<(bool, Option<(End, String)>)>,
    busy: bool,
    asks: Option<RequestId>,
    error: Option<String>,
}

impl Look {
    fn at(thread: &Thread, after: usize) -> Self {
        let record = thread.record();
        let turns = record.session.turns().iter().enumerate().skip(after);
        let turns = turns.map(|(at, turn)| {
            let step = record.prompt_id(at).is_some_and(Board::is_step);
            let ended = match &turn.state {
                TurnState::Finished(how) => Some(ended(turn, how, thread.error())),
                _ => None,
            };
            (turn.prompt.is_some() && !step, ended)
        });
        Self {
            turns: turns.collect(),
            busy: thread.busy(),
            asks: thread
                .request_id()
                .filter(|_| thread.summary().needs_attention),
            error: thread.error().map(String::from),
        }
    }
}

/// Notes where a task's agent works, once its worktree is there.
fn place(board: &mut Board, who: Agent, thread: &ThreadHandle) -> Result<(), String> {
    let Agent::Task(task) = who else {
        return Ok(());
    };
    let known = board.state().tasks.get(&task);
    if known.is_none_or(|known| known.place.is_some()) {
        return Ok(());
    }
    let place = thread.read(|thread| {
        let folder = thread.working_directory().display().to_string();
        thread
            .branch_name()
            .map(|branch| (branch.to_owned(), folder))
    });
    place.map_or(Ok(()), |(branch, folder)| {
        board.see(Seen::Placed {
            task,
            branch,
            folder,
        })
    })
}

fn ended(turn: &session::Turn, how: &Outcome, error: Option<&str>) -> (End, String) {
    let error = turn.reason.as_deref().or(error);
    let error = error.unwrap_or_default().to_owned();
    match how {
        Outcome::Completed => {
            let texts = turn.items.iter().rev().filter_map(|item| {
                let session::ItemContent::Text(text) = &item.content else {
                    return None;
                };
                Some(text.clone())
            });
            (End::Done, texts.into_iter().next().unwrap_or_default())
        }
        Outcome::Failed { errors } if errors.is_empty() => (End::Failed, error),
        Outcome::Failed { errors } => (End::Failed, errors.join(" ")),
        // The program ended by itself, and the turn says why.
        Outcome::Abandoned if !error.is_empty() => (End::Failed, error),
        Outcome::Interrupted | Outcome::Abandoned => (End::Stopped, String::new()),
    }
}

fn refusal(why: Rejection) -> Refusal {
    match why {
        Rejection::NotFound => Refusal::Gone,
        // Somebody chose another model just then. It is asked again.
        Rejection::Busy | Rejection::SettingsChanged => Refusal::Busy,
        Rejection::ProviderMissing => Refusal::Failed(
            "Its program isn't installed. The user can install it in Settings.".into(),
        ),
        Rejection::CouldNotSave => {
            Refusal::Failed("Globe couldn't save the prompt, so nothing was sent.".into())
        }
        Rejection::OutcomeUnknown => Refusal::Failed(
            "Globe couldn't confirm delivery. Check the agent’s thread before trying again.".into(),
        ),
        Rejection::Invalid(why) => Refusal::Failed(why.into()),
        Rejection::Failed(why) => Refusal::Failed(why),
        Rejection::RequestClosed | Rejection::TurnEnded => Refusal::Busy,
    }
}

fn profile_file(
    folder: &Path,
    name: &str,
    limit: u64,
    forbidden: u32,
) -> io::Result<io::Take<fs::File>> {
    let file = open_file(&open_root(folder)?, name.as_ref())?;
    let meta = file.metadata()?;
    if meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.mode() & forbidden != 0
        || meta.len() > limit
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file.take(limit + 1))
}

fn username(folder: &Path) -> io::Result<Option<String>> {
    let mut file = match profile_file(folder, USERNAME, 32, 0o022) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    let mut name = String::new();
    file.read_to_string(&mut name)?;
    check_username(&name).map_err(|_| io::ErrorKind::InvalidData)?;
    Ok(Some(name))
}

/// An empty host file is the user's explicit choice. Only a missing one
/// permits the older Globe profile to supply the name used for mentions.
fn saved_username(data: &Path, folder: &Path, log: &Log) -> Option<String> {
    match username(folder) {
        Ok(Some(name)) => Some(name),
        Ok(None) => {
            #[derive(serde::Deserialize)]
            struct Profile {
                username: String,
            }
            let file = profile_file(data, "spaces.json", 16 << 20, 0o022).ok()?;
            let Profile { username } = serde_json::from_reader(io::BufReader::new(file)).ok()?;
            (!username.is_empty() && check_username(&username).is_ok()).then_some(username)
        }
        Err(error) => {
            log.line(&format!("couldn't read the username: {}", error.kind()));
            None
        }
    }
}

struct Keeper {
    engine: Engine,
    folder: PathBuf,
    cloud: cloud::Cloud,
    watches: Watches,
    receipts: mpsc::Receiver<(String, u64, u64)>,
    front: Arc<Boards>,
    log: Log,
    open: HashMap<String, Open>,
    username: Option<String>,
    wanted: Arc<AtomicBool>,
    show: Box<dyn Fn(Notification) + Send>,
    refresh: Instant,
}

impl phones::Boards for Keeper {
    fn spaces(&self) -> Vec<String> {
        self.open.keys().cloned().collect()
    }

    fn board(&mut self, space: &str) -> Option<&mut Board> {
        Some(&mut self.current(space).ok()?.board)
    }

    fn waits(&self, thread: &str) -> bool {
        self.engine
            .thread(thread)
            .is_some_and(|handle| handle.read(|t| t.summary().needs_attention))
    }

    fn username(&self) -> Option<String> {
        self.username.clone()
    }

    fn call_user(&mut self, name: &str) -> Result<(), String> {
        self.save_username(name)?;
        self.tell(Told::Name {
            name: self.username.clone(),
            problem: None,
        });
        Ok(())
    }
}

impl Keeper {
    fn run(mut self, messages: &mpsc::Receiver<Message>) {
        loop {
            let pending = self.open.values().any(|open| !open.carrying.is_empty());
            // Connect can send assistant news before a window opens a board.
            let received = messages.recv_timeout(if pending { SOON } else { LOOK });
            let message = match received {
                Err(RecvTimeoutError::Disconnected) => break,
                Ok(message) => Some(message),
                Err(RecvTimeoutError::Timeout) => None,
            };
            let counted = message.is_some();
            if catch_unwind(AssertUnwindSafe(|| {
                match message {
                    Some(Message::Say(say)) => self.said(say),
                    Some(Message::Phone(ask)) => {
                        let mut watches = std::mem::take(&mut self.watches);
                        watches.answer(*ask, &mut self);
                        self.watches = watches;
                    }
                    Some(Message::Call(call, reply)) => {
                        let _ = reply.send(self.call(call));
                    }
                    Some(Message::Wake) => self.front.awake.store(false, Ordering::Relaxed),
                    None => {}
                }
                self.advance();
            }))
            .is_err()
            {
                self.log.line("couldn't process a board update");
            }
            if counted {
                self.front.waiting.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    fn tell(&self, told: Told) {
        host::say(&self.engine, &crate::Say::Board(told));
    }

    fn save_username(&mut self, name: &str) -> Result<(), String> {
        check_username(name)?;
        for open in self.open.values() {
            open.team.check(name)?;
        }
        username(&self.folder)
            .map_err(|_| "Globe couldn’t read the saved username. The file is unchanged.")?;
        let saved = saved_file::prepare(&self.folder, |file| file.write_all(name.as_bytes()));
        let saved = saved.and_then(|file| {
            file.as_file().sync_all()?;
            file.persist(self.folder.join(USERNAME))?;
            Ok(())
        });
        saved.map_err(|_| "Globe couldn’t save this name.")?;
        self.username = Some(name.into());
        for open in self.open.values_mut() {
            open.board.set_user(name)?;
        }
        Ok(())
    }

    fn said(&mut self, say: Say) {
        let (space, id, done) = match say {
            Say::Cloud { space, ask } => {
                let done = self
                    .current(&space)
                    .map(drop)
                    .and_then(|()| self.cloud.ask(&space, ask));
                (space, None, done)
            }
            Say::Name(name) => {
                let problem = name.and_then(|name| self.save_username(&name).err());
                return self.tell(Told::Name {
                    name: self.username.clone(),
                    problem,
                });
            }
            Say::Team { space, team } => {
                let done = self.team(&space, team);
                (space, None, done)
            }
            Say::Did { space, id, fact } => {
                let done = self.did(&space, &id, fact);
                (space, Some(id), done)
            }
            Say::Pause { space } => {
                let done = self.current(&space).and_then(|open| open.board.pause());
                (space, None, done)
            }
            Say::Clear { space, last } => {
                let done = self.clear(&space, last);
                (space, None, done)
            }
            Say::SaveMemory { space, text, base } => {
                let done = self.current(&space).and_then(|open| {
                    open.board.save_memory(&text, Some(&base))?;
                    open.memory = Some(text.clone());
                    Ok(())
                });
                if done.is_ok() {
                    self.tell(Told::Memory {
                        space: space.clone(),
                        text,
                    });
                }
                (space, None, done)
            }
        };
        if let Err(why) = done {
            self.tell(Told::Refused { space, id, why });
        }
    }

    fn current(&mut self, space: &str) -> Result<&mut Open, String> {
        let open = self
            .open
            .get_mut(space)
            .ok_or("This project has no board open.")?;
        if !self
            .engine
            .spaces()
            .iter()
            .any(|known| known.root == open.project)
        {
            return Err("This project is no longer open.".into());
        }
        Ok(open)
    }

    fn did(&mut self, space: &str, id: &str, fact: Fact) -> Result<(), String> {
        let board = &mut self.current(space)?.board;
        let before = board.state().last;
        board.user(id, fact)?;
        if board.state().last == before {
            // The original acknowledgement may have gone to a lost window.
            let entries = board
                .entries()
                .map_err(|_| "Globe couldn't read the original post.")?;
            if let Some(entry) = entries
                .into_iter()
                .find(|entry| entry.by == globe_engine::board::By::User && entry.id == id)
            {
                self.tell(Told::Entry {
                    space: space.into(),
                    entry,
                });
            }
        }
        Ok(())
    }

    fn clear(&mut self, space: &str, last: u64) -> Result<(), String> {
        let engine = self.engine.clone();
        let open = self.current(space)?;
        if !open.carrying.is_empty()
            || open.threads().iter().any(|(id, who)| {
                engine
                    .thread(id)
                    .is_some_and(|thread| open.owns(*who, &thread) && thread.busy())
            })
        {
            return Err(
                "Wait for the board to finish its current turns before clearing it.".into(),
            );
        }
        open.board.can_clear(last)?;
        if open
            .board
            .state()
            .tasks
            .values()
            .any(|task| task.cloud_started)
        {
            self.cloud.clear(space)?;
        }
        let open = self.current(space)?;
        open.board.clear(last)?;
        open.followed.clear();
        open.alerts.clear();
        open.failure = None;
        self.watches.cleared(space);
        self.front.alerts.keep(|_, alert| alert.space != space);
        self.tell(Told::Cleared {
            space: space.into(),
        });
        Ok(())
    }

    fn team(&mut self, space: &str, mut team: Team) -> Result<(), String> {
        // Check names before pruning disconnected seats. A conflicting local
        // handle must not silently take a cloud assistant's assignments.
        team.check(self.username.as_deref().unwrap_or_default())?;
        if !team.cloud.is_empty() {
            self.cloud.check()?;
        }
        self.cloud.show_again(space);
        team.cloud
            .retain(|seat| self.cloud.has(&seat.assistant, seat.maker));
        let user = self.username.as_deref().unwrap_or_default();
        let project = self
            .engine
            .spaces()
            .into_iter()
            .find(|known| known.id() == space)
            .ok_or("This project is no longer open.")?
            .root;
        #[expect(
            clippy::disallowed_methods,
            reason = "The board runs off the window and holds no thread locks."
        )]
        let git = checkout_root(&project).is_some();
        let open = match self.open.entry(space.to_owned()) {
            std::collections::hash_map::Entry::Occupied(slot) => {
                let open = slot.into_mut();
                open.board.set_team(team.clone(), user, git)?;
                open.team = team;
                open.failure = None;
                open.memory = open.board.memory().ok();
                open
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                let mut board = Board::open(&self.folder, space).map_err(|error| {
                    self.log
                        .line(&format!("couldn't open a board: {}", error.kind()));
                    "Globe couldn't read this project's board. The file is unchanged."
                })?;
                board.set_team(team.clone(), user, git)?;
                slot.insert(Open {
                    project,
                    team,
                    memory: board.memory().ok(),
                    board,
                    followed: BTreeMap::new(),
                    carrying: Vec::new(),
                    alerts: Vec::new(),
                    failure: None,
                    searched: false,
                })
            }
        };
        let entries = open
            .board
            .entries()
            .map_err(|_| "Globe couldn't read this project's board.")?;
        let memory = open.memory.clone();
        self.snapshot(space, entries, memory);
        Ok(())
    }

    fn snapshot(&self, space: &str, entries: Vec<Entry>, memory: Option<String>) {
        // Reserve room for the envelope. Count escaped JSON bytes, not text characters.
        const BUDGET: usize = (256 << 10) - 512;
        let mut first = Some(memory);
        let mut bytes = serde_json::to_vec(&first).map_or(0, |data| data.len());
        let mut batch = Vec::new();
        let mut flush = |entries| {
            self.tell(match first.take() {
                Some(memory) => Told::Board {
                    space: space.into(),
                    entries,
                    memory,
                },
                None => Told::Chunk {
                    space: space.into(),
                    entries,
                },
            })
        };
        for entry in entries {
            let size = serde_json::to_vec(&entry).map_or(BUDGET, |data| data.len() + 1);
            if batch.len() == 100 || bytes + size > BUDGET {
                flush(std::mem::take(&mut batch));
                bytes = 0;
            }
            batch.push(entry);
            bytes += size;
        }
        flush(batch);
    }

    fn call(&mut self, call: BoardCall) -> Result<String, String> {
        let handle = self.engine.thread(&call.thread).ok_or(STRANGER)?;
        let space = handle.read(|thread| space_id(&thread.record().project));
        let open = self.current(&space).map_err(|_| STRANGER)?;
        if !handle.allows_board(&call.key, call.agent) || !open.recognizes(call.agent, &handle) {
            return Err(STRANGER.into());
        }
        place(&mut open.board, call.agent, &handle)?;
        let id = format!("{}:{}", call.thread, call.id);
        open.board
            .call_id(Who::Agent(call.agent), &call.name, &call.arguments, &id)
    }

    fn advance(&mut self) {
        let mut active = false;
        let refresh = self.refresh.elapsed() >= LOOK;
        if refresh {
            self.refresh = Instant::now();
        }
        if self.open.is_empty() {
            self.cloud();
        } else {
            let projects: HashMap<_, _> = self
                .engine
                .spaces()
                .into_iter()
                .map(|space| (space.id(), space))
                .collect();
            self.open.retain(|space, open| {
                let keep = projects
                    .get(space)
                    .is_some_and(|project| project.root == open.project);
                if !keep {
                    self.watches.cleared(space);
                }
                keep
            });
            for (space, entry, at) in self.receipts.try_iter() {
                if let Some(open) = self.open.get_mut(&space)
                    && open
                        .board
                        .state()
                        .posts
                        .get(&entry)
                        .is_some_and(|post| post.at_ms == at)
                {
                    open.alerts.push(entry);
                }
            }
            self.cloud();
            let mut boards = std::mem::take(&mut self.open);
            for (space, open) in &mut boards {
                let Some(project) = projects.get(space) else {
                    continue;
                };
                let before = open.team.cloud.len();
                open.team
                    .cloud
                    .retain(|seat| self.cloud.has(&seat.assistant, seat.maker));
                if open.team.cloud.len() != before {
                    open.board.remove_cloud_seats(&open.team.cloud);
                }
                // One damaged project must not detach every other board.
                let update = catch_unwind(AssertUnwindSafe(|| {
                    if refresh {
                        self.remember(space, open);
                    }
                    if !self.engine.loading(Some(&open.project)) {
                        self.go_on(space, project, open)?;
                    }
                    if refresh && self.cloud.delayed() {
                        let delayed: Vec<_> = open
                            .board
                            .cloud_steps()
                            .filter_map(|step| {
                                let at = open.board.state().posts.get(&step.task.0)?.at_ms;
                                (now().saturating_sub(at) >= 60_000).then_some(step.task)
                            })
                            .collect();
                        for task in delayed {
                            open.board.cloud_delayed(task)?;
                        }
                    }
                    Ok::<(), String>(())
                }));
                let result =
                    update.unwrap_or_else(|_| Err("Globe couldn't update this board.".into()));
                let failure = result.err();
                if let Some(why) = failure.as_ref().filter(|_| failure != open.failure) {
                    self.tell(Told::Refused {
                        space: space.clone(),
                        id: None,
                        why: why.clone(),
                    });
                }
                open.failure = failure;
                self.publish(space, open);
                active |= !open.carrying.is_empty() || !open.board.state().running.is_empty();
            }
            self.open = boards;
            self.front.alerts.keep(|_, alert| {
                let Some(open) = self.open.get(&alert.space) else {
                    return false;
                };
                match (alert.entry, &alert.thread) {
                    (Some(entry), _) => open.board.needs_alert(entry),
                    (None, Some(thread)) => phones::Boards::waits(self, thread),
                    _ => false,
                }
            });
        }
        // The owner name can change before a project opens its first board.
        let mut watches = std::mem::take(&mut self.watches);
        watches.look(self);
        self.watches = watches;
        self.front
            .open
            .store(!self.open.is_empty(), Ordering::Relaxed);
        self.front.active.store(active, Ordering::SeqCst);
    }

    fn go_on(&self, space: &str, project: &Space, open: &mut Open) -> Result<(), String> {
        if !open.searched {
            // Archived chats can still hold receipts. Release the inventory
            // lock before reading a thread or writing any recovery entry.
            let handles = if open.board.has_pending_steps() {
                self.engine
                    .with_project_threads(&project.root, std::convert::identity)
            } else {
                Vec::new()
            };
            for handle in handles {
                let (role, changes) = handle.read(|thread| {
                    let record = thread.record();
                    let changes = record
                        .deliveries
                        .iter()
                        .filter(|delivery| Board::is_step(&delivery.id))
                        .map(|delivery| delivery.id.clone())
                        .collect::<Vec<_>>();
                    (record.board_agent(), changes)
                });
                for change in changes {
                    open.board.check_delivery(&change, role, handle.id())?;
                }
            }
            open.searched = true;
        }
        self.collect(open)?;
        self.follow(space, open)?;
        loop {
            while let Some(&entry) = open.alerts.last() {
                open.board.see(Seen::Alerted { entry })?;
                open.alerts.pop();
            }
            self.publish(space, open);
            if self.front.draining.load(Ordering::SeqCst) {
                return Ok(());
            }
            let steps = open.board.steps()?;
            if steps.is_empty() {
                return Ok(());
            }
            for step in steps {
                self.carry(space, open, step);
            }
        }
    }

    fn publish(&self, space: &str, open: &mut Open) {
        for (entry, receipts) in open.board.news_with_receipts() {
            self.watches.news(space, &open.board, &entry, receipts);
            if let Fact::Moved {
                task,
                to: TaskState::Dropped,
                ..
            } = &entry.fact
            {
                let who = Agent::Task(*task);
                if let Some(thread) = open.thread_of(who) {
                    self.stop(open, who, &thread);
                }
            }
            self.tell(Told::Entry {
                space: space.into(),
                entry,
            });
        }
    }

    fn stop(&self, open: &Open, who: Agent, id: &str) {
        if let Some(thread) = self.engine.thread(id)
            && open.owns(who, &thread)
            && thread.busy()
        {
            let _ = thread.desk(Action::Stop);
        }
    }

    fn remember(&self, space: &str, open: &mut Open) {
        let Ok(text) = open.board.memory() else {
            return;
        };
        if open.memory.as_ref() != Some(&text) {
            open.memory = Some(text.clone());
            self.tell(Told::Memory {
                space: space.into(),
                text,
            });
        }
    }

    fn carry(&self, space: &str, open: &mut Open, step: Step) {
        let carrying = match step {
            Step::Alert {
                entry,
                needed,
                title,
                text,
            } => {
                if !open.board.needs_alert(entry) {
                    open.alerts.push(entry);
                    return;
                }
                if needed
                    && self.wanted.load(Ordering::Relaxed)
                    && !self.engine.has_window()
                    && let Some(thread) = open.main_thread()
                {
                    (self.show)(Notification {
                        thread,
                        title: "Message board".into(),
                        body: "Your team needs an answer.".into(),
                    });
                }
                let post = open.board.state().posts.get(&entry);
                self.front.alerts.put(
                    needed,
                    Alert {
                        at: post.map_or_else(now, |post| post.at_ms),
                        space: space.into(),
                        entry: Some(entry),
                        task: post.and_then(|post| post.task).map(|task| task.0),
                        thread: None,
                        title,
                        text,
                    },
                );
                return;
            }
            Step::Start {
                change,
                who,
                seat,
                prompt,
            } => {
                let title = match who {
                    Agent::Main => "Main agent",
                    Agent::Task(id) => open
                        .board
                        .state()
                        .tasks
                        .get(&id)
                        .map_or("Board task", |task| task.title.as_str()),
                };
                let settings = Settings {
                    model: seat.model,
                    effort: seat.effort,
                    permissions: seat.permissions,
                };
                let pending = self.engine.start_board_thread(
                    &change,
                    space,
                    &prompt,
                    settings,
                    who,
                    title,
                    open.instructions(who),
                );
                Carrying {
                    change,
                    who,
                    starts: true,
                    thread: None,
                    stage: Stage::Asked(pending),
                }
            }
            Step::Prompt { change, to, prompt } => {
                let thread = open.thread_of(to);
                let stage = thread
                    .as_ref()
                    .and_then(|id| self.engine.thread(id))
                    .filter(|handle| open.owns(to, handle))
                    .map_or(Stage::Known(Err(Refusal::Gone)), |handle| {
                        let models = self.engine.models();
                        let seen = handle.read(|t| Settings {
                            model: t.model(&models),
                            effort: t.level(&models),
                            permissions: t.record().permissions,
                        });
                        Stage::Asked(self.engine.send_board_prompt(
                            &change,
                            handle.id(),
                            &prompt,
                            open.settings(to, &seen),
                            &seen,
                            to,
                            open.instructions(to),
                        ))
                    });
                Carrying {
                    change,
                    who: to,
                    starts: false,
                    thread,
                    stage,
                }
            }
        };
        open.carrying.push(carrying);
    }

    fn collect(&self, open: &mut Open) -> Result<(), String> {
        let mut at = 0;
        while let Some(step) = open.carrying.get(at) {
            if let Some(next) = self.further(open, step) {
                if let Some(step) = open.carrying.get_mut(at) {
                    step.stage = next;
                }
                continue;
            }
            let Stage::Known(result) = &step.stage else {
                at += 1;
                continue;
            };
            let change = step.change.clone();
            let result = result.clone();
            open.board.see(match result.clone() {
                Ok(thread) => Seen::Done { change, thread },
                Err(why) => Seen::Refused { change, why },
            })?;
            let step = open.carrying.remove(at);
            if let Ok(thread) = result {
                self.carried(open, &step, thread);
            }
        }
        Ok(())
    }

    fn further(&self, open: &Open, step: &Carrying) -> Option<Stage> {
        let unknown = || Stage::Known(Err(refusal(Rejection::OutcomeUnknown)));
        match &step.stage {
            Stage::Asked(pending) => {
                if pending.is_empty() && !pending.is_closed() {
                    return None;
                }
                Some(match pending.try_recv() {
                    Ok(Ok(Accepted::ThreadStarted(thread))) => Stage::Accepted(thread),
                    Ok(Ok(Accepted::Started)) => {
                        step.thread.clone().map_or_else(unknown, Stage::Accepted)
                    }
                    Ok(Err(Rejection::Busy)) if self.front.draining.load(Ordering::SeqCst) => {
                        Stage::Later
                    }
                    Ok(Err(why)) => Stage::Known(Err(refusal(why))),
                    _ => unknown(),
                })
            }
            Stage::Accepted(id) => {
                let Some(thread) = self
                    .engine
                    .thread(id)
                    .filter(|thread| open.owns(step.who, thread))
                else {
                    return Some(Stage::Known(Err(Refusal::Gone)));
                };
                if open.dropped(step.who) {
                    self.stop(open, step.who, id);
                }
                let (delivered, busy, error) = thread.read(|t| {
                    let delivered = t
                        .record()
                        .deliveries
                        .iter()
                        .any(|d| d.id == step.change && d.turn.is_some());
                    (delivered, t.busy(), t.error().map(str::to_owned))
                });
                if !delivered {
                    if busy {
                        return None;
                    }
                    // A recorded delivery without a turn can mean the provider
                    // already read it. Never invent a new id to force a retry.
                    return Some(
                        error.map_or_else(unknown, |why| Stage::Known(Err(Refusal::Failed(why)))),
                    );
                }
                Some(
                    thread
                        .store()
                        .map_or_else(unknown, |saving| Stage::Saving(id.clone(), saving)),
                )
            }
            Stage::Saving(id, saving) => {
                if saving.is_empty() && !saving.is_closed() {
                    return None;
                }
                Some(match saving.try_recv() {
                    Ok(Ok(())) => Stage::Known(Ok(id.clone())),
                    _ => unknown(),
                })
            }
            Stage::Known(_) | Stage::Later => None,
        }
    }

    fn carried(&self, open: &mut Open, step: &Carrying, thread: String) {
        // After a restart the turn can be an old one, whose end nobody noted.
        let turn = self.engine.thread(&thread).map_or(0, |handle| {
            handle.read(|t| {
                let record = t.record();
                let mut sent = record.deliveries.iter();
                let sent = sent.find(|delivery| delivery.id == step.change);
                let turns = record.session.turns().len();
                sent.and_then(|delivery| delivery.turn).unwrap_or(turns)
            })
        });
        let before = open.followed.remove(&step.who);
        let before = before.filter(|followed| followed.thread == thread);
        let followed = Followed {
            ended: before.as_ref().map_or(turn, |f| f.ended.min(turn)),
            began: before.as_ref().map_or(turn, |f| f.began),
            asked: before.and_then(|followed| followed.asked),
            expects: true,
            thread,
        };
        if open.dropped(step.who) {
            self.stop(open, step.who, &followed.thread);
        }
        open.followed.insert(step.who, followed);
    }

    /// Tells the board what its agents did, by comparing what it knows with what
    /// their threads show. So it needs no event, and finds what happened before
    /// a restart.
    fn follow(&self, space: &str, open: &mut Open) -> Result<(), String> {
        for (thread, who) in open.threads() {
            if !open.board.waits_for(who) {
                self.look(space, open, who, thread)?;
            }
        }
        Ok(())
    }

    fn look(&self, space: &str, open: &mut Open, who: Agent, thread: String) -> Result<(), String> {
        let running = |open: &Open| open.board.state().running.contains(&who);
        let Some(handle) = self
            .engine
            .thread(&thread)
            .filter(|handle| open.owns(who, handle))
        else {
            return match running(open) {
                true => open.board.see(Seen::Ended {
                    who,
                    how: End::Stopped,
                    by_user: false,
                    text: String::new(),
                }),
                false => Ok(()),
            };
        };
        let (opened, failed) = handle.read(|t| (t.record().opened(), t.error().is_some()));
        if !opened && !failed {
            // No agent runs there. Only a prompt that went out just before a
            // restart can have an end that the board wasn't told.
            if running(open) {
                drop(handle.opened());
            }
            return Ok(());
        }
        let known = open.followed.get(&who).filter(|f| f.thread == thread);
        if known.is_none() {
            // Turns that ended before this host, or before the board, are over.
            let ended = handle.read(|t| {
                let turns = t.record().session.turns().iter();
                turns
                    .take_while(|turn| matches!(turn.state, TurnState::Finished(_)))
                    .count()
            });
            let followed = Followed {
                thread,
                ended,
                began: ended,
                asked: None,
                expects: false,
            };
            open.followed.insert(who, followed);
        }
        let Some(followed) = open.followed.get_mut(&who) else {
            return Ok(());
        };
        let look = handle.read(|t| Look::at(t, followed.ended));
        place(&mut open.board, who, &handle)?;
        for (by_user, ended) in look.turns {
            let at = followed.ended;
            if followed.began <= at {
                open.board.see(Seen::Began { who, by_user })?;
                followed.began = at + 1;
            }
            let Some((how, text)) = ended else { break };
            open.board.see(Seen::Ended {
                who,
                how,
                by_user,
                text,
            })?;
            followed.ended = at + 1;
            followed.expects = false;
        }
        if look.asks != followed.asked {
            followed.asked = look.asks;
            if followed.asked.is_some() {
                self.front.alerts.put(
                    true,
                    Alert {
                        at: now(),
                        space: space.into(),
                        entry: None,
                        task: None,
                        thread: Some(followed.thread.clone()),
                        title: "An agent needs your answer".into(),
                        text: "Open the chat to review the request.".into(),
                    },
                );
            }
        }
        if !look.busy && open.board.state().running.contains(&who) {
            // No turn came, or something else kept the thread busy.
            let (how, text) = match look.error {
                Some(why) if followed.expects => (End::Failed, why),
                None if followed.expects => (End::Stopped, String::new()),
                _ => (End::Done, String::new()),
            };
            open.board.see(Seen::Ended {
                who,
                how,
                by_user: false,
                text,
            })?;
            followed.expects = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
