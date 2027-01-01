//! One authenticated channel and one watched thread. The protocol client stays
//! off the UI thread. The reader and the writer agree on the last state drawn.

use super::{PeerComputer, allowed, changes::Reply};
use async_channel::{Receiver, Sender};
use globe_client::{Auth, Client, Out, Outcome, Reach, Told};
use globe_host::Carrier;
use globe_protocol::{CHANGES, Change, ChangeId, ClientMessage, MessageId, Op, ThreadId};
use gpui::{AppContext, BackgroundExecutor, Context, EntityId, Task, Window};
use std::{
    future::{pending, poll_fn},
    pin::pin,
    task::Poll,
    time::{Duration, Instant},
};

/// Opening even the same thread again starts a new watch. A change of the turn
/// or status invalidates actions already drawn, but streaming text does not.
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(super) struct Seen {
    channel: EntityId,
    pub view: u64,
    revision: u64,
}

impl Seen {
    pub fn start(channel: EntityId, view: u64) -> Self {
        Self {
            channel,
            view,
            revision: 0,
        }
    }
}

pub(super) enum Command {
    Watch {
        view: u64,
        thread: Option<ThreadId>,
    },
    Earlier(u64),
    Read {
        seen: Seen,
        token: MessageId,
        change: Option<ChangeId>,
    },
    Change {
        seen: Seen,
        id: MessageId,
        op: Box<Op>,
    },
    /// A new thread. Only a channel that watches no thread sends one.
    Start {
        id: MessageId,
        op: Box<Op>,
    },
}

/// The computer on screen, or a bound computer read for load balancing.
#[derive(Clone)]
pub(super) enum Route {
    Main,
    Probe(String, u64),
}

pub(super) enum Update {
    Watching(Seen, bool),
    Read(MessageId, Reply),
    Said(Seen, Box<Told>),
    EarlierFailed(u64),
}

pub(super) struct Link {
    pub commands: Sender<Command>,
    outgoing: Sender<String>,
    incoming: Receiver<String>,
    _driver: Task<()>,
    _reader: Task<()>,
}

impl Drop for Link {
    fn drop(&mut self) {
        // Revoke the ability to send synchronously, even mid-frame or while a
        // large snapshot is being parsed. Dropping the tasks cancels the waits.
        self.commands.close();
        self.outgoing.close();
        self.incoming.close();
    }
}

impl Link {
    pub fn new(
        carrier: Carrier,
        route: Route,
        window: &Window,
        cx: &mut Context<PeerComputer>,
    ) -> Self {
        let (commands, requested) = async_channel::bounded(8);
        let (updates, received) = async_channel::bounded(2);
        let clock = cx.background_executor().clone();
        let outgoing = carrier.outgoing.clone();
        let incoming = carrier.incoming.clone();
        let seen = Seen::start(cx.entity_id(), 0);
        let driver = cx.background_spawn(async move {
            let mut client = Client::new(Auth::Channel);
            client.retry(clock.now());
            let session = Driver {
                client,
                clock,
                carrier,
                requested,
                updates,
                thread: None,
                seen,
            };
            session.run().await;
        });
        let reader = cx.spawn_in(window, async move |this, cx| {
            while let Ok(update) = received.recv().await {
                let result = this.update_in(cx, |view, window, cx| {
                    view.route(&route, update, window, cx);
                    if view.routed(&route)
                        && let Ok(next) = received.try_recv()
                    {
                        view.route(&route, next, window, cx);
                    }
                    cx.notify();
                    view.routed(&route)
                });
                if !matches!(result, Ok(true)) {
                    return;
                }
            }
            let _ = this.update_in(cx, |view, _, cx| view.lost(&route, cx));
        });
        Self {
            commands,
            outgoing,
            incoming,
            _driver: driver,
            _reader: reader,
        }
    }

    pub fn live(&self) -> bool {
        !self.outgoing.is_closed() && !self.incoming.is_closed() && !self.commands.is_closed()
    }
}

