//! The boards of the spaces, while the host runs. One OS thread owns them all.
//! It hears what windows and agents say and that something changed in the
//! engine, tells each board what became of its agents, and carries out the
//! steps that follow. It never waits for an agent, a worktree or a window.

mod cloud;
mod kits;

use crate::{
    Said,
    alerts::Alerts,
    log::Log,
    tools::{self, Desk, Server},
};
use globe_connect::{alert::Alert, relay::now};
use globe_core::{git::checkout_root, session};
use globe_engine::{
    archive::Saving,
    board::{
        Agent, Board, Brief, End, Fact, Refusal, Say, Seat, Seen, Step, TaskState, Team, Told, Who,
        check_username,
    },
    engine::{Accepted, Engine, Pending, Rejection, Settings, ThreadHandle},
    saved_file,
    thread::{Action, Thread},
};
use globe_remote::boards::{self as phones, Ask, Service, Watches};
use kits::{Agents, Holder, Kits};
use serde_json::Value;
use session::{Outcome, RequestId, TurnState};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// How often it looks for what nobody reports, such as an edited memory file.
const LOOK: Duration = Duration::from_secs(1);
/// The same, while the engine has a step whose result isn't known.
const SOON: Duration = Duration::from_millis(50);

const STRANGER: &str = "The Globe board does not recognize this agent.";
const CLOSING: &str = "Globe is closing. Nothing was changed.";

enum Message {
    /// Something in the engine changed.
    Wake,
    Say(Say),
    Call {
        key: String,
        tool: String,
        arguments: Value,
        reply: mpsc::SyncSender<Result<String, String>>,
    },
    /// From a phone.
    Phone(Ask),
    /// The user's phones have this alert, or it needs none.
    Alerted {
        space: String,
        entry: u64,
    },
    Stop,
}

/// What the rest of the host has of the loop.
struct Front {
    inbox: mpsc::Sender<Message>,
    /// The messages that the loop hasn't dealt with.
    waiting: AtomicUsize,
    /// A step is under way, or a turn's end isn't noted.
    active: AtomicBool,
    draining: AtomicBool,
}

