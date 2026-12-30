//! One phone's connection, on a thread of its own. It reads what the phone
//! sends, asks the engine, and passes on what the engine pushes. Nothing but
//! this thread ever waits for this phone.

use crate::{
    End, Shared, convert,
    http::{self, Answer},
};
use async_channel::Receiver;
use async_io::{Async, Timer};
use async_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Error, Message,
        protocol::{Role, WebSocketConfig},
    },
};
use futures_lite::{AsyncReadExt, AsyncWriteExt, FutureExt, Stream, StreamExt, future::poll_fn};
use globe_core::session::RequestId;
use globe_engine::{
    engine::{self, ListChange, Push, Start, Verdict},
    thread::Change,
};
use globe_protocol::{
    self as protocol, Body, ClientMessage, ErrorCode, HostMessage, MessageId, Op, Response,
    limits::{
        CLIENT_MESSAGE_BYTES, PENDING_CHANGES, SILENCE_LIMIT, SNAPSHOT_BYTES, WATCHES,
        WRITE_BYTES_PER_SECOND, WRITE_LIMIT,
    },
};
use std::{
    collections::HashMap,
    convert::Infallible,
    net::{Shutdown, TcpStream},
    pin::Pin,
    task::{Context, Poll},
    time::{Duration, Instant},
};

/// How long a closing connection may take to hand over its last words.
const LINGER: Duration = Duration::from_secs(1);

/// How often a streaming reply goes out. Each message costs a phone data and
/// keeps its radio awake.
const PUSH_EVERY: Duration = Duration::from_millis(100);
/// How many pushes wait for a phone that is still taking the last message, about
/// half a minute of a streaming reply.
const HELD: usize = 2048;

/// How long a message of this many bytes may take to go out. A large one gets
/// the time that a slow link needs for it.
fn write_limit(bytes: usize) -> Duration {
    let sending = bytes as u64 * 1000 / WRITE_BYTES_PER_SECOND as u64;
    WRITE_LIMIT + Duration::from_millis(sending)
}

/// Why a connection ends.
enum Close {
    /// Without a word.
    Now,
    /// After saying why.
    Say(ErrorCode),
}

impl From<Option<End>> for Close {
    fn from(end: Option<End>) -> Self {
        match end {
            Some(End::Removed) => Self::Say(ErrorCode::DeviceRemoved),
            Some(End::Stopping) | None => Self::Now,
        }
    }
}

// Each is matched as soon as it is made, so its size costs nothing.
#[allow(clippy::large_enum_variant)]
enum Event {
    Ended(Option<End>),
    Frame(Option<Result<Message, Error>>),
    Answered(usize, Option<Verdict>),
    Listed(usize, Option<ListChange>),
    Pushed(usize, Option<Push>),
    /// What was held may go now.
    Due,
    /// The time to sign in, or to say something, has passed.
    Late,
}

struct ListWatch {
    id: MessageId,
    /// What the phone has of each thread. The engine also says things about one
    /// that a phone isn't told, such as each step.
    sent: HashMap<protocol::ThreadId, protocol::Thread>,
    pushes: Pin<Box<Receiver<ListChange>>>,
}

/// A watch of one thread. What the engine pushes is joined here until it goes.
struct ThreadWatch {
    id: MessageId,
    pushes: Pin<Box<Receiver<Push>>>,
    held: Option<Push>,
    /// How many pushes `held` is made of.
    joined: usize,
    /// When what is held goes, unless it can't wait.
    due: Instant,
    ended: bool,
}

/// Adds what came after `held` to it.
fn join(held: &mut Push, next: Push) {
    held.cursor = next.cursor;
    held.status = next.status.or(held.status.take());
    for change in next.changes {
        if let Change::Append { turn, block, text } = &change
            && let Some(Change::Append {
                turn: same_turn,
                block: same_block,
                text: so_far,
            }) = held.changes.last_mut()
            && (turn, block) == (same_turn, same_block)
        {
            so_far.push_str(text);
        } else {
            held.changes.push(change);
        }
    }
}

