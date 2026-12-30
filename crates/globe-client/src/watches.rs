//! The thread list and the threads somebody looks at. The turns are the
//! owner's. What is here says where each copy ends and how much it was sent.

use crate::{
    client::{Asked, Client, Told},
    limits::{COPIES_BYTES, ENTRIES, SPACES, THREAD_BYTES, THREAD_ENTRIES, THREADS, WAITING},
    words,
};
use globe_protocol::{
    Body, Change, Cursor, Error, ErrorCode, HostMessage, MessageId, Op, Response, SpaceId, Thread,
    ThreadId, Turn, TurnId,
    limits::{MAX_SEQ, WATCHES},
};
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

#[derive(Default)]
pub(crate) struct List {
    watch: Option<MessageId>,
    /// Counted, so that no computer can fill the memory with them.
    spaces: HashSet<SpaceId>,
    threads: HashSet<ThreadId>,
}

/// What is known about the copy of one thread.
#[derive(Default)]
struct Copy {
    wanted: bool,
    /// The computer would not show it, so it is not asked again by itself.
    refused: bool,
    watch: Option<MessageId>,
    cursor: Option<Cursor>,
    /// The oldest turn of the copy.
    oldest: Option<TurnId>,
    earlier: bool,
    loading: bool,
    bytes: usize,
    entries: usize,
    /// Rises with every look, which tells the oldest copy.
    looked: u64,
}

#[derive(Default)]
pub(crate) struct Copies {
    copies: HashMap<ThreadId, Copy>,
    watching: HashMap<MessageId, ThreadId>,
    looks: u64,
}

fn entries(turns: &[Turn]) -> usize {
    turns.iter().map(|turn| 1 + turn.items.len()).sum()
}

impl Copies {
    /// The next watch of each gets a snapshot.
    pub fn start_over(&mut self) {
        for copy in self.copies.values_mut() {
            copy.cursor = None;
        }
    }
}

impl Client {
    pub(crate) fn watch_list(&mut self) {
        self.list.watch = self.ask(Op::WatchThreads, Asked::Nothing);
    }

    pub(crate) fn unwatch_all(&mut self) {
        self.list.watch = None;
        self.copies.watching.clear();
        for copy in self.copies.copies.values_mut() {
            copy.watch = None;
            copy.refused = false;
            copy.loading = false;
        }
    }

    /// Follows this thread from now on, over every connection.
    pub fn watch(&mut self, thread: ThreadId) {
        self.copies.looks += 1;
        let copy = self.copies.copies.entry(thread).or_default();
        copy.wanted = true;
        copy.refused = false;
        copy.looked = self.copies.looks;
        self.watch_wanted();
    }

    /// Stops following it. The copy can be taken up again where it ends.
    pub fn unwatch(&mut self, thread: &ThreadId) {
        if let Some(copy) = self.copies.copies.get_mut(thread) {
            copy.wanted = false;
        }
        self.end_watch(thread);
        self.trim();
        self.watch_wanted();
    }

    fn end_watch(&mut self, thread: &ThreadId) {
        let copy = self.copies.copies.get_mut(thread);
        if let Some(watch) = copy.and_then(|copy| copy.watch.take()) {
            self.copies.watching.remove(&watch);
            self.ask(Op::Unwatch { watch }, Asked::Nothing);
        }
    }

    /// Opens a watch for each thread that should have one. The computer allows
    /// a few at a time, so the latest look comes first.
    pub(crate) fn watch_wanted(&mut self) {
        if !self.connected() {
            return;
        }
        let mut wanted: Vec<(u64, ThreadId)> = self
            .copies
            .copies
            .iter()
            .filter(|(_, copy)| copy.wanted && !copy.refused && copy.watch.is_none())
            .map(|(id, copy)| (copy.looked, id.clone()))
            .collect();
        wanted.sort_unstable_by_key(|(looked, _)| std::cmp::Reverse(*looked));
        // One is for the list.
        let room = (WATCHES - 1).saturating_sub(self.copies.watching.len());
        for (_, thread) in wanted.into_iter().take(room) {
            let after = self.copies.copies.get(&thread);
            let after = after.and_then(|copy| copy.cursor.clone());
            let op = Op::WatchThread {
                thread: thread.clone(),
                after,
            };
            let Some(watch) = self.ask(op, Asked::Watch(thread.clone())) else {
                return;
            };
            if let Some(copy) = self.copies.copies.get_mut(&thread) {
                copy.watch = Some(watch.clone());
                self.copies.watching.insert(watch, thread);
            }
        }
    }

