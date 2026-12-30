use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::fd::AsFd,
    thread,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

const UNAVAILABLE: &str = "Couldn’t open a local attachment upload.";
const CONNECTIONS: usize = 16;
const HEAD: usize = 16 * 1024;
const RECHECK: Duration = Duration::from_millis(250);

struct Upload {
    host: String,
    path: Zeroizing<String>,
    size_bytes: usize,
}

pub(super) fn listen(
    size_bytes: usize,
    valid: impl Fn() -> bool + Send + 'static,
    deliver: impl FnOnce(Vec<u8>) -> Result<(), String> + Send + 'static,
) -> Result<String, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| UNAVAILABLE)?;
    listener.set_nonblocking(true).map_err(|_| UNAVAILABLE)?;
    let upload = Upload {
        host: listener.local_addr().map_err(|_| UNAVAILABLE)?.to_string(),
        path: Zeroizing::new(format!(
            "/api/attachments/upload/{}",
            Uuid::new_v4().simple()
        )),
        size_bytes,
    };
    let url = format!("http://{}{}", upload.host, upload.path.as_str());
    let expires = Instant::now() + Duration::from_secs(300);
    thread::Builder::new()
        .name("MCP attachment upload".into())
        .spawn(move || {
            let active = || Instant::now() < expires && valid();
            for _ in 0..CONNECTIONS {
                if !readable(&listener, active) {
                    break;
                }
                let Ok((mut stream, peer)) = listener.accept() else {
                    break;
                };
                if !peer.ip().is_loopback() || stream.set_nonblocking(true).is_err() {
                    continue;
                }
                let until = Instant::now() + Duration::from_secs(6);
                let live = || Instant::now() < until && active();
                let Some(bytes) = upload.read(&stream, &live) else {
                    reply(&mut stream, "400 Bad Request");
                    continue;
                };
                drop(listener);
                if live() && deliver(bytes).is_ok() {
                    reply(&mut stream, "204 No Content");
                } else {
                    reply(&mut stream, "400 Bad Request");
                }
                return;
            }
        })
        .map_err(|_| UNAVAILABLE)?;
    Ok(url)
}

fn readable(socket: &impl AsFd, mut valid: impl FnMut() -> bool) -> bool {
    let mut fds = [PollFd::new(socket, PollFlags::IN)];
    let Ok(wait) = Timespec::try_from(RECHECK) else {
        return false;
    };
    while valid() {
        match poll(&mut fds, Some(&wait)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => return true,
            Err(_) => break,
        }
    }
    false
}

impl Upload {
    fn read(&self, mut stream: &TcpStream, live: &impl Fn() -> bool) -> Option<Vec<u8>> {
        // Checking the agent turn takes engine locks. Don't take them for every packet.
        let mut next_check = Instant::now();
        let mut current = || {
            let now = Instant::now();
            if now < next_check {
                return true;
            }
            next_check = now + RECHECK;
            live()
        };
        let mut input = stream;
        let mut receive = |buffer: &mut [u8]| {
            if !readable(input, &mut current) {
                return None;
            }
            input.read(buffer).ok().filter(|&n| n != 0)
        };
        let mut buffer = Zeroizing::new([0u8; HEAD]);
        let mut len = 0usize;
        let offset = loop {
            let start = len.saturating_sub(3);
            len += receive(&mut buffer[len..])?;
            if let Some(i) = buffer[start..len].windows(4).position(|b| b == b"\r\n\r\n") {
                break start + i + 4;
            }
            if len == HEAD {
                return None;
            }
        };
        let expect_continue = self.validate_headers(&buffer[..offset])?;
        if len - offset > self.size_bytes || !live() {
            return None;
        }
        if expect_continue {
            stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").ok()?;
        }
        let mut body = Vec::with_capacity(self.size_bytes);
        body.extend_from_slice(&buffer[offset..len]);
        while body.len() < self.size_bytes {
            let n = receive(&mut buffer[..])?;
            if n > self.size_bytes - body.len() {
                return None;
            }
            body.extend_from_slice(&buffer[..n]);
        }
        Some(body)
    }

    fn validate_headers(&self, head: &[u8]) -> Option<bool> {
        let mut fields = [httparse::EMPTY_HEADER; 48];
        let mut request = httparse::Request::new(&mut fields);
        if request.parse(head).ok()? != httparse::Status::Complete(head.len())
            || request.method != Some("POST")
            || !bool::from(request.path?.as_bytes().ct_eq(self.path.as_bytes()))
        {
            return None;
        }
        let mut headers = BTreeMap::new();
        for field in request.headers.iter() {
            if headers
                .insert(field.name.to_ascii_lowercase(), field.value)
                .is_some()
            {
                return None;
            }
        }
        if headers.contains_key("origin")
            || headers.contains_key("authorization")
            || headers.contains_key("transfer-encoding")
            || headers.contains_key("content-encoding")
            || *headers.get("host")? != self.host.as_bytes()
            || *headers.get("content-length")? != self.size_bytes.to_string().as_bytes()
        {
            return None;
        }
        match headers.get("expect") {
            None => Some(false),
            Some(value) if value.eq_ignore_ascii_case(b"100-continue") => Some(true),
            _ => None,
        }
    }
}

fn reply(stream: &mut TcpStream, status: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n"
    );
}
