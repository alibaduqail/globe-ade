//! The message boards for phones. A connection only passes on what its phone
//! asks, with the way back. Whoever has the boards answers it on their own
//! thread and tells every phone that watches what is new. A phone that doesn't
//! take what it is sent holds nobody up: its connection ends.

use crate::{Admitted, Shared};
use async_channel::Sender;
use globe_engine::board::{Board, Entry, Fact, TaskId};
use globe_protocol::{self as protocol, ErrorCode, HostMessage, MessageId, Op, Response, SpaceId};
use std::{collections::BTreeMap, sync::Arc};

/// How many messages wait for a phone that is still taking the last one.
pub(crate) const HELD: usize = 256;

/// Takes what a phone asks to whoever has the boards. It must not wait.
pub type Service = Arc<dyn Fn(Ask) + Send + Sync>;

/// What one phone asks.
pub struct Ask {
    pub(crate) shared: Arc<Shared>,
    pub(crate) device: String,
    pub(crate) id: MessageId,
    pub(crate) op: Op,
    pub(crate) to: Sender<HostMessage>,
}

impl Ask {
    /// The board worker could not take the request. End this connection so
    /// the client can reconnect and recover its watches and pending changes.
    pub fn busy(self) {
        self.to.close();
    }
}

/// What the answers come from.
pub trait Boards {
    /// The spaces that have a board.
    fn spaces(&self) -> Vec<String>;
    fn board(&mut self, space: &str) -> Option<&mut Board>;
    /// Whether this thread waits for a permission or an answer.
    fn waits(&self, thread: &str) -> bool;
    /// What agents call the user. Nothing until the user chose.
    fn username(&self) -> Option<String>;
    /// Saves that for every board.
    fn call_user(&mut self, name: &str) -> Result<(), String>;
}

/// A place that a phone watches.
struct Place {
    space: String,
    task: Option<u64>,
}

struct Watch {
    id: MessageId,
    /// Without one, it is the watch of all boards.
    place: Option<Place>,
    to: Sender<HostMessage>,
}

/// The phones that watch, and what those of them that watch the boards have.
#[derive(Default)]
pub struct Watches {
    watches: Vec<Watch>,
    sent: BTreeMap<SpaceId, protocol::Board>,
    username: Option<String>,
}

fn tell(to: &Sender<HostMessage>, message: HostMessage) {
    // One that fell behind loses its connection, comes back and starts over.
    if to.try_send(message).is_err() {
        to.close();
    }
}

impl Watches {
    /// Carries out what a phone asks, unless it was removed meanwhile.
    pub fn answer(&mut self, ask: Ask, boards: &mut dyn Boards) {
        // Held to the end, so that a removal waits for what is under way.
        let admitted: Option<Admitted> = ask.shared.admit(&ask.device);
        if admitted.is_none() || ask.to.is_closed() {
            return;
        }
        let Ask { id, op, to, .. } = ask;
        let done = |result: Result<Response, protocol::Error>| match result {
            Ok(result) => tell(&to, HostMessage::reply(id.clone(), result)),
            Err(error) => {
                let body = protocol::Body::Error(error);
                tell(
                    &to,
                    HostMessage::Reply {
                        id: id.clone(),
                        body,
                    },
                );
            }
        };
        let missing = || ErrorCode::NotFound.into();
        match op {
            Op::Unwatch { watch } => {
                let same = |one: &Watch| one.id == watch && one.to.same_channel(&to);
                self.watches.retain(|one| !same(one));
            }
            Op::WatchBoards => {
                // Those who watch already hear first what this one starts with.
                self.look(boards);
                done(Ok(Response::Done));
                if self.sent.is_empty() {
                    self.sent = all(boards);
                    self.username = boards.username();
                }
                tell(&to, self.whole(&id));
                self.watches.push(Watch {
                    id,
                    place: None,
                    to,
                });
            }
            Op::WatchPosts { space, task } => {
                let board = boards.board(space.as_str());
                let Some((posts, earlier)) = board.and_then(|board| board.page(task, None)) else {
                    return done(Err(missing()));
                };
                done(Ok(Response::Done));
                let watch = id.clone();
                tell(
                    &to,
                    HostMessage::Posts {
                        watch,
                        posts,
                        earlier,
                    },
                );
                let space = space.as_str().to_owned();
                self.watches.push(Watch {
                    id,
                    place: Some(Place { space, task }),
                    to,
                });
            }
            Op::LoadEarlierPosts {
                space,
                task,
                before,
            } => {
                let board = boards.board(space.as_str());
                let page = board.and_then(|board| board.page(task, Some(before)));
                let page = page.map(|(posts, earlier)| Response::EarlierPosts { posts, earlier });
                done(page.ok_or_else(missing));
            }
            Op::Post {
                space,
                task,
                text,
                reply,
            } => done(write(
                boards,
                &id,
                &space,
                Fact::Posted {
                    task: task.map(TaskId),
                    text,
                    needs_user: false,
                    reply,
                },
            )),
            Op::React {
                space,
                post,
                emoji,
                on,
            } => {
                done(write(
                    boards,
                    &id,
                    &space,
                    Fact::Reacted { post, emoji, on },
                ));
            }
            Op::PinPost { space, post, on } => {
                done(write(boards, &id, &space, Fact::Pinned { post, on }));
            }
            Op::RemovePost { space, post } => {
                done(write(boards, &id, &space, Fact::Removed { post }));
            }
            Op::Choose {
                space,
                question,
                choice,
            } => {
                done(write(
                    boards,
                    &id,
                    &space,
                    Fact::Answered { question, choice },
                ));
            }
            Op::SetUsername { username } => {
                let set = boards.call_user(&username);
                done(set.map(|()| Response::Done).map_err(|message| {
                    let code = ErrorCode::Failed;
                    protocol::Error { code, message }
                }));
            }
            // A connection passes on no other.
            _ => done(Err(ErrorCode::InvalidMessage.into())),
        }
    }

