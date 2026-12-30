//! What the phone sends.

use crate::{
    ChangeId, Cursor, DeviceId, DeviceKey, ErrorCode, HostMessage, MessageId, PairingCode,
    QueuedId, RequestId, Settings, SpaceId, ThreadId, TurnId, VERSIONS, limits,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientMessage {
    pub id: MessageId,
    #[serde(flatten)]
    pub op: Op,
}

/// A connection starts with [`Op::Pair`] or [`Op::SignIn`]. The host answers
/// anything else with `not_signed_in` until one of them has worked.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Pair {
        /// The protocol version the app chose from the host's `hello`.
        protocol: u32,
        code: PairingCode,
        /// What the device list on the computer calls this phone.
        name: String,
    },
    SignIn {
        protocol: u32,
        device: DeviceId,
        key: DeviceKey,
    },
    Unpair,
    WatchThreads,
    WatchThread {
        thread: ThreadId,
        /// Where the app's copy ends. Without it, the host sends a snapshot.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Cursor>,
    },
    Unwatch {
        watch: MessageId,
    },
    LoadEarlier {
        thread: ThreadId,
        /// The oldest turn the app holds.
        before: TurnId,
    },
    ListModels,
    StartThread {
        space: SpaceId,
        text: String,
        settings: Settings,
    },
    SendPrompt {
        thread: ThreadId,
        text: String,
        /// What the prompt runs with.
        settings: Settings,
        /// What the thread showed when the user sent it. The host refuses if
        /// the thread has moved on.
        seen: Settings,
    },
    Answer {
        thread: ThreadId,
        request: RequestId,
        answer: Answer,
    },
    Stop {
        thread: ThreadId,
        /// The turn the user saw running, so a late Stop cannot end the next one.
        turn: TurnId,
    },
    MarkRead {
        thread: ThreadId,
    },
    // The next seven are the feature `organize`.
    /// Lets a paused queue go on, if this prompt is still the next one.
    ResumeQueue {
        thread: ThreadId,
        entry: QueuedId,
    },
    /// Takes one waiting prompt out of the queue.
    RemoveQueued {
        thread: ThreadId,
        entry: QueuedId,
    },
    Rename {
        thread: ThreadId,
        title: String,
    },
    SetPinned {
        thread: ThreadId,
        pinned: bool,
    },
    SetSettled {
        thread: ThreadId,
        settled: bool,
    },
    /// A legacy request. Hosts refuse it and point clients to Settle.
    SetArchived {
        thread: ThreadId,
        archived: bool,
    },
    /// Goes on without the session of this turn. See [`Status::lost_session`].
    ///
    /// [`Status::lost_session`]: crate::Status::lost_session
    StartFresh {
        thread: ThreadId,
        turn: TurnId,
    },
    // The next two are the feature `changes`. They only read.
    /// Which files the agent changed in its worktree.
    ListChanges {
        thread: ThreadId,
    },
    /// The diff of one of them.
    ReadChange {
        thread: ThreadId,
        change: ChangeId,
    },
    // Message boards. Post marks require `board_actions`.
    WatchBoards,
    /// The posts of one task, or of `#main-chat` without one.
    WatchPosts {
        space: SpaceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<u64>,
    },
    LoadEarlierPosts {
        space: SpaceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<u64>,
        /// The oldest post the app holds.
        before: u64,
    },
    /// The user writes on a board.
    Post {
        space: SpaceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<u64>,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply: Option<u64>,
    },
    React {
        space: SpaceId,
        post: u64,
        emoji: String,
        on: bool,
    },
    PinPost {
        space: SpaceId,
        post: u64,
        on: bool,
    },
    RemovePost {
        space: SpaceId,
        post: u64,
    },
    /// The user answers a question of a board.
    Choose {
        space: SpaceId,
        question: u64,
        /// A place in its options.
        choice: usize,
    },
    /// What agents call the user, on every board of this host.
    SetUsername {
        /// Empty to go without one.
        username: String,
    },
    /// Asks what became of an earlier change, after a lost connection.
    Outcome {
        of: MessageId,
    },
    Ping,
}