    pub(crate) fn not_shown(&mut self, watch: &MessageId, thread: ThreadId, error: Error) {
        if self.copies.watching.remove(watch).is_none() {
            return;
        }
        let Some(copy) = self.copies.copies.get_mut(&thread) else {
            return;
        };
        copy.watch = None;
        // A computer that just started still reads its threads. The next ping
        // asks again.
        if error.code != ErrorCode::Busy {
            copy.refused = true;
            self.tell(Told::NotShown { thread, error });
        }
    }

    /// Asks for the turns before the oldest one of the copy. Returns whether
    /// there are any to wait for.
    pub fn load_earlier(&mut self, thread: &ThreadId) -> bool {
        if !self.connected() {
            return false;
        }
        let copy = self.copies.copies.get_mut(thread);
        let Some(copy) = copy.filter(|copy| copy.earlier) else {
            return false;
        };
        let Some(before) = copy.oldest.clone() else {
            return false;
        };
        if !copy.loading {
            copy.loading = true;
            let op = Op::LoadEarlier {
                thread: thread.clone(),
                before: before.clone(),
            };
            let thread = thread.clone();
            self.ask(op, Asked::Earlier { thread, before });
        }
        true
    }

    pub(crate) fn earlier(&mut self, asked: (ThreadId, TurnId), body: Body, bytes: usize) {
        let (thread, before) = asked;
        let Some(copy) = self.copies.copies.get_mut(&thread) else {
            return;
        };
        copy.loading = false;
        // The copy may have been replaced in the meantime.
        if copy.oldest.as_ref() != Some(&before) {
            return;
        }
        let (turns, earlier) = match body {
            Body::Result(Response::EarlierTurns { turns, earlier })
                if entries(&turns) <= ENTRIES =>
            {
                (turns, earlier)
            }
            // The window waits for an end of it, and may ask again.
            _ => (Vec::new(), copy.earlier),
        };
        if let Some(first) = turns.first() {
            copy.oldest = Some(first.header.id.clone());
            copy.earlier = earlier;
        }
        copy.bytes = copy.bytes.saturating_add(bytes);
        copy.entries = copy.entries.saturating_add(entries(&turns));
        let earlier = copy.earlier;
        self.seen(turns.iter().map(|turn| &turn.header));
        self.tell(Told::Earlier {
            thread,
            turns,
            earlier,
        });
        self.trim();
    }

    /// Lets go of what somebody else has thrown away.
    pub fn forget(&mut self, thread: &ThreadId) {
        self.end_watch(thread);
        self.copies.copies.remove(thread);
    }

    /// Keeps the copies within their limit.
    fn trim(&mut self) {
        loop {
            let copies = &self.copies.copies;
            let held = copies
                .values()
                .fold(0, |sum: usize, c| sum.saturating_add(c.bytes));
            if held <= COPIES_BYTES {
                return;
            }
            let idle = copies.iter().filter(|(_, copy)| !copy.wanted);
            let Some(oldest) = idle.min_by_key(|(_, copy)| copy.looked) else {
                return;
            };
            let oldest = oldest.0.clone();
            self.forget(&oldest);
            self.tell(Told::Forget(oldest));
        }
    }

    pub(crate) fn pushed(&mut self, now: Instant, push: HostMessage, bytes: usize) {
        match push {
            HostMessage::Snapshot {
                watch,
                cursor,
                turns,
                earlier,
            } => {
                if let Some(thread) = self.copies.watching.get(&watch).cloned() {
                    self.snapshot(now, thread, (cursor, turns, earlier), bytes);
                }
            }
            HostMessage::Changes {
                watch,
                cursor,
                changes,
            } => {
                if let Some(thread) = self.copies.watching.get(&watch).cloned() {
                    self.changed(now, thread, cursor, changes, bytes);
                }
            }
            HostMessage::Status { .. } | HostMessage::EarlyStatus { .. } => {
                let early = matches!(push, HostMessage::EarlyStatus { .. });
                let (watch, mut status) = match push {
                    HostMessage::Status { watch, status }
                    | HostMessage::EarlyStatus { watch, status } => (watch, status),
                    _ => return,
                };
                if let Some(thread) = self.copies.watching.get(&watch).cloned() {
                    words::status(&mut status);
                    self.seen_queue(&thread, &status);
                    status.queue.prompts.truncate(WAITING);
                    status.requests.truncate(WAITING);
                    self.tell(Told::Status {
                        thread,
                        status,
                        early,
                    });
                }
            }
            HostMessage::List { ref watch, .. }
            | HostMessage::PutSpace { ref watch, .. }
            | HostMessage::RemoveSpace { ref watch, .. }
            | HostMessage::PutThread { ref watch, .. }
            | HostMessage::RemoveThread { ref watch, .. }
                if self.list.watch.as_ref() == Some(watch) =>
            {
                self.listed(now, push);
            }
            _ => {}
        }
    }

