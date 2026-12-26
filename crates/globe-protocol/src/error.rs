use serde::{Deserialize, Serialize};

/// Why the host refused. The app acts on `code` and may show `message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    #[serde(flatten)]
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidMessage,
    TooLarge,
    UnknownOperation,
    NotSignedIn,
    BadCode,
    TooManyAttempts,
    DeviceRemoved,
    VersionMismatch {
        update: Side,
    },
    NotFound,
    /// Only from a computer with an earlier version.
    Archived,
    SettingsChanged,
    RequestClosed,
    TurnEnded,
    ProviderMissing,
    CouldNotSave,
    /// The thread takes no prompt right now, as while it stops a turn.
    Busy,
    OutcomeUnknown,
    TooManyConnections,
    /// The host tried and could not. The message says why.
    Failed,
    /// A code from a newer host.
    #[serde(other)]
    Unknown,
}

/// Which program is too old.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    App,
    Computer,
}

impl ErrorCode {
    /// What to tell a person, unless the host has something more exact to say.
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidMessage => "Globe could not read that message.",
            Self::TooLarge => "That message is too large to send.",
            Self::UnknownOperation => "Update Globe on your computer to do that.",
            Self::NotSignedIn => "Sign in first.",
            Self::BadCode => "That pairing code didn't work. Show a new code on your computer.",
            Self::TooManyAttempts => "Too many tries. Wait, then show a new code.",
            Self::DeviceRemoved => "This phone is no longer paired. Pair it again.",
            Self::VersionMismatch { update: Side::App } => "Update the Globe app on your phone.",
            Self::VersionMismatch {
                update: Side::Computer,
            } => "Update Globe on your computer.",
            Self::NotFound => "Globe can't find that any more.",
            Self::Archived => "This thread is archived. Restore it on your computer to continue.",
            Self::SettingsChanged => {
                "The model, effort or permissions changed. Check them and send again."
            }
            Self::RequestClosed => "That request was already answered or withdrawn.",
            Self::TurnEnded => "That turn already ended.",
            Self::ProviderMissing => "The agent's program isn't installed on your computer.",
            Self::CouldNotSave => "Globe couldn't save this on your computer.",
            Self::Busy => "The thread is busy. Try again in a moment.",
            Self::OutcomeUnknown => {
                "Globe can't tell whether that happened. Check the thread before you try again."
            }
            Self::TooManyConnections => "Too many devices are connected. Close one and try again.",
            Self::Failed => "Globe tried and could not.",
            Self::Unknown => "Globe couldn't do that.",
        }
    }
}

impl From<ErrorCode> for Error {
    fn from(code: ErrorCode) -> Self {
        Self {
            code,
            message: code.message().into(),
        }
    }
}
