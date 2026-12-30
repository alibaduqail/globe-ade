//! What has to happen next. It decides and never acts: the host carries out
//! each [`Step`], and says what it [`Seen`].

use super::{
    Board, By, Seat, Team,
    fact::{Agent, End, Fact, Refusal, TaskId, TaskState},
    rules::TEXT,
    state::State,
    words,
};

/// Something for the host to do. It may come again after a restart, always with
/// the same `change` or `entry`.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Start a thread with this first prompt, for a task or as the main agent.
    Start {
        change: String,
        who: Agent,
        seat: Seat,
        prompt: String,
    },
    /// Send this to the thread of the main agent or of a task.
    Prompt {
        change: String,
        to: Agent,
        prompt: String,
    },
    /// Tell the user's devices. `needed` is false for a mere status update.
    Alert {
        entry: u64,
        needed: bool,
        title: String,
        text: String,
    },
}

/// Something that the host saw.
#[derive(Clone, Debug, PartialEq)]
pub enum Seen {
    /// The agent's thread began a turn. The host can leave out one that a step
    /// started. It must report one that the user started.
    Began { who: Agent, by_user: bool },
    /// The agent's turn ended. `text` is the last thing it said, or why it
    /// failed. A second report of the same end does nothing.
    Ended {
        who: Agent,
        how: End,
        by_user: bool,
        text: String,
    },
    /// The step was carried out, in this thread. If the thread is idle by then,
    /// report `Ended` next.
    Done { change: String, thread: String },
    /// The step was not carried out. After `Busy`, the step comes again once the
    /// host reports `Ended`, so report it when the thread is idle.
    Refused { change: String, why: Refusal },
    /// The task's thread has a worktree.
    Placed {
        task: TaskId,
        branch: String,
        folder: String,
    },
    /// The user's devices were told.
    Alerted { entry: u64 },
}

/// The most posts that one prompt or one read brings, and about how many bytes.
const POSTS: usize = 20;
const BYTES: usize = 32 << 10;

/// The first of these posts that fit in one message.
pub(super) fn page(state: &State, seqs: impl Iterator<Item = u64>) -> Vec<u64> {
    let mut bytes = 0;
    let fits = seqs.take(POSTS).take_while(|seq| {
        let post = state.posts.get(seq);
        let first = bytes == 0;
        bytes += post.map_or(0, |post| words::post(state, *seq, post).len());
        first || bytes <= BYTES
    });
    fits.collect()
}

/// The posts that start a turn of `who`, as many as one prompt takes.
fn due(state: &State, who: Agent) -> Vec<u64> {
    let unread = state.unread(who).iter();
    page(
        state,
        unread.filter(|(_, wakes)| **wakes).map(|(seq, _)| *seq),
    )
}

/// The next thing for Globe to write, if something has to happen.
fn next(state: &State, team: &Team, git: bool) -> Option<Fact> {
    if state.paused || (!git && !state.running.is_empty()) {
        return None;
    }
    if !state.running.contains(&Agent::Main) {
        let entries = due(state, Agent::Main);
        if !entries.is_empty() {
            if state.turns >= team.turns {
                let why = words::limit(state.turns);
                return Some(Fact::Paused { why });
            }
            // A different provider cannot resume the previous session.
            let kept = state.main.as_ref().is_some_and(|main| {
                !main.gone
                    && main.seat.permissions == team.main.permissions
                    && main.seat.model.same_provider(&team.main.model)
            });
            return Some(Fact::Took {
                to: Agent::Main,
                seat: team.main.clone(),
                starts: !kept,
                entries,
            });
        }
    }
    let workers = state
        .running
        .iter()
        .filter(|who| matches!(who, Agent::Task(_)));
    let remote = state.open_tasks().filter(|(_, task)| {
        task.cloud_started
            && task.state == TaskState::Assigned
            && task.cloud.as_ref().is_some_and(|seat| team.includes(seat))
    });
    let places = if git { team.at_once } else { 1 };
    if workers.count() + remote.count() >= places {
        return None;
    }
    for (id, task) in state
        .open_tasks()
        .filter(|(id, _)| !state.running.contains(&Agent::Task(*id)))
    {
        if let Some(cloud) = &task.cloud {
            if !team.includes(cloud) && task.state == TaskState::Assigned {
                return Some(Fact::Moved {
                    task: id,
                    to: TaskState::Blocked,
                    text: words::seat_gone(&task.seat),
                    needs_user: false,
                });
            }
            if !task.cloud_started && task.state == TaskState::Assigned {
                return Some(Fact::CloudTook { task: id });
            }
            continue;
        }
        let entries = due(state, Agent::Task(id));
        let starts = task.thread.is_none();
        let seat = team.seats.iter().find(|seat| seat.name == task.seat);
        // Only the provider that knows the task goes on with it.
        let seat = match state.seat(Agent::Task(id)) {
            Some(now) if !starts => seat.filter(|seat| {
                seat.permissions == now.permissions && seat.model.same_provider(&now.model)
            }),
            _ => seat,
        };
        match (starts, seat) {
            // Only the main agent can say to try again.
            (true, _) if task.state != TaskState::Assigned => {}
            (false, _) if entries.is_empty() => {}
            (_, None) if matches!(task.state, TaskState::Ready | TaskState::Blocked) => {}
            (_, None) => {
                return Some(Fact::Moved {
                    task: id,
                    to: TaskState::Blocked,
                    text: words::seat_gone(&task.seat),
                    needs_user: false,
                });
            }
            (_, Some(seat)) => {
                return Some(Fact::Took {
                    to: Agent::Task(id),
                    seat: seat.clone(),
                    starts,
                    entries,
                });
            }
        }
    }
    None
}

