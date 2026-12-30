//! The messages between Globe and its phone app. `docs/remote-protocol.md`
//! describes them for someone who does not read Rust.
//!
//! The host reads what a phone sends only with [`ClientMessage::parse`], which
//! refuses what it must before any of it is used.

mod board;
mod changes;
mod client;
mod error;
mod host;
pub mod limits;
mod thread;

pub use board::{
    Author, AuthorKind, Board, BoardQuestion, MainAgent, MainState, Mention, Post, PostDetails,
    PostKind, PostName, QuotedPost, Task, TaskState,
};
pub use changes::{Area, ChangeDiff, ChangeKind, ChangeList, ChangedFile};
pub use client::{Answer, ClientMessage, Op, Rejected};
pub use error::{Error, ErrorCode, Side};
pub use host::{Body, Hello, Host, HostMessage, Response};
pub use thread::{
    Ask, Change, Choice, Content, Cursor, DenyText, DesktopMode, Item, Listing, ModelEntry,
    ModelGroup, ModelRef, OpenRequest, Permissions, Progress, Question, Queue, Queued, Settings,
    Space, State, Status, Thread, ToolState, Turn, TurnHeader, TurnState,
};

use serde::{Deserialize, Serialize};
use std::fmt;

/// The protocol versions one side can speak.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Versions {
    pub min: u32,
    pub max: u32,
}

/// What this host speaks.
pub const VERSIONS: Versions = Versions { min: 1, max: 1 };

/// A part that a host names in `hello.features`: it can organize threads and
/// their queues.
pub const ORGANIZE: &str = "organize";
/// Another such part: it shows what an agent changed.
pub const CHANGES: &str = "changes";
/// Another such part: it has message boards. Only a host that keeps some names it.
pub const BOARD: &str = "board";
/// A board supports replies, reactions, pins and post removal.
pub const BOARD_ACTIONS: &str = "board_actions";
/// Every part that a host always has.
pub const FEATURES: [&str; 2] = [ORGANIZE, CHANGES];

impl Versions {
    /// Whether an app may use `version`, or else which side has to be updated.
    pub fn check(self, version: u64) -> Result<(), Side> {
        if version < u64::from(self.min) {
            Err(Side::App)
        } else if version > u64::from(self.max) {
            Err(Side::Computer)
        } else {
            Ok(())
        }
    }
}

/// A string that did not have the shape its type needs. It never repeats the
/// string, which may be a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid;

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a valid value")
    }
}

/// A string that was checked once, when it was made or read.
macro_rules! text {
    ($(#[$doc:meta])* $name:ident, $valid:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl TryFrom<String> for $name {
            type Error = Invalid;

            fn try_from(text: String) -> Result<Self, Invalid> {
                let valid: fn(&str) -> bool = $valid;
                if valid(&text) { Ok(Self(text)) } else { Err(Invalid) }
            }
        }

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

fn opaque(text: &str) -> bool {
    !text.is_empty() && text.len() <= limits::ID_BYTES && !text.chars().any(char::is_control)
}

/// The host passes these to a CLI as arguments, so none may look like a flag.
fn model_word(text: &str) -> bool {
    opaque(text)
        && text.len() <= limits::MODEL_WORD_BYTES
        && !text.starts_with('-')
        && !text.chars().any(char::is_whitespace)
}

fn uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, byte)| match i {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

text! {
    /// Names a client message. The app makes it. It also names the watch that
    /// the message opens, and it is the idempotency id of a change.
    MessageId, uuid
}
text! { HostId, opaque }
text! { DeviceId, opaque }
text! { SpaceId, opaque }
text! { ThreadId, opaque }
text! { TurnId, opaque }
text! { ItemId, opaque }
text! {
    /// Names one prompt that waits in a queue, whoever wrote it.
    QueuedId, opaque
}
text! {
    /// Names one changed file, as it was in a list. It is no path.
    ChangeId, opaque
}
text! {
    /// Names one request to the user. An answer has to name it exactly.
    RequestId, opaque
}
text! {
    /// New for each start of the engine, so an old cursor cannot name new events.
    RunId, opaque
}
text! {
    /// A provider, model, backend or effort level, as a CLI names it.
    ModelWord, model_word
}

macro_rules! secret {
    ($(#[$doc:meta])* $name:ident, $valid:expr) => {
        $(#[$doc])*
        /// `Debug` hides it, and it has no `==` so that nobody compares it in
        /// the open. The host compares hashes.
        #[derive(Clone, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl TryFrom<String> for $name {
            type Error = Invalid;

            fn try_from(text: String) -> Result<Self, Invalid> {
                let valid: fn(&str) -> bool = $valid;
                if valid(&text) { Ok(Self(text)) } else { Err(Invalid) }
            }
        }

        impl $name {
            /// The secret itself. Never log it.
            pub fn expose(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(hidden)"))
            }
        }
    };
}

secret! {
    /// Lets one device pair, once.
    PairingCode, |code| {
        code.len() == limits::PAIRING_CODE_LENGTH
            && code.chars().all(|c| limits::PAIRING_CODE_ALPHABET.contains(c))
    }
}
secret! {
    /// What a paired device signs in with.
    DeviceKey, opaque
}
