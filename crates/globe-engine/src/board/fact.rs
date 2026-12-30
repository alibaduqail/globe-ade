//! What the file of a board holds: who said what, in entries that are only added.

use super::{CloudSeat, Seat, words};
use serde::{Deserialize, Serialize};
use std::fmt;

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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
        /// The post that it answers, which can be in another place.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply: Option<u64>,
    },
    /// The user put an emoji of [`super::REACTIONS`] on a post, or took it back.
    Reacted {
        post: u64,
        emoji: String,
        on: bool,
    },
    /// The user pinned a post, or took the pin out.
    Pinned {
        post: u64,
        on: bool,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cloud: Option<CloudSeat>,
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
    /// A cloud task starts without a local thread.
    CloudTook {
        task: TaskId,
    },
    /// The relay answered for an outgoing board entry.
    CloudCarried {
        entry: u64,
        sequence: u64,
    },
    /// Its connection has been unavailable for a minute.
    CloudDelayed {
        task: TaskId,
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

impl super::Post {
    /// The desktop and phone share the same main feed. A task's ordinary
    /// conversation stays in that task unless it addresses somebody.
    pub fn in_main(&self) -> bool {
        match self.fact {
            Fact::Assigned { .. } => true,
            _ if self.task.is_none() => self.fact.says().is_some() || self.fact.asks_to_go_on(),
            Fact::Moved { to, .. } if !matches!(to, TaskState::Dropped | TaskState::Working) => {
                self.fact.says().is_some()
            }
            Fact::Moved { needs_user, .. } | Fact::Posted { needs_user, .. } => {
                self.fact.says().is_some() && (self.mentions || needs_user)
            }
            _ => false,
        }
    }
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

    /// What there is to read in it, also for a task that is handed out.
    pub fn words(&self) -> Option<&str> {
        match self {
            Self::Assigned { title, .. } => Some(title),
            fact => fact.says(),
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
