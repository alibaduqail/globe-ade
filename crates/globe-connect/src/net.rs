//! The connections to the relay: the request that starts each one, the control
//! connection, and a sealed channel over a stream.
//!
//! Every connection goes out from this computer. No port is opened here.

use crate::{
    Broken, Members,
    bytes::decode,
    channel::{Channel, refusal},
    list::Device,
    relay::{Message, Relay, Said, Ticket},
    retry::{Awake, LOOK},
};
use async_io::{Async, Timer};
use async_tungstenite::{
    WebSocketStream,
    tungstenite::{
        self,
        handshake::{client::generate_key, derive_accept_key},
        protocol::{Role, WebSocketConfig},
    },
};
use futures_lite::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, FutureExt, Stream as _, future::poll_fn,
};
use futures_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{ClientConfig, RootCertStore, crypto::ring, pki_types::ServerName},
};
use futures_sink::Sink as _;
use serde::Deserialize;
use std::{
    collections::VecDeque,
    io,
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll, Waker},
    thread,
    time::{Duration, Instant},
};

/// How long a connection may take to open.
const OPEN: Duration = Duration::from_secs(15);
/// How long one of the relay's addresses may take, so that another gets a try.
const ADDRESS: Duration = Duration::from_secs(5);
const PING: Duration = Duration::from_secs(30);
/// How long the relay may take to answer a ping.
const ANSWER: Duration = Duration::from_secs(10);
/// The same after the computer slept, when the connection is most likely gone.
const AFTER_SLEEP: Duration = Duration::from_secs(3);
/// The largest answer to a request, headers and all.
const HEAD_BYTES: usize = 16 * 1024;
/// The largest message of the relay: a full list, which has 200 entries.
const SAID_BYTES: usize = 1 << 20;
/// A connection holds this much memory for reading.
const READ_BYTES: usize = 16 * 1024;

/// Why the relay did not open a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Nothing answered, or not as a relay does.
    Unreachable,
    /// The ticket is not signed in yet, or has ended.
    NotSignedIn,
    /// This device is not on the relay's list.
    NotListed,
    /// The relay has a list of who may use it, without this account.
    NotInvited,
    /// That device is not connected.
    Offline,
    /// A limit of the relay.
    TooMany,
    /// This computer's clock is more than a day away from the relay's.
    Clock,
    /// Anything else.
    Other,
}

/// What a refusal looks like.
#[derive(Deserialize)]
struct Refusal {
    code: String,
    now: Option<u64>,
}

enum Stream {
    Plain(Async<TcpStream>),
    Tls(Box<TlsStream<Async<TcpStream>>>),
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        into: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, into),
            Self::Tls(stream) => Pin::new(stream).poll_read(cx, into),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        from: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, from),
            Self::Tls(stream) => Pin::new(stream).poll_write(cx, from),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_close(cx),
            Self::Tls(stream) => Pin::new(stream).poll_close(cx),
        }
    }
}

type Socket = WebSocketStream<Stream>;

/// Tells the relay that this end goes, without waiting. Otherwise it could take
/// the relay a while to notice, and others would still see this device.
fn say_goodbye(socket: &mut Socket) {
    let mut cx = Context::from_waker(Waker::noop());
    let _ = Pin::new(&mut *socket).start_send(tungstenite::Message::Close(None));
    let _ = Pin::new(socket).poll_flush(&mut cx);
}

async fn within<T>(limit: Duration, work: impl Future<Output = Option<T>>) -> Option<T> {
    work.or(async {
        Timer::after(limit).await;
        None
    })
    .await
}

/// The addresses of the relay. The system's lookup waits as long as it likes, so
/// it does that on a thread of its own.
async fn addresses(name: String, port: u16) -> Option<Vec<SocketAddr>> {
    let (found, heard) = async_channel::bounded(1);
    let look = move || {
        let addresses = (name.as_str(), port).to_socket_addrs();
        let _ = found.try_send(addresses.map(Iterator::collect));
    };
    let look = thread::Builder::new()
        .name("relay lookup".into())
        .spawn(look);
    look.ok()?;
    heard.recv().await.ok()?.ok()
}

