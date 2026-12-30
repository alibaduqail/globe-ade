//! Only the loopback listener announced on the spawned CLI's stdout is usable.
use async_io::{Async, Timer};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use futures_lite::{
    Stream,
    future::FutureExt,
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    stream,
};
use serde_json::Value;
use std::{
    io::{self, Error},
    net::{Ipv4Addr, SocketAddrV4, TcpStream},
    time::Duration,
};
use zeroize::Zeroizing;

const HEADERS: usize = 32 * 1024;
const LIMIT: usize = 8 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone)]
pub(super) struct Client {
    address: SocketAddrV4,
    auth: Zeroizing<String>,
}

fn invalid() -> Error {
    Error::other("The local OpenCode server returned an invalid or oversized response.")
}

pub(super) async fn bounded<T>(task: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    task.or(async {
        Timer::after(TIMEOUT).await;
        Err(Error::other("The local OpenCode server timed out."))
    })
    .await
}

impl Client {
    pub(super) fn from_announcement(line: &str, password: &str) -> Option<Self> {
        let line = line.to_ascii_lowercase();
        let raw = line
            .split_once("server listening on")?
            .1
            .split_whitespace()
            .next()?;
        let address: SocketAddrV4 = raw
            .strip_prefix("http://")?
            .trim_end_matches('/')
            .parse()
            .ok()?;
        if address.ip() != &Ipv4Addr::LOCALHOST || address.port() == 0 {
            return None;
        }
        let plain = Zeroizing::new(format!("opencode:{password}"));
        Some(Self {
            address,
            auth: Zeroizing::new(BASE64_STANDARD.encode(plain.as_bytes())),
        })
    }

    pub(super) async fn call(
        &self,
        method: &str,
        path: &str,
        data: Option<Value>,
    ) -> io::Result<Value> {
        bounded(self.dispatch(method, path, data, false)).await
    }

    pub(super) async fn dispatch(
        &self,
        method: &str,
        path: &str,
        data: Option<Value>,
        missing_ok: bool,
    ) -> io::Result<Value> {
        let mut body = self.open(method, path, data, false).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = body.chunk().await? {
            if bytes.len() + chunk.len() > LIMIT {
                return Err(invalid());
            }
            bytes.extend(chunk);
        }
        let reply: Value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).map_err(|_| invalid())?
        };
        if !(200..300).contains(&body.status) {
            if missing_ok
                && reply["_tag"] == "CommandExecutionError"
                && reply["message"] == "No goal is set."
            {
                return Ok(Value::Null);
            }
            return Err(Error::other(format!(
                "OpenCode rejected the request (HTTP {}).",
                body.status
            )));
        }
        Ok(reply)
    }

    pub(super) async fn events(&self) -> io::Result<impl Stream<Item = io::Result<Value>> + use<>> {
        let body = bounded(self.open("GET", "/api/event", None, true)).await?;
        if body.status != 200 {
            return Err(invalid());
        }
        let events = Events {
            body,
            buf: Vec::new(),
            read: 0,
        };
        // Keep a partially read chunk alive while a permission answer or Stop wins the race.
        Ok(stream::try_unfold(events, |mut events| async move {
            let event = events.next().await?;
            Ok(Some((event, events)))
        }))
    }

    async fn open(
        &self,
        method: &str,
        path: &str,
        data: Option<Value>,
        events: bool,
    ) -> io::Result<Body> {
        if !path.starts_with("/api/") || path.bytes().any(|b| !(33..=126).contains(&b)) {
            return Err(invalid());
        }
        let payload = data
            .map(|v| serde_json::to_vec(&v))
            .transpose()?
            .unwrap_or_default();
        if payload.len() > super::super::LINE_LIMIT as usize {
            return Err(Error::other("The message exceeds OpenCode’s 16 MiB limit."));
        }
        let mut socket = Async::<TcpStream>::connect(self.address).await?;
        let accept = if events {
            "text/event-stream"
        } else {
            "application/json"
        };
        let header = Zeroizing::new(format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Basic {}\r\nAccept: {accept}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.address,
            self.auth.as_str(),
            payload.len()
        ));
        socket.write_all(header.as_bytes()).await?;
        socket.write_all(&payload).await?;
        let mut reader = BufReader::new(socket);
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            if (&mut reader)
                .take((HEADERS - head.len()) as u64)
                .read_until(b'\n', &mut head)
                .await?
                == 0
            {
                return Err(invalid());
            }
        }
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut response = httparse::Response::new(&mut headers);
        if !response.parse(&head).is_ok_and(|s| s.is_complete()) {
            return Err(invalid());
        }
        let status = response.code.ok_or_else(invalid)?;
        let mut framing = Framing::Eof;
        for header in response.headers.iter() {
            if header.name.eq_ignore_ascii_case("content-length") {
                if !matches!(framing, Framing::Eof) {
                    return Err(invalid());
                }
                let n = std::str::from_utf8(header.value)
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(invalid)?;
                framing = Framing::Length(n);
            } else if header.name.eq_ignore_ascii_case("transfer-encoding") {
                if !matches!(framing, Framing::Eof)
                    || !header.value.eq_ignore_ascii_case(b"chunked")
                {
                    return Err(invalid());
                }
                framing = Framing::Chunked;
            }
        }
        if status == 204 {
            framing = Framing::Length(0);
        }
        Ok(Body {
            reader,
            status,
            framing,
        })
    }
}