impl Board {
    /// What to do now. Each step comes once, and again only after a restart if
    /// nobody said what became of it.
    pub fn steps(&mut self) -> Result<Vec<Step>, String> {
        self.recover()?;
        while let Some(fact) = next(&self.state, &self.team, self.git) {
            self.add(By::Globe, fact)?;
        }
        let state = &self.state;
        let waiting = |seq: &u64| state.taken.contains_key(seq) || state.alerts.contains_key(seq);
        self.given.retain(waiting);
        let mut steps = Vec::new();
        for (seq, taken) in &state.taken {
            if state.paused || !self.given.insert(*seq) {
                continue;
            }
            let (change, to) = (self.change(&taken.id), taken.to);
            // Not what came later, so that the step is the same after a restart.
            let more = state.unread(to).range(..*seq).count();
            let prompt = words::prompt(state, taken, more);
            steps.push(match &taken.seat {
                Some(seat) => Step::Start {
                    change,
                    who: to,
                    seat: seat.clone(),
                    prompt,
                },
                None => Step::Prompt { change, to, prompt },
            });
        }
        for (entry, needed) in &state.alerts {
            if let Some((title, text)) = words::alert(state, *entry)
                && self.given.insert(*entry)
            {
                steps.push(Step::Alert {
                    entry: *entry,
                    needed: *needed,
                    title,
                    text,
                });
            }
        }
        Ok(steps)
    }

    /// Whether the user's devices still have to hear of this entry. A question
    /// or a mention that the user answered needs no alert any more.
    pub fn needs_alert(&self, entry: u64) -> bool {
        let state = &self.state;
        match state.alerts.get(&entry) {
            None => false,
            Some(false) => true,
            Some(true) => {
                state.questions.contains_key(&entry)
                    || state.mentions().any(|(seq, _)| seq == entry)
            }
        }
    }

    /// Whether this change id is a step of a board's, and not a user's prompt.
    pub fn is_step(change: &str) -> bool {
        change.starts_with("board-")
    }

    /// Whether a step for this agent has no result yet. What its thread shows
    /// until then says nothing about that step.
    pub fn waits_for(&self, who: Agent) -> bool {
        self.state.taken.values().any(|taken| taken.to == who)
    }

    /// Only a board that was waiting for a delivery needs a startup inventory.
    pub fn has_pending_steps(&self) -> bool {
        !self.state.taken.is_empty()
    }

    /// A legacy Connect delivery names the step by number and cannot prove
    /// ownership of a local thread. Never replay it under a fresh change ID.
    pub fn check_delivery(
        &mut self,
        change: &str,
        role: Option<Agent>,
        thread: &str,
    ) -> Result<(), String> {
        if self.state.taken.is_empty() {
            return Ok(());
        }
        let step = if let Some(step) = self.step(change) {
            if self
                .state
                .taken
                .get(&step)
                .is_some_and(|taken| Some(taken.to) == role)
            {
                return self.found(change, thread);
            }
            step
        } else {
            let Some(id) = change.strip_prefix(&format!("board-{}-", self.space)) else {
                return Ok(());
            };
            let number = id.split_once('.').map_or(id, |(number, _)| number);
            let Ok(step) = number.parse::<u64>() else {
                return Ok(());
            };
            if !self.state.taken.contains_key(&step) {
                return Ok(());
            }
            step
        };
        let why = "Globe couldn't verify an earlier board delivery. Check the agent chat before resuming.";
        // Pause before retiring a task's step. A crash between the two writes
        // must not dispatch another turn or treat the thread as a board agent.
        if !self.state.paused {
            self.add(By::Globe, Fact::Paused { why: why.into() })?;
        }
        self.add(
            By::Globe,
            Fact::Refused {
                step,
                why: Refusal::Failed(why.into()),
            },
        )
        .map(drop)
    }

    /// Call it after opening a board, before anything else, for each thread that
    /// a step may have started. The step of a task that closed meanwhile isn't
    /// handed out again, so nobody else would tell the board of its thread.
    pub fn found(&mut self, change: &str, thread: &str) -> Result<(), String> {
        let Some(step) = self.step(change) else {
            return Ok(());
        };
        let to = self.state.taken.get(&step).map(|taken| taken.to);
        match to {
            Some(Agent::Task(id)) if self.state.open_task(id).is_err() => {
                let thread = thread.into();
                self.add(By::Globe, Fact::Carried { step, thread })
                    .map(drop)
            }
            _ => Ok(()),
        }
    }

