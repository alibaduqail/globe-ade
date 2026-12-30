//! What the watches and the model list carry. It follows Globe's own model,
//! and it is not the saved file format.

use crate::{ItemId, MessageId, ModelWord, QueuedId, RequestId, RunId, SpaceId, ThreadId, TurnId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A place in one thread's events. The app stores it and sends it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub run: RunId,
    pub seq: u64,
}

/// What the agent is doing, or how its last turn ended. These are the states
/// the desktop sidebar shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    Preparing {
        /// What Globe is doing before the agent starts, in its own words.
        step: String,
    },
    Running,
    Waiting,
    Stopping,
    Error,
    Failed,
    Stopped,
    Done,
    /// A new thread with unsent text.
    Draft,
    New,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider: ModelWord,
    /// Without one, the model the provider's CLI is set to use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<ModelWord>,
    /// The Codex backend, when it is not the usual one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<ModelWord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permissions {
    Manual,
    Auto,
    Bypass,
}

/// Display detail for Manual. Only the computer can set these modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopMode {
    Plan,
    Edits,
}

/// What a prompt runs with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub model: ModelRef,
    /// Without one, the model runs at its own level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<ModelWord>,
    pub permissions: Permissions,
}

/// A space, as the sidebar shows it. It never carries a folder path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub id: SpaceId,
    pub name: String,
    pub symbol: String,
    /// The two ends of the space's gradient, each as `#rrggbb`.
    pub colors: [String; 2],
    /// The model a new thread in this space starts with.
    pub model: ModelRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub space: SpaceId,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(flatten)]
    pub state: State,
    pub pinned: bool,
    pub settled: bool,
    /// Always false. Only computers with an earlier version archive threads,
    /// and an app needs the field.
    pub archived: bool,
    pub unread: bool,
    pub needs_attention: bool,
    /// Last activity, in milliseconds since 1970. Zero when unknown.
    pub active_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    #[serde(flatten)]
    pub header: TurnHeader,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnHeader {
    pub id: TurnId,
    /// Absent for a turn the agent started by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The id of the message that sent the prompt, if a phone sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_id: Option<MessageId>,
    /// How many pictures the prompt shows. A phone gets the number alone.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pictures: usize,
    #[serde(flatten)]
    pub state: TurnState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TurnState {
    Queued,
    Running,
    /// Running, and asked to stop.
    Stopping,
    Completed,
    Failed {
        errors: Vec<String>,
    },
    Interrupted,
    /// The agent's process ended before the turn did.
    Abandoned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: ItemId,
    #[serde(flatten)]
    pub content: Content,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Content {
    Text {
        text: String,
        state: Progress,
    },
    Thinking {
        text: String,
        state: Progress,
    },
    Tool {
        name: String,
        /// Shortened by the host.
        input: String,
        #[serde(flatten)]
        state: ToolState,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Progress {
    Streaming,
    Done,
    /// Cut off before the agent finished it.
    Aborted,
}

/// Only a call that has finished has output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ToolState {
    Running,
    Done { output: String, shortened: bool },
    Failed { output: String, shortened: bool },
    Aborted,
}

/// One small change to the turns a phone holds. A phone applies these without
/// knowing how Globe arrived at them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change {
    /// Replaces the header of the turn with this id, or adds an empty turn last.
    PutTurn { turn: TurnHeader },
    /// Replaces the item with this id, or adds it last.
    PutItem { turn: TurnId, item: Item },
    /// Adds to the text of a text or thinking item.
    Append {
        turn: TurnId,
        item: ItemId,
        text: String,
    },
    /// A change from a newer host.
    #[serde(other)]
    Unknown,
}

/// Everything about an open thread that is not its turns. Each one replaces the
/// last, so it needs no cursor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    #[serde(flatten)]
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub queue: Queue,
    /// Open requests, oldest first.
    pub requests: Vec<OpenRequest>,
    /// What the thread shows now, and what the next prompt runs with.
    pub settings: Settings,
    /// Present while a reply runs with other permissions than `settings`, which
    /// only the computer can bring about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_permissions: Option<Permissions>,
    /// Details belong to the status, never to a client's requested settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_mode: Option<DesktopMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_desktop_mode: Option<DesktopMode>,
    /// Present while the running agent holds something the person at the
    /// computer allowed for the session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allowed_for_session: bool,
    pub unread: bool,
    /// The turn whose session the agent can no longer resume. The thread gets
    /// no more replies until a fresh start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_session: Option<TurnId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queue {
    /// Paused prompts wait until the user resumes the queue.
    pub paused: bool,
    pub prompts: Vec<Queued>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    /// The id of the message that sent it, if a phone sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<MessageId>,
    /// Names the prompt for as long as it waits. A host with `organize` always
    /// sends it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<QueuedId>,
    pub text: String,
    /// See [`TurnHeader::pictures`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pictures: usize,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRequest {
    pub id: RequestId,
    /// What happens to the text of a denial.
    pub deny_text: DenyText,
    #[serde(flatten)]
    pub ask: Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenyText {
    /// The agent gets it with the denial.
    Sent,
    /// The agent's protocol has no room for it, so it becomes the next prompt.
    Queued,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ask {
    Permission {
        tool: String,
        /// The exact input. The host never shortens it, so the user sees what
        /// they allow.
        input: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    Question {
        questions: Vec<Question>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub options: Vec<Choice>,
    pub multi_select: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_custom_answer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The models of one provider, or of one Codex backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelGroup {
    pub name: String,
    #[serde(flatten)]
    pub listing: Listing,
    pub models: Vec<ModelEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Listing {
    Loading,
    Ready,
    Failed { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEntry {
    pub model: ModelRef,
    pub name: String,
    /// Weakest first. Empty when the model has no effort setting.
    pub efforts: Vec<ModelWord>,
    /// The level it runs at when none is chosen, once the CLI has said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_if_unset: Option<ModelWord>,
    pub older: bool,
}
