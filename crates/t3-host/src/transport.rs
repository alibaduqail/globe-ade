//! The native HTTP and WebSocket transport. Hosted clients use bearer tickets.
//! Only an opted-in same-origin app can establish a browser cookie.
mod browser;
mod hooks;
mod mcp;
mod oauth;
mod snapshot;
mod web;

pub(super) use web::WebApp;

use crate::{
    Shared,
    auth::{ExchangeError, Session, Store},
    connection,
};
use async_io::{Async, Timer};
use async_tungstenite::{
    WebSocketStream,
    tungstenite::{
        handshake::derive_accept_key,
        protocol::{Role, WebSocketConfig},
    },
};
use futures_lite::{AsyncReadExt, AsyncWriteExt, FutureExt};
use serde_json::{Value, json};
use std::{cell::Cell, net::TcpStream, sync::Arc, time::Duration};
use uuid::Uuid;

pub(super) trait Duplex:
    futures_lite::io::AsyncRead + futures_lite::io::AsyncWrite + Send + Unpin
{
}
impl<S> Duplex for S where
    S: futures_lite::io::AsyncRead + futures_lite::io::AsyncWrite + Send + Unpin
{
}
pub(super) type Stream = Box<dyn Duplex>;
pub(super) type Socket = WebSocketStream<Stream>;
const MAX_HEADER: usize = 16 * 1024;
pub(super) const MAX_FRAME: usize = 2 * 1024 * 1024;
pub(super) const MAX_REPLY: usize = 16 * 1024 * 1024;
// 30 MiB of image bytes encoded as base64 plus the ordinary envelope limit.
const MAX_UPLOAD: usize = 40 * 1024 * 1024 + MAX_FRAME;