    /// A cleared board reuses post numbers. Replace each open page before
    /// sending any new posts, including pages for tasks that no longer exist.
    pub fn cleared(&mut self, space: &str) {
        self.watches.retain(|one| {
            if one.place.as_ref().is_some_and(|place| place.space == space) {
                tell(
                    &one.to,
                    HostMessage::Posts {
                        watch: one.id.clone(),
                        posts: Vec::new(),
                        earlier: false,
                    },
                );
            }
            !one.to.is_closed()
        });
    }

    /// Tells the phones that watch a place of what an entry changed there.
    pub fn news(&self, space: &str, board: &Board, entry: &Entry, receipts: Vec<u64>) {
        let places = || {
            let places = self.watches.iter();
            let places = places.filter_map(|one| Some((one, one.place.as_ref()?)));
            places.filter(|(_, place)| place.space == space)
        };
        if places().next().is_none() {
            return;
        }
        for (task, post) in board.changed(entry, receipts) {
            for (one, _) in places().filter(|(_, place)| place.task == task) {
                let (watch, post) = (one.id.clone(), post.clone());
                tell(&one.to, HostMessage::PutPost { watch, post });
            }
        }
    }

    /// Compares the boards with what the phones have, and tells them the
    /// difference. Call it whenever something may have changed.
    pub fn look(&mut self, boards: &mut dyn Boards) {
        self.watches.retain(|one| !one.to.is_closed());
        if !self.watches.iter().any(|one| one.place.is_none()) {
            self.sent.clear();
            return;
        }
        let now = all(boards);
        let was = std::mem::replace(&mut self.sent, now);
        let username = boards.username();
        let renamed = self.username != username;
        self.username = username;
        for one in self.watches.iter().filter(|one| one.place.is_none()) {
            let watch = &one.id;
            if renamed {
                tell(&one.to, self.whole(watch));
                continue;
            }
            for (space, board) in &self.sent {
                if was.get(space) != Some(board) {
                    let (watch, board) = (watch.clone(), board.clone());
                    tell(&one.to, HostMessage::PutBoard { watch, board });
                }
            }
            for space in was.keys().filter(|space| !self.sent.contains_key(space)) {
                let (watch, space) = (watch.clone(), space.clone());
                tell(&one.to, HostMessage::RemoveBoard { watch, space });
            }
        }
    }

    fn whole(&self, watch: &MessageId) -> HostMessage {
        HostMessage::Boards {
            watch: watch.clone(),
            username: self.username.clone(),
            boards: self.sent.values().cloned().collect(),
        }
    }
}

fn all(boards: &mut dyn Boards) -> BTreeMap<SpaceId, protocol::Board> {
    let mut all = BTreeMap::new();
    for space in boards.spaces() {
        let threads = boards.board(&space).map(|board| board.threads());
        let threads = threads.unwrap_or_default().into_iter();
        let waiting: Vec<String> = threads.filter(|thread| boards.waits(thread)).collect();
        let waits = |thread: &str| waiting.iter().any(|one| one == thread);
        let board = boards.board(&space).and_then(|board| board.view(waits));
        if let Some(board) = board {
            all.insert(board.space.clone(), board);
        }
    }
    all
}

fn write(
    boards: &mut dyn Boards,
    id: &MessageId,
    space: &SpaceId,
    fact: Fact,
) -> Result<Response, protocol::Error> {
    let board = boards.board(space.as_str()).ok_or(ErrorCode::NotFound)?;
    board.from_phone(id, fact)?;
    Ok(Response::Done)
}
