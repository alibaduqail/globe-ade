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
use globe_engine::engine::{self, ListChange, Push, Start, Verdict};
use globe_protocol::{
    self as protocol, Body, ClientMessage, ErrorCode, HostMessage, MessageId, Op, Response,
    limits::{
        CLIENT_MESSAGE_BYTES, PENDING_CHANGES, SILENCE_LIMIT, WATCHES, WRITE_BYTES_PER_SECOND,
        WRITE_LIMIT,
    },
};
use std::{
    convert::Infallible,
    net::{Shutdown, TcpStream},
    pin::Pin,
    task::Poll,
    time::{Duration, Instant},
};

/// How long a closing connection may take to hand over its last words.
const LINGER: Duration = Duration::from_secs(1);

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
    /// The time to sign in, or to say something, has passed.
    Late,
}

struct Watch<T> {
    id: MessageId,
    pushes: Pin<Box<Receiver<T>>>,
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
    lists: Vec<Watch<ListChange>>,
    threads: Vec<Watch<Push>>,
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
                    let watch = self.lists[index].id.clone();
                    if let Some(message) = self.listed(watch, change) {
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
        poll_fn(|context| {
            if let Poll::Ready(end) = ended.as_mut().poll_next(context) {
                return Poll::Ready(Event::Ended(end));
            }
            if let Poll::Ready(frame) = Pin::new(&mut *socket).poll_next(context) {
                return Poll::Ready(Event::Frame(frame));
            }
            for (index, one) in waiting.iter_mut().enumerate() {
                if let Poll::Ready(verdict) = one.result.as_mut().poll_next(context) {
                    return Poll::Ready(Event::Answered(index, verdict));
                }
            }
            for (index, watch) in lists.iter_mut().enumerate() {
                if let Poll::Ready(change) = watch.pushes.as_mut().poll_next(context) {
                    return Poll::Ready(Event::Listed(index, change));
                }
            }
            for (index, watch) in threads.iter_mut().enumerate() {
                if let Poll::Ready(push) = watch.pushes.as_mut().poll_next(context) {
                    return Poll::Ready(Event::Pushed(index, push));
                }
            }
            Poll::Pending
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
        let Self { socket, ended, .. } = self;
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
        let list = HostMessage::List {
            watch: id.clone(),
            spaces: spaces
                .filter_map(|space| convert::space(space, &catalog))
                .collect(),
            threads: watch.threads.iter().filter_map(convert::listed).collect(),
        };
        self.lists.push(Watch {
            id: id.clone(),
            pushes: Box::pin(watch.changes),
        });
        vec![HostMessage::reply(id, Response::Done), list]
    }

    fn listed(&self, watch: MessageId, change: ListChange) -> Option<HostMessage> {
        Some(match change {
            ListChange::Space(space) => HostMessage::PutSpace {
                watch,
                space: convert::space(&space, &self.shared.engine.models())?,
            },
            ListChange::SpaceRemoved(space) => HostMessage::RemoveSpace {
                watch,
                space: space.try_into().ok()?,
            },
            ListChange::Thread(listed) => HostMessage::PutThread {
                watch,
                thread: convert::listed(&listed)?,
            },
            ListChange::ThreadRemoved(thread) => HostMessage::RemoveThread {
                watch,
                thread: thread.try_into().ok()?,
            },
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
        let Some(watch) = handle.watch(after.as_ref()) else {
            return refusal(id, ErrorCode::Failed);
        };
        let Ok(cursor) = cursor(watch.cursor) else {
            return refusal(id, ErrorCode::NotFound);
        };
        let start = match watch.start {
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
                changes: convert::changes(&changes),
            },
        };
        let mut messages = vec![HostMessage::reply(id.clone(), Response::Done), start];
        if let Some(status) = convert::status(&watch.status) {
            let watch = id.clone();
            messages.push(HostMessage::Status { watch, status });
        }
        self.threads.push(Watch {
            id,
            pushes: Box::pin(watch.pushes),
        });
        messages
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

    #[test]
    fn a_large_message_gets_the_time_a_slow_link_needs() {
        assert_eq!(write_limit(0), Duration::from_secs(10));
        assert_eq!(write_limit(512 * 1024), Duration::from_secs(26));
        assert_eq!(write_limit(8 << 20), Duration::from_secs(266));
    }
}
