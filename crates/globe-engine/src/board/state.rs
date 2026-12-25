//! What the entries of a board add up to. Nothing here reads a clock, a disk,
//! a thread or the team, so the same entries always give the same state.

use super::{Seat, mention, words};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt,
    sync::Arc,
};

/// The most a post, a task or the project memory may hold, in bytes.
pub(super) const TEXT: usize = 16 << 10;
const TITLE: usize = 120;
const OPTION: usize = 40;
const OPEN_TASKS: usize = 200;

/// A task is known by the number of the entry that made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TaskId(pub u64);

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// An agent that the board can start a turn for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Agent {
    Main,
    /// The sub-agent that has this task.
    Task(TaskId),
}

/// Who wrote an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    User,
    Globe,
    Main,
    Task(TaskId),
}

impl From<Agent> for By {
    fn from(agent: Agent) -> Self {
        match agent {
            Agent::Main => Self::Main,
            Agent::Task(id) => Self::Task(id),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Assigned,
    Working,
    Ready,
    Blocked,
    Done,
    Dropped,
}

impl TaskState {
    pub fn open(self) -> bool {
        !matches!(self, Self::Done | Self::Dropped)
    }

    /// Every legal move, and who may make it. A `Task` here is the sub-agent
    /// that has the task.
    pub(super) fn may_move(self, to: Self, by: By) -> bool {
        use TaskState::{Assigned, Blocked, Done, Dropped, Ready, Working};
        match (self, to) {
            (Assigned | Blocked, Working) => by == By::Globe,
            (Assigned, Blocked) => by == By::Globe,
            (Working, Blocked) => matches!(by, By::Globe | By::Task(_)),
            (Working, Ready) => matches!(by, By::Task(_)),
            (Ready | Blocked, Assigned) | (Ready, Done) => by == By::Main,
            (from, Dropped) if from.open() => matches!(by, By::Main | By::User),
            _ => false,
        }
    }
}

/// How a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Done,
    Failed,
    Stopped,
}

/// Why a step was not carried out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// The thread was busy. The step comes again when its turn ends.
    Busy,
    /// The thread is not there any more. The next step starts another.
    Gone,
    Failed(String),
}

/// What an entry says. Never rename one or its fields: older and newer builds
/// read the same file. See `SYSTEM_DESIGN.md` §7.2.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "fact", rename_all = "snake_case")]
pub enum Fact {
    /// Without a task, it is in `#main-chat`.
    Posted {
        #[serde(default)]
        task: Option<TaskId>,
        text: String,
        /// It mentions the user by the name they had then.
        #[serde(default)]
        needs_user: bool,
    },
    Asked {
        text: String,
        options: Vec<String>,
    },
    /// `choice` is a position in the options of that question.
    Answered {
        question: u64,
        choice: usize,
    },
    Assigned {
        /// The seat it is for.
        seat: String,
        /// What its agent is called while it is open.
        name: String,
        title: String,
        text: String,
    },
    Moved {
        task: TaskId,
        to: TaskState,
        text: String,
        #[serde(default)]
        needs_user: bool,
    },
    /// The agent's thread began a turn that no step asked for.
    Began {
        who: Agent,
    },
    /// The agent's turn ended.
    Ended {
        who: Agent,
        how: End,
        #[serde(default)]
        why: String,
    },
    /// A step was handed out. The entry's number names it.
    Took {
        to: Agent,
        /// What the agent runs as, from this turn on.
        seat: Seat,
        /// It starts a thread. Otherwise it is a prompt.
        starts: bool,
        /// The posts it brings.
        entries: Vec<u64>,
    },
    /// The step was carried out in this thread. For the main agent's start,
    /// that thread is the main agent from now on.
    Carried {
        step: u64,
        thread: String,
    },
    Refused {
        step: u64,
        why: Refusal,
    },
    /// The agent saw these posts.
    Read {
        entries: Vec<u64>,
    },
    /// The board starts no turn until the user says something.
    Paused {
        why: String,
    },
    Removed {
        post: u64,
    },
    /// Where the agent of a task works, once it has a worktree.
    Placed {
        task: TaskId,
        branch: String,
        folder: String,
    },
    /// The user's devices were told of this entry.
    Alerted {
        entry: u64,
    },
}