impl ThreadWatch {
    /// Takes in what the engine has pushed, so that it doesn't count a phone on
    /// a slow link as one that fell behind.
    fn collect(&mut self, context: &mut Context<'_>) {
        while !self.ended && self.joined < HELD {
            match self.pushes.as_mut().poll_next(context) {
                Poll::Ready(Some(push)) => {
                    self.joined += 1;
                    match &mut self.held {
                        Some(held) => join(held, push),
                        None => self.held = Some(push),
                    }
                }
                Poll::Ready(None) => self.ended = true,
                Poll::Pending => break,
            }
        }
    }

    /// What goes to the phone now: a push, or nothing once the watch has ended.
    /// A new status never waits, because it may hold a request.
    fn next(&mut self, now: Instant) -> Option<Option<Push>> {
        let urgent = |held: &Push| held.status.is_some() || self.ended || now >= self.due;
        if self.held.as_ref().is_some_and(urgent) {
            self.due = now + PUSH_EVERY;
            self.joined = 0;
            return Some(self.held.take());
        }
        (self.ended && self.held.is_none()).then_some(None)
    }
}

/// A change, or a question about one, whose result has not come yet.
struct Waiting {
    id: MessageId,
    /// Answers an `outcome` message.
    outcome: bool,
    result: Pin<Box<Receiver<Verdict>>>,
}

struct Connection<'a> {
    shared: &'a Shared,
    number: u64,
    socket: WebSocketStream<Async<TcpStream>>,
    ended: Pin<Box<Receiver<End>>>,
    /// The paired phone, once it has signed in.
    device: Option<String>,
    deadline: Instant,
    lists: Vec<ListWatch>,
    threads: Vec<ThreadWatch>,
    waiting: Vec<Waiting>,
}

/// Stops sending, then reads what is left for a moment. Closing with unread
/// bytes resets the connection, which can lose the last message on its way.
async fn linger(stream: &mut Async<TcpStream>) {
    let _ = stream.get_ref().shutdown(Shutdown::Write);
    let mut rest = [0; 4096];
    async { while matches!(stream.read(&mut rest).await, Ok(1..)) {} }
        .or(async {
            Timer::after(LINGER).await;
        })
        .await;
}

/// Reads the request and switches to the protocol, if it may.
async fn upgrade(
    shared: &Shared,
    mut stream: Async<TcpStream>,
) -> Option<WebSocketStream<Async<TcpStream>>> {
    let mut received = Vec::new();
    let answer = loop {
        let mut part = [0; 1024];
        let length = stream.read(&mut part).await.ok().filter(|n| *n > 0)?;
        received.extend_from_slice(&part[..length]);
        if let Some(answer) = http::answer(&received, shared.public_name().as_deref()) {
            break answer;
        }
    };
    match answer {
        Answer::Page(page) => {
            stream.write_all(page.as_bytes()).await.ok()?;
            linger(&mut stream).await;
            None
        }
        Answer::Socket { head, rest } => {
            stream.write_all(head.as_bytes()).await.ok()?;
            // A larger message is refused before it is held in memory.
            let limits = WebSocketConfig::default()
                .max_message_size(Some(CLIENT_MESSAGE_BYTES))
                .max_frame_size(Some(CLIENT_MESSAGE_BYTES));
            let socket =
                WebSocketStream::from_partially_read(stream, rest, Role::Server, Some(limits));
            Some(socket.await)
        }
    }
}

pub(crate) async fn serve(
    shared: &Shared,
    number: u64,
    stream: Async<TcpStream>,
    ended: Receiver<End>,
    crowded: bool,
    deadline: Instant,
) {
    let socket = upgrade(shared, stream)
        .or(async {
            shared.clock.until(deadline).await;
            None
        })
        .await;
    let Some(socket) = socket else { return };
    let mut connection = Connection {
        shared,
        number,
        socket,
        ended: Box::pin(ended),
        device: None,
        deadline,
        lists: Vec::new(),
        threads: Vec::new(),
        waiting: Vec::new(),
    };
    let why = if crowded {
        Close::Say(ErrorCode::TooManyConnections)
    } else {
        match connection.talk().await {
            Ok(never) => match never {},
            Err(why) => why,
        }
    };
    connection.close(why).await;
}

