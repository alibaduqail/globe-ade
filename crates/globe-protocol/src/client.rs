//! What the phone sends.

use crate::{
    Cursor, DeviceId, DeviceKey, ErrorCode, HostMessage, MessageId, PairingCode, RequestId,
    Settings, SpaceId, ThreadId, TurnId, VERSIONS, limits,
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
    CodexAccount {
        action: AccountAction,
    },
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
    /// Asks what became of an earlier change, after a lost connection.
    Outcome {
        of: MessageId,
    },
    Ping,
}

/// Every `op` name, which tells an unknown operation from a broken message.
const OPS: [&str; 16] = [
    "pair",
    "sign_in",
    "unpair",
    "watch_threads",
    "watch_thread",
    "unwatch",
    "load_earlier",
    "list_models",
    "codex_account",
    "start_thread",
    "send_prompt",
    "answer",
    "stop",
    "mark_read",
    "outcome",
    "ping",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountAction {
    Status,
    Login,
    Poll,
    Cancel,
}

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
    /// The chosen option labels of each question, in the order asked.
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
            Self::Pair { name, .. } => require(
                !name.trim().is_empty()
                    && name.chars().count() <= limits::DEVICE_NAME_CHARS
                    && !name.chars().any(char::is_control),
            ),
            Self::StartThread { text, .. } | Self::SendPrompt { text, .. } => prompt(text),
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