enum Framing {
    Length(usize),
    Chunked,
    Eof,
}

struct Body {
    reader: BufReader<Async<TcpStream>>,
    status: u16,
    framing: Framing,
}

impl Body {
    async fn chunk(&mut self) -> io::Result<Option<Vec<u8>>> {
        let len = match &mut self.framing {
            Framing::Length(n) => std::mem::take(n),
            Framing::Chunked => {
                let mut line = Vec::new();
                (&mut self.reader)
                    .take(1024)
                    .read_until(b'\n', &mut line)
                    .await?;
                match httparse::parse_chunk_size(&line) {
                    Ok(httparse::Status::Complete((_, len))) => {
                        usize::try_from(len).map_err(|_| invalid())?
                    }
                    _ => return Err(invalid()),
                }
            }
            Framing::Eof => {
                let mut buf = vec![0; 8192];
                let n = self.reader.read(&mut buf).await?;
                buf.truncate(n);
                return Ok((n > 0).then_some(buf));
            }
        };
        if len > LIMIT {
            return Err(invalid());
        }
        if len == 0 {
            return Ok(None);
        }
        let mut data = vec![0; len];
        self.reader.read_exact(&mut data).await?;
        if matches!(self.framing, Framing::Chunked) {
            let mut end = [0; 2];
            self.reader.read_exact(&mut end).await?;
            if end != *b"\r\n" {
                return Err(invalid());
            }
        }
        Ok(Some(data))
    }
}

struct Events {
    body: Body,
    buf: Vec<u8>,
    read: usize,
}

impl Events {
    async fn next(&mut self) -> io::Result<Value> {
        let mut data = Vec::new();
        let mut scanned = 0;
        loop {
            if let Some(end) = self.buf[self.read + scanned..]
                .iter()
                .position(|b| *b == b'\n')
            {
                let end = self.read + scanned + end;
                let raw = &self.buf[self.read..end];
                let line = raw.strip_suffix(b"\r").unwrap_or(raw);
                self.read = end + 1;
                scanned = 0;
                if line.is_empty() && !data.is_empty() {
                    return serde_json::from_slice(&data).map_err(|_| invalid());
                }
                if let Some(part) = line.strip_prefix(b"data:") {
                    if data.len() + part.len() + 1 > LIMIT {
                        return Err(invalid());
                    }
                    data.extend_from_slice(part);
                    data.push(b'\n');
                }
                continue;
            }
            self.buf.drain(..self.read);
            self.read = 0;
            scanned = self.buf.len();
            let chunk = self
                .body
                .chunk()
                .await?
                .ok_or_else(|| Error::other("OpenCode’s event stream closed."))?;
            if self.buf.len() + chunk.len() > LIMIT {
                return Err(invalid());
            }
            self.buf.extend(chunk);
        }
    }
}