// JSON escaping can make the wire body much larger than its source text.
// Stop growing the buffer as soon as the next write would exceed its budget.
pub(super) fn encode(data: &Value, limit: usize) -> Result<String, ()> {
    struct Buffer {
        bytes: Vec<u8>,
        limit: usize,
    }
    impl std::io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > self.limit - self.bytes.len() {
                return Err(std::io::Error::other("Reply exceeds its size limit."));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut buffer = Buffer {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut buffer, data).map_err(|_| ())?;
    String::from_utf8(buffer.bytes).map_err(|_| ())
}

pub(super) async fn serve(
    shared: Arc<Shared>,
    auth: Arc<Store>,
    socket: Async<TcpStream>,
    tls: Option<futures_rustls::TlsAcceptor>,
) {
    let waiting = Cell::new(false);
    let timeout = async {
        Timer::after(Duration::from_secs(8)).await;
        // Only an authenticated MCP wait can borrow time beyond the
        // handshake, headers, request body and ordinary response budget.
        if waiting.get() {
            Timer::after(Duration::from_millis(crate::gateway::MAX_WAIT_MS)).await;
        }
        None
    };
    let connect = async {
        let stream = crate::endpoint::handshake(tls, socket).await?;
        start(&shared, &auth, stream, &waiting).await
    };
    if let Some((socket, session)) = timeout.or(connect).await {
        let mut scope = shared.for_session(session);
        scope.draft_author = auth.draft_author(session);
        scope.apps = auth.apps(session);
        scope.proposer = auth.proposer(session);
        let peer = connection::run(Arc::new(scope), socket);
        if let Some(expiry) = session.expiry {
            let Some(watch) = auth.watch(session) else {
                return;
            };
            let mut revoked = std::pin::pin!(watch.recv());
            let mut timer = std::pin::pin!(Timer::at(expiry.deadline));
            let mut peer = std::pin::pin!(peer);
            std::future::poll_fn(|cx| {
                if !expiry.live()
                    || timer.as_mut().poll(cx).is_ready()
                    || revoked.as_mut().poll(cx).is_ready()
                {
                    return std::task::Poll::Ready(());
                }
                peer.as_mut().poll(cx)
            })
            .await;
        } else {
            peer.await;
        }
    }
}

async fn start(
    shared: &Shared,
    auth: &Store,
    mut socket: Stream,
    waiting: &Cell<bool>,
) -> Option<(Socket, Session)> {
    let mut bytes = Vec::with_capacity(1024);
    let (reply, consumed, origin) = loop {
        let mut part = [0; 2048];
        let count = socket.read(&mut part).await.ok()?;
        if count == 0 {
            return None;
        }
        bytes.extend_from_slice(&part[..count]);
        let mut headers = [httparse::EMPTY_HEADER; 48];
        let mut request = httparse::Request::new(&mut headers);
        match request.parse(&bytes) {
            Ok(httparse::Status::Complete(n)) if n <= MAX_HEADER => {
                let (reply, origin) = match Request::parse(shared, &request, waiting) {
                    Ok(req) => (
                        req.route(shared, auth, &mut socket, &bytes[n..]).await,
                        req.origin.map(str::to_owned),
                    ),
                    Err(error) => (Err(error), None),
                };
                // Both parsing and routing can reject a request before reading its body.
                // Closing with unread bytes can discard the 403 on macOS.
                if matches!(reply, Err(Error::Forbidden))
                    && matches!(request.method, Some("POST" | "PUT" | "PATCH"))
                    && let Some(length) = request
                        .headers
                        .iter()
                        .find(|h| h.name.eq_ignore_ascii_case("content-length"))
                        .and_then(|h| std::str::from_utf8(h.value).ok())
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|len| *len <= MAX_HEADER)
                    && let Some(remaining) = length.checked_sub(bytes.len() - n)
                    && remaining > 0
                {
                    let mut discard = vec![0; remaining];
                    let drain = async {
                        let _ = socket.read_exact(&mut discard).await;
                    };
                    let cutoff = async {
                        Timer::after(Duration::from_millis(250)).await;
                    };
                    drain.or(cutoff).await;
                }
                break (reply, n, origin);
            }
            Ok(httparse::Status::Partial) if bytes.len() < MAX_HEADER => continue,
            _ => break (Err(Error::Bad), bytes.len(), None),
        }
    };
    if let Ok(Response::Upgrade(accept, session)) = reply {
        let head = format!(
            "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        socket.write_all(head.as_bytes()).await.ok()?;
        let limit = if session.access.operate {
            MAX_UPLOAD
        } else {
            MAX_FRAME
        };
        let limits = WebSocketConfig::default()
            .max_message_size(Some(limit))
            .max_frame_size(Some(limit));
        let rest = bytes.split_off(consumed);
        return Some((
            WebSocketStream::from_partially_read(socket, rest, Role::Server, Some(limits)).await,
            session,
        ));
    }
    if let Ok(Response::Web(asset)) = reply {
        let _ = asset.send(&mut socket).await;
        let _ = socket.close().await;
        return None;
    }
    let mut cors = origin.map_or_else(String::new, |origin| {
        format!("Access-Control-Allow-Origin: {origin}\r\nVary: Origin\r\n")
    });
    let mut media = "application/json";
    let (status, body) = match reply {
        Ok(Response::Http(response)) => {
            media = response.content_type;
            cors.push_str(&response.headers);
            (response.status, response.body)
        }
        Ok(Response::Json(data)) => match encode(&data,MAX_REPLY) {
            Ok(text) => ("200 OK",text),
            Err(()) => ("503 Service Unavailable",String::new()),
        },
        Ok(Response::Encoded(text)) => ("200 OK",text),
        Ok(Response::Preflight) => {
            cors.push_str("Access-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: authorization, content-type, b3, traceparent, x-t3-orchestration-protocol\r\n");
            ("204 No Content", String::new())
        }
        Err(Error::Invalid(reason)) => (
            "400 Bad Request",
            json!({
                "_tag":"EnvironmentRequestInvalidError","code":"invalid_request","reason":reason,
                "traceId":Uuid::new_v4().to_string(),
            })
            .to_string(),
        ),
        Err(Error::Unauthorized(reason)) => (
            "401 Unauthorized",
            json!({
                "_tag":"EnvironmentAuthInvalidError","code":"auth_invalid","reason":reason,
                "traceId":Uuid::new_v4().to_string(),
            })
            .to_string(),
        ),
        Err(Error::ThreadMissing) => (
            "404 Not Found",
            json!({
                "_tag":"EnvironmentResourceNotFoundError","code":"not_found","reason":"thread_not_found",
                "traceId":Uuid::new_v4().to_string(),
            })
            .to_string(),
        ),
        Err(Error::Forbidden) => ("403 Forbidden", String::new()),
        Err(Error::Missing) => ("404 Not Found", String::new()),
        Err(Error::Busy) => ("503 Service Unavailable", String::new()),
        _ => ("400 Bad Request", String::new()),
    };
    write_head(&mut socket, status, &cors, media, body.len() as u64)
        .await
        .ok()?;
    let _ = socket.write_all(body.as_bytes()).await;
    let _ = socket.close().await;
    None
}

async fn write_head(
    socket: &mut Stream,
    status: &str,
    headers: &str,
    media: &str,
    length: u64,
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Type: {media}\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
    );
    socket.write_all(head.as_bytes()).await
}