/// Every `op` name, which tells an unknown operation from a broken message.
const OPS: [&str; 33] = [
    "pair",
    "sign_in",
    "unpair",
    "watch_threads",
    "watch_thread",
    "unwatch",
    "load_earlier",
    "list_models",
    "start_thread",
    "send_prompt",
    "answer",
    "stop",
    "mark_read",
    "resume_queue",
    "remove_queued",
    "rename",
    "set_pinned",
    "set_settled",
    "set_archived",
    "start_fresh",
    "list_changes",
    "read_change",
    "watch_boards",
    "watch_posts",
    "load_earlier_posts",
    "post",
    "react",
    "pin_post",
    "remove_post",
    "choose",
    "set_username",
    "outcome",
    "ping",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Answer {
    /// Allow a permission request, this once.
    Allow,
    Deny {
        /// What to do instead.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// The chosen labels or one written answer per question, in the order asked.
    Choices { choices: Vec<Vec<String>> },
}

/// A message the host will not act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    /// `None` when the message had no usable id, or was too large to read.
    pub id: Option<MessageId>,
    pub code: ErrorCode,
}

impl Rejected {
    /// A reply when the message can be named, and otherwise an error about
    /// the connection.
    pub fn into_message(self) -> HostMessage {
        match self.id {
            Some(id) => HostMessage::refusal(id, self.code),
            None => HostMessage::Error {
                error: self.code.into(),
            },
        }
    }
}

impl ClientMessage {
    /// Reads one WebSocket message from a phone. Whatever this returns has
    /// passed every check that needs no knowledge of Globe's state.
    pub fn parse(text: &str) -> Result<Self, Rejected> {
        let refused = |id, code| Rejected { id, code };
        if text.len() > limits::CLIENT_MESSAGE_BYTES {
            return Err(refused(None, ErrorCode::TooLarge));
        }
        let value: Value =
            serde_json::from_str(text).map_err(|_| refused(None, ErrorCode::InvalidMessage))?;
        let id = value["id"]
            .as_str()
            .and_then(|id| MessageId::try_from(id.to_owned()).ok());
        let refused = |code| refused(id.clone(), code);
        let Some(op) = value["op"].as_str().filter(|_| id.is_some()) else {
            return Err(refused(ErrorCode::InvalidMessage));
        };
        if !OPS.contains(&op) {
            return Err(refused(ErrorCode::UnknownOperation));
        }
        // Before the rest is read, because a newer app may shape it differently.
        if matches!(op, "pair" | "sign_in")
            && let Some(version) = value["protocol"].as_u64()
            && let Err(update) = VERSIONS.check(version)
        {
            return Err(refused(ErrorCode::VersionMismatch { update }));
        }
        let message: Self =
            serde_json::from_value(value).map_err(|_| refused(ErrorCode::InvalidMessage))?;
        message.op.validate().map_err(refused)?;
        Ok(message)
    }
}

impl Op {
    fn validate(&self) -> Result<(), ErrorCode> {
        match self {
            Self::Pair { name, .. } => require(line(name, limits::DEVICE_NAME_CHARS)),
            Self::Rename { title, .. } => require(line(title, limits::TITLE_CHARS)),
            Self::StartThread { text, .. } | Self::SendPrompt { text, .. } => prompt(text),
            Self::Post { text, .. } if text.len() > limits::POST_BYTES => Err(ErrorCode::TooLarge),
            Self::Post { text, .. } => prompt(text),
            Self::SetUsername { username } => {
                require(username.is_empty() || line(username, limits::USERNAME_CHARS))
            }
            Self::WatchThread {
                after: Some(cursor),
                ..
            } => require(cursor.seq <= limits::MAX_SEQ),
            Self::Answer { answer, .. } => match answer {
                Answer::Allow | Answer::Deny { message: None } => Ok(()),
                Answer::Deny {
                    message: Some(text),
                } => sized(text),
                Answer::Choices { choices } => require(
                    !choices.is_empty()
                        && choices.iter().all(|chosen| {
                            !chosen.is_empty() && chosen.iter().all(|label| !label.is_empty())
                        }),
                ),
            },
            _ => Ok(()),
        }
    }
}

fn require(holds: bool) -> Result<(), ErrorCode> {
    holds.then_some(()).ok_or(ErrorCode::InvalidMessage)
}

/// One line of text that a person typed as a name.
fn line(text: &str, most: usize) -> bool {
    !text.trim().is_empty() && text.chars().count() <= most && !text.chars().any(char::is_control)
}

fn sized(text: &str) -> Result<(), ErrorCode> {
    if text.len() > limits::PROMPT_BYTES {
        return Err(ErrorCode::TooLarge);
    }
    Ok(())
}

fn prompt(text: &str) -> Result<(), ErrorCode> {
    sized(text)?;
    require(!text.trim().is_empty())
}