fn refusal(id: MessageId, code: ErrorCode) -> Vec<HostMessage> {
    vec![HostMessage::refusal(id, code)]
}

fn done(id: MessageId) -> Vec<HostMessage> {
    vec![HostMessage::reply(id, Response::Done)]
}

impl Connection<'_> {
    async fn talk(&mut self) -> Result<Infallible, Close> {
        self.send(&HostMessage::Hello(self.shared.hello())).await?;
        loop {
            match self.next().await {
                Event::Ended(end) => return Err(end.into()),
                Event::Late => return Err(Close::Now),
                Event::Due => {}
                Event::Frame(frame) => self.frame(frame).await?,
                Event::Answered(index, verdict) => {
                    let Waiting { id, outcome, .. } = self.waiting.remove(index);
                    let mut body = verdict.map_or_else(
                        || Body::Error(ErrorCode::OutcomeUnknown.into()),
                        convert::verdict,
                    );
                    if outcome {
                        let first = Box::new(body);
                        body = Body::Result(Response::Outcome { body: first });
                    }
                    self.push(HostMessage::Reply { id, body }).await?;
                }
                // A watch that ends has fallen behind, or the engine stops.
                // The phone reconnects and catches up.
                Event::Listed(index, change) => {
                    let change = change.ok_or(Close::Now)?;
                    if let Some(message) = self.listed(index, change) {
                        self.push(message).await?;
                    }
                }
                Event::Pushed(index, push) => {
                    let push = push.ok_or(Close::Now)?;
                    let watch = self.threads[index].id.clone();
                    if !push.changes.is_empty() {
                        self.push(HostMessage::Changes {
                            watch: watch.clone(),
                            cursor: cursor(push.cursor)?,
                            changes: convert::changes(&push.changes),
                        })
                        .await?;
                    }
                    if let Some(status) = push.status.as_ref().and_then(convert::status) {
                        self.push(HostMessage::Status { watch, status }).await?;
                    }
                }
            }
        }
    }

    async fn next(&mut self) -> Event {
        let deadline = self.deadline;
        let clock = &self.shared.clock;
        let Self {
            socket,
            ended,
            lists,
            threads,
            waiting,
            ..
        } = self;
        let now = clock.now();
        let due = threads.iter().map(|watch| watch.due);
        let due = due.filter(|due| *due > now).min();
        poll_fn(|context| {
            if let Poll::Ready(end) = ended.as_mut().poll_next(context) {
                return Poll::Ready(Event::Ended(end));
            }
            // Before the next message is read, whose answer may be a transcript.
            for (index, one) in waiting.iter_mut().enumerate() {
                if let Poll::Ready(verdict) = one.result.as_mut().poll_next(context) {
                    return Poll::Ready(Event::Answered(index, verdict));
                }
            }
            if let Poll::Ready(frame) = Pin::new(&mut *socket).poll_next(context) {
                return Poll::Ready(Event::Frame(frame));
            }
            for (index, watch) in lists.iter_mut().enumerate() {
                if let Poll::Ready(change) = watch.pushes.as_mut().poll_next(context) {
                    return Poll::Ready(Event::Listed(index, change));
                }
            }
            for (index, watch) in threads.iter_mut().enumerate() {
                watch.collect(context);
                if let Some(push) = watch.next(clock.now()) {
                    return Poll::Ready(Event::Pushed(index, push));
                }
            }
            Poll::Pending
        })
        .or(async {
            match due {
                Some(due) => clock.until(due).await,
                None => std::future::pending().await,
            }
            Event::Due
        })
        .or(async {
            clock.until(deadline).await;
            Event::Late
        })
        .await
    }

    /// Writes one message. A phone that can't take it in time is dropped, as is
    /// one that is removed meanwhile.
    async fn send(&mut self, message: &HostMessage) -> Result<(), Close> {
        let text = serde_json::to_string(message).map_err(|_| Close::Now)?;
        let clock = &self.shared.clock;
        let deadline = clock.now() + write_limit(text.len());
        let Self {
            socket,
            ended,
            threads,
            ..
        } = self;
        async {
            socket
                .send(Message::text(text))
                .await
                .map_err(|_| Close::Now)
        }
        .or(async { Err(ended.next().await.into()) })
        .or(async {
            clock.until(deadline).await;
            Err(Close::Now)
        })
        .or(poll_fn(|context| {
            threads.iter_mut().for_each(|watch| watch.collect(context));
            Poll::Pending
        }))
        .await
    }

    /// Sends what the phone did not just ask for, if it may still see it.
    async fn push(&mut self, message: HostMessage) -> Result<(), Close> {
        self.still_paired()?;
        self.send(&message).await
    }

    fn still_paired(&self) -> Result<(), Close> {
        let shared = self.shared;
        let allows = |device: &String| shared.access.allows(device, &shared.clock);
        match self.device.as_ref().is_some_and(allows) {
            true => Ok(()),
            false => Err(Close::Say(ErrorCode::DeviceRemoved)),
        }
    }

    async fn frame(&mut self, frame: Option<Result<Message, Error>>) -> Result<(), Close> {
        let message = match frame {
            Some(Ok(message)) => message,
            Some(Err(Error::Capacity(_))) => return Err(Close::Say(ErrorCode::TooLarge)),
            Some(Err(Error::Utf8(_))) => return Err(Close::Say(ErrorCode::InvalidMessage)),
            Some(Err(_)) | None => return Err(Close::Now),
        };
        // Until it has signed in, nothing it says buys it more time.
        if self.device.is_some() {
            self.deadline = self.shared.clock.now() + SILENCE_LIMIT;
        }
        match message {
            Message::Text(text) => self.received(text.as_str()).await,
            Message::Binary(_) => Err(Close::Say(ErrorCode::InvalidMessage)),
            Message::Close(_) => Err(Close::Now),
            // The library answers pings itself.
            _ => Ok(()),
        }
    }

    async fn received(&mut self, text: &str) -> Result<(), Close> {
        #[cfg(feature = "test-support")]
        self.shared.panic_if_asked();
        let message = match ClientMessage::parse(text) {
            Ok(message) => message,
            Err(rejected) => {
                // Without an id it is about the connection, which then ends.
                let unnamed = rejected.id.is_none();
                self.send(&rejected.into_message()).await?;
                return if unnamed { Err(Close::Now) } else { Ok(()) };
            }
        };
        let replies = match self.device.clone() {
            None => self.sign_in(message),
            Some(device) if matches!(message.op, Op::Unpair) => {
                return self.unpair(&device, message.id).await;
            }
            Some(device) => {
                self.opened(&message.op).await;
                self.act(&device, message)?
            }
        };
        for reply in &replies {
            self.send(reply).await?;
        }
        Ok(())
    }

    /// Waits for the transcript that a phone wants to see. Only this phone waits.
    async fn opened(&self, op: &Op) {
        if let Op::WatchThread { thread, .. } | Op::LoadEarlier { thread, .. } = op
            && let Ok(handle) = self.thread(thread)
        {
            // It closes when there is nothing to wait for.
            let _ = handle.opened().recv().await;
        }
    }

    /// The only two things a phone can do before it has proved who it is.
    fn sign_in(&mut self, message: ClientMessage) -> Vec<HostMessage> {
        let ClientMessage { id, op } = message;
        let (access, clock) = (&self.shared.access, &self.shared.clock);
        let signed = match op {
            Op::Pair { code, name, .. } => {
                access
                    .pair(code.expose(), &name, clock)
                    .and_then(|(device, key)| {
                        let result = Response::Paired {
                            device: protocol::DeviceId::try_from(device.clone())
                                .map_err(|_| ErrorCode::CouldNotSave)?,
                            key: protocol::DeviceKey::try_from(key)
                                .map_err(|_| ErrorCode::CouldNotSave)?,
                        };
                        Ok((device, result))
                    })
            }
            Op::SignIn { device, key, .. } => access
                .sign_in(device.as_str(), key.expose(), clock)
                .map(|()| (device.as_str().to_owned(), Response::Done)),
            _ => Err(ErrorCode::NotSignedIn),
        };
        match signed {
            Ok((device, result)) => {
                self.deadline = clock.now() + SILENCE_LIMIT;
                self.shared.signed_in(self.number, &device);
                self.device = Some(device);
                vec![HostMessage::reply(id, result)]
            }
            Err(code) => refusal(id, code),
        }
    }

    async fn unpair(&mut self, device: &str, id: MessageId) -> Result<(), Close> {
        self.still_paired()?;
        let reply = match self.shared.remove(device, Some(self.number)) {
            Ok(()) => HostMessage::reply(id, Response::Done),
            Err(_) => HostMessage::Reply {
                id,
                body: Body::Error(protocol::Error {
                    code: ErrorCode::CouldNotSave,
                    message:
                        "Globe couldn't save that on your computer. Remove this phone there too."
                            .into(),
                }),
            },
        };
        self.send(&reply).await?;
        Err(Close::Now)
    }

    fn act(&mut self, device: &str, message: ClientMessage) -> Result<Vec<HostMessage>, Close> {
        let ClientMessage { id, op } = message;
        let shared = self.shared;
        // Held to the end, so that a removal waits for what is under way.
        let admitted = shared.access.admit(device, &shared.clock);
        let _admitted = admitted.ok_or(Close::Say(ErrorCode::DeviceRemoved))?;
        let engine = &shared.engine;
        Ok(match op {
            Op::Ping => done(id),
            Op::WatchThreads => self.watch_threads(id),
            Op::WatchThread { thread, after } => self.watch_thread(id, &thread, after),
            Op::Unwatch { watch } => {
                self.unwatch(&watch);
                done(id)
            }
            Op::LoadEarlier { thread, before } => self.load_earlier(id, &thread, &before),
            Op::ListModels => {
                let groups = convert::models(&engine.models());
                vec![HostMessage::reply(id, Response::Models { groups })]
            }
            _ if self.waiting.len() >= PENDING_CHANGES => refusal(id, ErrorCode::Busy),
            Op::Outcome { of } => match engine.outcome(of.as_str()) {
                Some(result) => self.wait(id, true, result),
                None => refusal(id, ErrorCode::OutcomeUnknown),
            },
            change => self.change(id, change),
        })
    }

    fn wait(&mut self, id: MessageId, outcome: bool, result: engine::Pending) -> Vec<HostMessage> {
        self.waiting.push(Waiting {
            id,
            outcome,
            result: Box::pin(result),
        });
        Vec::new()
    }

    /// Hands a change to the engine, which runs it once for each id.
    fn change(&mut self, id: MessageId, op: Op) -> Vec<HostMessage> {
        let engine = &self.shared.engine;
        let change = id.as_str();
        let result = match op {
            Op::StartThread {
                space,
                text,
                settings,
            } => {
                let Some(settings) = convert::engine_settings(&settings) else {
                    return refusal(id, ErrorCode::InvalidMessage);
                };
                engine.start_thread(change, space.as_str(), &text, settings)
            }
            Op::SendPrompt {
                thread,
                text,
                settings,
                seen,
            } => {
                let (Some(settings), Some(seen)) = (
                    convert::engine_settings(&settings),
                    convert::engine_settings(&seen),
                ) else {
                    return refusal(id, ErrorCode::InvalidMessage);
                };
                engine.send_prompt(change, thread.as_str(), &text, settings, &seen)
            }
            Op::Answer {
                thread,
                request,
                answer,
            } => {
                let answer = match answer {
                    protocol::Answer::Allow => engine::Answer::Allow,
                    protocol::Answer::Deny { message } => engine::Answer::Deny { message },
                    protocol::Answer::Choices { choices } => engine::Answer::Choices(choices),
                };
                let request = RequestId::new(request.as_str());
                engine.answer(change, thread.as_str(), &request, answer)
            }
            Op::Stop { thread, turn } => {
                let Some(position) = convert::position(&turn) else {
                    return refusal(id, ErrorCode::TurnEnded);
                };
                engine.stop(change, thread.as_str(), position)
            }
            Op::MarkRead { thread } => engine.mark_read(change, thread.as_str()),
            // Signing in again, on a connection that has.
            _ => return refusal(id, ErrorCode::InvalidMessage),
        };
        self.wait(id, false, result)
    }

    fn unwatch(&mut self, id: &MessageId) {
        self.lists.retain(|watch| watch.id != *id);
        self.threads.retain(|watch| watch.id != *id);
    }

    /// Makes way for a watch under this id. `false` when there are too many.
    fn room_for(&mut self, id: &MessageId) -> bool {
        self.unwatch(id);
        self.lists.len() + self.threads.len() < WATCHES
    }

    fn watch_threads(&mut self, id: MessageId) -> Vec<HostMessage> {
        if !self.room_for(&id) {
            return refusal(id, ErrorCode::Busy);
        }
        let watch = self.shared.engine.watch_threads();
        let catalog = self.shared.engine.models();
        let spaces = watch.spaces.iter();
        let threads: Vec<_> = watch.threads.iter().filter_map(convert::listed).collect();
        let sent = threads.iter().map(|t| (t.id.clone(), t.clone())).collect();
        let list = HostMessage::List {
            watch: id.clone(),
            spaces: spaces
                .filter_map(|space| convert::space(space, &catalog))
                .collect(),
            threads,
        };
        self.lists.push(ListWatch {
            id: id.clone(),
            sent,
            pushes: Box::pin(watch.changes),
        });
        vec![HostMessage::reply(id, Response::Done), list]
    }

    fn listed(&mut self, index: usize, change: ListChange) -> Option<HostMessage> {
        let list = &mut self.lists[index];
        let watch = list.id.clone();
        Some(match change {
            ListChange::Space(space) => HostMessage::PutSpace {
                watch,
                space: convert::space(&space, &self.shared.engine.models())?,
            },
            ListChange::SpaceRemoved(space) => HostMessage::RemoveSpace {
                watch,
                space: space.try_into().ok()?,
            },
            ListChange::Thread(listed) => {
                let thread = convert::listed(&listed)?;
                let before = list.sent.insert(thread.id.clone(), thread.clone());
                if before.as_ref() == Some(&thread) {
                    return None;
                }
                HostMessage::PutThread { watch, thread }
            }
            ListChange::ThreadRemoved(thread) => {
                let thread = thread.try_into().ok()?;
                list.sent.remove(&thread);
                HostMessage::RemoveThread { watch, thread }
            }
        })
    }

    /// The thread, or the refusal to send for it.
    fn thread(&self, id: &protocol::ThreadId) -> Result<engine::ThreadHandle, ErrorCode> {
        let engine = &self.shared.engine;
        engine
            .thread(id.as_str())
            .ok_or_else(|| match engine.loading_threads() {
                true => ErrorCode::Busy,
                false => ErrorCode::NotFound,
            })
    }

    fn watch_thread(
        &mut self,
        id: MessageId,
        thread: &protocol::ThreadId,
        after: Option<protocol::Cursor>,
    ) -> Vec<HostMessage> {
        if !self.room_for(&id) {
            return refusal(id, ErrorCode::Busy);
        }
        let handle = match self.thread(thread) {
            Ok(handle) => handle,
            Err(code) => return refusal(id, code),
        };
        let after = after.map(|after| engine::Cursor {
            run: after.run.as_str().to_owned(),
            seq: after.seq,
        });
        let watch = |after| {
            let watch = handle.watch(after).ok_or(ErrorCode::Failed)?;
            let start = self.start(&id, &watch).ok_or(ErrorCode::NotFound)?;
            Ok((watch, start))
        };
        let (watch, start) = match watch(after.as_ref()) {
            // Starting over can be less to send than all that was missed.
            Ok((watched, start @ HostMessage::Changes { .. }))
                if convert::size(&start) > SNAPSHOT_BYTES =>
            {
                match watch(None) {
                    Ok((again, whole)) if convert::size(&whole) < convert::size(&start) => {
                        (again, whole)
                    }
                    _ => (watched, start),
                }
            }
            Ok(first) => first,
            Err(code) => return refusal(id, code),
        };
        let mut messages = vec![HostMessage::reply(id.clone(), Response::Done)];
        let status = convert::status(&watch.status);
        if let Some(status) = status.clone().filter(|s| !s.requests.is_empty()) {
            let watch = id.clone();
            messages.push(HostMessage::EarlyStatus { watch, status });
        }
        messages.push(start);
        if let Some(status) = status {
            let watch = id.clone();
            messages.push(HostMessage::Status { watch, status });
        }
        self.threads.push(ThreadWatch {
            id,
            pushes: Box::pin(watch.pushes),
            held: None,
            joined: 0,
            due: self.shared.clock.now(),
            ended: false,
        });
        messages
    }

    /// The transcript that a watch starts with.
    fn start(&self, id: &MessageId, watch: &engine::ThreadWatch) -> Option<HostMessage> {
        let cursor = cursor(watch.cursor.clone()).ok()?;
        Some(match &watch.start {
            Start::Snapshot(turns) => {
                let newest_first = turns.iter().enumerate().rev();
                let newest_first = newest_first.filter_map(|(position, (prompt_id, turn))| {
                    convert::turn(position, prompt_id.as_deref(), turn)
                });
                let page = convert::page(newest_first, self.shared.page());
                HostMessage::Snapshot {
                    watch: id.clone(),
                    cursor,
                    earlier: page.len() < turns.len(),
                    turns: page,
                }
            }
            Start::Changes(changes) => HostMessage::Changes {
                watch: id.clone(),
                cursor,
                changes: convert::changes(changes),
            },
        })
    }

    fn load_earlier(
        &self,
        id: MessageId,
        thread: &protocol::ThreadId,
        before: &protocol::TurnId,
    ) -> Vec<HostMessage> {
        let handle = match self.thread(thread) {
            Ok(handle) => handle,
            Err(code) => return refusal(id, code),
        };
        let page = self.shared.page();
        // Only shares the turns here. They are converted once the lock is open.
        let found = convert::position(before).and_then(|before| {
            handle.read(|thread| {
                let record = thread.record();
                let turns = record.session.turns();
                let from = before.saturating_sub(page);
                let earlier = turns.get(from..before).filter(|_| before < turns.len())?;
                let with_ids = earlier.iter().enumerate().map(|(i, turn)| {
                    let prompt_id = record.prompt_id(from + i).map(str::to_owned);
                    (prompt_id, turn.clone())
                });
                Some((before, from, with_ids.collect::<Vec<_>>()))
            })
        });
        let Some((before, from, turns)) = found else {
            return refusal(id, ErrorCode::NotFound);
        };
        let newest_first = turns.iter().enumerate().rev();
        let newest_first = newest_first.filter_map(|(i, (prompt_id, turn))| {
            convert::turn(from + i, prompt_id.as_deref(), turn)
        });
        let turns = convert::page(newest_first, page);
        let result = Response::EarlierTurns {
            earlier: turns.len() < before,
            turns,
        };
        vec![HostMessage::reply(id, result)]
    }

    async fn close(mut self, why: Close) {
        let farewell = async {
            if let Close::Say(code) = why
                && let Ok(text) = serde_json::to_string(&HostMessage::Error { error: code.into() })
            {
                let _ = self.socket.send(Message::text(text)).await;
            }
            let _ = self.socket.close(None).await;
            linger(self.socket.get_mut()).await;
        };
        farewell
            .or(async {
                Timer::after(LINGER).await;
            })
            .await;
    }
}