struct Reply {
    status: &'static str,
    headers: String,
    content_type: &'static str,
    body: String,
}

enum Response {
    Http(Reply),
    Web(web::Asset),
    Json(Value),
    Encoded(String),
    Upgrade(String, Session),
    Preflight,
}

enum Error {
    Bad,
    Invalid(&'static str),
    Unauthorized(&'static str),
    Forbidden,
    ThreadMissing,
    Missing,
    Busy,
}

impl From<ExchangeError> for Error {
    fn from(error: ExchangeError) -> Self {
        match error {
            ExchangeError::Invalid => Error::Unauthorized("invalid_credential"),
            ExchangeError::Scope => Error::Invalid("scope_not_granted"),
            ExchangeError::Busy => Error::Busy,
        }
    }
}

// The shared client negotiates a protocol, then appends optional optimizations
// and telemetry. Keep single-chunk ACKs and complete JSON frames.
fn rpc_ticket(path: &str) -> Result<Option<&str>, Error> {
    let query = path.strip_prefix("/ws?").ok_or(Error::Missing)?;
    let mut seen = std::collections::HashSet::new();
    let mut ticket = None;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').ok_or(Error::Missing)?;
        if !seen.insert(key) {
            return Err(Error::Missing);
        }
        match key {
            "wsTicket" => ticket = Some(value),
            "orchestrationProtocol" if value == "2" => {}
            "frameParts" if value == "1" => {}
            "ackWindow" if value.parse::<u16>().is_ok() => {}
            "clientCapabilities"
            | "clientSurface"
            | "clientAppVersion"
            | "clientDeviceType"
            | "clientOs"
            | "clientWebDeployment"
            | "clientBrowser"
            | "clientOsMajorVersion"
            | "clientDeviceModel"
            | "connectionMethod"
            | "clientLabs"
            | "clientOwner"
            | "clientDevice" => {}
            _ => return Err(Error::Missing),
        }
    }
    if !seen.contains("orchestrationProtocol") {
        return Err(Error::Missing);
    }
    Ok(ticket)
}

struct Request<'a> {
    method: &'a str,
    path: &'a str,
    headers: &'a [httparse::Header<'a>],
    origin: Option<&'a str>,
    same_site: bool,
    waiting: &'a Cell<bool>,
}

