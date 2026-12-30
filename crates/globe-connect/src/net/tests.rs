#![allow(clippy::disallowed_methods)]

use super::*;
use crate::{
    Stopped,
    list::{Change, Kind, values},
    testing::{Kept, extend, household, known},
};
use async_io::block_on;
use futures_lite::future::zip;
use std::net::{Ipv4Addr, TcpListener};

async fn sockets() -> (Socket, Socket) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("port");
    let there = TcpStream::connect(listener.local_addr().expect("address")).expect("connect");
    let (here, _) = listener.accept().expect("accept");
    let wrap = |stream, role| {
        let stream = Stream::Plain(Async::new(stream).expect("socket"));
        let config = WebSocketConfig::default().write_buffer_size(0);
        WebSocketStream::from_raw_socket(stream, role, Some(config))
    };
    (
        wrap(there, Role::Client).await,
        wrap(here, Role::Server).await,
    )
}

type Ends = (Result<Sealed, Broken>, Result<(Sealed, Device), Broken>);

async fn meet(opener: &Members, computer: &Members) -> Ends {
    let (there, here) = sockets().await;
    let to = known("computer").keys.id().to_owned();
    zip(go_in(there, opener, &to), let_in(here, computer)).await
}

fn both() -> (Kept, Kept) {
    (
        Kept::new(known("phone"), household()),
        Kept::new(known("computer"), household()),
    )
}

#[test]
fn five_megabytes_go_each_way_over_real_sockets() {
    let (phone, computer) = both();
    block_on(async {
        let (opener, answerer) = meet(&phone.members, &computer.members).await;
        let (mut opener, (mut answerer, from)) = (opener.expect("in"), answerer.expect("in"));
        assert_eq!(from.name, "Test phone");
        let down: String = ('a'..='z').cycle().take(5 << 20).collect();
        let up: Vec<String> = (0..5).map(|n| format!("{n}").repeat(1 << 20)).collect();
        for text in &up {
            let (sent, got) = zip(opener.send(text.clone()), answerer.text()).await;
            sent.expect("sent");
            assert!(got.expect("open").as_ref() == Some(text));
        }
        let (sent, got) = zip(answerer.send(down.clone()), opener.text()).await;
        sent.expect("sent");
        assert!(got.expect("open") == Some(down));
        zip(opener.close(), async move {
            assert_eq!(answerer.text().await, Ok(None));
        })
        .await;
    });
}

#[test]
fn a_reader_that_stops_holds_the_writer_up_and_not_the_memory() {
    let (phone, computer) = both();
    block_on(async {
        let (opener, answerer) = meet(&phone.members, &computer.members).await;
        let (mut opener, (mut answerer, _)) = (opener.expect("in"), answerer.expect("in"));
        let text = "x".repeat(8 << 20);
        // The phone only sends, so it asks for nothing.
        let stuck = zip(answerer.send(text.clone()), async {
            for _ in 0..50 {
                opener.send("still here".into()).await.expect("room");
            }
        });
        let limit = async {
            Timer::after(Duration::from_millis(500)).await;
            None
        };
        assert!(async { Some(stuck.await) }.or(limit).await.is_none());
        assert_eq!(answerer.sending.len(), 1);
        assert!(answerer.sent <= 1 << 20, "{}", answerer.sent);

        // It reads again. What waited comes out whole, before anything newer.
        let next = answerer.send("next".into());
        let (sent, got) = zip(next, async { (opener.text().await, opener.text().await) }).await;
        sent.expect("sent");
        assert!(got.0 == Ok(Some(text)));
        assert_eq!(got.1, Ok(Some("next".into())));
        assert_eq!(answerer.text().await, Ok(Some("still here".into())));
    });
}