fn cursor(cursor: engine::Cursor) -> Result<protocol::Cursor, Close> {
    Ok(protocol::Cursor {
        run: cursor.run.try_into().map_err(|_| Close::Now)?,
        seq: cursor.seq,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn append(block: u64, text: &str) -> Change {
        Change::Append {
            turn: 0,
            block: serde_json::from_value(block.into()).unwrap(),
            text: text.into(),
        }
    }

    fn push(seq: u64, change: Change) -> Push {
        Push {
            cursor: engine::Cursor {
                run: "run".into(),
                seq,
            },
            changes: vec![change],
            status: None,
        }
    }

    fn watch(now: Instant) -> (async_channel::Sender<Push>, ThreadWatch) {
        let (sender, pushes) = async_channel::unbounded();
        let watch = ThreadWatch {
            id: "00000000-0000-4000-8000-000000000001"
                .to_owned()
                .try_into()
                .unwrap(),
            pushes: Box::pin(pushes),
            held: None,
            joined: 0,
            due: now,
            ended: false,
        };
        (sender, watch)
    }

    fn waiting() -> engine::Status {
        engine::Status {
            state: globe_engine::thread::State::Waiting,
            error: None,
            paused: false,
            queue: Vec::new(),
            request: None,
            decline_carries_reply: true,
            model: globe_engine::models::Model::default(),
            effort: None,
            permissions: globe_core::runtime::Permissions::Manual,
            running_permissions: None,
            allowed_for_session: false,
            unread: false,
        }
    }

    #[test]
    fn desktop_modes_describe_the_running_and_next_prompt_without_changing_settings() {
        use globe_core::runtime::Permissions;
        let mut current = waiting();
        let original = convert::status(&current).unwrap();
        let legacy = serde_json::to_value(&original).unwrap();
        assert!(legacy.get("desktop_mode").is_none());
        assert!(legacy.get("running_desktop_mode").is_none());
        current.permissions = Permissions::Edits;
        current.running_permissions = Some(Permissions::Plan);
        let status = convert::status(&current).unwrap();
        assert_eq!(status.settings, original.settings);
        assert_eq!(
            status.running_permissions,
            Some(protocol::Permissions::Manual)
        );
        let wire = serde_json::to_value(&status).unwrap();
        assert_eq!(wire["desktop_mode"], "edits");
        assert_eq!(wire["running_desktop_mode"], "plan");
    }

    fn collect(watch: &mut ThreadWatch) {
        watch.collect(&mut Context::from_waker(std::task::Waker::noop()));
    }

    #[test]
    fn a_streaming_reply_goes_out_joined() {
        let now = Instant::now();
        let (engine, mut watch) = watch(now);
        engine.try_send(push(1, append(1, "The "))).unwrap();
        collect(&mut watch);
        let first = watch.next(now).unwrap().unwrap();
        assert_eq!(first.changes, [append(1, "The ")], "the first one at once");

        for (seq, change) in [
            (2, append(1, "theme ")),
            (3, append(1, "is ")),
            (4, append(2, "It")),
        ] {
            engine.try_send(push(seq, change)).unwrap();
            collect(&mut watch);
            assert!(watch.next(now).is_none(), "too soon after the last");
        }
        let joined = watch.next(now + PUSH_EVERY).unwrap().unwrap();
        assert_eq!(joined.cursor.seq, 4);
        assert_eq!(joined.changes, [append(1, "theme is "), append(2, "It")]);
        assert!(watch.next(now + 2 * PUSH_EVERY).is_none());

        // It may hold a request, so it takes what is held along at once.
        let last = now + PUSH_EVERY;
        engine.try_send(push(5, append(2, " is"))).unwrap();
        let mut asks = push(6, append(2, " here."));
        asks.status = Some(waiting());
        engine.try_send(asks).unwrap();
        collect(&mut watch);
        let urgent = watch.next(last).unwrap().unwrap();
        assert_eq!(urgent.changes, [append(2, " is here.")]);
        assert_eq!(urgent.status, Some(waiting()));
    }

    #[test]
    fn what_is_held_goes_before_a_watch_ends() {
        let now = Instant::now();
        let (engine, mut watch) = watch(now + PUSH_EVERY);
        engine.try_send(push(1, append(1, "The end"))).unwrap();
        drop(engine);
        collect(&mut watch);
        assert!(watch.next(now).unwrap().is_some());
        assert!(watch.next(now).unwrap().is_none());
    }

    #[test]
    fn a_large_message_gets_the_time_a_slow_link_needs() {
        assert_eq!(write_limit(0), Duration::from_secs(10));
        assert_eq!(write_limit(SNAPSHOT_BYTES), Duration::from_secs(12));
        assert_eq!(write_limit(8 << 20), Duration::from_secs(266));
    }
}