/// Trusts the certificates that this system trusts. They are read once.
fn tls() -> Option<Arc<ClientConfig>> {
    static CONFIG: OnceLock<Option<Arc<ClientConfig>>> = OnceLock::new();
    let make = || {
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        // It is marked as old because a recording of the connection could be
        // read once somebody has a quantum computer. Chats are sealed again
        // inside, and the other providers need a C compiler and more code.
        #[allow(deprecated)]
        let provider = Arc::new(ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .ok()?;
        let mut config = config.with_root_certificates(roots).with_no_client_auth();
        // The upgrade to a WebSocket is one of HTTP/1.1.
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Some(Arc::new(config))
    };
    CONFIG.get_or_init(make).clone()
}

async fn reach(relay: &Relay) -> Option<Stream> {
    let mut found = addresses(relay.name.clone(), relay.port).await?;
    if !relay.tls {
        found.retain(|address| address.ip().is_loopback());
    }
    for address in found {
        let tcp = within(ADDRESS, async {
            Async::<TcpStream>::connect(address).await.ok()
        });
        let Some(tcp) = tcp.await else { continue };
        let _ = tcp.get_ref().set_nodelay(true);
        if !relay.tls {
            return Some(Stream::Plain(tcp));
        }
        let name = ServerName::try_from(relay.name.clone()).ok()?;
        let tls = TlsConnector::from(tls()?).connect(name, tcp).await.ok()?;
        return Some(Stream::Tls(Box::new(tls)));
    }
    None
}

/// The refusal in what came after the headers. The body may come in chunks, whose
/// lengths stand around the JSON.
fn refusal_in(body: &[u8]) -> Option<Refusal> {
    let start = body.iter().position(|byte| *byte == b'{')?;
    let end = body.iter().rposition(|byte| *byte == b'}')?;
    serde_json::from_slice(body.get(start..=end)?).ok()
}

/// What the relay answered.
#[allow(clippy::large_enum_variant)] // It is matched as soon as it is made.
enum Answered {
    Open(Socket),
    Refused(u16, Option<Refusal>),
}

async fn request(relay: &Relay, path: &str, authorization: &str) -> Option<Answered> {
    let mut stream = reach(relay).await?;
    let key = generate_key();
    let request = format!(
        "GET {path} HTTP/1.1\r\n\
         Host: {}\r\n\
         Authorization: {authorization}\r\n\
         Connection: Upgrade\r\n\
         Upgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: {key}\r\n\r\n",
        relay.host
    );
    stream.write_all(request.as_bytes()).await.ok()?;
    stream.flush().await.ok()?;

    let mut received = Vec::new();
    loop {
        let mut part = [0; 2048];
        let length = stream.read(&mut part).await.unwrap_or(0);
        received.extend_from_slice(part.get(..length)?);
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut response = httparse::Response::new(&mut headers);
        let httparse::Status::Complete(head) = response.parse(&received).ok()? else {
            if length == 0 || received.len() > HEAD_BYTES {
                return None;
            }
            continue;
        };
        let status = response.code?;
        let rest = received.get(head..)?;
        if status != 101 {
            let refusal = refusal_in(rest);
            // The headers can come before the body.
            if refusal.is_none() && length > 0 && received.len() <= HEAD_BYTES {
                continue;
            }
            return Some(Answered::Refused(status, refusal));
        }
        let accept = response
            .headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case("sec-websocket-accept"))?;
        if accept.value != derive_accept_key(key.as_bytes()).as_bytes() {
            return None;
        }
        let config = WebSocketConfig::default()
            .read_buffer_size(READ_BYTES)
            .write_buffer_size(0)
            .max_message_size(Some(SAID_BYTES))
            .max_frame_size(Some(SAID_BYTES));
        let rest = rest.to_vec();
        let socket = WebSocketStream::from_partially_read(stream, rest, Role::Client, Some(config));
        return Some(Answered::Open(socket.await));
    }
}

