//! What the computer sends.

use crate::{
    Board, Change, ChangeDiff, ChangeList, Cursor, DeviceId, DeviceKey, Error, ErrorCode, HostId,
    MessageId, ModelGroup, Post, Space, SpaceId, Status, Thread, ThreadId, Turn, Versions,
};
use serde::{Deserialize, Serialize};

/// Every push names its watch, which is the id of the message that opened it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMessage {
    /// The first message on a connection, before the phone proves anything.
    Hello(Hello),
    Reply {
        id: MessageId,
        #[serde(flatten)]
        body: Body,
    },
    /// About the connection and no one message. The host closes after it.
    Error {
        error: Error,
    },
    /// The whole thread list, first on each watch of it.
    List {
        watch: MessageId,
        spaces: Vec<Space>,
        threads: Vec<Thread>,
    },
    PutSpace {
        watch: MessageId,
        space: Space,
    },
    RemoveSpace {
        watch: MessageId,
        space: SpaceId,
    },
    PutThread {
        watch: MessageId,
        thread: Thread,
    },
    RemoveThread {
        watch: MessageId,
        thread: ThreadId,
    },
    /// The latest turns of a thread. It replaces the phone's copy.
    Snapshot {
        watch: MessageId,
        cursor: Cursor,
        turns: Vec<Turn>,
        /// Whether older turns can be loaded.
        earlier: bool,
    },
    /// Changes to apply in order. `cursor` is where the phone is after them.
    Changes {
        watch: MessageId,
        cursor: Cursor,
        changes: Vec<Change>,
    },
    /// The status, ahead of the transcript that a new watch starts with. It lets
    /// a phone on a slow link answer a request before the rest is in.
    EarlyStatus {
        watch: MessageId,
        status: Status,
    },
    Status {
        watch: MessageId,
        status: Status,
    },
    /// Every board, first on each watch of them and when the username changes.
    Boards {
        watch: MessageId,
        /// Absent until the user chose one, or chose to go without.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        username: Option<String>,
        boards: Vec<Board>,
    },
    PutBoard {
        watch: MessageId,
        board: Board,
    },
    RemoveBoard {
        watch: MessageId,
        space: SpaceId,
    },
    /// The latest posts of a place, first on each watch of it.
    Posts {
        watch: MessageId,
        posts: Vec<Post>,
        /// Whether older posts can be loaded.
        earlier: bool,
    },
    PutPost {
        watch: MessageId,
        post: Post,
    },
    /// A push from a newer host.
    #[serde(other)]
    Unknown,
}

impl HostMessage {
    pub fn reply(id: MessageId, result: Response) -> Self {
        Self::Reply {
            id,
            body: Body::Result(result),
        }
    }

    pub fn refusal(id: MessageId, code: ErrorCode) -> Self {
        Self::Reply {
            id,
            body: Body::Error(code.into()),
        }
    }
}

/// It holds nothing secret, because anyone who reaches the address gets it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: Versions,
    pub host: Host,
    /// The version of Globe.
    pub globe: String,
    /// Optional parts of the protocol that this host has.
    pub features: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Host {
    /// Stays the same across restarts. The app compares it before it sends its key.
    pub id: HostId,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Body {
    Result(Response),
    Error(Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    /// It worked, and there is nothing to add.
    Done,
    Paired {
        device: DeviceId,
        key: DeviceKey,
    },
    EarlierTurns {
        turns: Vec<Turn>,
        earlier: bool,
    },
    Models {
        groups: Vec<ModelGroup>,
    },
    ThreadStarted {
        thread: ThreadId,
    },
    /// The prompt began a turn.
    Started,
    /// The prompt waits behind the running turn.
    Queued,
    EarlierPosts {
        posts: Vec<Post>,
        earlier: bool,
    },
    ChangeList(ChangeList),
    ChangeDiff(ChangeDiff),
    /// The first reply to the change that was asked about.
    Outcome {
        #[serde(flatten)]
        body: Box<Body>,
    },
}