    fn change(&self, id: &str) -> String {
        // Sequence numbers start over after a clear. The persisted entry ID
        // survives a retry without colliding with a previous board's thread.
        format!("board-{}-{id}", self.space)
    }

    /// The step that `change` names, while it waits for a result.
    fn step(&self, change: &str) -> Option<u64> {
        self.state
            .taken
            .iter()
            .find_map(|(seq, taken)| (self.change(&taken.id) == change).then_some(*seq))
    }

    /// Ends what the last run of Globe left open: no agent outlives it.
    fn recover(&mut self) -> Result<(), String> {
        if !self.state.paused
            && let Some(id) = self.recovery_warning.clone()
        {
            let why = "Globe couldn’t read part of this board’s history. Check the agent chats for work that may already have run. Resume automatic turns?".into();
            self.add_as(&id, By::Globe, Fact::Paused { why })?;
            self.recovery_warning = None;
        }
        // A recovered step can sit behind a pause while its seat is removed.
        // Check it just before dispatch, leaving in-flight turns alone.
        let invalid: Vec<_> =
            self.state
                .taken
                .iter()
                .filter(|(step, _)| !self.given.contains(step))
                .filter_map(|(step, taken)| {
                    let previous = self.state.seat(taken.to);
                    let reason = match taken.to {
                        Agent::Main if previous == Some(&self.team.main) => return None,
                        Agent::Main => "The main agent has changed. Start a new turn.".into(),
                        Agent::Task(id) => match self.state.open_task(id) {
                            Err(_) => words::CLOSED.into(),
                            Ok(task) => {
                                if task.cloud.is_none()
                                    && self.team.seats.iter().any(|seat| {
                                        seat.name == task.seat && Some(seat) == previous
                                    })
                                {
                                    return None;
                                }
                                words::seat_gone(&task.seat)
                            }
                        },
                    };
                    Some((*step, Refusal::Failed(reason)))
                })
                .collect();
        for (step, why) in invalid {
            self.add(By::Globe, Fact::Refused { step, why })?;
        }
        if self.recovered {
            return Ok(());
        }
        // A step without a result comes again, and its turn with it.
        let steps: Vec<Agent> = self.state.taken.values().map(|taken| taken.to).collect();
        let cut: Vec<Agent> = self.state.running.iter().copied().collect();
        for who in cut.into_iter().filter(|who| !steps.contains(who)) {
            let (how, why) = (End::Stopped, words::RESTARTED.into());
            self.add(By::Globe, Fact::Ended { who, how, why })?;
        }
        self.recovered = true;
        Ok(())
    }

    /// Takes in what the host saw. Ask for the steps afterwards.
    pub fn see(&mut self, seen: Seen) -> Result<(), String> {
        self.recover()?;
        let fact = match seen {
            Seen::Began { who, by_user: true } => {
                return self.add(By::User, Fact::Began { who }).map(drop);
            }
            Seen::Began { who, .. } if self.state.running.contains(&who) => return Ok(()),
            Seen::Began { who, .. } => Fact::Began { who },
            Seen::Ended { who, .. }
                if self.waits_for(who) || !self.state.running.contains(&who) =>
            {
                return Ok(());
            }
            Seen::Ended { who, how, text, .. } => {
                if who == Agent::Main && how == End::Done && !text.trim().is_empty() {
                    let answer = words::clip(text.trim(), TEXT);
                    let already_posted = self.state.posts.range(self.state.main_began..).any(|(_, post)| {
                        post.by == By::Main && matches!(&post.fact, Fact::Posted { task: None, text, .. } if text.trim() == answer)
                    });
                    if !already_posted {
                        self.add(By::Main, self.post(None, answer, None))?;
                    }
                }
                let why = match how {
                    End::Failed => words::clip(&text, 500),
                    _ => String::new(),
                };
                Fact::Ended { who, how, why }
            }
            Seen::Done { change, thread } => match self.step(&change) {
                Some(step) => Fact::Carried { step, thread },
                None => return Ok(()),
            },
            Seen::Refused { change, why } => {
                let why = match why {
                    Refusal::Failed(why) => Refusal::Failed(words::clip(&why, 500)),
                    why => why,
                };
                match self.step(&change) {
                    Some(step) => Fact::Refused { step, why },
                    None => return Ok(()),
                }
            }
            Seen::Placed {
                task,
                branch,
                folder,
            } => Fact::Placed {
                task,
                branch,
                folder,
            },
            Seen::Alerted { entry } if !self.state.alerts.contains_key(&entry) => return Ok(()),
            Seen::Alerted { entry } => Fact::Alerted { entry },
        };
        self.add(By::Globe, fact).map(drop)
    }
}