/// Opens a connection. `authorization` is made anew for a second try, which
/// follows when the relay says that this computer's clock is wrong.
async fn dial(
    relay: &Relay,
    path: &str,
    authorization: impl Fn() -> String,
) -> Result<Socket, Refused> {
    for again in [true, false] {
        let answered = within(OPEN, request(relay, path, &authorization())).await;
        let (status, refusal) = match answered.ok_or(Refused::Unreachable)? {
            Answered::Open(socket) => return Ok(socket),
            Answered::Refused(status, refusal) => (status, refusal),
        };
        let code = refusal.as_ref().map_or("", |refusal| refusal.code.as_str());
        return Err(match (status, code) {
            (_, "clock") => match refusal.and_then(|refusal| refusal.now) {
                Some(theirs) if !relay.set_time(theirs) => Refused::Clock,
                Some(_) if again => continue,
                _ => Refused::Other,
            },
            (_, "not_signed_in") => Refused::NotSignedIn,
            (_, "not_listed") => Refused::NotListed,
            (_, "not_invited") => Refused::NotInvited,
            (_, "offline") => Refused::Offline,
            (429, _) => Refused::TooMany,
            _ => Refused::Other,
        });
    }
    Err(Refused::Other)
}

/// Connects with a ticket, to join.
pub async fn sign_in(relay: &Relay, ticket: &Ticket) -> Result<Control, Refused> {
    let socket = dial(relay, "/v1/join", || ticket.authorization()).await?;
    Ok(Control::new(socket))
}

/// Connects as a device that others may open.
pub async fn connect(relay: &Relay, members: &Members) -> Result<Control, Refused> {
    let socket = dial_as(relay, members, "/v1/device?serves=1").await?;
    Ok(Control::new(socket))
}

async fn dial_as(relay: &Relay, members: &Members, path: &str) -> Result<Socket, Refused> {
    let sign = || relay.device(members.keys(), members.account(), path);
    dial(relay, path, sign).await
}

/// The connection that a device keeps to the relay. It holds JSON messages, and
/// a ping now and then.
pub struct Control {
    socket: Socket,
    opened: Instant,
    awake: Awake,
    ping_at: Instant,
    /// When the relay's answer to a ping is overdue.
    answer_by: Option<Instant>,
}

impl Control {
    fn new(socket: Socket) -> Self {
        Self {
            socket,
            opened: Instant::now(),
            awake: Awake::new(),
            ping_at: Instant::now() + PING,
            answer_by: None,
        }
    }

    /// How long it has been open.
    pub fn held(&self) -> Duration {
        self.opened.elapsed()
    }

    /// Queues a message, which goes out during [`Control::next`]. A connection
    /// that is gone says so there.
    pub fn send(&mut self, message: &Message) {
        if let Ok(text) = serde_json::to_string(message) {
            self.queue(text);
        }
    }

    /// Queues what only a phone says.
    #[cfg(any(test, feature = "test-support"))]
    pub fn send_as_phone(&mut self, message: &serde_json::Value) {
        self.queue(message.to_string());
    }

    fn queue(&mut self, text: String) {
        let _ = Pin::new(&mut self.socket).start_send(tungstenite::Message::text(text));
    }

    fn ping(&mut self, answer: Duration) {
        self.queue("ping".into());
        self.ping_at = Instant::now() + PING;
        self.answer_by = Some(Instant::now() + answer);
    }

    /// The next message. `None` once the connection is lost. Nothing is lost if
    /// the caller stops waiting for it.
    pub async fn next(&mut self) -> Option<Said> {
        loop {
            let look = Instant::now() + LOOK;
            let wake = look.min(self.answer_by.unwrap_or(look)).min(self.ping_at);
            let socket = &mut self.socket;
            let frame = poll_fn(|cx| {
                // What went wrong here also ends the reading.
                let _ = Pin::new(&mut *socket).poll_flush(cx);
                Pin::new(&mut *socket).poll_next(cx).map(Some)
            })
            .or(async {
                Timer::at(wake).await;
                None
            })
            .await;
            let Some(frame) = frame else {
                let now = Instant::now();
                if self.awake.slept() {
                    self.ping(AFTER_SLEEP);
                } else if self.answer_by.is_some_and(|by| by <= now) {
                    return None;
                } else if self.ping_at <= now {
                    self.ping(ANSWER);
                }
                continue;
            };
            match frame?.ok()? {
                tungstenite::Message::Text(text) => {
                    self.answer_by = None;
                    if text.as_str() != "pong" {
                        return serde_json::from_str(text.as_str()).ok();
                    }
                }
                tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_) => {}
                _ => return None,
            }
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        say_goodbye(&mut self.socket);
    }
}

