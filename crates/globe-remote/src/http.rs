//! The request that comes before a WebSocket. Only a phone, or a person who
//! opened the pairing link, has a reason to send one.
//!
//! A web page in a browser on this computer can reach a loopback port too, also
//! under a name of its own that it points at 127.0.0.1. So the `Host` has to be
//! this computer's, and an `Origin` has to be the same address as the `Host`.

use async_tungstenite::tungstenite::handshake::derive_accept_key;

/// The most bytes and headers a request may have before it is dropped.
pub(crate) const REQUEST_BYTES: usize = 8 * 1024;
const HEADERS: usize = 48;

/// The names that always mean this computer.
const LOOPBACK: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];

/// What a request gets.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// The protocol. `head` switches to it, and `rest` came after the request.
    Socket { head: String, rest: Vec<u8> },
    /// A whole response, and then the connection closes.
    Page(String),
}

fn page(status: &str, line: &str) -> Answer {
    Answer::Page(format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n\
         {line}\n",
        line.len() + 1
    ))
}

/// The one value of a header, or nothing when it is absent or not text. Two of
/// them is a mistake that proxies and servers may read differently.
fn one<'a>(headers: &[httparse::Header<'a>], name: &str) -> Result<Option<&'a str>, ()> {
    let mut found = headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name));
    let value = found.next();
    if found.next().is_some() {
        return Err(());
    }
    value
        .map(|header| std::str::from_utf8(header.value).map_err(drop))
        .transpose()
}

/// `name[:port]`, with the name in lowercase.
fn address(text: &str) -> Option<(String, Option<u16>)> {
    let (name, port) = match text.rfind(':') {
        // The colons inside `[::1]` are part of the name.
        Some(colon) if !text[colon..].contains(']') => (&text[..colon], Some(&text[colon + 1..])),
        _ => (text, None),
    };
    let port = match port {
        Some(port) => Some(port.parse().ok()?),
        None => None,
    };
    let bracketed = name.starts_with('[') && name.ends_with(']');
    let plain = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    (plain || bracketed).then(|| (name.to_ascii_lowercase(), port))
}

/// Whether a browser or an app at `origin` is at the address it connects to.
fn same_origin(origin: &str, host: &(String, Option<u16>)) -> bool {
    let (default, rest) = if let Some(rest) = origin.strip_prefix("http://") {
        (80, rest)
    } else if let Some(rest) = origin.strip_prefix("https://") {
        (443, rest)
    } else {
        return false;
    };
    address(rest).is_some_and(|(name, port)| {
        name == host.0 && port.unwrap_or(default) == host.1.unwrap_or(default)
    })
}

fn has_word(value: Option<&str>, word: &str) -> bool {
    value.is_some_and(|value| {
        value
            .split(',')
            .any(|v| v.trim().eq_ignore_ascii_case(word))
    })
}

