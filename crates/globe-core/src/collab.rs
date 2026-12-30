//! Shared project messaging. Actor identity comes from the host session.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Admin,
    Contributor,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub id: u64,
    pub name: String,
    pub role: Role,
    pub active: bool,
    pub pending: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Room {
    Channel(String),
    /// The other person, both on input and in the viewer's projection.
    Direct(u64),
    Lead,
    Pull(u64),
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Post {
    pub id: u64,
    changed: u64,
    pub room: Room,
    pub author: u64, // 0 is system
    pub time: i64,   // Unix seconds
    pub body: String,
    pub reply: Option<u64>,
    pub file: Option<FileInfo>,
    pub reactions: Vec<(String, Vec<u64>)>,
}

impl Post {
    pub fn in_conversation(&self, thread: Option<u64>) -> bool {
        match thread {
            Some(root) => self.reply.unwrap_or(self.id) == root,
            None => self.reply.is_none(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pull {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub head: String,
    pub base: String,
    pub url: String,
    pub status: String, // Open, Draft, Merged or Closed
    pub checks: String, // human readable latest status summary
    pub can_merge: bool,
    pub can_rerun: bool, // readiness only, actor revalidated locally
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Progress {
    Waiting,
    Running,
    Declined,
    Finished,
    Failed,
    Superseded,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: u64,
    pub number: u64,
    pub head: String,
    pub by: u64,
    pub admin: Option<u64>,
    pub state: Progress,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub revision: u64,
    pub name: String,
    pub repo: Option<String>,
    pub me: u64,
    pub members: Vec<Member>,
    pub channels: Vec<String>,
    pub posts: Vec<Post>,
    pub seen: Vec<(Room, u64)>,
    #[serde(default)]
    pub thread_seen: BTreeMap<u64, u64>,
    pub pulls: Vec<Pull>,
    pub runs: Vec<Run>,
}
impl View {
    /// The host sends new posts and replacements for posts with changed reactions.
    /// Membership is immutable for a session. A different session starts empty.
    pub fn reconcile(&mut self, mut changes: Self) {
        if self.me == changes.me && self.revision < changes.revision {
            for post in changes.posts.drain(..) {
                if post.id > self.revision {
                    self.posts.push(post)
                } else if let Ok(i) = self.posts.binary_search_by_key(&post.id, |p| p.id) {
                    self.posts[i] = post;
                }
            }
            changes.posts = std::mem::take(&mut self.posts);
        }
        *self = changes;
    }

    pub fn member(&self, id: u64) -> Option<&Member> {
        self.members.iter().find(|m| m.id == id)
    }
    pub fn admin(&self) -> bool {
        self.member(self.me)
            .is_some_and(|m| m.active && m.role == Role::Admin)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SendId(u128);

impl SendId {
    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4().as_u128())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub enum Command {
    Invite {
        name: String,
        role: Role,
    },
    Revoke {
        member: u64,
    },
    CreateChannel {
        name: String,
    },
    Post {
        send_id: SendId,
        room: Room,
        body: String,
        reply: Option<u64>,
        file: Option<(String, String)>,
    }, // name, standard base64
    React {
        post: u64,
        emoji: String,
    },
    Seen {
        room: Room,
        thread: Option<u64>,
        through: u64,
    },
    Request {
        number: u64,
        head: String,
    },
    Decide {
        run: u64,
        approve: bool,
    },
    /// Only the admin that claimed the run may report its submission result, never a merge grant.
    Report {
        run: u64,
        success: bool,
    },
}

mod store;
pub use store::Store;