    fn listed(&mut self, now: Instant, push: HostMessage) {
        let listed = |mut thread: Thread| {
            words::thread(&mut thread);
            thread
        };
        let told = match push {
            HostMessage::List {
                mut spaces,
                threads,
                ..
            } => {
                self.list.spaces = spaces.iter().map(|space| space.id.clone()).collect();
                self.list.threads = threads.iter().map(|thread| thread.id.clone()).collect();
                // One name twice would be two things with one id.
                if self.list.spaces.len() != spaces.len()
                    || self.list.threads.len() != threads.len()
                {
                    return self.nonsense(now);
                }
                spaces.iter_mut().for_each(words::space);
                Told::List {
                    spaces,
                    threads: threads.into_iter().map(listed).collect(),
                }
            }
            HostMessage::PutSpace { mut space, .. } => {
                self.list.spaces.insert(space.id.clone());
                words::space(&mut space);
                Told::Space(space)
            }
            HostMessage::RemoveSpace { space, .. } => {
                self.list.spaces.remove(&space);
                Told::SpaceGone(space)
            }
            HostMessage::PutThread { thread, .. } => {
                self.list.threads.insert(thread.id.clone());
                Told::Thread(listed(thread))
            }
            HostMessage::RemoveThread { thread, .. } => {
                self.list.threads.remove(&thread);
                Told::ThreadGone(thread)
            }
            _ => return,
        };
        if self.list.spaces.len() > SPACES || self.list.threads.len() > THREADS {
            return self.nonsense(now);
        }
        self.tell(told);
    }

    fn snapshot(
        &mut self,
        now: Instant,
        thread: ThreadId,
        (cursor, turns, earlier): (Cursor, Vec<Turn>, bool),
        bytes: usize,
    ) {
        let entries = entries(&turns);
        if cursor.seq > MAX_SEQ || entries > ENTRIES {
            return self.nonsense(now);
        }
        if let Some(copy) = self.copies.copies.get_mut(&thread) {
            copy.cursor = Some(cursor);
            copy.oldest = turns.first().map(|turn| turn.header.id.clone());
            copy.earlier = earlier && copy.oldest.is_some();
            copy.loading = false;
            copy.bytes = bytes;
            copy.entries = entries;
        }
        self.seen(turns.iter().map(|turn| &turn.header));
        self.tell(Told::Turns {
            thread,
            turns,
            earlier,
        });
        self.trim();
    }

    fn changed(
        &mut self,
        now: Instant,
        thread: ThreadId,
        cursor: Cursor,
        changes: Vec<Change>,
        bytes: usize,
    ) {
        if changes.len() > ENTRIES {
            return self.nonsense(now);
        }
        let Some(copy) = self.copies.copies.get_mut(&thread) else {
            return;
        };
        // The same place again would add appended text twice.
        let follows = copy.cursor.as_ref().is_some_and(|held| {
            cursor.run == held.run
                && (cursor.seq > held.seq || (cursor.seq == held.seq && changes.is_empty()))
        });
        if !follows || cursor.seq > MAX_SEQ {
            if !self.may_misfit() {
                return self.nonsense(now);
            }
            return self.watch_again(&thread);
        }
        copy.cursor = Some(cursor);
        copy.bytes = copy.bytes.saturating_add(bytes);
        // Text that grows adds none.
        let new = |change: &&Change| !matches!(change, Change::Append { .. });
        copy.entries += changes.iter().filter(new).count();
        if copy.oldest.is_none() {
            copy.oldest = changes.iter().find_map(|change| match change {
                Change::PutTurn { turn } => Some(turn.id.clone()),
                _ => None,
            });
        }
        let large = copy.bytes > THREAD_BYTES || copy.entries > THREAD_ENTRIES;
        self.seen(changes.iter().filter_map(|change| match change {
            Change::PutTurn { turn } => Some(turn),
            _ => None,
        }));
        self.tell(Told::Changes {
            thread: thread.clone(),
            changes,
        });
        if large {
            self.watch_again(&thread);
        }
        self.trim();
    }

    /// Starts over from a new snapshot.
    fn watch_again(&mut self, thread: &ThreadId) {
        self.end_watch(thread);
        if let Some(copy) = self.copies.copies.get_mut(thread) {
            copy.cursor = None;
        }
        self.watch_wanted();
    }
}
