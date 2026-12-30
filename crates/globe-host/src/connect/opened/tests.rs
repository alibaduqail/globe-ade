//! A window's end, the other computer's end, and what lies between them: this
//! host's part and a stand-in for the relay.

#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use super::{Opened, THERE, far};
use crate::far::BACK;
use async_io::{Async, Timer, block_on};
use futures_lite::{FutureExt, future::poll_fn};
use globe_connect::{
    Sealed,
    list::Change,
    testing::{Kept, Streams, extend, household, known},
};
use std::{
    os::unix::net::UnixStream,
    sync::Arc,
    thread::{self, JoinHandle},
    time::Duration,
};

const PATIENCE: Duration = Duration::from_secs(30);

/// `None` if it takes too long.
fn within<T>(limit: Duration, work: impl Future<Output = T>) -> Option<T> {
    block_on(async { Some(work.await) }.or(async {
        Timer::after(limit).await;
        None
    }))
}

struct Host {
    streams: Streams,
    here: Kept,
    there: Kept,
    opened: Arc<Opened>,
}

/// One that is open, with both of its ends.
struct Line {
    window: Async<UnixStream>,
    far: Sealed,
    carrying: JoinHandle<()>,
}

impl Host {
    fn new() -> Self {
        let streams = Streams::default();
        let here = Kept::new(known("computer"), household());
        let there = Kept::new(known("server"), household());
        let opened = Opened::new(Arc::new(streams.relay()), here.members.clone());
        Self {
            streams,
            here,
            there,
            opened,
        }
    }

    /// Asks for this device. Returns the window's end.
    fn ask(&self, device: &str) -> (Async<UnixStream>, JoinHandle<()>) {
        let (window, host) = UnixStream::pair().unwrap();
        let (opened, device) = (self.opened.clone(), device.to_owned());
        let carrying = thread::spawn(move || opened.carry(host, &device));
        (Async::new(window).unwrap(), carrying)
    }

    #[track_caller]
    fn open(&self) -> Line {
        let (window, carrying) = self.ask(self.there.members.id());
        let relay = self.streams.relay();
        let accepted = within(PATIENCE, async {
            let stream = self.streams.opened.recv().await.unwrap();
            globe_connect::accept(&relay, &self.there.members, &stream).await
        });
        let (far, device) = accepted.expect("it was opened").unwrap();
        assert_eq!(device.id, self.here.members.id());
        Line {
            window,
            far,
            carrying,
        }
    }

    #[track_caller]
    fn refuses(&self, device: &str) {
        let (window, carrying) = self.ask(device);
        assert_eq!(heard(&window), None);
        carrying.join().unwrap();
        assert!(self.streams.opened.is_empty(), "it went to the relay");
    }
}

/// The next text in the window, or nothing once that end is closed.
#[track_caller]
fn heard(window: &Async<UnixStream>) -> Option<String> {
    let read = within(PATIENCE, far::read(window, BACK)).expect("still open");
    // What was not read when it closed is an error on some systems.
    read.unwrap_or(None)
}

#[track_caller]
fn say(window: &Async<UnixStream>, text: &str) {
    let said = within(PATIENCE, far::write(window, text)).expect("taken in time");
    said.unwrap();
}

impl Line {
    #[track_caller]
    fn heard_there(&mut self) -> Option<String> {
        let text = within(PATIENCE, self.far.text()).expect("still open");
        text.unwrap_or(None)
    }

    /// Both ends are over, and nothing goes on here.
    #[track_caller]
    fn ends(mut self) {
        assert_eq!(heard(&self.window), None);
        assert_eq!(self.heard_there(), None);
        self.carrying.join().unwrap();
    }
}

#[test]
fn texts_pass_both_ways_up_to_their_limits() {
    let host = Host::new();
    let mut line = host.open();
    let long = "a".repeat(THERE);
    for text in ["one", "two", &long, "three"] {
        say(&line.window, text);
        assert!(
            line.heard_there().as_deref() == Some(text),
            "{}",
            text.len()
        );
    }
    for text in ["one".to_owned(), "b".repeat(BACK), "three".to_owned()] {
        // The window reads while the other computer sends.
        let sent = text.clone();
        let mut far = line.far;
        let sending = thread::spawn(move || {
            within(PATIENCE, far.send(sent)).unwrap().unwrap();
            far
        });
        assert!(heard(&line.window) == Some(text));
        line.far = sending.join().unwrap();
    }

    // Its length alone ends it. No byte of such a text has to come.
    let length = u32::try_from(THERE + 1).unwrap().to_be_bytes();
    std::io::Write::write_all(&mut line.window.get_ref(), &length).unwrap();
    line.ends();

    let line = host.open();
    let Line {
        window,
        mut far,
        carrying,
    } = line;
    let sending = thread::spawn(move || {
        within(PATIENCE, far.send("b".repeat(BACK + 1)))
            .unwrap()
            .unwrap();
        // Keep this end open so that only the host can end the line.
        far
    });
    assert_eq!(heard(&window), None);
    carrying.join().unwrap();
    let _far = sending.join().unwrap();
}