#[test]
fn each_side_learns_what_it_missed_and_keeps_it() {
    let (phone, tablet) = (known("phone"), known("tablet"));
    let mut longer = household();
    extend(&mut longer, &Change::Add(tablet.device.clone()), &phone);
    block_on(async {
        // The computer was off when the tablet joined.
        let (tablets, computer) = (
            Kept::new(tablet, longer.clone()),
            Kept::new(known("computer"), household()),
        );
        let (opened, let_in) = meet(&tablets.members, &computer.members).await;
        assert!(opened.is_ok());
        assert_eq!(let_in.expect("in").1.kind, Kind::Phone);
        let folder = computer.folder.path();
        let saved = Members::load(folder).expect("file").expect("joined");
        assert_eq!(saved.list().entries().len(), 4);

        // The phone was off.
        let phones = Kept::new(phone, household());
        let (opened, _) = meet(&phones.members, &computer.members).await;
        assert!(opened.is_ok());
        assert_eq!(phones.members.list().entries().len(), 4);

        // The tablet goes, and does not know it.
        computer.members.remove(known("tablet").keys.id());
        let (opened, let_in) = meet(&tablets.members, &computer.members).await;
        assert_eq!(opened.err(), Some(Broken::NotListed));
        assert_eq!(let_in.err(), Some(Broken::NotListed));

        // A computer that is switched off doesn't say that the phone was removed.
        computer.members.switch(false);
        let (opened, let_in) = meet(&phones.members, &computer.members).await;
        assert_eq!(opened.err(), Some(Broken::Lost));
        assert_eq!(let_in.err(), Some(Broken::Off));
    });
}

#[test]
fn a_stranger_cannot_stop_this_computer_and_a_second_list_does() {
    let phone = known("phone");
    let (mut one, mut two) = (household(), household());
    extend(&mut one, &Change::Add(known("tablet").device), &phone);
    let mut other = known("stranger").device;
    extend(&mut two, &Change::Add(other.clone()), &phone);
    block_on(async {
        let computer = Kept::new(known("computer"), one);
        other.name = "Stranger".into();
        let stranger = Kept::new(known("stranger"), two.clone());
        let (_, let_in) = meet(&stranger.members, &computer.members).await;
        assert!(let_in.is_err());
        assert_eq!(computer.members.stopped(), None);

        // The phone holds the second list. It sees that first, and goes.
        let phones = Kept::new(known("phone"), two);
        let (opened, let_in) = meet(&phones.members, &computer.members).await;
        assert_eq!(opened.err(), Some(Broken::Differs));
        assert_eq!(let_in.err(), Some(Broken::Lost));
        assert_eq!(computer.members.stopped(), None);

        // It is behind, so only the computer can see it.
        let longer = Change::Remove(vec![known("server").keys.id().to_owned()]);
        let mut list = computer.members.list();
        extend(&mut list, &longer, &phone);
        let news = values(list.entries());
        assert_eq!(computer.members.merge(&news), Ok(true));
        let behind = Kept::new(known("phone"), household());
        let (opened, _) = meet(&behind.members, &computer.members).await;
        assert!(opened.is_ok(), "one that is only behind is welcome");

        let mut forked = household();
        extend(&mut forked, &longer, &phone);
        let phones = Kept::new(known("phone"), forked);
        let (opened, let_in) = meet(&phones.members, &computer.members).await;
        assert!(opened.is_err());
        assert_eq!(let_in.err(), Some(Broken::Differs));
        assert_eq!(computer.members.stopped(), Some(Stopped::Forked));

        // Nor can a phone that was removed here, whatever the relay knows.
        let computer = Kept::new(known("computer"), household());
        assert_eq!(computer.members.merge(&news), Ok(true));
        computer.members.remove(phones.members.id());
        let (_, let_in) = meet(&phones.members, &computer.members).await;
        assert_eq!(let_in.err(), Some(Broken::Differs));
        assert_eq!(computer.members.stopped(), None);
    });
}

/// Answers one request after the other, and gives them back.
fn answers_all(answers: Vec<String>) -> (Relay, thread::JoinHandle<Vec<String>>) {
    use std::io::{Read, Write};
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("port");
    let port = listener.local_addr().expect("address").port();
    let served = thread::spawn(move || {
        let answer = |answer: String| {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = vec![0; 4096];
            let length = stream.read(&mut request).expect("request");
            stream.write_all(answer.as_bytes()).expect("write");
            String::from_utf8_lossy(&request[..length]).into_owned()
        };
        answers.into_iter().map(answer).collect()
    });
    let relay = Relay::at(&format!("http://127.0.0.1:{port}")).expect("address");
    (relay, served)
}