/// An open channel over a stream of the relay.
pub struct Sealed {
    socket: Socket,
    channel: Channel,
    /// Texts to send, and how much of the first has gone out.
    sending: VecDeque<String>,
    sent: usize,
    received: u64,
    over: bool,
}

/// The next message of a stream while there is no channel yet.
async fn binary(socket: &mut Socket) -> Result<Vec<u8>, Broken> {
    loop {
        let frame = poll_fn(|cx| Pin::new(&mut *socket).poll_next(cx)).await;
        match frame {
            Some(Ok(tungstenite::Message::Binary(bytes))) => return Ok(bytes.to_vec()),
            Some(Ok(tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_))) => {}
            Some(Ok(tungstenite::Message::Text(_))) => return Err(Broken::Rules),
            _ => return Err(Broken::Lost),
        }
    }
}

async fn put(socket: &mut Socket, message: Vec<u8>) -> Result<(), Broken> {
    let sent = socket.send(tungstenite::Message::binary(message)).await;
    sent.map_err(|_| Broken::Lost)
}

impl Sealed {
    fn new(socket: Socket, channel: Channel) -> Self {
        Self {
            socket,
            channel,
            sending: VecDeque::new(),
            sent: 0,
            received: 0,
            over: false,
        }
    }

    /// Reads all that came and writes all that may go. Returns whether every
    /// text has gone out. Reading ends by itself, because the other end may have
    /// only so much on the way.
    fn work(&mut self, cx: &mut Context<'_>) -> Result<bool, Broken> {
        while !self.over {
            match Pin::new(&mut self.socket).poll_next(cx) {
                Poll::Ready(Some(Ok(tungstenite::Message::Binary(bytes)))) => {
                    // Nothing after an error is read. One last word may go out.
                    self.channel
                        .receive(&bytes)
                        .inspect_err(|_| self.over = true)?;
                    self.received = self.received.wrapping_add(1);
                }
                Poll::Ready(Some(Ok(tungstenite::Message::Text(_)))) => {
                    self.over = true;
                    return Err(Broken::Rules);
                }
                Poll::Ready(Some(Ok(
                    tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_),
                ))) => {}
                Poll::Ready(_) => self.over = true,
                Poll::Pending => break,
            }
        }
        while let Some(text) = self.sending.front() {
            match Pin::new(&mut self.socket).poll_ready(cx) {
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(_)) => return Err(Broken::Lost),
                Poll::Pending => return Ok(false),
            }
            let mut rest = text.as_bytes().get(self.sent..).unwrap_or_default();
            let Some(piece) = self.channel.piece(&mut rest)? else {
                break;
            };
            self.sent = text.len() - rest.len();
            if rest.is_empty() {
                self.sending.pop_front();
                self.sent = 0;
            }
            self.write(piece)?;
        }
        match Pin::new(&mut self.socket).poll_flush(cx) {
            Poll::Ready(Ok(())) => Ok(self.sending.is_empty()),
            Poll::Ready(Err(_)) => Err(Broken::Lost),
            Poll::Pending => Ok(false),
        }
    }

    fn write(&mut self, message: Vec<u8>) -> Result<(), Broken> {
        let message = tungstenite::Message::binary(message);
        let sent = Pin::new(&mut self.socket).start_send(message);
        sent.map_err(|_| Broken::Lost)
    }

    /// Counts the pieces accepted by this channel, including flow-control reports.
    pub fn received(&self) -> u64 {
        self.received
    }

    /// The next text, or `None` once the other end is gone. Nothing is lost if
    /// the caller stops waiting for it.
    pub fn poll_text(&mut self, cx: &mut Context<'_>) -> Poll<Result<Option<String>, Broken>> {
        let worked = self.work(cx);
        let text = self.channel.text();
        if let Some(report) = self.channel.report()? {
            self.write(report)?;
            let _ = Pin::new(&mut self.socket).poll_flush(cx);
        }
        if text.is_some() {
            return Poll::Ready(Ok(text));
        }
        worked?;
        if self.over {
            return Poll::Ready(Ok(None));
        }
        Poll::Pending
    }

    pub async fn text(&mut self) -> Result<Option<String>, Broken> {
        poll_fn(|cx| self.poll_text(cx)).await
    }

    /// Sends a text, and returns once all of it has gone out. If the caller stops
    /// waiting, the rest goes out before the next one.
    ///
    /// It takes nothing meanwhile, so the other end has to keep reading while it
    /// sends more than the window.
    pub async fn send(&mut self, text: String) -> Result<(), Broken> {
        self.queue(text);
        poll_fn(|cx| self.poll_sent(cx)).await
    }

    /// Takes a text to send, which goes out during [`Sealed::poll_text`] and
    /// [`Sealed::poll_sent`]. So a caller can go on reading meanwhile. It holds
    /// what it is given, so wait for [`Sealed::sent`] before the next one.
    pub fn queue(&mut self, text: String) {
        self.sending.push_back(text);
    }

    /// Whether every text has gone out.
    pub fn sent(&self) -> bool {
        self.sending.is_empty()
    }

    /// Sends what is queued, and takes no text meanwhile.
    pub fn poll_sent(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Broken>> {
        match self.work(cx) {
            Ok(true) => Poll::Ready(Ok(())),
            Ok(false) if self.over => Poll::Ready(Err(Broken::Lost)),
            Ok(false) => Poll::Pending,
            Err(why) => Poll::Ready(Err(why)),
        }
    }

    /// Closes it, and waits for the other end to do the same. The caller says for
    /// how long.
    pub async fn close(mut self) {
        let _ = self.socket.close(None).await;
        while let Some(Ok(_)) = poll_fn(|cx| Pin::new(&mut self.socket).poll_next(cx)).await {}
    }
}

