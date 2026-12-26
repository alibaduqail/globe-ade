//! The message board of one space: what everybody wrote, the tasks, and what
//! has to happen next. It starts no agent itself. `SYSTEM_DESIGN.md` §4.5 says
//! who may do what.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod cloud;
mod conductor;
mod fact;
mod log;
mod marks;
mod mention;
mod rules;
#[cfg(feature = "test-support")]
mod scene;
mod state;
#[cfg(test)]
mod tests;
mod tools;
mod view;
mod wire;
mod words;

use crate::{models::Model, saved_file};
pub use cloud::{CloudAsk, CloudSeat, CloudStatus, CloudStep, Maker};
pub use conductor::{Seen, Step};
pub use fact::{Agent, By, End, Entry, Fact, Refusal, TaskId, TaskState};
use globe_core::runtime::Permissions;
use log::Log;
pub use marks::{REACTIONS, Whom};
use rules::{TEXT, fits};
#[cfg(feature = "test-support")]
pub use scene::Scene;
use serde::{Deserialize, Serialize};
pub use state::{Main, Post, Question, State, Task};
use std::{
    collections::{BTreeSet, HashSet},
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
pub use tools::{Brief, Who, tools};
use uuid::Uuid;
pub use wire::{Say, Told};

/// An agent that the user defined for a space.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seat {
    /// What agents write after `@`, and what they give a task to.
    pub name: String,
    /// What the user calls it, like "PR tester". Without one, it goes by `name`.
    pub title: String,
    pub model: Model,
    /// Without one, the model runs at its own level.
    pub effort: Option<String>,
    pub permissions: Permissions,
}

impl Seat {
    /// What it goes by on the screen, like "Codex PR tester".
    pub fn label(&self) -> String {
        let title = match self.title.as_str() {
            "" => &self.name,
            title => title,
        };
        format!("{} {title}", self.model.provider.brand())
    }

    /// The `name` that says the same as the label: `codex-pr-tester`. So a Claude
    /// and a Codex seat can have the same title.
    pub fn handle(&self) -> String {
        let label = self.label().to_ascii_lowercase();
        let words = label.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
        words.join("-")
    }
}

/// Who works in a space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Team {
    pub main: Seat,
    pub seats: Vec<Seat>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cloud: Vec<CloudSeat>,
    /// How many tasks run at once.
    pub at_once: usize,
    /// How many turns the main agent takes without a word from the user.
    pub turns: usize,
}

impl Default for Team {
    fn default() -> Self {
        Self {
            main: Seat {
                name: "main".into(),
                title: "Orchestrator".into(),
                ..Seat::default()
            },
            seats: Vec::new(),
            cloud: Vec::new(),
            at_once: 3,
            turns: 40,
        }
    }
}

impl Team {
    /// Whether every seat has a name that an agent can use and that means only it.
    pub fn check(&self, user: &str) -> Result<(), String> {
        let mut names = HashSet::from(["main", "globe", "user", "all"]);
        let user = user.to_lowercase();
        for title in self
            .seats
            .iter()
            .chain([&self.main])
            .map(|seat| &seat.title)
            .chain(self.cloud.iter().map(|seat| &seat.title))
        {
            let plain = |c: char| !c.is_control() && !words::breaks_line(c);
            if title.chars().count() > 24 || !title.chars().all(plain) {
                return Err("A name is one line of at most 24 characters.".into());
            }
        }
        for name in self
            .seats
            .iter()
            .map(|seat| &seat.name)
            .chain(self.cloud.iter().map(|seat| &seat.name))
        {
            let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_".contains(c);
            if !(1..=32).contains(&name.len()) || !name.chars().all(fits) {
                return Err("Name a seat with 1 to 32 characters: a to z, 0 to 9, - and _.".into());
            }
            if *name == user || !names.insert(name) {
                return Err(format!("The name {name} is taken. Choose another."));
            }
        }
        let mut assistants = HashSet::new();
        for seat in &self.cloud {
            let valid = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
            if seat.assistant.len() != 22
                || !seat.assistant.chars().all(valid)
                || !assistants.insert(&seat.assistant)
                || seat.title.trim().is_empty()
            {
                return Err("Choose a distinct cloud assistant and give it a name.".into());
            }
        }
        Ok(())
    }
}

/// Whether agents could call the user this. An empty name goes without one. A
/// seat can have the name already, which [`Team::check`] says.
pub fn check_username(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Ok(());
    }
    // The rules for the name of a seat, which also keep "main" and "all" free.
    let seat = Seat {
        name: name.into(),
        ..Seat::default()
    };
    let alone = Team {
        seats: vec![seat],
        ..Team::default()
    };
    let checked = alone.check("");
    checked.map_err(|why| why.replace("Name a seat with", "Use"))
}

/// The board of one space. One host at a time may have it open.
pub struct Board {
    space: String,
    folder: PathBuf,
    log: Log,
    state: State,
    unreadable: usize,
    team: Team,
    /// The name that agents write after `@` to reach the user.
    user: String,
    /// Without Git, all agents share the project's folder.
    git: bool,
    /// The steps and alerts that this run of Globe handed out.
    given: BTreeSet<u64>,
    /// What the last run left open is dealt with.
    recovered: bool,
    /// The entries since [`Board::news`].
    news: Vec<(Entry, Vec<u64>)>,
}

