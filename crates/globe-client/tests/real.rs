//! The client against the real listener and engine, over a real socket.

#![allow(clippy::unwrap_used)]

mod common;
#[path = "../../globe-remote/tests/common/mod.rs"]
mod computer;

use common::{Tested, text};
use computer::{Computer, Phone, TEXT, replay};
use globe_client::{Auth, Outcome, Reach, new_id};
use globe_core::session::ItemContent;
use globe_protocol::{Content, Op, State, ThreadId, TurnState};
use serde_json::json;

/// A client with a socket to a computer.
struct Desk {
    computer: Computer,
    tested: Tested,
    socket: Option<Phone>,
}

impl Desk {
    /// Paired, as a phone is.
    fn new(script: &str) -> Self {
        let computer = Computer::new(script);
        let look = computer.connect();
        let host = look.hello["host"]["id"].as_str().unwrap();
        let tested = Tested::new(Auth::Pair {
            host: text(host),
            code: text(&computer.listener().new_code().code),
            name: "Desk".into(),
        });
        let mut desk = Self {
            computer,
            tested,
            socket: None,
        };
        desk.tested.client.retry(desk.tested.now);
        desk.until(|tested| tested.reach == Reach::Connected && !tested.spaces.is_empty());
        desk
    }

    /// Carries out what the client wants. `true` when it opened a socket.
    fn flush(&mut self) {
        let opened = self.tested.opened;
        self.tested.settle();
        if self.tested.opened > opened {
            let mut socket = self.computer.connect();
            let hello = socket.hello.take();
            self.socket = Some(socket);
            self.tested.hear(hello);
        }
        if let Some(socket) = &mut self.socket {
            for message in self.tested.sent.drain(..) {
                socket.send_text(message.to_string());
            }
        }
    }

    fn until(&mut self, done: impl Fn(&Tested) -> bool) {
        loop {
            self.flush();
            if done(&self.tested) {
                return;
            }
            let Some(socket) = &mut self.socket else {
                let due = self.tested.client.deadline().unwrap();
                self.tested.now = due;
                self.tested.client.tick(due);
                continue;
            };
            match socket.read() {
                Some(message) => self.tested.hear(message),
                None => self.cut(),
            }
        }
    }

    fn cut(&mut self) {
        self.socket = None;
        self.tested.close();
    }

    fn start(&self, words: &str) -> Op {
        serde_json::from_value(json!({"op": "start_thread", "space": self.computer.space(),
            "text": words, "settings": computer::settings()}))
        .unwrap()
    }

    fn started(&mut self) -> ThreadId {
        let id = new_id();
        let op = self.start("Hello.");
        self.tested.client.change(id.clone(), op);
        self.until(|tested| tested.outcome(&id).is_some());
        let Some(Outcome::ThreadStarted(thread)) = self.tested.outcome(&id) else {
            panic!("{:?}", self.tested.results);
        };
        thread.clone()
    }
}

fn finished(tested: &Tested, thread: &ThreadId) -> bool {
    let turns = tested.copies.get(thread);
    turns.is_some_and(|turns| {
        !turns.is_empty()
            && turns
                .iter()
                .all(|turn| turn.header.state == TurnState::Completed)
    })
}

#[test]
fn a_thread_started_from_here_is_copied_whole() {
    let mut desk = Desk::new(&replay(TEXT, &[]));
    let thread = desk.started();
    desk.tested.client.watch(thread.clone());
    desk.until(|tested| finished(tested, &thread));
    let there = desk.computer.engine.thread(thread.as_str()).unwrap();
    let there: Vec<String> = there.read(|thread| {
        let turns = thread.record().session.turns();
        let items = turns.iter().flat_map(|turn| turn.items.iter());
        items
            .filter_map(|item| match &item.content {
                ItemContent::Text(text) => Some(text.to_string()),
                _ => None,
            })
            .collect()
    });
    let turns = desk.tested.copies[&thread].iter();
    let here: Vec<String> = turns
        .flat_map(|turn| &turn.items)
        .filter_map(|item| match &item.content {
            Content::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(!there.concat().is_empty());
    assert_eq!(here, there);
    desk.until(|tested| tested.threads.iter().any(|t| t.state == State::Done));
}

#[test]
fn a_restarted_computer_is_found_again() {
    let mut desk = Desk::new(&replay(TEXT, &[]));
    let thread = desk.started();
    desk.tested.client.watch(thread.clone());
    desk.until(|tested| finished(tested, &thread));
    desk.computer.restart();
    desk.until(|tested| tested.reach != Reach::Connected);
    desk.tested.copies.clear();
    // Another run, so the copy comes whole.
    desk.until(|tested| finished(tested, &thread));
    assert_eq!(desk.tested.copies[&thread].len(), 1);
}

/// Where the connection ends.
#[derive(Clone, Copy, Debug)]
enum Cut {
    /// The client wrote it, and the socket never took it.
    BeforeTheSocket,
    /// The computer may have it, and its reply is not read.
    AfterTheSocket,
    /// The computer has it for sure.
    AfterTheAgentHasIt,
    /// The reply is here, and nothing after it.
    AfterTheReply,
}

#[test]
fn a_prompt_runs_once_wherever_the_connection_is_cut() {
    for cut in [
        Cut::BeforeTheSocket,
        Cut::AfterTheSocket,
        Cut::AfterTheAgentHasIt,
        Cut::AfterTheReply,
    ] {
        let mut desk = Desk::new(&replay(TEXT, &[]));
        let id = new_id();
        let op = desk.start("Only once.");
        desk.tested.client.change(id.clone(), op.clone());
        match cut {
            Cut::BeforeTheSocket => {
                desk.tested.settle();
                desk.tested.sent.clear();
            }
            Cut::AfterTheSocket => desk.flush(),
            Cut::AfterTheAgentHasIt => {
                let watch = desk.computer.engine.watch_threads();
                desk.flush();
                while !desk.computer.received().contains("Only once.") {
                    watch.changes.recv_blocking().unwrap();
                }
            }
            Cut::AfterTheReply => desk.until(|tested| tested.outcome(&id).is_some()),
        }
        desk.cut();
        desk.until(|tested| tested.outcome(&id).is_some());
        if desk.tested.outcome(&id) == Some(&Outcome::Unknown) {
            // The user sends it again, under the same id.
            desk.tested.results.clear();
            desk.tested.client.change(id.clone(), op);
            desk.until(|tested| tested.outcome(&id).is_some());
        }
        let Some(Outcome::ThreadStarted(thread)) = desk.tested.outcome(&id).cloned() else {
            panic!("{cut:?}: {:?}", desk.tested.results);
        };
        desk.tested.client.watch(thread.clone());
        desk.until(|tested| finished(tested, &thread));
        let received = desk.computer.received();
        assert_eq!(received.matches("Only once.").count(), 1, "{cut:?}");
        assert_eq!(desk.computer.engine.watch_threads().threads.len(), 1);
    }
}