#[test]
fn a_window_that_does_not_read_makes_the_other_computer_wait() {
    const TEXT: usize = 100 << 10;
    let numbered = |number: usize| format!("{number} {}", "a".repeat(TEXT));
    let host = Host::new();
    let mut line = host.open();
    let mut sent = 0;
    // Until one doesn't go out. That one goes on later.
    loop {
        let went = within(Duration::from_millis(500), line.far.send(numbered(sent)));
        sent += 1;
        match went {
            Some(went) => went.unwrap(),
            None => break,
        }
        assert!(sent * TEXT < 4 << 20, "nobody waits");
    }
    // The way there is still open.
    say(&line.window, "from the window");
    let text = within(PATIENCE, poll_fn(|cx| line.far.poll_text(cx)));
    assert_eq!(text.unwrap().unwrap().as_deref(), Some("from the window"));

    let Line {
        window,
        mut far,
        carrying,
    } = line;
    let last = thread::spawn(move || {
        within(PATIENCE, poll_fn(|cx| far.poll_sent(cx)))
            .unwrap()
            .unwrap();
        far
    });
    for number in 0..sent {
        assert!(heard(&window) == Some(numbered(number)));
    }
    let far = last.join().unwrap();
    drop(window);
    let line = Line {
        window: Async::new(UnixStream::pair().unwrap().0).unwrap(),
        far,
        carrying,
    };
    line.ends();
}

#[test]
fn whatever_cuts_a_device_off_ends_it_at_once() {
    type Cut = fn(&Host, &mut Line);
    let cuts: [(&str, Cut); 7] = [
        ("switched off", |host, _| host.here.members.switch(false)),
        ("removed there", |host, _| {
            host.here.members.remove(host.there.members.id());
        }),
        ("left", |host, _| host.here.members.leave().unwrap()),
        ("removed here", |host, _| {
            let mut list = household();
            let gone = Change::Remove(vec![host.here.members.id().into()]);
            extend(&mut list, &gone, &known("phone"));
            let entries = globe_connect::list::values(list.entries());
            assert_eq!(host.here.members.merge(&entries), Ok(true));
        }),
        ("the host ends", |host, _| host.opened.close()),
        ("the window closes", |_, line| {
            line.window
                .get_ref()
                .shutdown(std::net::Shutdown::Both)
                .unwrap();
        }),
        ("the other one goes", |host, line| {
            // Its place is taken by one that nobody reads.
            let other = host.open();
            drop(std::mem::replace(&mut line.far, other.far));
            assert_eq!(heard(&line.window), None);
            drop(other.window);
            other.carrying.join().unwrap();
        }),
    ];
    for (what, cut) in cuts {
        println!("{what}");
        let host = Host::new();
        let mut line = host.open();
        cut(&host, &mut line);
        line.ends();
        let open = host.opened.open();
        let left = open.iter().flatten().filter(|(_, end)| !end.is_closed());
        assert_eq!(left.count(), 0);
    }
}

#[test]
fn the_last_text_of_a_window_that_closes_still_goes_out() {
    let host = Host::new();
    let mut line = host.open();
    say(&line.window, "the last one");
    line.window
        .get_ref()
        .shutdown(std::net::Shutdown::Both)
        .unwrap();
    assert_eq!(line.heard_there().as_deref(), Some("the last one"));
    line.ends();
}

#[test]
fn a_window_that_closes_while_the_other_computer_is_asked_ends_that_too() {
    let host = Host::new();
    let (window, carrying) = host.ask(host.there.members.id());
    // It has come to the relay, and nobody answers there.
    within(PATIENCE, host.streams.opened.recv())
        .unwrap()
        .unwrap();
    drop(window);
    carrying.join().unwrap();
}

#[test]
fn it_opens_only_what_is_on_the_list_while_it_is_on() {
    let host = Host::new();
    let there = host.there.members.id().to_owned();
    host.refuses("nobody");
    host.refuses("../../v1/device");
    host.refuses(host.here.members.id());
    host.refuses(known("phone").keys.id());
    host.here.members.switch(false);
    host.refuses(&there);
    host.here.members.switch(true);
    host.here.members.remove(&there);
    host.refuses(&there);

    let host = Host::new();
    host.opened.close();
    host.refuses(&there);
}
