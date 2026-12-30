//! A client with a clock that the test moves, and what its owner would hold.

#![allow(clippy::unwrap_used, dead_code)]

use globe_client::{Auth, Client, Out, Outcome, Reach, Told};
use globe_protocol::{Change, Content, MessageId, Space, Status, Thread, ThreadId, Turn};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

pub struct Tested {
    pub client: Client,
    pub now: Instant,
    /// Sent and not looked at yet.
    pub sent: VecDeque<Value>,
    pub opened: usize,
    pub closed: usize,
    pub reach: Reach,
    pub spaces: Vec<Space>,
    pub threads: Vec<Thread>,
    pub copies: HashMap<ThreadId, Vec<Turn>>,
    pub earlier: bool,
    pub status: HashMap<ThreadId, Status>,
    pub results: Vec<(MessageId, Outcome)>,
    /// What else it was told.
    pub others: Vec<Told>,
}

pub fn text<T: TryFrom<String>>(text: &str) -> T {
    T::try_from(text.to_owned()).ok().unwrap()
}

pub fn key() -> Auth {
    Auth::Key {
        host: text("host-7f3a9c"),
        device: text("device-1"),
        key: text("example-device-key-not-real"),
    }
}

pub fn hello() -> Value {
    json!({"type": "hello", "protocol": {"min": 1, "max": 1},
        "host": {"id": "host-7f3a9c", "name": "Studio computer"},
        "globe": "0.1.0", "features": []})
}

fn put<T>(entries: &mut Vec<T>, entry: T, same: impl Fn(&T) -> bool) {
    match entries.iter_mut().find(|e| same(e)) {
        Some(held) => *held = entry,
        None => entries.push(entry),
    }
}

impl Tested {
    pub fn new(auth: Auth) -> Self {
        Self {
            client: Client::new(auth),
            now: Instant::now(),
            sent: VecDeque::new(),
            opened: 0,
            closed: 0,
            reach: Reach::Off,
            spaces: Vec::new(),
            threads: Vec::new(),
            copies: HashMap::new(),
            earlier: false,
            status: HashMap::new(),
            results: Vec::new(),
            others: Vec::new(),
        }
    }

    /// One that has signed in over a channel, and watches the list.
    pub fn connected() -> Self {
        let mut tested = Self::new(Auth::Channel);
        tested.client.retry(tested.now);
        tested.hear(hello());
        assert_eq!(tested.reach, Reach::Connected);
        tested
    }

    pub fn settle(&mut self) {
        while let Some(out) = self.client.take() {
            match out {
                Out::Open => self.opened += 1,
                Out::Close => self.closed += 1,
                Out::Send(text) => self.sent.push_back(serde_json::from_str(&text).unwrap()),
                Out::Told(told) => self.told(told),
            }
        }
    }

    fn told(&mut self, told: Told) {
        match told {
            Told::Reach(reach) => self.reach = reach,
            Told::List { spaces, threads } => {
                self.spaces = spaces;
                self.threads = threads;
            }
            Told::Space(space) => {
                let id = space.id.clone();
                put(&mut self.spaces, space, |s| s.id == id);
            }
            Told::SpaceGone(id) => self.spaces.retain(|s| s.id != id),
            Told::Thread(thread) => {
                let id = thread.id.clone();
                put(&mut self.threads, thread, |t| t.id == id);
            }
            Told::ThreadGone(id) => self.threads.retain(|t| t.id != id),
            Told::Turns {
                thread,
                turns,
                earlier,
            } => {
                self.copies.insert(thread, turns);
                self.earlier = earlier;
            }
            Told::Earlier {
                thread,
                mut turns,
                earlier,
            } => {
                let held = self.copies.entry(thread).or_default();
                turns.append(held);
                *held = turns;
                self.earlier = earlier;
            }
            Told::Changes { thread, changes } => {
                let turns = self.copies.entry(thread).or_default();
                changes.into_iter().for_each(|change| apply(turns, change));
            }
            Told::Status { thread, status, .. } => {
                self.status.insert(thread, status);
            }
            Told::Forget(thread) => {
                self.copies.remove(&thread);
                self.others.push(Told::Forget(thread));
            }
            Told::Result { id, outcome } => self.results.push((id, outcome)),
            other => self.others.push(other),
        }
    }

    pub fn hear(&mut self, message: Value) {
        self.hear_text(&message.to_string());
    }

    pub fn hear_text(&mut self, text: &str) {
        self.client.received(self.now, text);
        self.settle();
    }

    pub fn close(&mut self) {
        self.client.closed(self.now);
        self.settle();
    }

    /// Lets time pass, and does what is due on the way.
    pub fn wait(&mut self, time: Duration) {
        let end = self.now + time;
        while let Some(due) = self.client.deadline().filter(|due| *due <= end) {
            self.now = due.max(self.now);
            self.client.tick(self.now);
            self.settle();
        }
        self.now = end;
    }

    /// Waits until the next connection opens, and greets on it.
    pub fn reconnect(&mut self) {
        let opened = self.opened;
        while self.opened == opened {
            let due = self.client.deadline().unwrap();
            self.wait(due.saturating_duration_since(self.now));
        }
        self.hear(hello());
        assert_eq!(self.reach, Reach::Connected);
    }

    /// The next message with this `op` that was sent. Drops those before it.
    pub fn next_sent(&mut self, op: &str) -> Value {
        self.settle();
        loop {
            let message = self.sent.pop_front();
            let message = message.unwrap_or_else(|| panic!("no {op} was sent"));
            if message["op"] == op {
                return message;
            }
        }
    }

    pub fn has_sent(&mut self, op: &str) -> bool {
        self.settle();
        self.sent.iter().any(|message| message["op"] == op)
    }

    pub fn done(&mut self, message: &Value) {
        self.result(message, json!({"kind": "done"}));
    }

    pub fn result(&mut self, message: &Value, result: Value) {
        self.hear(json!({"type": "reply", "id": message["id"], "result": result}));
    }

    pub fn error(&mut self, message: &Value, code: &str) {
        let error = json!({"code": code, "message": "No."});
        self.hear(json!({"type": "reply", "id": message["id"], "error": error}));
    }

    pub fn outcome(&self, id: &MessageId) -> Option<&Outcome> {
        let mut found = self.results.iter().rev();
        Some(&found.find(|(of, _)| of == id)?.1)
    }
}

fn apply(turns: &mut Vec<Turn>, change: Change) {
    match change {
        Change::PutTurn { turn: header } => {
            match turns.iter_mut().find(|t| t.header.id == header.id) {
                Some(turn) => turn.header = header,
                None => turns.push(Turn {
                    header,
                    items: Vec::new(),
                }),
            }
        }
        Change::PutItem { turn, item } => {
            if let Some(turn) = turns.iter_mut().find(|t| t.header.id == turn) {
                let id = item.id.clone();
                put(&mut turn.items, item, |i| i.id == id);
            }
        }
        Change::Append { turn, item, text } => {
            let turn = turns.iter_mut().find(|t| t.header.id == turn);
            let item = turn.and_then(|t| t.items.iter_mut().find(|i| i.id == item));
            if let Some(Content::Text { text: held, .. } | Content::Thinking { text: held, .. }) =
                item.map(|item| &mut item.content)
            {
                held.push_str(&text);
            }
        }
        Change::Unknown => {}
    }
}
