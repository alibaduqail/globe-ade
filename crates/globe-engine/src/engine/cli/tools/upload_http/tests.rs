use super::listen;
use std::{
    io::{Read, Write},
    net::{Shutdown, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(3);

fn prepare(
    size: usize,
    valid: impl Fn() -> bool + Send + 'static,
) -> (String, mpsc::Receiver<Vec<u8>>) {
    let (send, received) = mpsc::channel();
    let url = listen(size, valid, move |bytes| {
        send.send(bytes).map_err(|e| e.to_string())
    })
    .unwrap();
    (url, received)
}

fn location(url: &str) -> (&str, &str) {
    let url = url.strip_prefix("http://").unwrap();
    let (host, path) = url.split_at(url.find('/').unwrap());
    assert!(host.starts_with("127.0.0.1:"));
    assert!(path.starts_with("/api/attachments/upload/"));
    (host, path)
}

fn connect(host: &str) -> TcpStream {
    let stream = TcpStream::connect_timeout(&host.parse().unwrap(), TIMEOUT).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(TIMEOUT)).unwrap();
    stream
}

fn response(mut stream: TcpStream) -> String {
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    reply
}

#[test]
fn posts_exact_binary_bytes_once() {
    let body = b"\0\xff\r\n\r\n".repeat(5000);
    let (url, received) = prepare(body.len(), || true);
    let (host, path) = location(&url);
    let mut stream = connect(host);
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: 30000\r\n\r\n"
    )
    .unwrap();
    stream.write_all(&body).unwrap();
    assert!(response(stream).starts_with("HTTP/1.1 204 "));
    assert_eq!(received.try_recv().unwrap(), body);
    assert!(TcpStream::connect(host).is_err());
}

#[test]
fn rejects_misdirected_or_malformed_posts_without_consuming_the_upload() {
    let (url, received) = prepare(3, || true);
    let (host, path) = location(&url);
    let post = format!("POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: 3\r\n");
    for request in [
        post.replace("POST", "PUT"),
        post.replace(path, "/api/attachments/upload/other"),
        post.replace(host, "localhost"),
        format!("{post}Origin: null\r\n"),
        format!("{post}Authorization: Bearer wrong\r\n"),
        format!("{post}hOsT: {host}\r\n"),
        post.replace("Content-Length: 3\r\n", ""),
        post.replace("Length: 3", "Length: 4"),
        format!("{post}content-length: 3\r\n"),
        format!("{post}Transfer-Encoding: chunked\r\n"),
        format!("{post}Content-Encoding: gzip\r\n"),
        format!("{post}Expect: unknown\r\n"),
    ] {
        let mut stream = connect(host);
        stream
            .write_all(format!("{request}\r\nbad").as_bytes())
            .unwrap();
        assert!(response(stream).starts_with("HTTP/1.1 4"));
    }
    let mut truncated = connect(host);
    truncated
        .write_all(format!("{post}\r\nab").as_bytes())
        .unwrap();
    truncated.shutdown(Shutdown::Write).unwrap();
    assert!(response(truncated).starts_with("HTTP/1.1 4"));
    let mut stream = connect(host);
    stream
        .write_all(format!("{post}\r\nyes").as_bytes())
        .unwrap();
    assert!(response(stream).starts_with("HTTP/1.1 204 "));
    assert_eq!(received.try_recv().unwrap(), b"yes");
}

#[test]
fn delivery_failure_closes_the_route_without_exposing_private_details() {
    let url = listen(3, || true, |_| Err("private detail".into())).unwrap();
    let (host, path) = location(&url);
    let mut stream = connect(host);
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: 3\r\n\r\nraw"
    )
    .unwrap();
    let reply = response(stream);
    assert!(reply.starts_with("HTTP/1.1 4"));
    assert!(!reply.contains("private detail"));
    assert!(!reply.contains(path));
    assert!(TcpStream::connect(host).is_err());
}

#[test]
fn cancellation_stops_a_pending_body_even_when_the_client_finishes_it() {
    const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";
    for finish in [false, true] {
        let valid = Arc::new(AtomicBool::new(true));
        let active = valid.clone();
        let (url, received) = prepare(3, move || active.load(Ordering::Acquire));
        let (host, path) = location(&url);
        let mut stream = connect(host);
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: 3\r\nExpect: 100-continue\r\n\r\n"
        )
        .unwrap();
        let mut reply = [0; CONTINUE.len()];
        stream.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, CONTINUE);
        valid.store(false, Ordering::Release);
        if finish {
            let _ = stream.write_all(b"end");
        }
        assert_eq!(
            received.recv_timeout(TIMEOUT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
