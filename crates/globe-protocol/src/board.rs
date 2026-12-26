//! The message boards of the spaces: the feature `board`. The host works out
//! what a phone shows. A phone never adds up entries itself.

use crate::{MessageId, SpaceId, ThreadId};
use serde::{Deserialize, Serialize};

/// What waits and what runs on the board of one space. It goes out whole each
/// time that it changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    pub space: SpaceId,
    /// What agents write after `@` to reach the user. Empty without one.
    pub username: String,
    /// No agent gets a prompt until the user says something.
    pub paused: bool,
    pub main: MainAgent,
    /// The open ones, oldest first.
    pub questions: Vec<BoardQuestion>,
    /// Those that the user didn't answer, oldest first.
    pub mentions: Vec<Mention>,
    /// Every open one, then the latest closed ones.
    pub tasks: Vec<Task>,
}

/// Who wrote something, or who does something.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Author {
    pub kind: AuthorKind,
    /// What it goes by on the screen, like "Codex PR tester (2)".
    pub name: String,
    /// What it ran as then. Only an agent has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Absent when the CLI picks the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorKind {
    User,
    Globe,
    Main,
    /// The sub-agent of a task.
    Task,
    /// A kind from a newer host.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MainAgent {
    pub state: MainState,
    /// Absent before its first turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    pub by: Author,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MainState {
    Idle,
    Running,
    /// Its own thread waits for a permission or an answer.
    Waiting,
    /// A state from a newer host.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardQuestion {
    pub id: u64,
    pub by: Author,
    /// The start of it. A long one ends with "…", and its post has all of it.
    pub text: String,
    pub options: Vec<String>,
    pub at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mention {
    pub id: u64,
    /// Where it was written. Absent in `#main-chat`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_main: bool,
    pub by: Author,
    /// The start of what was written, like the text of a question.
    pub text: String,
    pub at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    /// What agents call the one that has it.
    pub name: String,
    pub seat: String,
    pub title: String,
    pub state: TaskState,
    /// Its agent is in a turn.
    pub running: bool,
    /// Absent before the agent has a thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The agent's own thread waits for a permission or an answer.
    pub needs_attention: bool,
    /// Its agent.
    pub by: Author,
    /// How many posts it has, without what its agent was told.
    pub replies: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Assigned,
    Working,
    Ready,
    Blocked,
    Done,
    Dropped,
    /// A state from a newer host.
    #[serde(other)]
    Unknown,
}

/// One post of `#main-chat` or of a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Post {
    pub id: u64,
    pub at_ms: u64,
    pub by: Author,
    /// The `id` of the message that wrote it, if a phone did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_id: Option<MessageId>,
    #[serde(flatten)]
    pub kind: PostKind,
    /// Empty once it was removed.
    pub text: String,
    /// The user removed it.
    pub removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Box<PostDetails>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub for_you: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<PostName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<QuotedPost>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostName {
    pub handle: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedPost {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<u64>,
    pub by: Author,
    pub text: String,
    pub removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PostKind {
    Text,
    /// It can be answered only while it is in [`Board::questions`].
    Question {
        options: Vec<String>,
        /// The answer, as a place in `options`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choice: Option<usize>,
    },
    /// The user chose. `text` is what the option says.
    Answer {
        question: u64,
        choice: usize,
    },
    /// The main agent gave a task. `text` is what its agent was told.
    Task {
        task: u64,
        title: String,
    },
    /// A task moved on. `text` is what was said about it, and can be empty.
    State {
        state: TaskState,
    },
    /// Something that happened, in Globe's words.
    Note,
    /// A kind from a newer host.
    #[serde(other)]
    Unknown,
}
