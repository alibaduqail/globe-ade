//! One phone's connection, on a thread of its own. It reads what the phone
//! sends, asks the engine, and passes on what the engine pushes. Nothing but
//! this thread ever waits for this phone.

use crate::{
    End, Pairing, Shared, Way, boards, convert,
    http::{self, Answer},
};
use async_channel::{Receiver, Sender};
use async_io::{Async, Timer};
use async_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Error, Message,
        protocol::{Role, WebSocketConfig},
    },
};
use futures_lite::{
    AsyncReadExt, AsyncWriteExt, FutureExt, Stream as _, StreamExt,
    future::{Boxed, poll_fn},
};
use globe_connect::{Broken, Sealed};
use globe_core::session::RequestId;
use globe_engine::{
    engine::{self, ListChange, Organize, Push, Start, ThreadHandle, Verdict, changes},
    thread::Change,
};
use globe_protocol::{
    self as protocol, Body, ClientMessage, ErrorCode, HostMessage, MessageId, Op, Response,
    limits::{
        CLIENT_MESSAGE_BYTES, PENDING_CHANGES, PENDING_READS, SILENCE_LIMIT, SNAPSHOT_BYTES,
        WATCHES, WRITE_BYTES_PER_SECOND, WRITE_LIMIT,
    },
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    convert::Infallible,
    net::{Shutdown, TcpStream},
    pin::Pin,
    sync::Arc,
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
    /// Without waiting for the phone either: this computer stops serving it.
    Stop,
}

impl From<Option<End>> for Close {
    fn from(end: Option<End>) -> Self {
        match end {
            Some(End::Removed) => Self::Say(ErrorCode::DeviceRemoved),
            Some(End::Stopping) => Self::Stop,
            None => Self::Now,
        }
    }
}

/// How a phone's messages come and go. After this everything is the same.
pub(crate) enum Socket {
    Plain(Box<WebSocketStream<Async<TcpStream>>>),
    Sealed(Box<Sealed>),
}

impl Socket {
    fn poll_frame(&mut self, cx: &mut Context<'_>) -> Poll<Result<Message, Close>> {
        match self {
            Self::Plain(socket) => Pin::new(&mut **socket).poll_next(cx).map(|frame| {
                frame.ok_or(Close::Now)?.map_err(|error| match error {
                    Error::Capacity(_) => Close::Say(ErrorCode::TooLarge),
                    Error::Utf8(_) => Close::Say(ErrorCode::InvalidMessage),
                    _ => Close::Now,
                })
            }),
            Self::Sealed(sealed) => sealed.poll_text(cx).map(|text| match text {
                Ok(Some(text)) => Ok(Message::text(text)),
                Err(Broken::TooLarge) => Err(Close::Say(ErrorCode::TooLarge)),
                Ok(None) | Err(_) => Err(Close::Now),
            }),
        }
    }

    async fn send(&mut self, text: String) -> Result<(), Close> {
        match self {
            Self::Plain(socket) => socket.send(Message::text(text)).await.ok(),
            Self::Sealed(sealed) => sealed.send(text).await.ok(),
        }
        .ok_or(Close::Now)
    }

    async fn close(self) {
        match self {
            Self::Plain(mut socket) => {
                let _ = socket.close(None).await;
                linger(socket.get_mut()).await;
            }
            Self::Sealed(sealed) => sealed.close().await,
        }
    }
}

