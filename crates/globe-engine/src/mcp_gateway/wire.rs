//! A bounded client, no redirects or environment proxies, and one request per
//! local connection. A provider can never supply the upstream origin or headers.
use super::{Result, endpoint};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    time::{Duration, Instant},
};
use ureq::{Agent, http::HeaderValue};

pub(super) const NETWORK: &str = "Couldn’t reach the approved MCP endpoint.";
const BAD: &str = "The local request was incomplete or unsupported.";
const HEAD: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);

// The native host allows 8s for transport in addition to the tool's wait.
pub(super) fn wait_timeout(frame: &Value) -> Option<Duration> {
    let id = frame.get("id")?;
    let params = &frame["params"];
    if !(id.is_string() || id.is_i64() || id.is_u64())
        || frame["method"] != "tools/call"
        || params["name"] != "t3_thread_wait"
    {
        return None;
    }
    let args = &params["arguments"];
    args["threadId"].as_str()?;
    let ms = match args.get("timeoutMs") {
        None => 30_000,
        Some(value) => value.as_u64()?,
    };
    if ms > 45_000 {
        return None;
    }
    let timeout = Duration::from_millis(ms) + Duration::from_secs(10);
    (timeout > TIMEOUT).then_some(timeout)
}

pub(super) fn post(
    agent: &Agent,
    url: &str,
    timeout: Option<Duration>,
) -> ureq::RequestBuilder<ureq::typestate::WithBody> {
    let post = agent.post(url);
    match timeout {
        Some(limit) => post.config().timeout_global(Some(limit)).build(),
        None => post,
    }
}

pub(super) fn version(value: &str) -> Option<HeaderValue> {
    if value.is_empty()
        || value.len() > 32
        || !value.bytes().all(|c| c == b'-' || c.is_ascii_digit())
    {
        return None;
    }
    HeaderValue::from_str(value).ok()
}

pub fn client(address: &str) -> Result<Agent> {
    let url = endpoint(address)?;
    let mut config = Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(TIMEOUT));
    if url.scheme() == "https" {
        config = config.tls_config(crate::http::native_tls().ok_or(NETWORK)?);
    }
    Ok(config.build().into())
}

pub fn incoming(socket: &TcpListener, wait: Duration) -> Result<Option<TcpStream>> {
    let mut fd = [PollFd::new(socket, PollFlags::IN)];
    let timeout = Timespec::try_from(wait).map_err(|_| BAD)?;
    match poll(&mut fd, Some(&timeout)) {
        Ok(0) | Err(rustix::io::Errno::INTR) => Ok(None),
        Ok(_) => socket
            .accept()
            .map(|(s, _)| Some(s))
            .map_err(|_| BAD.to_owned()),
        Err(_) => Err(BAD.into()),
    }
}

pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn read(stream: &mut TcpStream, max_body: usize) -> Result<Self> {
        let until = Instant::now() + Duration::from_secs(6);
        stream
            .set_write_timeout(Some(Duration::from_secs(4)))
            .map_err(|_| BAD)?;
        let mut bytes = vec![0u8; HEAD];
        let mut len = 0;
        let mut offset = None;
        let mut receive = |buffer: &mut [u8]| -> Result<usize> {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(BAD.into());
            }
            stream.set_read_timeout(Some(left)).map_err(|_| BAD)?;
            let n = stream.read(buffer).map_err(|_| BAD)?;
            if n == 0 {
                return Err(BAD.into());
            }
            Ok(n)
        };
        while len < HEAD {
            let before = len;
            len += receive(&mut bytes[len..])?;
            let start = before.saturating_sub(3);
            if let Some(i) = bytes[start..len].windows(4).position(|b| b == b"\r\n\r\n") {
                offset = Some(start + i + 4);
                break;
            }
        }
        let offset = offset.ok_or(BAD)?;
        let mut fields = [httparse::EMPTY_HEADER; 48];
        let mut request = httparse::Request::new(&mut fields);
        if request.parse(&bytes[..offset]).map_err(|_| BAD)? != httparse::Status::Complete(offset) {
            return Err(BAD.into());
        }
        let mut headers = BTreeMap::new();
        for field in request.headers.iter() {
            let value = std::str::from_utf8(field.value)
                .map_err(|_| BAD)?
                .to_owned();
            if headers
                .insert(field.name.to_ascii_lowercase(), value)
                .is_some()
            {
                return Err(BAD.into());
            }
        }
        let method = request.method.ok_or(BAD)?.to_owned();
        let path = request.path.ok_or(BAD)?.to_owned();
        let size = match headers.get("content-length") {
            Some(s) => s.parse::<usize>().map_err(|_| BAD)?,
            None => 0,
        };
        if headers.contains_key("transfer-encoding") || size > max_body || len - offset > size {
            return Err(BAD.into());
        }
        bytes.resize(offset + size, 0);
        while len < bytes.len() {
            len += receive(&mut bytes[len..])?;
        }
        let local = stream.local_addr().map_err(|_| BAD)?;
        if headers.get("host") != Some(&local.to_string()) {
            return Err(BAD.into());
        }
        Ok(Self {
            method,
            path,
            headers,
            body: bytes.split_off(offset),
        })
    }
}

pub(super) fn reply(stream: &mut TcpStream, status: u16, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status} Globe\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
}