impl<'a> Request<'a> {
    fn one(&self, name: &str) -> Result<Option<&'a str>, Error> {
        let mut selected = self
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case(name));
        let first = selected.next();
        if selected.next().is_some() {
            return Err(Error::Bad);
        }
        first
            .map(|h| std::str::from_utf8(h.value).map_err(|_| Error::Bad))
            .transpose()
    }

    async fn read_body(socket: &mut Stream, rest: &[u8], length: usize) -> Result<Vec<u8>, Error> {
        if rest.len() > length {
            return Err(Error::Bad);
        }
        let mut body = vec![0; length];
        body[..rest.len()].copy_from_slice(rest);
        socket
            .read_exact(&mut body[rest.len()..])
            .await
            .map_err(|_| Error::Bad)?;
        Ok(body)
    }

    fn parse(
        shared: &Shared,
        raw: &'a httparse::Request<'_, '_>,
        waiting: &'a Cell<bool>,
    ) -> Result<Self, Error> {
        let mut req = Self {
            method: raw.method.ok_or(Error::Bad)?,
            path: raw.path.ok_or(Error::Bad)?,
            headers: raw.headers,
            origin: None,
            same_site: false,
            waiting,
        };
        if raw.version != Some(1)
            || req.one("transfer-encoding")?.is_some()
            || req.one("dpop")?.is_some()
            || (!matches!(req.one("content-length")?, None | Some("0"))
                && !(req.method == "POST"
                    && (matches!(req.path, "/oauth/token" | browser::PAIR | browser::LOGOUT)
                        || mcp::accepts_body(req.path)))
                && !(matches!(req.method, "POST" | "PUT" | "PATCH") && hooks::matches(req.path)))
        {
            return Err(Error::Bad);
        }
        let host = req.one("host")?.ok_or(Error::Bad)?;
        let expected = if let Some(public) = &shared.public_origin {
            if !public
                .strip_prefix("https://")
                .is_some_and(|authority| authority.eq_ignore_ascii_case(host))
            {
                return Err(Error::Forbidden);
            }
            public.to_string()
        } else if host == format!("127.0.0.1:{}", shared.port)
            || host.eq_ignore_ascii_case(&format!("localhost:{}", shared.port))
        {
            format!("http://{host}")
        } else {
            return Err(Error::Forbidden);
        };
        if shared.space().is_none() {
            return Err(Error::Forbidden);
        }
        req.origin = req.one("origin")?;
        req.same_site = req.origin == Some(expected.as_str());
        if let Some(origin) = req.origin
            && !matches!(
                origin,
                "https://app.t3.codes" | "t3code://app" | "t3code-dev://app"
            )
            && !req.same_site
        {
            return Err(Error::Forbidden);
        }
        Ok(req)
    }

    // Some native socket libraries send the server's own origin even when
    // the HTTP ticket request had none.
    fn browser(&self) -> Option<&str> {
        self.origin.filter(|_| !self.same_site)
    }

    fn bearer(&self, auth: &Store) -> Result<Session, Error> {
        let header = self
            .one("authorization")?
            .ok_or(Error::Unauthorized("missing_credential"))?;
        header
            .split_once(' ')
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .and_then(|(_, token)| auth.authenticate(token))
            .ok_or(Error::Unauthorized("invalid_credential"))
    }

    async fn read_entity(
        &self,
        media: &str,
        max: usize,
        socket: &mut Stream,
        rest: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let kind = self
            .one("content-type")?
            .and_then(|s| s.split(';').next())
            .ok_or(Error::Bad)?;
        if !kind.trim().eq_ignore_ascii_case(media) || self.one("content-encoding")?.is_some() {
            return Err(Error::Bad);
        }
        let length = self
            .one("content-length")?
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| (1..=max).contains(n) && rest.len() <= *n)
            .ok_or(Error::Bad)?;
        Self::read_body(socket, rest, length).await
    }

    async fn route(
        &self,
        shared: &Shared,
        auth: &Store,
        socket: &mut Stream,
        rest: &[u8],
    ) -> Result<Response, Error> {
        const ENVIRONMENT: &str = "/.well-known/t3/environment";
        const TOKEN: &str = "/oauth/token";
        const SESSION: &str = "/api/auth/session";
        const TICKET: &str = "/api/auth/websocket-ticket";
        const RPC: &str = "/api/auth/websocket-ticket/rpc";

        if hooks::matches(self.path) {
            return self.webhook(shared, socket, rest).await;
        }
        if mcp::matches_path(self.path) {
            return self.mcp(shared, auth, socket, rest).await;
        }

        match (self.method, self.path) {
            ("OPTIONS", path)
                if self.origin.is_some()
                    && (matches!(path, ENVIRONMENT | SESSION | TICKET | RPC | TOKEN)
                        || snapshot::route(path)) =>
            {
                let method = if matches!(self.path, TICKET | RPC | TOKEN) {
                    "POST"
                } else {
                    "GET"
                };
                if self.one("access-control-request-method")? != Some(method) {
                    return Err(Error::Bad);
                }
                Ok(Response::Preflight)
            }
            ("GET", ENVIRONMENT) => Ok(Response::Json(shared.descriptor())),
            ("POST", TOKEN) => {
                if self.one("authorization")?.is_some() {
                    return Err(Error::Bad);
                }
                let body = self
                    .read_entity("application/x-www-form-urlencoded", 4096, socket, rest)
                    .await?;
                oauth::exchange(auth, &body)
            }
            ("POST", browser::PAIR) if shared.web.is_some() => {
                self.pair_browser(shared, auth, socket, rest).await
            }
            ("POST", browser::LOGOUT) if shared.web.is_some() => {
                self.logout_browser(shared, auth, socket, rest).await
            }
            ("GET", path) if path.starts_with(browser::FRAME) && shared.web.is_some() => {
                self.app_frame(shared, auth).await
            }
            ("GET", SESSION) => {
                let Some(session) = self.client_session(shared, auth)? else {
                    return Ok(Response::Json(
                        json!({"authenticated":false, "auth":shared.auth_descriptor()}),
                    ));
                };
                // Standard clients validate the full descriptor with excess keys rejected.
                // Negotiate native extensions only for this authenticated session.
                let mut features = Vec::new();
                if session.guest {
                    features.push("guest-v1");
                    if auth.proposer(session).is_some() {
                        features.push("guest-proposals-v1");
                    }
                } else if session.access.changes {
                    features.push("saved-changes-v1");
                }
                if session.access.workflows && !session.guest {
                    features.push("project-workflows-v1");
                }
                if session.access.mcp_apps && session.access.operate && !session.guest {
                    features.push("mcp-apps-v1");
                }
                if session.access.operate {
                    features.extend(["question-uploads-v1", "message-files-v1", "topic-snooze-v1"]);
                    if shared.permits_copy() {
                        features.push("thread-copy-v1");
                    }
                }
                if session.access.read_issues() && !session.guest {
                    features.push("project-issues-v1");
                    if session.access.edit_issues {
                        features.push("project-issue-edits-v1");
                    }
                }
                let headers = if features.is_empty() {
                    String::new()
                } else {
                    format!("X-Orbit-Features: {}\r\n", features.join(", "))
                };
                Ok(Response::Http(Reply {
                    status: "200 OK",
                    content_type: "application/json",
                    headers,
                    body: session.grants(shared).to_string(),
                }))
            }
            ("POST", "/api/auth/logout") => {
                // Native clients can end their own temporary login. The
                // controller, unlike a paired device, owns the listener.
                let session = self.bearer(auth)?;
                if session.expiry.is_none()
                    || !auth
                        .revoke(crate::CredentialKind::Session, &session.id.to_string())
                        .map_err(|_| Error::Busy)?
                {
                    return Err(Error::Forbidden);
                }
                Ok(Response::Json(json!({"authenticated":false})))
            }
            ("POST", TICKET | RPC) => {
                let session = self.bearer(auth)?;
                Ok(Response::Json(
                    auth.issue(session, self.browser()).ok_or(Error::Busy)?,
                ))
            }
            ("GET", path) if snapshot::route(path) => {
                let session = self
                    .client_session(shared, auth)?
                    .ok_or(Error::Unauthorized("invalid_credential"))?;
                if path != "/api/projects" && self.one("x-t3-orchestration-protocol")? != Some("2")
                {
                    return Err(Error::Bad);
                }
                snapshot::read(&shared.for_session(session), path).await
            }
            ("GET", path) if path.starts_with("/ws?") => {
                if let Some(ticket) = rpc_ticket(path)? {
                    if self.one("authorization")?.is_some() {
                        return Err(Error::Bad);
                    }
                    let accept = self.upgrade()?;
                    let session = auth
                        .redeem(ticket, self.browser())
                        .ok_or(Error::Unauthorized("invalid_credential"))?;
                    Ok(Response::Upgrade(accept, session))
                } else {
                    if self.browser().is_some() {
                        return Err(Error::Forbidden);
                    }
                    let session = self
                        .client_session(shared, auth)?
                        .ok_or(Error::Unauthorized("invalid_credential"))?;
                    Ok(Response::Upgrade(self.upgrade()?, session))
                }
            }
            ("GET" | "HEAD", _) => {
                let web = shared.web.as_ref().ok_or(Error::Missing)?;
                if self.browser().is_some() {
                    return Err(Error::Forbidden);
                }
                web.serve(self.path, self.method == "HEAD")
                    .map(Response::Web)
            }
            _ => Err(Error::Missing),
        }
    }

    fn upgrade(&self) -> Result<String, Error> {
        let key = self.one("sec-websocket-key")?.ok_or(Error::Bad)?;
        let upgrade = self.one("connection")?.is_some_and(|tokens| {
            tokens
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
        });
        if !upgrade
            || !self
                .one("upgrade")?
                .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
            || self.one("sec-websocket-version")? != Some("13")
            || key.len() != 24
            || !key.ends_with("==")
            || !key.as_bytes()[..22]
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        {
            return Err(Error::Bad);
        }
        Ok(derive_accept_key(key.as_bytes()))
    }
}