enum Event {
    Command(Command),
    Received(String),
    Activity,
    Timer,
    End,
}

struct Driver {
    client: Client,
    clock: BackgroundExecutor,
    carrier: Carrier,
    requested: Receiver<Command>,
    updates: Sender<Update>,
    thread: Option<ThreadId>,
    seen: Seen,
}

impl Driver {
    /// A silent watch or a missing change receipt must not leave a spinner
    /// forever, even when the computer continues to answer pings.
    async fn run(mut self) {
        let Some(Out::Open) = self.client.take() else {
            return;
        };
        let timeout = Duration::from_secs(60);
        let mut watching = Some(self.clock.now() + timeout);
        let mut earlier = None;
        let mut changing = None;
        let mut reading: Option<(MessageId, MessageId, Instant)> = None;
        loop {
            while let Some(out) = self.client.take() {
                let update = match out {
                    // The host has already authenticated this one channel. A
                    // retry always needs a new user action and a fresh client.
                    Out::Open => return,
                    Out::Close => {
                        self.carrier.outgoing.close();
                        self.carrier.incoming.close();
                        continue;
                    }
                    Out::Send(text) => {
                        if self.requested.is_closed() || !allowed() {
                            return;
                        }
                        // The client can restart a watch itself after a cursor
                        // mismatch. Invalidate the old status before that snapshot.
                        let watch = matches!(
                            ClientMessage::parse(&text),
                            Ok(ClientMessage {
                                op: Op::WatchThread { .. },
                                ..
                            })
                        );
                        if self.carrier.outgoing.try_send(text).is_err() {
                            return;
                        }
                        if !watch {
                            continue;
                        }
                        self.seen.revision += 1;
                        watching = Some(self.clock.now() + timeout);
                        earlier = None;
                        Update::Watching(self.seen, self.client.offers(CHANGES))
                    }
                    Out::Told(told) => {
                        if let Told::Read { id, result } = told {
                            if let Some((_, token, _)) =
                                reading.take_if(|(current, ..)| *current == id)
                                && self
                                    .updates
                                    .send(Update::Read(token, Reply::from_host(result)))
                                    .await
                                    .is_err()
                            {
                                return;
                            }
                            continue;
                        }
                        match &told {
                            Told::List { .. } if self.thread.is_none() => watching = None,
                            Told::Status { early: false, .. } | Told::NotShown { .. } => {
                                watching = None
                            }
                            Told::Earlier { .. } => earlier = None,
                            Told::Result { id, .. } => {
                                // No local outbox. A queued prompt now belongs to the host.
                                self.client.give_up(id);
                                changing = None;
                            }
                            _ => {}
                        }
                        if self.invalidates(&told) {
                            self.seen.revision += 1;
                        }
                        let ended = matches!(
                            &told,
                            Told::Reach(Reach::Off | Reach::Waiting(_) | Reach::Refused(_))
                        );
                        let update = Update::Said(self.seen, Box::new(told));
                        if ended {
                            let _ = self.updates.send(update).await;
                            return;
                        }
                        update
                    }
                };
                if self.updates.send(update).await.is_err() {
                    return;
                }
            }
            let Some(mut due) = self.client.deadline() else {
                return;
            };
            let read_due = reading.as_ref().map(|(.., due)| *due);
            let waiting = [watching, earlier, changing, read_due]
                .into_iter()
                .flatten()
                .min();
            if let Some(by) = waiting {
                due = due.min(by);
            }
            let event = self.next(due).await;
            let now = self.clock.now();
            if self.requested.is_closed() || waiting.is_some_and(|by| by <= now) {
                return;
            }
            match event {
                Event::End => return,
                Event::Activity => self.client.heard(now),
                Event::Timer => self.client.tick(now),
                Event::Received(text) => self.client.received(now, &text),
                Event::Command(Command::Watch { view, thread }) => {
                    if let Some(old) = self.thread.take() {
                        self.client.forget(&old);
                    }
                    self.seen = Seen::start(self.seen.channel, view);
                    self.thread = thread;
                    watching = None;
                    earlier = None;
                    if let Some(thread) = &self.thread {
                        self.client.watch(thread.clone());
                    }
                }
                Event::Command(Command::Earlier(view)) => {
                    if view == self.seen.view
                        && self
                            .thread
                            .as_ref()
                            .is_some_and(|id| self.client.load_earlier(id))
                    {
                        earlier = Some(now + timeout);
                    } else if self
                        .updates
                        .send(Update::EarlierFailed(view))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                Event::Command(Command::Read {
                    seen,
                    token,
                    change,
                }) => {
                    let next = self.thread.as_ref().filter(|_| {
                        reading.is_none()
                            && self.seen == seen
                            && allowed()
                            && self.client.offers(CHANGES)
                    });
                    let id = next.and_then(|thread| match change {
                        Some(id) => self.client.read_change(thread, id),
                        None => self.client.list_changes(thread),
                    });
                    if let Some(id) = id {
                        reading = Some((id, token, now + timeout));
                    } else {
                        let why =
                            Reply::Failed("Changes are unavailable. Reopen them to try again.");
                        if self.updates.send(Update::Read(token, why)).await.is_err() {
                            return;
                        }
                    }
                }
                Event::Command(Command::Start { id, op }) => {
                    if self.thread.is_some() || !allowed() || !matches!(*op, Op::StartThread { .. })
                    {
                        let failed = Told::Result {
                            id,
                            outcome: Outcome::NotSent,
                        };
                        if self
                            .updates
                            .send(Update::Said(self.seen, Box::new(failed)))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    } else {
                        changing = Some(now + timeout);
                        self.client.change(id, *op);
                    }
                }
                Event::Command(Command::Change { seen, id, op }) => {
                    let target = match &*op {
                        Op::SendPrompt { thread, .. }
                        | Op::Stop { thread, .. }
                        | Op::Answer { thread, .. } => thread,
                        _ => return,
                    };
                    if self.seen != seen || self.thread.as_ref() != Some(target) || !allowed() {
                        let failed = Told::Result {
                            id,
                            outcome: Outcome::NotSent,
                        };
                        if self
                            .updates
                            .send(Update::Said(self.seen, Box::new(failed)))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    } else {
                        changing = Some(now + timeout);
                        self.client.change(id, *op);
                    }
                }
            }
        }
    }

    fn invalidates(&self, told: &Told) -> bool {
        match told {
            Told::Thread(thread) => Some(&thread.id) == self.thread.as_ref(),
            Told::ThreadGone(id) => Some(id) == self.thread.as_ref(),
            Told::SpaceGone(_)
            | Told::List { .. }
            | Told::Turns { .. }
            | Told::Status { .. }
            | Told::NotShown { .. }
            | Told::Forget(_) => true,
            Told::Changes { changes, .. } => changes
                .iter()
                .any(|change| matches!(change, Change::PutTurn { .. })),
            _ => false,
        }
    }

    async fn next(&self, due: Instant) -> Event {
        let mut command = pin!(self.requested.recv());
        let mut frame = pin!(self.carrier.incoming.recv());
        let mut timer = pin!(
            self.clock
                .timer(due.saturating_duration_since(self.clock.now()))
        );
        let mut activity = pin!(async {
            if let Some(receiver) = &self.carrier.activity
                && receiver.recv().await.is_ok()
            {
                return;
            }
            pending().await
        });
        poll_fn(|cx| {
            if let Poll::Ready(request) = command.as_mut().poll(cx) {
                return Poll::Ready(request.map_or(Event::End, Event::Command));
            }
            if timer.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Event::Timer);
            }
            if let Poll::Ready(text) = frame.as_mut().poll(cx) {
                return Poll::Ready(text.map_or(Event::End, Event::Received));
            }
            if activity.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Event::Activity);
            }
            Poll::Pending
        })
        .await
    }
}