impl Front {
    fn send(&self, message: Message) {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        if self.inbox.send(message).is_err() {
            self.waiting.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// What agents reach through their bridge.
struct Counter {
    front: Arc<Front>,
    kits: Mutex<Option<Arc<Kits>>>,
}

impl Counter {
    fn kits(&self) -> Option<Arc<Kits>> {
        let kits = self.kits.lock().unwrap_or_else(PoisonError::into_inner);
        kits.clone()
    }
}

impl Desk for Counter {
    fn tools(&self, key: &str) -> Option<Value> {
        let holder = self.kits()?.holder(key)?;
        Some(globe_engine::board::tools(holder.who))
    }

    fn call(&self, key: &str, tool: &str, arguments: &Value) -> Result<String, String> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.front.send(Message::Call {
            key: key.into(),
            tool: tool.into(),
            arguments: arguments.clone(),
            reply,
        });
        answer.recv().unwrap_or_else(|_| Err(CLOSING.into()))
    }
}

/// The boards, as the host's life drives them.
pub(crate) struct Boards {
    front: Arc<Front>,
    /// What waits for Globe Connect.
    pub alerts: Arc<Alerts>,
    pub cloud: Arc<crate::connect::cloud::CloudLink>,
    /// Gone after [`Boards::shutdown`].
    running: Mutex<Option<(Server, JoinHandle<()>)>>,
}

impl Boards {
    /// Call it before any thread is taken in. `program` runs as the bridge, and
    /// `folder` is private.
    pub fn start(
        engine: Engine,
        data: &Path,
        program: PathBuf,
        folder: PathBuf,
        log: Log,
    ) -> io::Result<Arc<Self>> {
        let (inbox, messages) = mpsc::channel();
        let front = Arc::new(Front {
            inbox,
            waiting: AtomicUsize::new(0),
            active: AtomicBool::new(false),
            draining: AtomicBool::new(false),
        });
        let counter = Arc::new(Counter {
            front: front.clone(),
            kits: Mutex::default(),
        });
        let server = tools::start(data, counter.clone())?;
        let socket = server.path.to_str();
        let socket = socket.ok_or_else(|| io::Error::other("The socket's path is not text."))?;
        let kits = Arc::new(Kits::new(program, socket.into(), folder));
        *counter.kits.lock().unwrap_or_else(PoisonError::into_inner) = Some(kits.clone());
        engine.set_outfit(kits.clone());

        let (watched, woken) = (engine.clone(), front.clone());
        let watch = thread::Builder::new().name("board watch".into());
        watch.spawn(move || {
            // A watch that fell behind ends. The loop compares everything each
            // time it wakes, so a new one misses nothing.
            loop {
                let changes = watched.watch_threads().changes;
                woken.send(Message::Wake);
                while changes.recv_blocking().is_ok() {
                    while changes.try_recv().is_ok() {}
                    woken.send(Message::Wake);
                }
            }
        })?;

        let over = front.clone();
        let alerts = Arc::new(Alerts::new(move |alert| {
            // One about a permission is on no board.
            if let Some(entry) = alert.entry {
                let space = alert.space;
                over.send(Message::Alerted { space, entry });
            }
        }));
        let folder = data.join("board").join("v1");
        let cloud = Arc::new(crate::connect::cloud::CloudLink::new());
        let keeper = Keeper {
            engine,
            username: saved_username(&folder.join(USERNAME), &log),
            cloud: cloud::Cloud::open(&folder, cloud.clone()),
            folder,
            kits,
            front: front.clone(),
            log,
            open: HashMap::new(),
            watches: Arc::default(),
            alerts: alerts.clone(),
        };
        let keep = thread::Builder::new().name("boards".into());
        let keep = keep.spawn(move || keeper.run(&messages))?;
        Ok(Arc::new(Self {
            front,
            alerts,
            cloud,
            running: Mutex::new(Some((server, keep))),
        }))
    }

    pub fn say(&self, say: Say) {
        self.front.send(Message::Say(say));
    }

    /// Takes what the phones ask.
    pub fn service(&self) -> Service {
        let front = self.front.clone();
        Arc::new(move |ask| front.send(Message::Phone(ask)))
    }

    /// Whether a step is due or under way. The host stays until then.
    pub fn busy(&self) -> bool {
        // In this order: the loop says that it is active before it counts a
        // message as dealt with.
        self.front.waiting.load(Ordering::SeqCst) > 0 || self.front.active.load(Ordering::SeqCst)
    }

    /// Takes no more steps. Agents can still report, and how the running turns
    /// end is noted. Call it before the engine's.
    pub fn drain(&self) {
        self.front.draining.store(true, Ordering::SeqCst);
    }

    /// Ends the listener and the loop. What is due stays on the boards for the
    /// next host. Call it before the engine's.
    pub fn shutdown(&self) {
        self.drain();
        let running = self.running.lock();
        let running = running.unwrap_or_else(PoisonError::into_inner).take();
        if let Some((server, keep)) = running {
            drop(server);
            self.front.send(Message::Stop);
            let _ = keep.join();
        }
    }
}

/// A step that the engine has.
struct Carrying {
    change: String,
    who: Agent,
    starts: bool,
    /// The change id that the engine got.
    sent: String,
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
    expects: bool,
    /// The last request that the user was told of.
    asked: Option<RequestId>,
}

struct Open {
    project: PathBuf,
    board: Board,
    team: Team,
    brief: Brief,
    followed: BTreeMap<Agent, Followed>,
    carrying: Vec<Carrying>,
    /// Threads that an earlier host started and didn't note were looked for.
    searched: bool,
}

impl Open {
    fn threads(&self) -> Agents {
        let state = self.board.state();
        let main = state.main.iter();
        let main = main.map(|main| (main.thread.clone(), (Agent::Main, "main".into())));
        let tasks = state.tasks.iter().filter_map(|(id, task)| {
            let agent = (Agent::Task(*id), task.name.clone());
            Some((task.thread.clone()?, agent))
        });
        tasks.chain(main).collect()
    }

    fn starting(&self) -> Agents {
        let starts = self.carrying.iter().filter(|step| step.starts);
        let named = starts.map(|step| (step.change.clone(), (step.who, self.name(step.who))));
        named.collect()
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
    error: Option<String>,
    asks: Option<RequestId>,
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
            error: thread.error().map(String::from),
            asks: thread
                .request_id()
                .filter(|_| thread.summary().needs_attention),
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
        Rejection::NotFound | Rejection::Archived => Refusal::Gone,
        // Somebody chose another model just then. It is asked again.
        Rejection::Busy | Rejection::SettingsChanged => Refusal::Busy,
        Rejection::ProviderMissing => Refusal::Failed(
            "Its program isn't installed. The user can install it in Settings.".into(),
        ),
        Rejection::CouldNotSave => {
            Refusal::Failed("Globe couldn't save the prompt, so nothing was sent.".into())
        }
        Rejection::OutcomeUnknown => Refusal::Failed(
            "Globe closed as a prompt went out, so the agent may have read it already.".into(),
        ),
        Rejection::Invalid(why) => Refusal::Failed(why.into()),
        Rejection::Failed(why) => Refusal::Failed(why),
        Rejection::RequestClosed | Rejection::TurnEnded => Refusal::Busy,
    }
}

/// The file in the folder of the boards that says what agents call the user.
const USERNAME: &str = "username";

/// Without a file nobody was asked yet. An empty one means no name.
fn saved_username(file: &Path, log: &Log) -> Option<String> {
    match fs::read_to_string(file) {
        Ok(name) => check_username(&name).is_ok().then_some(name),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            log.line(&format!("couldn't read the username: {}", error.kind()));
            None
        }
    }
}

/// The loop, and all that only it has.
struct Keeper {
    engine: Engine,
    cloud: cloud::Cloud,
    /// Holds a folder for each space.
    folder: PathBuf,
    kits: Arc<Kits>,
    front: Arc<Front>,
    log: Log,
    /// The boards of the spaces that a window named, by space.
    open: HashMap<String, Open>,
    /// What agents write after `@` to reach the user.
    username: Option<String>,
    /// The phones that show a board. Only this thread takes the lock.
    watches: Arc<Mutex<Watches>>,
    alerts: Arc<Alerts>,
}

/// What the phones may do here.
impl phones::Boards for Keeper {
    fn spaces(&self) -> Vec<String> {
        self.open.keys().cloned().collect()
    }

