//! What each agent process gets when it starts, and who holds which key. An
//! engine asks for it with a thread locked. So its lock is held for a moment
//! only, and nobody locks a thread under it.

use globe_core::runtime::{Kit, Tools};
use globe_engine::{
    board::{Agent, Brief, Who},
    history::Record,
    thread::Outfit,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};
use uuid::Uuid;

/// Agents with what the board calls each, by thread or by the change that
/// starts it.
pub(super) type Agents = HashMap<String, (Agent, String)>;

/// Whose key it is.
#[derive(Clone)]
pub(super) struct Holder {
    pub project: PathBuf,
    pub thread: String,
    pub who: Who,
}

struct Room {
    brief: Brief,
    threads: Agents,
    starting: Agents,
}

impl Room {
    /// Nobody, for a thread of a task that the board doesn't know. It must not
    /// pass for a chat of the user's, which can write the project memory.
    fn who(&self, record: &Record) -> Option<(Who, &str)> {
        let started = || self.starting.get(&record.deliveries.first()?.id);
        match self.threads.get(&record.id).or_else(started) {
            Some((agent, name)) => Some((Who::Agent(*agent), name)),
            // A main agent that was replaced is a chat like any other.
            None if record.seat.as_deref().is_none_or(|seat| seat == "main") => {
                Some((Who::Thread, ""))
            }
            None => None,
        }
    }
}

#[derive(Default)]
struct Held {
    /// By project.
    rooms: HashMap<PathBuf, Room>,
    keys: HashMap<String, Holder>,
}

pub(super) struct Kits {
    /// Runs as the bridge between an agent and its board.
    program: PathBuf,
    socket: String,
    folder: PathBuf,
    /// The user's own settings of Claude Code.
    own_settings: PathBuf,
    held: Mutex<Held>,
}

impl Kits {
    pub fn new(program: PathBuf, socket: String, folder: PathBuf) -> Self {
        Self {
            program,
            socket,
            folder,
            own_settings: std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .or_else(|| Some(std::env::home_dir()?.join(".claude")))
                .unwrap_or_default()
                .join("settings.json"),
            held: Mutex::default(),
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn holder(&self, key: &str) -> Option<Holder> {
        self.held().keys.get(key).cloned()
    }

    /// What the agents of a project get from now on. A main agent that was
    /// replaced loses its key.
    pub fn set(&self, project: &Path, brief: Brief, threads: Agents, starting: Agents) {
        let main = |agents: &Agents| agents.values().any(|(who, _)| *who == Agent::Main);
        let next = main(&starting);
        let mut held = self.held();
        held.keys.retain(|_, holder| {
            holder.project != project
                || holder.who != Who::Agent(Agent::Main)
                || next
                || threads.contains_key(&holder.thread)
        });
        let room = Room {
            brief,
            threads,
            starting,
        };
        held.rooms.insert(project.into(), room);
    }

    pub fn remove(&self, project: &Path) {
        let mut held = self.held();
        held.rooms.remove(project);
        held.keys.retain(|_, holder| holder.project != project);
    }

    /// Forgets the keys of threads that are gone.
    pub fn sweep(&self, here: impl Fn(&str) -> bool) {
        let threads: Vec<String> = {
            let held = self.held();
            held.keys.values().map(|key| key.thread.clone()).collect()
        };
        // Asked without the lock, since it may look at a thread.
        let gone: Vec<String> = threads.into_iter().filter(|id| !here(id)).collect();
        if !gone.is_empty() {
            self.held()
                .keys
                .retain(|_, key| !gone.contains(&key.thread));
        }
    }
}

impl Outfit for Kits {
    fn kit(&self, record: &Record) -> (Kit, Option<String>) {
        let mut held = self.held();
        // The process that had one is gone.
        held.keys.retain(|_, holder| holder.thread != record.id);
        let room = held.rooms.get(&record.project);
        let Some((room, (who, name))) = room.and_then(|room| Some((room, room.who(record)?)))
        else {
            return Default::default();
        };
        let instructions = room.brief.instructions(who, name, record.permissions);
        let version = room.brief.version();
        let key = Uuid::new_v4().simple().to_string();
        let holder = Holder {
            project: record.project.clone(),
            thread: record.id.clone(),
            who,
        };
        held.keys.insert(key.clone(), holder);
        let kit = Kit {
            instructions,
            tools: Some(Tools {
                program: self.program.clone(),
                args: vec!["board".into(), self.socket.clone()],
                env: vec![("GLOBE_BOARD_KEY".into(), key)],
            }),
            delegates: who == Who::Agent(Agent::Main),
            folder: self.folder.clone(),
            own_settings: self.own_settings.clone(),
        };
        (kit, version)
    }

    fn note(&self, record: &Record) -> Option<(String, Option<String>)> {
        let held = self.held();
        let room = held.rooms.get(&record.project)?;
        let (who, _) = room.who(record)?;
        let known = record.memory.as_deref().unwrap_or_default();
        let version = room.brief.version().filter(|version| *version != known);
        let mut notes = Vec::new();
        if version.is_some() {
            notes.push(room.brief.memory_message());
        }
        if who == Who::Agent(Agent::Main) {
            notes.push(room.brief.seats());
        }
        (!notes.is_empty()).then(|| (notes.join("\n\n"), version))
    }
}
