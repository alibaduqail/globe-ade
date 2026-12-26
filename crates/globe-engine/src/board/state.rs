//! What the entries of a board add up to. Nothing here reads a clock, a disk,
//! a thread or the team, so the same entries always give the same state.

use super::{
    Seat,
    fact::{Agent, By, End, Entry, Fact, Refusal, TaskId, TaskState},
    marks::Marks,
    mention, words,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

/// An entry that people and agents can read.
#[derive(Clone, Debug, PartialEq)]
pub struct Post {
    pub at_ms: u64,
    /// The entry's id when it came from another client.
    pub(super) id: Option<String>,
    pub by: By,
    /// What the agent that wrote it ran as. The user can change the seat later.
    pub seat: Option<Arc<Seat>>,
    /// Without one, it is in `#main-chat`.
    pub task: Option<TaskId>,
    pub fact: Fact,
    /// The user removed it. Agents no longer get its text.
    pub removed: bool,
    /// Its text mentions the user, the main agent or the agent of a task.
    pub mentions: bool,
    pub marks: Marks,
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
    pub cloud: Option<super::CloudSeat>,
    pub cloud_started: bool,
    pub cloud_delayed: bool,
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
    /// The user's reactions that it tells of.
    pub reactions: Vec<(u64, &'static str)>,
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
    pub(super) cloud_pending: BTreeMap<u64, super::CloudStep>,
    pub(super) cloud_sent: BTreeMap<u64, u64>,
    /// The ids of what the user did.
    ids: HashSet<String>,
    unread: Unread,
    /// The main agent's turns since the user last said something.
    pub(super) turns: usize,
    pub(super) taken: BTreeMap<u64, Taken>,
    /// The user's reactions that the main agent wasn't told of, in order.
    pub(super) reactions: Vec<(u64, &'static str)>,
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

    fn cloud_entry(&self, entry: &Entry) -> bool {
        match entry.by {
            By::Task(id) => self
                .tasks
                .get(&id)
                .and_then(|task| task.cloud.as_ref())
                .is_some_and(|seat| {
                    entry
                        .id
                        .strip_prefix("cloud-")
                        .and_then(|id| id.rsplit_once('-'))
                        .is_some_and(|(assistant, _)| assistant == seat.assistant)
                }),
            _ => false,
        }
    }

    /// Adds an entry. One that isn't allowed keeps its number and changes nothing.
    pub fn apply(&mut self, entry: &Entry) {
        self.last = self.last.max(entry.seq);
        if entry.by == By::User || self.cloud_entry(entry) {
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
                ..
            } => {
                let main = by == By::User && task.is_none()
                    || matches!(by, By::Task(_)) && mention::mentions(text, "main");
                self.show(entry, *task, main, matches!(by, By::User | By::Main));
                if let Some(task) = task.filter(|_| matches!(by, By::User | By::Main)) {
                    self.queue_cloud(seq, task, &entry.fact);
                }
                if *needs_user && by != By::User {
                    self.alerts.insert(seq, true);
                }
                if by == By::User {
                    self.heard();
                }
            }
            Fact::Reacted { post, emoji, on } => self.react(*post, emoji, *on),
            Fact::Pinned { post, on } => self.pin(*post, *on),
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
                cloud,
                name,
                title,
                text,
            } => {
                let task = Task {
                    cloud: cloud.clone(),
                    cloud_started: false,
                    cloud_delayed: false,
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
                if matches!(by, By::User | By::Main) {
                    self.queue_cloud(seq, *task, &entry.fact);
                }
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
                    reactions: match to {
                        Agent::Main => std::mem::take(&mut self.reactions),
                        Agent::Task(_) => Vec::new(),
                    },
                };
                self.taken.insert(seq, taken);
                if let Agent::Task(id) = to
                    && self.state_of(*id) != Some(TaskState::Ready)
                {
                    self.set_state(*id, TaskState::Working);
                }
            }
            Fact::CloudTook { task } => {
                if let Some(work) = self.tasks.get_mut(task) {
                    work.cloud_started = true;
                }
                let assigned = self.posts.get(&task.0).map(|post| post.fact.clone());
                if let Some(assigned) = assigned {
                    self.queue_cloud(task.0, *task, &assigned);
                }
            }
            Fact::CloudCarried { entry, sequence } => {
                if let Some(step) = self.cloud_pending.remove(entry) {
                    if *sequence > 0 && matches!(step.fact, Fact::Posted { .. }) {
                        self.cloud_sent.insert(*entry, *sequence);
                    }
                    if let Some(task) = self.tasks.get_mut(&step.task) {
                        task.cloud_delayed = false;
                    }
                }
            }
            Fact::CloudDelayed { task } => {
                if let Some(task) = self.tasks.get_mut(task) {
                    task.cloud_delayed = true;
                }
                self.post(entry, Some(*task), false);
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
                if turn {
                    self.saw(who, entries);
                }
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
                    post.marks.pinned = false;
                }
                if let Some(task) = self.posts.get(post).and_then(|post| post.task) {
                    self.queue_cloud(seq, task, &entry.fact);
                }
                self.reactions.retain(|(on, _)| on != post);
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
                if !task.cloud_started {
                    self.cloud_pending.retain(|_, step| step.task != id);
                }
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
        let mut mentions = false;
        if let Fact::Posted {
            text, needs_user, ..
        }
        | Fact::Moved {
            text, needs_user, ..
        } = &entry.fact
        {
            let found = mention::find(text);
            let means = |name: &str| found.iter().any(|(_, found)| mention::is(found, name));
            mentions = *needs_user || means("main");
            for (id, other) in self.tasks.iter_mut().filter(|_| !found.is_empty()) {
                if !means(&other.name) {
                    continue;
                }
                mentions = true;
                if other.state.open() && entry.by != By::Task(*id) {
                    // A mention alone starts no turn.
                    other.unread.entry(entry.seq).or_insert(false);
                }
            }
        }
        self.post(entry, task, mentions);
    }

    fn post(&mut self, entry: &Entry, task: Option<TaskId>, mentions: bool) {
        let agent = match entry.by {
            By::Main => Some(Agent::Main),
            By::Task(id) => Some(Agent::Task(id)),
            By::User | By::Globe => None,
        };
        let post = Post {
            at_ms: entry.at_ms,
            id: (entry.by == By::User || self.cloud_entry(entry)).then(|| entry.id.clone()),
            by: entry.by,
            seat: agent.and_then(|agent| self.seats.get(&agent).cloned()),
            task,
            fact: entry.fact.clone(),
            removed: false,
            mentions,
            marks: Marks::default(),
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
        self.saw(taken.to, &taken.entries);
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
                    // Its first prompt brought the task itself.
                    self.saw(taken.to, &[id.0]);
                    // For the screen. No agent has to read it.
                    self.post(entry, Some(id), false);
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
        self.untold(taken.reactions);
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
