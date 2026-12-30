//! A made-up host: it numbers entries and keeps the state they add up to.
use globe_engine::board::{Agent, By, Entry, Fact, Seat, State, TaskId, Team, Told};

pub(in crate::shell) struct Script {
    pub(in crate::shell) space: String,
    entries: Vec<Entry>,
    told: usize,
    pub state: State,
    /// Who the agents that begin run as.
    pub team: Team,
    pub memory: String,
    /// Whether the host can read the memory.
    pub readable: bool,
    /// When the next entry is written, in milliseconds since 1970.
    pub now: u64,
}

pub(in crate::shell) fn posted(text: &str, needs_user: bool) -> Fact {
    Fact::Posted {
        task: None,
        text: text.into(),
        needs_user,
        reply: None,
    }
}

impl Script {
    pub fn new(space: String) -> Self {
        Self {
            space,
            entries: Vec::new(),
            told: 0,
            state: State::default(),
            team: Team::default(),
            memory: String::new(),
            readable: true,
            now: 1_000,
        }
    }

    pub fn add(&mut self, by: By, fact: Fact) -> u64 {
        let id = format!("entry-{}", self.entries.len());
        self.add_as(&id, by, fact)
    }

    pub fn add_as(&mut self, id: &str, by: By, fact: Fact) -> u64 {
        let seq = self.entries.len() as u64 + 1;
        self.now += 60_000;
        let entry = Entry {
            seq,
            at_ms: self.now,
            id: id.into(),
            by,
            fact,
        };
        self.state.apply(&entry);
        self.entries.push(entry);
        seq
    }

    pub fn assign(&mut self, name: &str, title: &str) -> u64 {
        // The second task of a seat goes to `builder-2`.
        let seat = match self.team.seats.iter().any(|seat| seat.name == name) {
            true => name,
            false => name.trim_end_matches(|c: char| c == '-' || c.is_ascii_digit()),
        };
        let fact = Fact::Assigned {
            cloud: None,
            seat: seat.into(),
            name: name.into(),
            title: title.into(),
            text: format!("{title}. It is done when the tests pass."),
        };
        self.add(By::Main, fact)
    }

    /// The agent of a task starts in a thread.
    pub fn start(&mut self, task: u64, thread: &str) {
        let to = Agent::Task(TaskId(task));
        self.begin(to, thread);
    }

    pub fn begin(&mut self, to: Agent, thread: &str) {
        let seat = match to {
            Agent::Main => self.team.main.clone(),
            Agent::Task(id) => {
                let name = &self.state.tasks[&id].seat;
                let seat = self.team.seats.iter().find(|seat| seat.name == *name);
                seat.cloned().unwrap_or_else(|| Seat {
                    name: name.clone(),
                    ..Seat::default()
                })
            }
        };
        let took = Fact::Took {
            to,
            seat,
            starts: true,
            entries: Vec::new(),
        };
        let step = self.add(By::Globe, took);
        let thread = thread.into();
        self.add(By::Globe, Fact::Carried { step, thread });
    }

    /// The whole board, as the host sends it to a new link.
    pub fn board(&mut self) -> Told {
        self.told = self.entries.len();
        Told::Board {
            space: self.space.clone(),
            entries: self.entries.clone(),
            memory: self.readable.then(|| self.memory.clone()),
        }
    }

    /// The entries since the last call to this or to [`Self::board`].
    pub fn news(&mut self) -> Vec<Told> {
        let news = self.entries[self.told..].iter().map(|entry| Told::Entry {
            space: self.space.clone(),
            entry: entry.clone(),
        });
        let news = news.collect();
        self.told = self.entries.len();
        news
    }

    pub fn refuse(&self, id: Option<String>, why: &str) -> Told {
        Told::Refused {
            space: self.space.clone(),
            id,
            why: why.into(),
        }
    }

    pub fn memory(&self) -> Told {
        Told::Memory {
            space: self.space.clone(),
            text: self.memory.clone(),
        }
    }
}