    fn board(&mut self, space: &str) -> Option<&mut Board> {
        Some(&mut self.open.get_mut(space)?.board)
    }

    fn waits(&self, thread: &str) -> bool {
        let thread = self.engine.thread(thread);
        thread.is_some_and(|thread| thread.read(|t| t.summary().needs_attention))
    }

    fn username(&self) -> Option<String> {
        self.username.clone()
    }

    fn call_user(&mut self, name: &str) -> Result<(), String> {
        check_username(name)?;
        for open in self.open.values() {
            open.team.check(name)?;
        }
        let saved = saved_file::prepare(&self.folder, |file| file.write_all(name.as_bytes()));
        let saved = saved.and_then(|file| Ok(file.persist(self.folder.join(USERNAME))?));
        saved.map_err(|_| "Globe couldn’t save this name.")?;
        self.username = Some(name.into());
        for open in self.open.values_mut() {
            open.board.set_user(name)?;
            open.brief = open.board.brief();
        }
        for open in self.open.values() {
            self.outfit(open);
        }
        self.tell_name(None);
        Ok(())
    }
}

impl Keeper {
    fn run(mut self, messages: &mpsc::Receiver<Message>) {
        loop {
            let carrying = self.open.values().any(|open| {
                let mut steps = open.carrying.iter();
                steps.any(|step| !matches!(step.stage, Stage::Known(_) | Stage::Later))
            });
            let message = messages.recv_timeout(if carrying { SOON } else { LOOK });
            let (message, stop) = match message {
                Ok(message) => (Some(message), false),
                Err(RecvTimeoutError::Timeout) => (None, false),
                Err(RecvTimeoutError::Disconnected) => (None, true),
            };
            let stop = stop || matches!(message, Some(Message::Stop));
            let counted = message.is_some();
            // A bug in what one message leads to must not end every board. The
            // log has its place already.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                self.hear(message);
                self.advance();
            }));
            if counted {
                self.front.waiting.fetch_sub(1, Ordering::SeqCst);
            }
            if stop {
                return;
            }
        }
    }

    fn hear(&mut self, message: Option<Message>) {
        match message {
            Some(Message::Say(say)) => self.said(say),
            Some(Message::Call {
                key,
                tool,
                arguments,
                reply,
            }) => {
                let _ = reply.send(self.call(&key, &tool, &arguments));
            }
            Some(Message::Phone(ask)) => {
                let watches = self.watches.clone();
                let mut watches = watches.lock().unwrap_or_else(PoisonError::into_inner);
                watches.answer(ask, self);
            }
            Some(Message::Alerted { space, entry }) => {
                // An error is a full disk. The next host tells the phones again.
                let _ = self.with(&space, |board| board.see(Seen::Alerted { entry }));
            }
            Some(Message::Wake | Message::Stop) | None => {}
        }
    }

    fn tell(&self, told: Told) {
        if let Ok(said) = serde_json::to_value(Said::Board(told)) {
            self.engine.tell_window_of_host(said);
        }
    }

    fn tell_name(&self, problem: Option<String>) {
        let name = self.username.clone();
        self.tell(Told::Name { name, problem });
    }

    fn said(&mut self, say: Say) {
        let (space, id, done) = match say {
            Say::Cloud { space, ask } => {
                let done = self.cloud.ask(&space, ask);
                (space, None, done)
            }
            Say::Name(name) => {
                let problem = name.map(|name| phones::Boards::call_user(self, &name));
                // A name that was taken is told already.
                return match problem {
                    Some(Ok(())) => {}
                    problem => self.tell_name(problem.and_then(Result::err)),
                };
            }
            Say::Team { space, team } => {
                let done = self.team(&space, team);
                (space, None, done)
            }
            Say::Did { space, id, fact } => {
                let done = self.with(&space, |board| board.user(&id, fact));
                (space, Some(id), done)
            }
            Say::SaveMemory { space, text, base } => {
                let done = self.with(&space, |board| board.save_memory(&text, Some(&base)));
                (space, None, done)
            }
        };
        if let Err(why) = done {
            self.tell(Told::Refused { space, id, why });
        }
    }

    fn with(
        &mut self,
        space: &str,
        act: impl FnOnce(&mut Board) -> Result<(), String>,
    ) -> Result<(), String> {
        let open = self.open.get_mut(space);
        act(&mut open.ok_or("This space has no board yet.")?.board)
    }

    /// A window says who works in a space, which also opens its board.
    fn team(&mut self, space: &str, mut team: Team) -> Result<(), String> {
        self.cloud.show_again(space);

        team.cloud
            .retain(|seat| self.cloud.has(&seat.assistant, seat.maker));

        let user = self.username.clone().unwrap_or_default();
        // A phone can choose a name while this board is closed. A sub-agent that
        // has it already keeps it, and the board opens.
        let taken = team.check(&user).is_err();
        let user = if taken { "" } else { user.as_str() };
        let spaces = self.engine.spaces();
        let project = spaces.into_iter().find(|known| known.id() == space);
        let project = project.ok_or("Globe doesn't have this space.")?.root;
        #[expect(
            clippy::disallowed_methods,
            reason = "it stalls no window here, and no thread is locked"
        )]
        let git = checkout_root(&project).is_some();
        if let Some(open) = self.open.get_mut(space) {
            open.board.set_team(team.clone(), user, git)?;
            open.team = team;
            open.brief = open.board.brief();
        } else {
            let board = Board::open(&self.folder, space);
            let mut board = board.map_err(|error| {
                self.log
                    .line(&format!("couldn't open a board: {}", error.kind()));
                "Globe couldn't read this space's board, so it leaves the file alone.".to_owned()
            })?;
            board.set_team(team.clone(), user, git)?;
            let open = Open {
                project,
                brief: board.brief(),
                board,
                team,
                followed: BTreeMap::new(),
                carrying: Vec::new(),
                searched: false,
            };
            self.open.insert(space.into(), open);
        }
        let Some(mut open) = self.open.remove(space) else {
            return Ok(());
        };
        self.publish(space, &mut open);
        self.outfit(&open);
        let entries = open.board.entries();
        let memory = open.brief.memory().map(String::from);
        self.open.insert(space.into(), open);
        let entries = entries.map_err(|_| "Globe couldn't read this space's board.")?;
        self.tell(Told::Board {
            space: space.into(),
            entries,
            memory,
        });
        Ok(())
    }

    fn call(&mut self, key: &str, tool: &str, arguments: &Value) -> Result<String, String> {
        let holder = self.kits.holder(key);
        let Holder {
            project,
            thread,
            who,
        } = holder.ok_or(STRANGER)?;
        // A key is good for as long as the process it was made for.
        let thread = self.engine.thread(&thread);
        let thread = thread.filter(|thread| thread.agent().is_some());
        let thread = thread.ok_or(STRANGER)?;
        let mut open = self.open.values_mut();
        let open = open.find(|open| open.project == project).ok_or(STRANGER)?;
        // Its report can come before the prompt it answers is noted as sent.
        if let Who::Agent(who) = who {
            place(&mut open.board, who, &thread)?;
        }
        let answer = open.board.call(who, tool, arguments)?;
        if tool == "memory_save"
            && let Some(version) = open.board.brief().version()
        {
            thread.knows_memory(version);
        }
        Ok(answer)
    }

    /// Goes through every board: what became of its steps and its agents, then
    /// what follows from that.
    fn advance(&mut self) {
        self.cloud();

        let here: HashMap<String, PathBuf> = {
            let spaces = self.engine.spaces().into_iter();
            spaces.map(|space| (space.id(), space.root)).collect()
        };
        let mut active = false;
        for space in self.open.keys().cloned().collect::<Vec<_>>() {
            let Some(mut open) = self.open.remove(&space) else {
                continue;
            };
            if !here.contains_key(&space) {
                // Its file stays, for when the space comes back.
                self.kits.remove(&open.project);
                self.alerts.keep(|_, alert| alert.space != space);
                continue;
            }
            let count = open.team.cloud.len();
            open.team
                .cloud
                .retain(|seat| self.cloud.has(&seat.assistant, seat.maker));
            if count != open.team.cloud.len() {
                open.board.remove_cloud_seats(&open.team.cloud);
                open.brief = open.board.brief();
                self.outfit(&open);
            }
            // Until its threads are here, a step or a thread can look gone.
            if !self.engine.loading(Some(&open.project)) {
                // An error is a full disk. All of it comes again.
                let _ = self.go_on(&space, &mut open);
                let running = &open.board.state().running;
                active |= !open.carrying.is_empty() || !running.is_empty();
            }
            if self.cloud.delayed() {
                let delayed: Vec<_> = open
                    .board
                    .cloud_steps()
                    .filter_map(|step| {
                        let at = open.board.state().posts.get(&step.task.0)?.at_ms;
                        (now().saturating_sub(at) >= 60_000).then_some(step.task)
                    })
                    .collect();
                for task in delayed {
                    let _ = open.board.cloud_delayed(task);
                }
            }
            self.remember(&space, &mut open);
            self.publish(&space, &mut open);
            self.alerts.keep(|needed, alert| {
                alert.space != space
                    || match (alert.entry, &alert.thread) {
                        (Some(entry), _) => open.board.needs_alert(entry),
                        (None, Some(thread)) => phones::Boards::waits(self, thread),
                        (None, None) => needed,
                    }
            });
            self.open.insert(space, open);
        }
        let watches = self.watches.clone();
        let mut watches = watches.lock().unwrap_or_else(PoisonError::into_inner);
        watches.look(self);
        let engine = &self.engine;
        self.kits.sweep(|thread| engine.thread(thread).is_some());
        self.front.active.store(active, Ordering::SeqCst);
    }

    fn go_on(&self, space: &str, open: &mut Open) -> Result<(), String> {
        if !open.searched {
            for listed in self.engine.watch_threads().threads {
                let handle = self.engine.thread(&listed.id);
                let Some(handle) = handle.filter(|_| listed.space == *space) else {
                    continue;
                };
                let change = handle.read(|thread| {
                    let first = thread.record().deliveries.first();
                    first.map(|delivery| delivery.id.clone())
                });
                if let Some(change) = change {
                    open.board.found(&change, handle.id())?;
                }
            }
            open.searched = true;
        }
        self.collect(open)?;
        self.follow(space, open)?;
        loop {
            self.publish(space, open);
            if self.front.draining.load(Ordering::SeqCst) {
                return Ok(());
            }
            let steps = open.board.steps()?;
            if steps.is_empty() {
                return Ok(());
            }
            for step in steps {
                self.carry(space, open, step)?;
            }
        }
    }

    /// Tells the window what is new on a board, and acts on what only the host
    /// can do about it.
    fn publish(&self, space: &str, open: &mut Open) {
        let news = open.board.news();
        if news.is_empty() {
            return;
        }
        for (entry, receipts) in news {
            if let Fact::Moved {
                task,
                to: TaskState::Dropped,
                ..
            } = &entry.fact
                && let Some(thread) = open.thread_of(Agent::Task(*task))
            {
                self.stop(&thread);
            }
            let watches = self.watches.lock();
            let watches = watches.unwrap_or_else(PoisonError::into_inner);
            watches.news(space, &open.board, &entry, receipts);
            drop(watches);
            let space = space.into();
            self.tell(Told::Entry { space, entry });
        }
        self.outfit(open);
    }

    fn outfit(&self, open: &Open) {
        let (threads, starting) = (open.threads(), open.starting());
        self.kits
            .set(&open.project, open.brief.clone(), threads, starting);
    }

    fn stop(&self, thread: &str) {
        if let Some(thread) = self.engine.thread(thread)
            && thread.busy()
        {
            // It can end by itself just then, which is as good.
            let _ = thread.desk(Action::Stop);
        }
    }

    /// Reads the project memory again: an agent or the user may have changed it,
    /// also in an editor.
    fn remember(&self, space: &str, open: &mut Open) {
        let brief = open.board.brief();
        // One that can't be read just now leaves the last one standing.
        if brief == open.brief || brief.memory().is_none() {
            return;
        }
        open.brief = brief;
        self.outfit(open);
        self.tell(Told::Memory {
            space: space.into(),
            text: open.brief.memory().unwrap_or_default().into(),
        });
    }

    /// Hands a step to the engine. Its result comes later.
    fn carry(&self, space: &str, open: &mut Open, step: Step) -> Result<(), String> {
        let carrying = match step {
            Step::Alert {
                entry,
                needed,
                title,
                text,
            } => {
                if !open.board.needs_alert(entry) {
                    return open.board.see(Seen::Alerted { entry });
                }
                let post = open.board.state().posts.get(&entry);
                let alert = Alert {
                    at: post.map_or_else(now, |post| post.at_ms),
                    space: space.into(),
                    entry: Some(entry),
                    task: post.and_then(|post| post.task).map(|task| task.0),
                    thread: None,
                    title,
                    text,
                };
                self.alert(needed, alert);
                return Ok(());
            }
            Step::Start {
                change,
                who,
                seat,
                prompt,
            } => {
                self.point("step");
                let mut step = Carrying {
                    sent: change.clone(),
                    change,
                    who,
                    starts: true,
                    thread: None,
                    stage: Stage::Later,
                };
                let title = match who {
                    Agent::Main => "Main agent".into(),
                    Agent::Task(id) => {
                        let task = open.board.state().tasks.get(&id);
                        task.map_or(String::new(), |task| task.title.clone())
                    }
                };
                let settings = Settings {
                    model: seat.model,
                    effort: seat.effort,
                    permissions: seat.permissions,
                };
                // Its agent can start before the result is known.
                let mut starting = open.starting();
                starting.insert(step.change.clone(), (who, open.name(who)));
                let brief = open.brief.clone();
                self.kits
                    .set(&open.project, brief, open.threads(), starting);
                step.stage = Stage::Asked(match self.unsent(&step.change) {
                    Some(thread) => {
                        // A crash came between the thread and its first prompt.
                        // It has no turn, so none of its agents read anything.
                        let tries = thread.read(|t| t.record().deliveries.len());
                        step.sent = format!("{}.{tries}", step.change);
                        step.thread = Some(thread.id().into());
                        self.prompt(&step.sent, &thread, &prompt, |_| settings)
                    }
                    None => {
                        let name = match who {
                            Agent::Main => "main",
                            Agent::Task(_) => &seat.name,
                        };
                        let named = Some((name, title.as_str()));
                        self.engine
                            .start_thread(&step.change, space, &prompt, settings, named)
                    }
                });
                step
            }
            Step::Prompt { change, to, prompt } => {
                self.point("step");
                let thread = open.thread_of(to);
                let handle = thread.as_ref().and_then(|id| self.engine.thread(id));
                let pending = handle.map(|thread| {
                    self.prompt(&change, &thread, &prompt, |seen| open.settings(to, seen))
                });
                Carrying {
                    sent: change.clone(),
                    change,
                    who: to,
                    starts: false,
                    thread,
                    stage: pending.map_or(Stage::Known(Err(Refusal::Gone)), Stage::Asked),
                }
            }
        };
        self.point("asked");
        open.carrying.push(carrying);
        Ok(())
    }

    /// The thread that this step started before a crash, if its first prompt
    /// never became a turn.
    fn unsent(&self, change: &str) -> Option<ThreadHandle> {
        let known = self.engine.outcome(change)?.try_recv().ok()?;
        let Ok(Accepted::ThreadStarted(id)) = known else {
            return None;
        };
        let thread = self.engine.thread(&id)?;
        thread
            .read(|t| t.record().unsent() && !t.busy())
            .then_some(thread)
    }

    fn prompt(
        &self,
        change: &str,
        thread: &ThreadHandle,
        text: &str,
        settings: impl FnOnce(&Settings) -> Settings,
    ) -> Pending {
        let models = self.engine.models();
        let seen = thread.read(|t| Settings {
            model: t.model(&models),
            effort: t.level(&models),
            permissions: t.record().permissions,
        });
        let settings = settings(&seen);
        self.engine
            .send_prompt(change, thread.id(), text, settings, &seen, false)
    }

    /// Notes what became of the steps under way.
    fn collect(&self, open: &mut Open) -> Result<(), String> {
        let mut at = 0;
        while let Some(step) = open.carrying.get_mut(at) {
            while let Some(next) = self.further(step) {
                step.stage = next;
            }
            let Stage::Known(result) = &step.stage else {
                at += 1;
                continue;
            };
            let result = result.clone();
            self.point("verdict");
            let change = step.change.clone();
            open.board.see(match result.clone() {
                Ok(thread) => Seen::Done { change, thread },
                Err(why) => Seen::Refused { change, why },
            })?;
            self.point("noted");
            let step = open.carrying.remove(at);
            if let Ok(thread) = result {
                self.carried(open, &step, thread);
            }
        }
        Ok(())
    }

    /// The stage after this one, once it is reached.
    fn further(&self, step: &Carrying) -> Option<Stage> {
        match &step.stage {
            Stage::Asked(pending) => Some(match pending.try_recv().ok()? {
                Ok(Accepted::ThreadStarted(thread)) => Stage::Accepted(thread),
                Ok(_) => step.thread.clone().map_or(Stage::Later, Stage::Accepted),
                // The engine takes no new prompt while it ends.
                Err(Rejection::Busy) if self.front.draining.load(Ordering::SeqCst) => Stage::Later,
                Err(why) => Stage::Known(Err(refusal(why))),
            }),
            Stage::Accepted(id) => {
                let done = || Stage::Known(Ok(id.clone()));
                let Some(thread) = self.engine.thread(id) else {
                    return Some(done());
                };
                if thread.read(|t| t.record().unsent() && t.busy()) {
                    return None;
                }
                let saving = thread.store();
                Some(saving.map_or_else(done, |saving| Stage::Saving(id.clone(), saving)))
            }
            // On a full disk the thread shows the error, and noting this fails too.
            Stage::Saving(id, saving) => {
                let waits = saving.is_empty() && !saving.is_closed();
                (!waits).then(|| Stage::Known(Ok(id.clone())))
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
                let sent = sent.find(|delivery| delivery.id == step.sent);
                let turns = record.session.turns().len();
                sent.and_then(|delivery| delivery.turn).unwrap_or(turns)
            })
        });
        let before = open.followed.remove(&step.who);
        let before = before.filter(|followed| followed.thread == thread);
        let followed = Followed {
            ended: before.as_ref().map_or(turn, |f| f.ended.min(turn)),
            began: before.as_ref().map_or(turn, |f| f.began),
            expects: true,
            asked: before.and_then(|f| f.asked),
            thread,
        };
        if open.dropped(step.who) {
            self.stop(&followed.thread);
        }
        open.followed.insert(step.who, followed);
    }

    /// Tells the board what its agents did, by comparing what it knows with what
    /// their threads show. So it needs no event, and finds what happened before
    /// a restart.
    fn follow(&self, space: &str, open: &mut Open) -> Result<(), String> {
        for (thread, (who, name)) in open.threads() {
            if !open.board.waits_for(who) {
                self.look(space, open, who, &name, thread)?;
            }
        }
        Ok(())
    }

    fn look(
        &self,
        space: &str,
        open: &mut Open,
        who: Agent,
        name: &str,
        thread: String,
    ) -> Result<(), String> {
        let running = |open: &Open| open.board.state().running.contains(&who);
        let Some(handle) = self.engine.thread(&thread) else {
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
                expects: false,
                asked: None,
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
        if look.asks.is_some() && look.asks != followed.asked {
            followed.asked = look.asks;
            let alert = Alert {
                at: now(),
                space: space.into(),
                entry: None,
                task: None,
                thread: Some(followed.thread.clone()),
                title: format!("{name} asks you"),
                text: "It waits for your answer.".into(),
            };
            self.alert(true, alert);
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

    /// Every alert for the user's devices passes here. The log counts those that
    /// need the user.
    fn alert(&self, needed: bool, alert: Alert) {
        if needed {
            self.log.line("an agent needs the user");
        }
        self.alerts.put(needed, alert);
    }

    /// Kills this host where a test wants it to.
    fn point(&self, _name: &str) {
        #[cfg(feature = "test-support")]
        if std::fs::read_to_string(self.folder.join("die-at")).is_ok_and(|at| at == _name) {
            let _ = rustix::process::kill_process(
                rustix::process::getpid(),
                rustix::process::Signal::KILL,
            );
        }
    }
}