/// Reads the bytes received so far. Nothing means that more are needed.
/// `public` is the one name besides loopback that the caller set.
pub(crate) fn answer(received: &[u8], public: Option<&str>) -> Option<Answer> {
    let bad = || Some(page("400 Bad Request", "Bad request."));
    let mut headers = [httparse::EMPTY_HEADER; HEADERS];
    let mut request = httparse::Request::new(&mut headers);
    let length = match request.parse(received) {
        Ok(httparse::Status::Complete(length)) => length,
        Ok(httparse::Status::Partial) if received.len() < REQUEST_BYTES => return None,
        _ => return bad(),
    };
    let headers = &*request.headers;
    let (Ok(Some(host)), Ok(origin)) = (one(headers, "host"), one(headers, "origin")) else {
        return bad();
    };
    let host = address(host).filter(|(name, _)| {
        LOOPBACK.contains(&name.as_str()) || public.is_some_and(|public| public == name)
    });
    let Some(host) = host else {
        return Some(page("403 Forbidden", "Not this computer."));
    };
    if origin.is_some_and(|origin| !same_origin(origin, &host)) {
        return Some(page("403 Forbidden", "Not from this address."));
    }
    let get = request.method == Some("GET") && request.version == Some(1);
    let upgrade = has_word(one(headers, "upgrade").ok().flatten(), "websocket")
        && has_word(one(headers, "connection").ok().flatten(), "upgrade")
        && one(headers, "sec-websocket-version") == Ok(Some("13"));
    match request.path {
        Some("/ws") if get && upgrade => {
            let Ok(Some(key)) = one(headers, "sec-websocket-key") else {
                return bad();
            };
            let accept = derive_accept_key(key.as_bytes());
            Some(Answer::Socket {
                head: format!(
                    "HTTP/1.1 101 Switching Protocols\r\n\
                     Upgrade: websocket\r\n\
                     Connection: Upgrade\r\n\
                     Sec-WebSocket-Accept: {accept}\r\n\r\n"
                ),
                rest: received[length..].to_vec(),
            })
        }
        Some("/pair") if get => Some(page(
            "200 OK",
            "Open the Globe app on your phone and scan the code from inside it.",
        )),
        _ => Some(page("404 Not Found", "Not found.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(request: &str, public: Option<&str>) -> String {
        match answer(request.as_bytes(), public).expect("a whole request") {
            Answer::Socket { .. } => "101".into(),
            Answer::Page(page) => page[9..12].into(),
        }
    }

    fn upgrade(headers: &str) -> String {
        format!(
            "GET /ws HTTP/1.1\r\n{headers}Upgrade: websocket\r\nConnection: keep-alive, Upgrade\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        )
    }

    #[test]
    fn only_this_computer_and_its_own_origin_get_a_socket() {
        let public = Some("studio.tail-net.ts.net");
        for (headers, expected) in [
            ("Host: 127.0.0.1:8787\r\n", "101"),
            ("Host: localhost:8787\r\n", "101"),
            ("Host: [::1]:8787\r\n", "101"),
            // What React Native sends.
            (
                "Host: 127.0.0.1:8787\r\nOrigin: http://127.0.0.1:8787\r\n",
                "101",
            ),
            (
                "Host: studio.tail-net.ts.net\r\nOrigin: https://studio.tail-net.ts.net\r\n",
                "101",
            ),
            (
                "Host: Studio.Tail-Net.ts.net:443\r\nOrigin: https://studio.tail-net.ts.net\r\n",
                "101",
            ),
            (
                "Host: studio.tail-net.ts.net:8443\r\nOrigin: https://studio.tail-net.ts.net:8443\r\n",
                "101",
            ),
            // A name a hostile DNS server points at this computer.
            ("Host: evil.example:8787\r\n", "403"),
            ("Host: 127.0.0.1.evil.example\r\n", "403"),
            ("Host: localhost.evil.example\r\n", "403"),
            ("Host: studio.tail-net.ts.net.evil.example\r\n", "403"),
            ("Host: user@127.0.0.1\r\n", "403"),
            ("Host: 127.0.0.1:99999\r\n", "403"),
            // A web page from somewhere else, or from another port of this computer.
            (
                "Host: 127.0.0.1:8787\r\nOrigin: https://evil.example\r\n",
                "403",
            ),
            (
                "Host: 127.0.0.1:8787\r\nOrigin: http://127.0.0.1:3000\r\n",
                "403",
            ),
            (
                "Host: localhost:8787\r\nOrigin: http://127.0.0.1:8787\r\n",
                "403",
            ),
            ("Host: 127.0.0.1:8787\r\nOrigin: null\r\n", "403"),
            ("Host: 127.0.0.1:8787\r\nOrigin: file://\r\n", "403"),
            ("Host: 127.0.0.1\r\nHost: evil.example\r\n", "400"),
            (
                "Host: 127.0.0.1\r\nOrigin: http://127.0.0.1\r\nOrigin: http://evil.example\r\n",
                "400",
            ),
            ("", "400"),
        ] {
            assert_eq!(status(&upgrade(headers), public), expected, "{headers:?}");
        }
        let unset = upgrade("Host: studio.tail-net.ts.net\r\n");
        assert_eq!(status(&unset, None), "403");
    }

    #[test]
    fn a_web_request_gets_the_pairing_line_or_nothing() {
        let host = "Host: 127.0.0.1\r\n";
        for (line, expected) in [
            ("GET /pair", "200"),
            ("GET /", "404"),
            ("GET /ws", "404"),
            ("GET /pair?code=ABCD2345EFGH", "404"),
            ("POST /pair", "404"),
        ] {
            let request = format!("{line} HTTP/1.1\r\n{host}\r\n");
            assert_eq!(status(&request, None), expected, "{line}");
        }
        assert_eq!(answer(b"GET /pair HTTP/1.1\r\nHo", None), None);
        let endless = vec![b'a'; REQUEST_BYTES];
        assert!(matches!(answer(&endless, None), Some(Answer::Page(_))));
    }
}