impl Board {
    /// Opens the board of a space in `boards`, which holds a folder for each
    /// space. Nothing is written before the first entry. It has no seats until
    /// [`Board::set_team`].
    pub fn open(boards: &Path, space: &str) -> io::Result<Self> {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if space.is_empty() || !space.chars().all(plain) {
            return Err(io::Error::other("That space id can't name a folder."));
        }
        let folder = boards.join(space);
        let (log, read) = Log::open(&folder)?;
        let mut state = State::default();
        for entry in &read.entries {
            state.apply(entry);
        }
        state.last = read.last;
        Ok(Self {
            space: space.into(),
            folder,
            log,
            state,
            unreadable: read.unreadable,
            team: Team::default(),
            user: String::new(),
            git: true,
            given: BTreeSet::new(),
            recovered: false,
            news: Vec::new(),
        })
    }

    /// Who works here, what the agents call the user, and whether the project
    /// has Git. Call it again when one of them changes.
    pub fn set_team(&mut self, team: Team, user: &str, git: bool) -> Result<(), String> {
        team.check(user)?;
        self.team = team;
        self.user = user.into();
        self.git = git;
        Ok(())
    }

    /// The same for only the name of the user.
    pub fn set_user(&mut self, user: &str) -> Result<(), String> {
        self.team.check(user)?;
        self.user = user.into();
        Ok(())
    }

    /// The board as it is now, for the screen.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// New entries and the posts whose receipts they update on screen.
    pub fn news(&mut self) -> Vec<(Entry, Vec<u64>)> {
        std::mem::take(&mut self.news)
    }

    /// Every entry, for a window that has none. It reads the file again, so that
    /// a long board isn't held twice.
    pub fn entries(&self) -> io::Result<Vec<Entry>> {
        self.log.entries()
    }

    /// How many lines of the file this build can't read. They stay in it.
    pub fn unreadable(&self) -> usize {
        self.unreadable
    }

    /// What the user did: a post, an answer, a dropped task, or a mark on
    /// a post.
    /// The same `id` again does nothing.
    pub fn user(&mut self, id: &str, fact: Fact) -> Result<(), String> {
        if self.state.knows(id) {
            return Ok(());
        }
        if matches!(fact, Fact::Began { .. }) {
            return Err("Only Globe records turns.".into());
        }
        self.add_as(id, By::User, fact).map(drop)
    }

    fn add(&mut self, by: By, fact: Fact) -> Result<u64, String> {
        self.add_as(&Uuid::new_v4().to_string(), by, fact)
    }

    /// Checks an entry, puts it on the disk, and only then counts it.
    fn add_as(&mut self, id: &str, by: By, fact: Fact) -> Result<u64, String> {
        self.state.allowed(by, &fact)?;
        self.state.limits(&fact)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let entry = Entry {
            seq: self.state.last + 1,
            at_ms: now.map_or(0, |now| now.as_millis() as u64),
            id: id.into(),
            by,
            fact,
        };
        let saved = self.log.append(&entry);
        saved.map_err(|_| words::UNSAVED.to_owned())?;
        let seen = match &entry.fact {
            Fact::Carried { step, .. } => {
                self.state.taken.get(step).map_or_else(Vec::new, |taken| {
                    let mut posts = taken.entries.clone();
                    if taken.seat.is_some()
                        && let Agent::Task(task) = taken.to
                    {
                        posts.push(task.0);
                    }
                    posts
                })
            }
            Fact::Read { entries } => entries.clone(),
            _ => Vec::new(),
        };
        self.state.apply(&entry);
        let seq = entry.seq;
        self.news.push((entry, seen));
        Ok(seq)
    }

    /// A post by an agent, marked if it mentions the user.
    fn post(&self, task: Option<TaskId>, text: String, reply: Option<u64>) -> Fact {
        let needs_user = mention::mentions(&text, &self.user);
        Fact::Posted {
            task,
            text,
            needs_user,
            reply,
        }
    }

    /// The project memory. The user can edit the file, so it is read each time.
    pub fn memory(&self) -> io::Result<String> {
        match fs::read_to_string(self.folder.join("memory.md")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            read => read,
        }
    }

    /// Replaces the project memory, for the user, if it still says `base`. Without
    /// one it replaces whatever is there.
    pub fn save_memory(&mut self, text: &str, base: Option<&str>) -> Result<(), String> {
        if text.len() > TEXT {
            return Err(words::MEMORY_FULL.into());
        }
        // One that can't be read is never saved over.
        let now = self.memory().map_err(|_| words::MEMORY_UNREAD.to_owned())?;
        if base.is_some_and(|base| base != now) {
            return Err(words::MEMORY_MOVED.into());
        }
        let save = || {
            let file = saved_file::prepare(&self.folder, |file| file.write_all(text.as_bytes()))?;
            file.as_file().sync_all()?;
            file.persist(self.folder.join("memory.md"))?;
            io::Result::Ok(())
        };
        save().map_err(|_| words::MEMORY_UNSAVED.into())
    }

    fn remember(&mut self, note: &str) -> Result<(), String> {
        fits(note)?;
        let read = self.memory();
        let mut memory = read.map_err(|_| words::MEMORY_UNREAD.to_owned())?;
        if !memory.is_empty() && !memory.ends_with('\n') {
            memory.push('\n');
        }
        // One list item, whatever lines the note has.
        memory.push_str("- ");
        memory.push_str(&note.trim().replace('\n', "\n  "));
        memory.push('\n');
        self.save_memory(&memory, None)
    }
}