impl Drop for Sealed {
    fn drop(&mut self) {
        say_goodbye(&mut self.socket);
    }
}

/// Takes the stream that the relay announced, and lets the opener prove who it
/// is. The caller limits how long that may take.
pub async fn accept(
    relay: &Relay,
    members: &Members,
    stream: &str,
) -> Result<(Sealed, Device), Broken> {
    // It becomes part of an address.
    decode::<16>(stream).ok_or(Broken::Rules)?;
    let path = format!("/v1/accept/{stream}");
    let dialed = dial_as(relay, members, &path).await;
    let_in(dialed.map_err(|_| Broken::Lost)?, members).await
}

async fn let_in(mut socket: Socket, members: &Members) -> Result<(Sealed, Device), Broken> {
    let (computer, answer) = members.answer(&binary(&mut socket).await?)?;
    put(&mut socket, answer).await?;
    let (channel, claim) = computer.finish(&binary(&mut socket).await?)?;
    let mut sealed = Sealed::new(socket, channel);
    let first = sealed.text().await?.ok_or(Broken::Lost)?;
    match members.settle(&claim, &first) {
        Ok((device, back)) => {
            sealed.send(back).await?;
            Ok((sealed, device))
        }
        Err(Broken::NotListed) => {
            sealed.send(refusal()).await?;
            sealed.close().await;
            Err(Broken::NotListed)
        }
        Err(why) => Err(why),
    }
}

/// Opens another computer or a server.
pub async fn open(relay: &Relay, members: &Members, to: &str) -> Result<Sealed, Broken> {
    let dialed = dial_as(relay, members, &format!("/v1/open/{to}")).await;
    let mut socket = dialed.map_err(|_| Broken::Lost)?;
    let said = poll_fn(|cx| Pin::new(&mut socket).poll_next(cx)).await;
    if !matches!(said, Some(Ok(tungstenite::Message::Text(text))) if text.as_str() == "open") {
        return Err(Broken::Lost);
    }
    go_in(socket, members, to).await
}

async fn go_in(mut socket: Socket, members: &Members, to: &str) -> Result<Sealed, Broken> {
    let (opener, opening) = members.opener(to)?;
    put(&mut socket, opening).await?;
    let (channel, last, first) = members.finish(opener, &binary(&mut socket).await?)?;
    put(&mut socket, last).await?;
    let mut sealed = Sealed::new(socket, channel);
    sealed.send(first).await?;
    let back = sealed.text().await?.ok_or(Broken::Lost)?;
    members.opened(to, &back)?;
    Ok(sealed)
}

#[cfg(test)]
mod tests;