// Each is matched as soon as it is made, so its size costs nothing.
#[allow(clippy::large_enum_variant)]
enum Event {
    Ended(Option<End>),
    Frame(Result<Message, Close>),
    Answered(usize, Option<Verdict>),
    /// The answer to the first of `reading`.
    Read(Body),
    Listed(usize, Option<ListChange>),
    Pushed(usize, Option<Push>),
    /// From the message boards.
    Told(Option<HostMessage>),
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
    thread: protocol::ThreadId,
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

pub(crate) struct Connection<'a> {
    shared: &'a Arc<Shared>,
    number: u64,
    socket: Socket,
    ended: Pin<Box<Receiver<End>>>,
    /// The phone, once it has proved who it is.
    device: Option<String>,
    deadline: Instant,
    lists: Vec<ListWatch>,
    threads: Vec<ThreadWatch>,
    waiting: Vec<Waiting>,
    /// The lists and diffs that the phone waits for. Only the first one is
    /// being made: the others start once they are polled.
    reading: VecDeque<(MessageId, Boxed<Body>)>,
    /// The watches of the message boards.
    boards: HashSet<MessageId>,
    /// How many answers about the boards have not come yet.
    asked: usize,
    /// What comes from the boards, in order: answers, and what is new.
    told: (Sender<HostMessage>, Pin<Box<Receiver<HostMessage>>>),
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

/// Reads the request and switches to the protocol, if it may and does so in time.
pub(crate) async fn upgrade(
    shared: &Shared,
    pairing: &Pairing,
    stream: Async<TcpStream>,
    deadline: Instant,
) -> Option<WebSocketStream<Async<TcpStream>>> {
    let upgraded = switch(pairing, stream).or(async {
        shared.clock.until(deadline).await;
        None
    });
    upgraded.await
}

async fn switch(
    pairing: &Pairing,
    mut stream: Async<TcpStream>,
) -> Option<WebSocketStream<Async<TcpStream>>> {
    let mut received = Vec::new();
    let answer = loop {
        let mut part = [0; 1024];
        let length = stream.read(&mut part).await.ok().filter(|n| *n > 0)?;
        received.extend_from_slice(&part[..length]);
        if let Some(answer) = http::answer(&received, pairing.public_name().as_deref()) {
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

fn refusal(id: MessageId, code: ErrorCode) -> Vec<HostMessage> {
    vec![HostMessage::refusal(id, code)]
}

/// A handle can outlive its thread or a change in its visibility.
fn available(handle: &ThreadHandle) -> bool {
    handle.read_open(|thread| thread.record().available_to_phone()) == Some(true)
}

/// Whether the message boards answer this.
fn about_boards(op: &Op) -> bool {
    matches!(
        op,
        Op::WatchBoards
            | Op::WatchPosts { .. }
            | Op::LoadEarlierPosts { .. }
            | Op::Post { .. }
            | Op::React { .. }
            | Op::PinPost { .. }
            | Op::RemovePost { .. }
            | Op::Choose { .. }
            | Op::SetUsername { .. }
    )
}

fn done(id: MessageId) -> Vec<HostMessage> {
    vec![HostMessage::reply(id, Response::Done)]
}

impl<'a> Connection<'a> {
    /// `deadline` is when the phone has to have signed in.
    pub fn new(
        shared: &'a Arc<Shared>,
        number: u64,
        socket: Socket,
        ended: Receiver<End>,
        deadline: Instant,
    ) -> Self {
        Self {
            shared,
            number,
            socket,
            ended: Box::pin(ended),
            device: None,
            deadline,
            lists: Vec::new(),
            threads: Vec::new(),
            waiting: Vec::new(),
            reading: VecDeque::new(),
            boards: HashSet::new(),
            asked: 0,
            told: {
                let (tell, told) = async_channel::bounded(boards::HELD);
                (tell, Box::pin(told))
            },
        }
    }

    /// The phone is this device, which has proved it.
    pub fn signed_in(&mut self, device: String) {
        self.deadline = self.shared.clock.now() + SILENCE_LIMIT;
        self.shared.signed_in(self.number, &device);
        self.device = Some(device);
    }

    /// Serves the phone until one of them ends it. A crowded computer only says
    /// that it is.
    pub async fn serve(mut self, crowded: bool) {
        let why = if crowded {
            Close::Say(ErrorCode::TooManyConnections)
        } else {
            match self.talk().await {
                Ok(never) => match never {},
                Err(why) => why,
            }
        };
        self.close(why).await;
    }

    async fn talk(&mut self) -> Result<Infallible, Close> {
        // It may have been removed while it proved who it is.
        if self.device.is_some() {
            self.still_allowed()?;
        }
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
                Event::Read(body) => {
                    if let Some((id, _)) = self.reading.pop_front() {
                        self.push(HostMessage::Reply { id, body }).await?;
                    }
                }
                Event::Told(message) => {
                    let message = message.ok_or(Close::Now)?;
                    if self.expects(&message) {
                        self.push(message).await?;
                    }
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
                    // An open watch can outlive the desktop's decision to archive
                    // a thread. Reconnect with the new list before sending more.
                    let watched = &self.threads[index];
                    if self.thread(&watched.thread).is_err() {
                        return Err(Close::Now);
                    }
                    let watch = watched.id.clone();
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
            reading,
            told,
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
            if let Some((_, first)) = reading.front_mut()
                && let Poll::Ready(body) = first.as_mut().poll(context)
            {
                return Poll::Ready(Event::Read(body));
            }
            if told.1.is_closed() {
                return Poll::Ready(Event::Told(None));
            }
            if let Poll::Ready(frame) = socket.poll_frame(context) {
                return Poll::Ready(Event::Frame(frame));
            }
            if let Poll::Ready(message) = told.1.as_mut().poll_next(context) {
                return Poll::Ready(Event::Told(message));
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
        // If a removal raced the preparation of a reply, stop before writing it.
        async { Err(ended.next().await.into()) }
            .or(socket.send(text))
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
        self.still_allowed()?;
        self.send(&message).await
    }

    fn still_allowed(&self) -> Result<(), Close> {
        let allows = |device: &String| self.shared.allows(device);
        match self.device.as_ref().is_some_and(allows) {
            true => Ok(()),
            false => Err(Some(self.shared.end()).into()),
        }
    }

    async fn frame(&mut self, frame: Result<Message, Close>) -> Result<(), Close> {
        let message = frame?;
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
        let shared = self.shared;
        let replies = match (self.device.clone(), &shared.way) {
            (None, Way::Paired(pairing)) => self.sign_in(pairing, message),
            // Nobody comes here without having proved who they are.
            (None, Way::Connect(_)) => return Err(Close::Now),
            (Some(device), Way::Paired(pairing)) if matches!(message.op, Op::Unpair) => {
                return self.unpair(pairing, &device, message.id).await;
            }
            (Some(device), _) => {
                self.opened(&device, &message.op).await?;
                self.act(&device, message)?
            }
        };
        for reply in &replies {
            self.send(reply).await?;
        }
        Ok(())
    }

    /// Waits for the transcript that a phone wants to see. Only this phone waits.
    async fn opened(&mut self, device: &str, op: &Op) -> Result<(), Close> {
        let (Op::WatchThread { thread, .. } | Op::LoadEarlier { thread, .. }) = op else {
            return Ok(());
        };
        let shared = self.shared;
        let opened = {
            // Start disk work under admission, then release it while waiting.
            // act() checks again before it takes the transcript.
            let _admitted = shared
                .admit(device)
                .ok_or_else(|| Close::from(Some(shared.end())))?;
            let Ok(handle) = self.thread(thread) else {
                return Ok(());
            };
            handle.opened()
        };
        let deadline = self.deadline;
        async { Err(self.ended.next().await.into()) }
            .or(async {
                let _ = opened.recv().await;
                Ok(())
            })
            .or(async {
                shared.clock.until(deadline).await;
                Err(Close::Now)
            })
            .await
    }

    /// The only two things a phone can do before it has proved who it is.
    fn sign_in(&mut self, pairing: &Pairing, message: ClientMessage) -> Vec<HostMessage> {
        let ClientMessage { id, op } = message;
        let (access, clock) = (&pairing.access, &self.shared.clock);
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
                self.signed_in(device);
                vec![HostMessage::reply(id, result)]
            }
            Err(code) => refusal(id, code),
        }
    }

    async fn unpair(
        &mut self,
        pairing: &Pairing,
        device: &str,
        id: MessageId,
    ) -> Result<(), Close> {
        self.still_allowed()?;
        let asking = Some(self.number);
        let reply = match self.shared.remove(&pairing.access, device, asking) {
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
        let admitted = shared.admit(device);
        let _admitted = admitted.ok_or_else(|| Close::from(Some(shared.end())))?;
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
            Op::ListChanges { thread } => {
                let list = |handle: &ThreadHandle| handle.list_changes();
                self.read(device, id, &thread, list, Response::ChangeList)
            }
            Op::ReadChange { thread, change } => {
                let diff = |handle: &ThreadHandle| handle.read_change(change);
                self.read(device, id, &thread, diff, Response::ChangeDiff)
            }
            _ if self.waiting.len() + self.asked >= PENDING_CHANGES => refusal(id, ErrorCode::Busy),
            Op::Outcome { of } => match engine.outcome(of.as_str()) {
                Some(result) => self.wait(id, true, result),
                None => refusal(id, ErrorCode::OutcomeUnknown),
            },
            op if about_boards(&op) => {
                let Some(boards) = &shared.boards else {
                    return Ok(refusal(id, ErrorCode::UnknownOperation));
                };
                if matches!(op, Op::WatchBoards | Op::WatchPosts { .. }) {
                    if !self.room_for(&id) {
                        return Ok(refusal(id, ErrorCode::Busy));
                    }
                    self.boards.insert(id.clone());
                }
                self.asked += 1;
                boards(self.ask(device, id, op));
                Vec::new()
            }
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
            Op::ResumeQueue { thread, entry } => {
                let what = Organize::ResumeQueue(entry.as_str().into());
                engine.organize(change, thread.as_str(), what)
            }
            Op::RemoveQueued { thread, entry } => {
                let what = Organize::RemoveQueued(entry.as_str().into());
                engine.organize(change, thread.as_str(), what)
            }
            Op::Rename { thread, title } => {
                engine.organize(change, thread.as_str(), Organize::Rename(title))
            }
            Op::SetPinned { thread, pinned } => {
                engine.organize(change, thread.as_str(), Organize::Pin(pinned))
            }
            Op::SetSettled { thread, settled } => {
                engine.organize(change, thread.as_str(), Organize::Settle(settled))
            }
            Op::SetArchived { .. } => {
                return vec![HostMessage::Reply {
                    id,
                    body: Body::Error(protocol::Error {
                        code: ErrorCode::Failed,
                        message: "Archiving is no longer supported. Use Settle instead.".into(),
                    }),
                }];
            }
            Op::StartFresh { thread, turn } => {
                let Some(position) = convert::position(&turn) else {
                    return refusal(id, ErrorCode::NotFound);
                };
                engine.organize(change, thread.as_str(), Organize::StartFresh(position))
            }
            // Signing in again on a connection that has, or unpairing a device of
            // Globe Connect, which leaves by its list.
            _ => return refusal(id, ErrorCode::InvalidMessage),
        };
        self.wait(id, false, result)
    }

    fn ask(&self, device: &str, id: MessageId, op: Op) -> boards::Ask {
        boards::Ask {
            shared: self.shared.clone(),
            device: device.into(),
            id,
            op,
            to: self.told.0.clone(),
        }
    }

    /// Whether the phone still wants this from the boards. It may have ended the
    /// watch while the message was on its way.
    fn expects(&mut self, message: &HostMessage) -> bool {
        match message {
            HostMessage::Reply { id, body } => {
                self.asked = self.asked.saturating_sub(1);
                if matches!(body, Body::Error(_)) {
                    self.boards.remove(id);
                }
                true
            }
            HostMessage::Boards { watch, .. }
            | HostMessage::PutBoard { watch, .. }
            | HostMessage::RemoveBoard { watch, .. }
            | HostMessage::Posts { watch, .. }
            | HostMessage::PutPost { watch, .. } => self.boards.contains(watch),
            _ => false,
        }
    }

    fn unwatch(&mut self, id: &MessageId) {
        if self.boards.remove(id)
            && let (Some(boards), Some(device)) = (&self.shared.boards, &self.device)
        {
            let watch = id.clone();
            boards(self.ask(device, id.clone(), Op::Unwatch { watch }));
        }
        self.lists.retain(|watch| watch.id != *id);
        self.threads.retain(|watch| watch.id != *id);
    }

    /// Makes way for a watch under this id. `false` when there are too many.
    fn room_for(&mut self, id: &MessageId) -> bool {
        self.unwatch(id);
        self.lists.len() + self.threads.len() + self.boards.len() < WATCHES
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
                list.sent.remove(&thread)?;
                HostMessage::RemoveThread { watch, thread }
            }
        })
    }

    /// The thread, or the refusal to send for it.
    fn thread(&self, id: &protocol::ThreadId) -> Result<ThreadHandle, ErrorCode> {
        let engine = &self.shared.engine;
        engine
            .thread(id.as_str())
            .filter(available)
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
        // Building a large snapshot can outlast the thread's availability.
        if !available(&handle) {
            return refusal(id, ErrorCode::NotFound);
        }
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
            thread: thread.clone(),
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
            handle.read_open(|thread| {
                let record = thread.record();
                if !record.available_to_phone() {
                    return None;
                }
                let turns = record.session.turns();
                let from = before.saturating_sub(page);
                let earlier = turns.get(from..before).filter(|_| before < turns.len())?;
                let with_ids = earlier.iter().enumerate().map(|(i, turn)| {
                    let prompt_id = record.prompt_id(from + i).map(str::to_owned);
                    (prompt_id, turn.clone())
                });
                Some((before, from, with_ids.collect::<Vec<_>>()))
            })?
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

    /// Has the engine read something of a thread, after what was asked before.
    fn read<T: Send + 'static>(
        &mut self,
        device: &str,
        id: MessageId,
        thread: &protocol::ThreadId,
        ask: impl FnOnce(&ThreadHandle) -> changes::Answer<T> + Send + 'static,
        result: fn(T) -> Response,
    ) -> Vec<HostMessage> {
        if self.reading.len() >= PENDING_READS {
            return refusal(id, ErrorCode::Busy);
        }
        let handle = match self.thread(thread) {
            Ok(handle) => handle,
            Err(code) => return refusal(id, code),
        };
        let (shared, device) = (self.shared.clone(), device.to_owned());
        let answer = async move {
            // An earlier request may have kept this one in the queue past a
            // removal. Check again where the engine actually starts the read.
            let reading = {
                let Some(_admitted) = shared.admit(&device) else {
                    return Body::Error(ErrorCode::DeviceRemoved.into());
                };
                ask(&handle)
            };
            let reply = reading.recv().await;
            if !available(&handle) {
                return Body::Error(ErrorCode::NotFound.into());
            }
            match reply {
                Ok(Ok(found)) => Body::Result(result(found)),
                Ok(Err(error)) => Body::Error(error),
                Err(_) => Body::Error(ErrorCode::Failed.into()),
            }
        };
        self.reading.push_back((id, Box::pin(answer)));
        Vec::new()
    }

    async fn close(mut self, why: Close) {
        let farewell = async {
            match why {
                Close::Stop => return,
                Close::Now => {}
                Close::Say(code) => {
                    let message = HostMessage::Error { error: code.into() };
                    if let Ok(text) = serde_json::to_string(&message) {
                        let _ = self.socket.send(text).await;
                    }
                }
            }
            self.socket.close().await;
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
            thread: "thread-1".to_owned().try_into().unwrap(),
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
            reviewable_turn: None,
            saving_turn: None,
            error: None,
            paused: false,
            queue: Vec::new(),
            request: None,
            decline_carries_reply: true,
            active_provider: globe_engine::accounts::Provider::Claude,
            model: globe_engine::models::Model::default(),
            effort: None,
            permissions: globe_core::runtime::Permissions::Manual,
            running_permissions: None,
            allowed_for_session: false,
            unread: false,
            lost: None,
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

    #[test]
    fn a_question_belongs_to_the_running_provider_even_when_the_next_model_changed() {
        use globe_core::session::{Ask, Choice, Question, Request, ToolCallId};
        use globe_engine::accounts::Provider;

        let mut current = waiting();
        current.request = Some(Request {
            id: RequestId::new("request"),
            opened_at: 1,
            call: ToolCallId::new("call"),
            ask: Ask::Question {
                input: serde_json::Value::Null,
                questions: vec![Question {
                    header: None,
                    text: "Color?".into(),
                    options: vec![Choice {
                        label: "Blue".into(),
                        description: None,
                    }],
                    multi_select: false,
                    allow_custom_answer: true,
                }],
            },
        });
        for (running, next, custom) in [
            (Provider::Claude, Provider::Codex, false),
            (Provider::Codex, Provider::Claude, true),
            (Provider::Acp, Provider::Claude, true),
        ] {
            current.active_provider = running;
            current.model.provider = next;
            let status = convert::status(&current).unwrap();
            let protocol::Ask::Question { questions } = &status.requests[0].ask else {
                panic!("expected a question");
            };
            assert_eq!(questions[0].allow_custom_answer, custom);
            assert_eq!(questions[0].options[0].label, "Blue");
        }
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