impl Fact {
    /// The words of somebody who wrote in a task.
    pub fn says(&self) -> Option<&str> {
        match self {
            Self::Posted { text, .. } | Self::Asked { text, .. } => Some(text),
            Self::Moved { text, .. } if !text.trim().is_empty() => Some(text),
            _ => None,
        }
    }

    /// What Globe says about an agent whose turn went wrong.
    pub fn note(&self, agent: &str) -> Option<String> {
        words::note(self, agent)
    }

    /// Whether the entry is one that Globe asks "go on?" about.
    pub fn asks_to_go_on(&self) -> bool {
        matches!(
            self,
            Self::Paused { .. } | Self::Ended { .. } | Self::Refused { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub seq: u64,
    pub at_ms: u64,
    /// The same id again adds nothing.
    pub id: String,
    pub by: By,
    #[serde(flatten)]
    pub fact: Fact,
}

/// An entry that people and agents can read.
#[derive(Clone, Debug, PartialEq)]
pub struct Post {
    pub at_ms: u64,
    /// The entry's id, if the user wrote it.
    pub(super) id: Option<String>,
    pub by: By,
    /// What the agent that wrote it ran as. The user can change the seat later.
    pub seat: Option<Arc<Seat>>,
    /// Without one, it is in `#main-chat`.
    pub task: Option<TaskId>,
    pub fact: Fact,
    /// The user removed it. Agents no longer get its text.
    pub removed: bool,
}

/// An open question to the user.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Question {
    /// Globe asks whether to go on. Otherwise the main agent asks.
    pub by: By,
    pub text: String,
    pub options: Vec<String>,
}

/// Posts that an agent hasn't seen, and whether each one starts a turn.
type Unread = BTreeMap<u64, bool>;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Task {
    pub seat: String,
    pub name: String,
    pub title: String,
    pub text: String,
    pub state: TaskState,
    pub thread: Option<String>,
    /// The branch and the folder of its worktree.
    pub place: Option<(String, String)>,
    #[serde(skip)]
    pub(super) unread: Unread,
}

/// The thread that is the main agent.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Main {
    pub thread: String,
    /// New permissions in the team make a new main agent.
    pub(super) seat: Seat,
    pub(super) gone: bool,
}

/// A step that was handed out and has no result yet.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Taken {
    pub to: Agent,
    /// The seat, if it starts a thread.
    pub seat: Option<Seat>,
    pub entries: Vec<u64>,
}

/// The board as it is now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// In order, by number.
    pub posts: BTreeMap<u64, Post>,
    pub tasks: BTreeMap<TaskId, Task>,
    /// Open ones, by the number of the entry that asked.
    pub questions: BTreeMap<u64, Question>,
    pub main: Option<Main>,
    /// The threads of earlier main agents. Nothing else here leads to them.
    pub replaced: BTreeSet<String>,
    /// The board starts no turn until the user says something.
    pub paused: bool,
    /// The agents that are in a turn. A closed task's agent can be one.
    pub running: BTreeSet<Agent>,
    /// What each agent runs as, once it has had a turn.
    seats: BTreeMap<Agent, Arc<Seat>>,
    pub(super) last: u64,
    /// The ids of what the user did.
    ids: HashSet<String>,
    unread: Unread,
    /// The main agent's turns since the user last said something.
    pub(super) turns: usize,
    pub(super) taken: BTreeMap<u64, Taken>,
    /// Entries that the user's devices weren't told of. `true` needs the user.
    pub(super) alerts: BTreeMap<u64, bool>,
}