/// Answers one request with these bytes, each part in a packet of its own.
fn answers(parts: &'static [&'static str]) -> (Relay, thread::JoinHandle<String>) {
    use std::io::{Read, Write};
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("port");
    let port = listener.local_addr().expect("address").port();
    let served = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut request = vec![0; 4096];
        let length = stream.read(&mut request).expect("request");
        stream.set_nodelay(true).expect("option");
        for part in parts {
            stream.write_all(part.as_bytes()).expect("write");
            thread::sleep(Duration::from_millis(20));
        }
        String::from_utf8_lossy(&request[..length]).into_owned()
    });
    let relay = Relay::at(&format!("http://127.0.0.1:{port}")).expect("address");
    (relay, served)
}

#[test]
fn a_refusal_is_read_however_it_arrives() {
    let ticket = Ticket::new().expect("random");
    let cases: [(&[&str], Refused); 7] = [
        (
            &[
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: 40\r\n\r\n",
                r#"{"code":"not_signed_in","message":"No"}"#,
            ],
            Refused::NotSignedIn,
        ),
        (
            &[
                "HTTP/1.1 401 Unauthorized\r\nTransfer-Encoding: chunked\r\n\r\n26\r\n{\"code\":\"not_li",
                "sted\",\"message\":\"\"}\r\n0\r\n\r\n",
            ],
            Refused::NotListed,
        ),
        (
            &["HTTP/1.1 403 Forbidden\r\n\r\n{\"code\":\"not_invited\"}"],
            Refused::NotInvited,
        ),
        (
            &["HTTP/1.1 429 Too Many Requests\r\n\r\n"],
            Refused::TooMany,
        ),
        (&["HTTP/1.1 503 Unavailable\r\n\r\n<html>"], Refused::Other),
        (&["not HTTP at all\r\n\r\n"], Refused::Unreachable),
        // It switches without having read the key.
        (
            &[
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: AAAAAAAAAAAAAAAAAAAAAAAAAAA=\r\n\r\n",
            ],
            Refused::Unreachable,
        ),
    ];
    for (parts, expected) in cases {
        let (relay, served) = answers(parts);
        let refused = block_on(sign_in(&relay, &ticket)).err();
        assert_eq!(refused, Some(expected), "{parts:?}");
        let request = served.join().expect("served");
        assert!(
            request.starts_with("GET /v1/join HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains("\r\nAuthorization: Ticket "), "{request}");
    }
    // Nothing listens there any more.
    let (relay, served) = answers(&[""]);
    let _ = block_on(sign_in(&relay, &ticket));
    served.join().expect("served");
    let refused = block_on(sign_in(&relay, &ticket)).err();
    assert_eq!(refused, Some(Refused::Unreachable));
}

#[test]
fn the_relay_is_not_believed_about_a_clock_that_is_a_day_wrong() {
    let dir = tempfile::tempdir().expect("folder");
    let members = Members::join(
        dir.path(),
        known("computer").keys,
        "account".into(),
        "octocat".into(),
        household(),
    )
    .expect("saved");
    let hours = |hours: i64| crate::relay::now().saturating_add_signed(hours * 3_600_000);
    // The second answer is for the time that was put right.
    for (theirs, requests) in [
        (hours(23), 2),
        (hours(25), 1),
        (hours(-25), 1),
        (u64::MAX, 1),
    ] {
        let body = format!(r#"{{"code":"clock","message":"","now":{theirs}}}"#);
        let answer = format!("HTTP/1.1 401 Unauthorized\r\n\r\n{body}");
        let (relay, served) = answers_all(vec![answer; requests]);
        let refused = block_on(connect(&relay, &members)).err();
        let expected = [Refused::Clock, Refused::Other][requests - 1];
        assert_eq!(refused, Some(expected), "{theirs}");
        let signed = served.join().expect("served").pop().expect("a request");
        let at = signed
            .split("Authorization: Globe ")
            .nth(1)
            .expect("signed");
        let at: u64 = at
            .split('.')
            .nth(2)
            .expect("a time")
            .parse()
            .expect("a time");
        let believed = if requests == 2 { theirs } else { hours(0) };
        assert!(at.abs_diff(believed) < 60_000, "it signed for {at}");
    }
}