impl State {
    pub(super) fn knows(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    /// What the agent runs as. One that never had a turn has nothing yet.
    pub fn seat(&self, who: Agent) -> Option<&Seat> {
        self.seats.get(&who).map(|seat| &**seat)
    }

    /// The posts that mention the user and that they didn't answer. Whoever writes
    /// in a place has read what is there.
    pub fn mentions(&self) -> impl Iterator<Item = (u64, &Post)> {
        let mut answered: HashMap<Option<TaskId>, u64> = HashMap::new();
        for (seq, post) in &self.posts {
            if post.by == By::User {
                answered.insert(post.task, *seq);
            }
        }
        self.posts.iter().filter_map(move |(seq, post)| {
            let mentions = matches!(
                post.fact,
                Fact::Posted {
                    needs_user: true,
                    ..
                } | Fact::Moved {
                    needs_user: true,
                    ..
                }
            );
            let waits = answered.get(&post.task).is_none_or(|last| seq > last);
            (mentions && waits && !post.removed).then_some((*seq, post))
        })
    }

    /// How many posts each task has, without its prompt.
    pub fn replies(&self) -> HashMap<TaskId, usize> {
        let mut count = HashMap::new();
        for post in self.posts.values() {
            if let Some(id) = post.task
                && post.fact.says().is_some()
            {
                *count.entry(id).or_default() += 1;
            }
        }
        count
    }

    /// What an agent goes by on the screen. A seat can have two tasks at once,
    /// and the agent of the second one is "Codex PR tester (2)".
    pub fn label(&self, by: By, seat: &Seat) -> String {
        let label = seat.label();
        let task = match by {
            By::Task(id) => self.tasks.get(&id),
            _ => None,
        };
        let number = task.and_then(|task| task.name.strip_prefix(&task.seat)?.strip_prefix('-'));
        match number {
            Some(number) => format!("{label} ({number})"),
            None => label,
        }
    }

    pub(super) fn open_task(&self, id: TaskId) -> Result<&Task, String> {
        match self.tasks.get(&id) {
            Some(task) if task.state.open() => Ok(task),
            Some(_) => Err(format!("Task {id} is closed.")),
            None => Err(format!(
                "There is no task {id}. Call board_read to see the open tasks."
            )),
        }
    }

    pub(super) fn open_tasks(&self) -> impl Iterator<Item = (TaskId, &Task)> {
        let open = self.tasks.iter().filter(|(_, task)| task.state.open());
        open.map(|(id, task)| (*id, task))
    }

    pub(super) fn unread(&self, who: Agent) -> &Unread {
        static NONE: Unread = Unread::new();
        match who {
            Agent::Main => &self.unread,
            Agent::Task(id) => self.tasks.get(&id).map_or(&NONE, |task| &task.unread),
        }
    }

    fn unread_mut(&mut self, who: Agent) -> Option<&mut Unread> {
        match who {
            Agent::Main => Some(&mut self.unread),
            Agent::Task(id) => self.tasks.get_mut(&id).map(|task| &mut task.unread),
        }
    }

    /// Whether `by` may say this now. The refusal tells an agent what to do instead.
    pub(super) fn allowed(&self, by: By, fact: &Fact) -> Result<(), String> {
        let only = |who: By, does: &str| match by == who {
            true => Ok(()),
            false => Err(words::only(who, does)),
        };
        let no = |why: &str| Err(why.to_owned());
        match fact {
            Fact::Posted { task, .. } => {
                match (by, task) {
                    (By::User | By::Main, _) => {}
                    (By::Task(own), Some(task)) if own == *task => {}
                    (By::Task(own), _) => return Err(words::own_task(own)),
                    (By::Globe, _) => return no("Globe writes no posts."),
                }
                task.map_or(Ok(()), |task| self.open_task(task).map(drop))
            }
            Fact::Asked { .. } => only(By::Main, "ask the user a question with buttons"),
            Fact::Answered { question, choice } => {
                only(By::User, "answer a question")?;
                match self.questions.get(question) {
                    Some(open) if *choice < open.options.len() => Ok(()),
                    Some(_) => no("That question has no such answer."),
                    None => no("That question is not open any more."),
                }
            }
            Fact::Assigned { name, .. } => {
                only(By::Main, "hand out tasks")?;
                match self.open_tasks().any(|(_, task)| task.name == *name) {
                    true => Err(format!("An open task is already called {name}.")),
                    false => Ok(()),
                }
            }
            Fact::Moved { task, to, .. } => {
                if let By::Task(own) = by
                    && own != *task
                {
                    return Err(words::own_task(own));
                }
                let from = self.open_task(*task)?.state;
                match from.may_move(*to, by) {
                    true => Ok(()),
                    false => Err(words::illegal(*task, from, *to, by)),
                }
            }
            Fact::Began { who } => match by {
                By::User | By::Globe => self.exists(*who),
                _ => no("Only Globe records turns."),
            },
            Fact::Ended { who, .. } => {
                only(By::Globe, "record turns")?;
                match self.running.contains(who) {
                    true => Ok(()),
                    false => no("That agent is in no turn."),
                }
            }
            Fact::Took { to, .. } => {
                only(By::Globe, "take steps")?;
                if self.running.contains(to) {
                    return no("That agent is in a turn.");
                }
                match to {
                    Agent::Main => Ok(()),
                    Agent::Task(id) => self.open_task(*id).map(drop),
                }
            }
            Fact::Carried { step, .. } | Fact::Refused { step, .. } => {
                only(By::Globe, "take steps")?;
                match self.taken.contains_key(step) {
                    true => Ok(()),
                    false => no("That step is not waiting for a result."),
                }
            }
            Fact::Read { entries } => {
                let unread = match by {
                    By::Main => self.unread(Agent::Main),
                    By::Task(id) => self.unread(Agent::Task(id)),
                    By::User | By::Globe => return no("Only agents have unread posts."),
                };
                match entries.iter().all(|entry| unread.contains_key(entry)) {
                    true => Ok(()),
                    false => no("Those posts are not unread."),
                }
            }
            Fact::Paused { .. } => {
                only(By::Globe, "pause the board")?;
                match self.paused {
                    true => no("The board is paused."),
                    false => Ok(()),
                }
            }
            Fact::Removed { post } => {
                only(By::User, "remove a post")?;
                match self.posts.get(post) {
                    Some(post) if !post.removed && matches!(post.fact, Fact::Posted { .. }) => {
                        Ok(())
                    }
                    _ => no("That post can't be removed."),
                }
            }
            Fact::Placed { task, .. } => {
                only(By::Globe, "say where a task is")?;
                self.exists(Agent::Task(*task))
            }
            Fact::Alerted { entry } => {
                only(By::Globe, "alert the user")?;
                match self.alerts.contains_key(entry) {
                    true => Ok(()),
                    false => no("That entry has no alert waiting."),
                }
            }
        }
    }

    fn exists(&self, who: Agent) -> Result<(), String> {
        match who {
            Agent::Task(id) if !self.tasks.contains_key(&id) => {
                Err(format!("There is no task {id}."))
            }
            _ => Ok(()),
        }
    }

    /// Whether an entry keeps to the size limits. Only new ones are held to
    /// them, so that a build with other limits still reads an old file.
    pub(super) fn limits(&self, fact: &Fact) -> Result<(), String> {
        let text = match fact {
            Fact::Posted { text, .. } | Fact::Asked { text, .. } => text,
            Fact::Moved { text, .. } | Fact::Assigned { text, .. } => text,
            _ => return Ok(()),
        };
        // The user drops a task with one click.
        let silent = matches!(
            fact,
            Fact::Moved {
                to: TaskState::Dropped,
                ..
            }
        );
        if !(silent && text.is_empty()) {
            fits(text)?;
        }
        match fact {
            Fact::Asked { options, .. } => {
                let fits =
                    |option: &String| single_line(option) && option.chars().count() <= OPTION;
                let distinct: HashSet<&String> = options.iter().collect();
                if !(2..=4).contains(&options.len())
                    || !options.iter().all(fits)
                    || distinct.len() < options.len()
                {
                    return Err(format!(
                        "Give 2 to 4 different options of one line and at most {OPTION} characters each. Put the details in the text."
                    ));
                }
            }
            Fact::Assigned { title, .. } => {
                if !single_line(title) || title.chars().count() > TITLE {
                    return Err(format!(
                        "Give the task a title of one line and at most {TITLE} characters. Put the details in the text."
                    ));
                }
                if self.open_tasks().count() >= OPEN_TASKS {
                    return Err(format!(
                        "{OPEN_TASKS} tasks are open, which is the limit. Finish or drop some with task_review first."
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Adds an entry. One that isn't allowed keeps its number and changes nothing.
    pub fn apply(&mut self, entry: &Entry) {
        self.last = self.last.max(entry.seq);
        if entry.by == By::User {
            self.ids.insert(entry.id.clone());
        }
        if self.allowed(entry.by, &entry.fact).is_err() {
            return;
        }
        let (seq, by) = (entry.seq, entry.by);
        match &entry.fact {
            Fact::Posted {
                task,
                text,
                needs_user,
            } => {
                let main = by == By::User && task.is_none()
                    || matches!(by, By::Task(_)) && mention::mentions(text, "main");
                self.show(entry, *task, main, matches!(by, By::User | By::Main));
                if *needs_user && by != By::User {
                    self.alerts.insert(seq, true);
                }
                if by == By::User {
                    self.heard();
                }
            }
            Fact::Asked { text, options } => {
                self.show(entry, None, false, false);
                self.ask(seq, by, text, options.clone());
            }
            Fact::Answered { question, choice } => {
                let asked = self.questions.remove(question);
                self.alerts.remove(question);
                let go_on = *choice == 0 || asked.is_some_and(|asked| asked.by != By::Globe);
                self.show(entry, None, go_on, false);
                if go_on {
                    self.heard();
                }
            }
            Fact::Assigned {
                seat,
                name,
                title,
                text,
            } => {
                let task = Task {
                    seat: seat.clone(),
                    name: name.clone(),
                    title: title.clone(),
                    text: text.clone(),
                    state: TaskState::Assigned,
                    thread: None,
                    place: None,
                    unread: Unread::new(),
                };
                let id = TaskId(seq);
                self.tasks.insert(id, task);
                self.show(entry, Some(id), false, false);
                // Its first prompt brings it.
                self.forget(Agent::Task(id), seq);
            }
            Fact::Moved {
                task,
                to,
                needs_user,
                ..
            } => {
                let report = matches!(by, By::Task(_) | By::Globe);
                self.show(entry, Some(*task), report, *to == TaskState::Assigned);
                self.set_state(*task, *to);
                if *needs_user || matches!(to, TaskState::Ready | TaskState::Done) {
                    self.alerts.insert(seq, *needs_user);
                }
            }
            Fact::Began { who } => {
                self.running.insert(*who);
                self.resume_task(*who);
                if by == By::User {
                    self.heard();
                }
            }
            Fact::Ended { who, how, why } => {
                self.running.remove(who);
                match who {
                    Agent::Main if *how != End::Done => {
                        self.show(entry, None, false, false);
                        self.pause(seq, &words::main_ended(*how, why));
                    }
                    Agent::Task(id) if self.state_of(*id) == Some(TaskState::Working) => {
                        self.show(entry, Some(*id), true, false);
                    }
                    _ => {}
                }
            }
            Fact::Took {
                to,
                seat,
                starts,
                entries,
            } => {
                self.running.insert(*to);
                self.seats.insert(*to, Arc::new(seat.clone()));
                let unread = self.unread_mut(*to);
                let held = unread.map(|unread| {
                    let held = entries
                        .iter()
                        .filter(|entry| unread.remove(entry).is_some());
                    held.copied().collect()
                });
                let taken = Taken {
                    to: *to,
                    seat: starts.then(|| seat.clone()),
                    entries: held.unwrap_or_default(),
                };
                self.taken.insert(seq, taken);
                if let Agent::Task(id) = to
                    && self.state_of(*id) != Some(TaskState::Ready)
                {
                    self.set_state(*id, TaskState::Working);
                }
            }
            Fact::Carried { step, thread } => self.carried(entry, *step, thread),
            Fact::Refused { step, why } => self.refused(entry, *step, why),
            Fact::Read { entries } => {
                let who = match by {
                    By::Task(id) => Agent::Task(id),
                    _ => Agent::Main,
                };
                // One that is in no turn still gets a prompt for what it read.
                let turn = self.running.contains(&who);
                let mut word = false;
                if let Some(unread) = self.unread_mut(who) {
                    for entry in entries {
                        if turn || unread.get(entry) == Some(&false) {
                            word |= unread.remove(entry) == Some(true);
                        }
                    }
                }
                // It learned in the middle of a turn what a prompt would have said.
                if word {
                    self.resume_task(who);
                }
            }
            Fact::Paused { why } => {
                self.show(entry, None, false, false);
                self.pause(seq, why);
            }
            Fact::Removed { post } => {
                if let Some(post) = self.posts.get_mut(post) {
                    post.removed = true;
                }
                self.alerts.remove(post);
                self.unread.remove(post);
                for task in self.tasks.values_mut() {
                    task.unread.remove(post);
                }
            }
            Fact::Placed {
                task,
                branch,
                folder,
            } => {
                if let Some(task) = self.tasks.get_mut(task) {
                    task.place = Some((branch.clone(), folder.clone()));
                }
            }
            Fact::Alerted { entry } => {
                self.alerts.remove(entry);
            }
        }
    }

    fn state_of(&self, task: TaskId) -> Option<TaskState> {
        self.tasks.get(&task).map(|task| task.state)
    }

    fn set_state(&mut self, id: TaskId, state: TaskState) {
        if let Some(task) = self.tasks.get_mut(&id) {
            task.state = state;
            if !state.open() {
                task.unread.clear();
            }
        }
    }

    /// The agent has new word for a task that waited for one.
    fn resume_task(&mut self, who: Agent) {
        if let Agent::Task(id) = who
            && let Some(task) = self.tasks.get_mut(&id)
            && task.thread.is_some()
            && matches!(task.state, TaskState::Assigned | TaskState::Blocked)
        {
            task.state = TaskState::Working;
        }
    }

    fn forget(&mut self, who: Agent, post: u64) {
        if let Some(unread) = self.unread_mut(who) {
            unread.remove(&post);
        }
    }

    /// Puts an entry where people and agents can read it, and says whether it
    /// starts a turn of the main agent, or of the task's own.
    fn show(&mut self, entry: &Entry, task: Option<TaskId>, main: bool, own: bool) {
        if entry.by != By::Main {
            self.unread.insert(entry.seq, main);
        }
        if let Some(id) = task
            && entry.by != By::Task(id)
            && let Some(task) = self.tasks.get_mut(&id)
        {
            task.unread.insert(entry.seq, own);
        }
        if let Fact::Posted { text, .. } | Fact::Moved { text, .. } = &entry.fact {
            for (id, other) in &mut self.tasks {
                if other.state.open()
                    && entry.by != By::Task(*id)
                    && mention::mentions(text, &other.name)
                {
                    // A mention alone starts no turn.
                    other.unread.entry(entry.seq).or_insert(false);
                }
            }
        }
        self.post(entry, task);
    }

    fn post(&mut self, entry: &Entry, task: Option<TaskId>) {
        let agent = match entry.by {
            By::Main => Some(Agent::Main),
            By::Task(id) => Some(Agent::Task(id)),
            By::User | By::Globe => None,
        };
        let post = Post {
            at_ms: entry.at_ms,
            id: (entry.by == By::User).then(|| entry.id.clone()),
            by: entry.by,
            seat: agent.and_then(|agent| self.seats.get(&agent).cloned()),
            task,
            fact: entry.fact.clone(),
            removed: false,
        };
        self.posts.insert(entry.seq, post);
    }

    fn ask(&mut self, seq: u64, by: By, text: &str, options: Vec<String>) {
        let text = text.to_owned();
        self.questions.insert(seq, Question { by, text, options });
        self.alerts.insert(seq, true);
    }

    fn pause(&mut self, seq: u64, why: &str) {
        if !self.paused {
            self.paused = true;
            let options = words::GO_ON.map(String::from).to_vec();
            self.ask(seq, By::Globe, why, options);
        }
    }

    /// The user said something, so the main agent may go on.
    fn heard(&mut self) {
        self.turns = 0;
        self.paused = false;
        let alerts = &mut self.alerts;
        self.questions.retain(|seq, question| {
            let keep = question.by != By::Globe;
            if !keep {
                alerts.remove(seq);
            }
            keep
        });
    }

    fn carried(&mut self, entry: &Entry, step: u64, thread: &str) {
        let Some(taken) = self.taken.remove(&step) else {
            return;
        };
        match (taken.to, taken.seat) {
            (Agent::Main, seat) => {
                self.turns += 1;
                if let Some(seat) = seat {
                    let main = Main {
                        thread: thread.into(),
                        seat,
                        gone: false,
                    };
                    let old = self.main.replace(main);
                    self.replaced.extend(old.map(|old| old.thread));
                }
            }
            (Agent::Task(id), Some(_)) => {
                if let Some(task) = self.tasks.get_mut(&id) {
                    task.thread = Some(thread.into());
                    if task.state.open() {
                        self.alerts.insert(entry.seq, false);
                    }
                    // For the screen. No agent has to read it.
                    self.post(entry, Some(id));
                }
            }
            (Agent::Task(_), None) => {}
        }
    }

    fn refused(&mut self, entry: &Entry, step: u64, why: &Refusal) {
        let Some(taken) = self.taken.remove(&step) else {
            return;
        };
        // A thread that wasn't there can't have been in a turn.
        let busy = *why == Refusal::Busy && taken.seat.is_none();
        // Nothing is lost: a later prompt brings these posts. An agent that can't
        // be reached waits for the main agent, and that one for the user.
        let wakes = busy || taken.to == Agent::Main;
        if let Some(unread) = self.unread_mut(taken.to) {
            unread.extend(taken.entries.iter().map(|entry| (*entry, wakes)));
        }
        if busy {
            // Still in `running`, so the board tries again when that turn ends.
            return;
        }
        self.running.remove(&taken.to);
        let id = match taken.to {
            Agent::Main => {
                if let (Some(main), Refusal::Gone) = (&mut self.main, why) {
                    main.gone = true;
                }
                self.show(entry, None, false, false);
                return self.pause(entry.seq, &words::main_refused(why));
            }
            Agent::Task(id) => id,
        };
        if let (Some(task), Refusal::Gone) = (self.tasks.get_mut(&id), why) {
            task.thread = None;
        }
        match self.state_of(id) {
            Some(state) if state.open() => {
                // One that is ready can still be reviewed.
                if state == TaskState::Working {
                    self.set_state(id, TaskState::Blocked);
                }
                self.show(entry, Some(id), true, false);
            }
            _ => drop(self.unread_mut(taken.to).map(BTreeMap::clear)),
        }
    }
}

/// Whether text has something to say and stays within the limit.
pub(super) fn fits(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("The text is empty. Say something in it.".into());
    }
    if text.len() > TEXT {
        return Err(format!(
            "The text is {} bytes and the limit is {TEXT}. Shorten it, or put the details in a file and name the file.",
            text.len()
        ));
    }
    Ok(())
}

fn single_line(text: &str) -> bool {
    !text.trim().is_empty() && !text.contains(|c: char| c.is_control() || words::breaks_line(c))
}
