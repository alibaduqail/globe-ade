//! A computer with a fake agent, and a phone that reaches it over a real
//! WebSocket.

#![allow(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    dead_code,
    unused_imports
)]

#[path = "../../../globe-engine/tests/common/mod.rs"]
mod agents;
pub use agents::{HALF, RESULT, replay, talker};

use async_tungstenite::tungstenite::{self, Message, WebSocket};
use futures_lite::FutureExt;
use globe_connect::Sealed;
use globe_core::{runtime::Permissions, session::TurnState};
use globe_engine::{
    archive::Worker,
    engine::{Engine, Settings, Space, ThreadHandle},
    history::{History, Record},
    models::Model,
};
use globe_remote::{Connections, Listener, Options, boards::Service};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs, io,
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

pub const TEXT: &str = include_str!("../../../../fixtures/claude-code/text.jsonl");
pub const ALLOW: &str = include_str!("../../../../fixtures/claude-code/permission-allow.jsonl");
pub const DENY: &str = include_str!("../../../../fixtures/claude-code/permission-deny.jsonl");
pub const QUESTION: &str = include_str!("../../../../fixtures/claude-code/ask-question.jsonl");
pub const INTERRUPT: &str =
    include_str!("../../../../fixtures/claude-code/permission-interrupt.jsonl");

/// How long a phone waits for a message before the test fails.
const PATIENCE: Duration = Duration::from_secs(30);

pub fn git(path: &Path, args: &[&str]) {
    let status = Command::new("/usr/bin/git")
        .current_dir(path)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgSign=false",
        ])
        .args([
            "-c",
            "user.name=Globe",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "{args:?}");
}

/// What a paired phone keeps.
#[derive(Clone)]
pub struct Keys {
    pub device: String,
    pub key: String,
}

/// An engine and a listener over temporary folders, with one project.
pub struct Computer {
    pub engine: Engine,
    pub connections: Connections,
    pub boards: Option<Service>,
    listener: Option<Listener>,
    dir: tempfile::TempDir,
}

impl Computer {
    pub fn new(script: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("project")).unwrap();
        // A script can name the test's folder, to leave word of what it saw.
        let script = script.replace("@DIR@", &dir.path().display().to_string());
        globe_testing::script(&dir.path().join("agent"), &script);
        let engine = Self::engine(dir.path());
        engine.loaded(&Self::project_of(dir.path()));
        let connections = Connections::default();
        let listener = Self::listen(&engine, dir.path(), &connections, &None);
        Self {
            engine,
            connections,
            boards: None,
            listener: Some(listener),
            dir,
        }
    }

    fn engine(dir: &Path) -> Engine {
        let engine = Engine::new(Some(Worker::start(dir.join("support"))));
        engine.use_program(dir.join("agent"));
        engine.set_spaces(vec![Space {
            root: Self::project_of(dir),
            name: "paper-planes".into(),
            symbol: "PP".into(),
            colors: (0x00ff_af8c, 0x00bb_a6ff),
            model: Model::default(),
            instructions: None,
        }]);
        engine
    }

    fn listen(
        engine: &Engine,
        dir: &Path,
        connections: &Connections,
        boards: &Option<Service>,
    ) -> Listener {
        let options = Options {
            folder: dir.join("remote"),
            name: "Test computer".into(),
            port: 0,
            connections: connections.clone(),
            boards: boards.clone(),
        };
        Listener::start(engine.clone(), options).unwrap()
    }

    fn project_of(dir: &Path) -> PathBuf {
        dir.join("project").canonicalize().unwrap()
    }

    pub fn project(&self) -> PathBuf {
        Self::project_of(self.dir.path())
    }

    /// What a fake agent wrote to this file in the test's folder.
    pub fn written(&self, file: &str) -> String {
        fs::read_to_string(self.dir.path().join(file)).unwrap_or_default()
    }

    /// Where the listener keeps the paired phones.
    pub fn folder(&self) -> PathBuf {
        self.dir.path().join("remote")
    }

    pub fn listener(&self) -> &Listener {
        self.listener.as_ref().expect("a listener")
    }

    pub fn space(&self) -> String {
        self.engine.watch_threads().spaces[0].id()
    }

    pub fn thread(&self) -> ThreadHandle {
        let record = Record::new(self.project());
        self.engine.adopt(record, Model::default())
    }

    /// A thread with a worktree of its own, and where that is. The project has
    /// to be a Git repository with a commit.
    pub fn branched(&self, record: Record) -> (ThreadHandle, PathBuf) {
        let archive = self.engine.archive().unwrap();
        let root = archive.worktree_root(&record);
        let tree = globe_core::git::create(
            &record.project,
            &root,
            "globe/changes",
            None,
            &globe_core::git::Stop::default(),
        )
        .unwrap();
        let record = record.in_worktree(tree);
        (self.engine.adopt(record, Model::default()), root)
    }

    pub fn stop_listening(&mut self) {
        self.listener = None;
    }

    /// Only the listener starts again, as when the person turns it off and on.
    pub fn restart_listener(&mut self) {
        self.listener = None;
        self.listener = Some(Self::listen(
            &self.engine,
            self.dir.path(),
            &self.connections,
            &self.boards,
        ));
    }

    /// Globe quits and starts again, with what was saved.
    pub fn restart(&mut self) {
        self.listener = None;
        self.engine.shutdown();
        self.engine = Self::engine(self.dir.path());
        let history = History::new(self.dir.path().join("support"));
        for record in history.load(&self.project()).unwrap() {
            self.engine.adopt(record, Model::default());
        }
        self.engine.loaded(&self.project());
        self.listener = Some(Self::listen(
            &self.engine,
            self.dir.path(),
            &self.connections,
            &self.boards,
        ));
    }

    pub fn connect(&self) -> Phone {
        Phone::open(self.listener().port())
    }

    pub fn pair(&self) -> (Phone, Keys) {
        let code = self.listener().new_code().code;
        let mut phone = self.connect();
        let paired = phone.result(
            "pair",
            json!({"protocol": 1, "code": code, "name": "Test phone"}),
        );
        let keys = Keys {
            device: paired["device"].as_str().unwrap().into(),
            key: paired["key"].as_str().unwrap().into(),
        };
        (phone, keys)
    }

    pub fn sign_in(&self, keys: &Keys) -> Phone {
        let mut phone = self.connect();
        phone.result("sign_in", sign_in(keys));
        phone
    }

    /// The lines the agent was sent.
    pub fn received(&self) -> String {
        fs::read_to_string(self.project().join("received")).unwrap_or_default()
    }

    /// Lets the fake agent go on past a hold.
    pub fn release(&self, file: &str) {
        fs::write(self.project().join(file), "").unwrap();
    }
}

impl Drop for Computer {
    /// Ends the fake agents. A test's process doesn't, and they would stay.
    fn drop(&mut self) {
        self.listener = None;
        self.engine.shutdown();
    }
}

pub fn sign_in(keys: &Keys) -> Value {
    json!({"protocol": 1, "device": keys.device, "key": keys.key})
}

/// Settings a new thread of this computer has.
pub fn settings() -> Value {
    json!({"model": {"provider": "claude"}, "permissions": "manual"})
}

pub fn prompt(thread: &str, text: &str) -> Value {
    json!({"thread": thread, "text": text, "settings": settings(), "seen": settings()})
}

/// Streams 20 MB of reply, which no socket takes without being read.
pub fn flood() -> String {
    let lines: Vec<&str> = TEXT.lines().collect();
    let first = lines.iter().position(|l| l.contains("text_delta")).unwrap();
    let step: Value = serde_json::from_str(lines[first]).unwrap();
    let mut delta = step["msg"].clone();
    delta["event"]["delta"]["text"] = "BIG".into();
    let delta = delta.to_string();
    let (start, end) = delta.split_once("BIG").unwrap();
    let before = replay(&lines[..first].join("\n"), &[]);
    let after = replay(&lines[first..].join("\n"), &[]);
    let after = after.strip_prefix("#!/bin/sh\nset -eu\n").unwrap();
    format!(
        "{before}big=$(printf '%010000d' 0)\ni=0\nwhile [ $i -lt 2000 ]; do\n\
         printf '%s%s%s\\n' '{start}' \"$big\" '{end}'\ni=$((i+1))\ndone\n{after}"
    )
}

/// Waits for a large reply while keeping a second device connected.
pub fn finish_with_pings(thread: ThreadHandle, other: &mut Phone, interval: Duration) {
    // Only the slow phone is silent. Sending 20 MB can outlast the
    // connection's idle deadline, so the other phone pings as the app does.
    std::thread::scope(|scope| {
        let (finished, wait) = std::sync::mpsc::channel();
        scope.spawn(move || {
            finish(&thread);
            let _ = finished.send(());
        });
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(interval) {
            other.result("ping", Value::Null);
        }
    });
    other.result("ping", Value::Null);
}

/// Waits for the thread to finish every turn, without going through the listener.
pub fn finish(thread: &ThreadHandle) {
    let watch = thread.watch(None).unwrap();
    let finished = || {
        thread.read(|thread| {
            let turns = thread.record().session.turns();
            !turns.is_empty()
                && turns
                    .iter()
                    .all(|turn| matches!(turn.state, TurnState::Finished(_)))
        })
    };
    while !finished() {
        watch.pushes.recv_blocking().expect("still watched");
    }
}

/// The settings of the engine side, for a change made on the computer itself.
pub fn desk_settings() -> Settings {
    Settings {
        model: Model::default(),
        effort: None,
        permissions: Permissions::Manual,
    }
}

static IDS: AtomicU32 = AtomicU32::new(1);

/// How a phone reached the computer.
enum Socket {
    Plain(Box<WebSocket<TcpStream>>),
    Sealed(Box<Sealed>),
}

pub struct Phone {
    socket: Socket,
    pub hello: Value,
    /// Messages read while looking for another.
    kept: VecDeque<Value>,
}

impl Phone {
    pub fn open(port: u16) -> Self {
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        stream.set_write_timeout(Some(PATIENCE)).unwrap();
        let address = format!("ws://127.0.0.1:{port}/ws");
        let (socket, _) = tungstenite::client(address, stream).unwrap();
        Self::over(Socket::Plain(Box::new(socket)))
    }

    /// Goes on over a channel of Globe Connect.
    pub fn sealed(channel: Sealed) -> Self {
        Self::over(Socket::Sealed(Box::new(channel)))
    }

    fn over(socket: Socket) -> Self {
        let mut phone = Self {
            socket,
            hello: Value::Null,
            kept: VecDeque::new(),
        };
        phone.hello = phone.next();
        phone
    }

    /// The next message from the computer. `None` once the connection is over.
    pub fn read(&mut self) -> Option<Value> {
        let read = self.read_within(PATIENCE);
        read.unwrap_or_else(|| panic!("nothing from the computer in {PATIENCE:?}"))
    }

    /// Nothing when no message comes in this long.
    fn read_within(&mut self, limit: Duration) -> Option<Option<Value>> {
        let text = match &mut self.socket {
            Socket::Sealed(channel) => async_io::block_on(
                async { Some(channel.text().await.ok().flatten()) }.or(async {
                    async_io::Timer::after(limit).await;
                    None
                }),
            )?,
            Socket::Plain(socket) => {
                socket.get_ref().set_read_timeout(Some(limit)).unwrap();
                loop {
                    match socket.read() {
                        Ok(Message::Text(text)) => break Some(text.to_string()),
                        Ok(_) => {}
                        Err(tungstenite::Error::Io(error))
                            if matches!(
                                error.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                            ) =>
                        {
                            return None;
                        }
                        Err(_) => break None,
                    }
                }
            }
        };
        Some(text.map(|text| serde_json::from_str(&text).unwrap()))
    }

    /// The next message, or nothing when none comes in this long.
    pub fn heard(&mut self, within: Duration) -> Option<Value> {
        let kept = self.kept.pop_front();
        kept.or_else(|| self.read_within(within).flatten())
    }

    pub fn next(&mut self) -> Value {
        self.kept
            .pop_front()
            .or_else(|| self.read())
            .expect("the computer closed the connection")
    }

    /// The first message that matches. The others wait their turn.
    pub fn find(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        if let Some(index) = self.kept.iter().position(&wanted) {
            return self.kept.remove(index).unwrap();
        }
        loop {
            let message = self.read().expect("the computer closed the connection");
            if wanted(&message) {
                return message;
            }
            self.kept.push_back(message);
        }
    }

    pub fn send_text(&mut self, text: String) {
        // The computer may have closed already, which `read` reports.
        let _ = match &mut self.socket {
            Socket::Plain(socket) => socket.send(Message::text(text)).ok(),
            Socket::Sealed(channel) => async_io::block_on(channel.send(text)).ok(),
        };
    }

    /// Sends messages in one go, so that the computer has them all at once.
    pub fn send_together(&mut self, messages: &[(&str, &str, Value)]) {
        let Socket::Plain(socket) = &mut self.socket else {
            panic!("batch sends require a WebSocket");
        };
        for (id, op, fields) in messages {
            let mut message = fields.clone();
            message["id"] = (*id).into();
            message["op"] = (*op).into();
            socket.write(Message::text(message.to_string())).unwrap();
        }
        socket.flush().unwrap();
    }

    pub fn send_binary(&mut self, bytes: Vec<u8>) {
        if let Socket::Plain(socket) = &mut self.socket {
            let _ = socket.send(Message::binary(bytes));
        }
    }

    pub fn send_as(&mut self, id: &str, op: &str, mut fields: Value) {
        if fields.is_null() {
            fields = json!({});
        }
        fields["id"] = id.into();
        fields["op"] = op.into();
        self.send_text(fields.to_string());
    }

    /// Sends a message and returns its id.
    pub fn send(&mut self, op: &str, fields: Value) -> String {
        let number = IDS.fetch_add(1, Ordering::Relaxed);
        let id = format!("00000000-0000-4000-8000-{number:012}");
        self.send_as(&id, op, fields);
        id
    }

    pub fn reply(&mut self, id: &str) -> Value {
        self.find(|message| message["type"] == "reply" && message["id"] == id)
    }

    /// Sends a message and returns the reply to it.
    pub fn ask(&mut self, op: &str, fields: Value) -> Value {
        let id = self.send(op, fields);
        self.reply(&id)
    }

    pub fn result(&mut self, op: &str, fields: Value) -> Value {
        let reply = self.ask(op, fields);
        assert!(reply.get("error").is_none(), "{op}: {reply}");
        reply["result"].clone()
    }

    /// The code of the error that `op` must get.
    pub fn refused(&mut self, op: &str, fields: Value) -> String {
        let reply = self.ask(op, fields);
        let code = reply["error"]["code"].as_str();
        code.unwrap_or_else(|| panic!("{op}: {reply}")).into()
    }

    /// Reads until the computer closes. Returns the code of its last word.
    pub fn farewell(&mut self) -> Option<String> {
        let mut code = None;
        while let Some(message) = self.kept.pop_front().or_else(|| self.read()) {
            if message["type"] == "error" {
                code = message["error"]["code"].as_str().map(str::to_owned);
            }
        }
        code
    }

    pub fn watch_thread(&mut self, thread: &str, after: Option<&Value>) -> Watched {
        let mut fields = json!({"thread": thread});
        if let Some(after) = after {
            fields["after"] = after.clone();
        }
        let id = self.send("watch_thread", fields);
        let reply = self.reply(&id);
        assert_eq!(reply["result"]["kind"], "done", "{reply}");
        let mut watched = Watched {
            id,
            ..Watched::default()
        };
        let first = self.find(|message| message["watch"] == watched.id.as_str());
        watched.apply(&first);
        watched.until(self, |watched| {
            watched.kinds.iter().any(|kind| kind == "status")
        });
        watched
    }
}

/// What a phone holds of one thread, built only from what its watch says.
#[derive(Default, Clone)]
pub struct Watched {
    pub id: String,
    pub turns: Vec<Value>,
    pub status: Value,
    pub cursor: Value,
    pub earlier: bool,
    /// The kind of every message applied.
    pub kinds: Vec<String>,
}

fn find<'a>(values: &'a mut [Value], id: &Value) -> Option<&'a mut Value> {
    values.iter_mut().find(|value| value["id"] == *id)
}

impl Watched {
    pub fn apply(&mut self, message: &Value) {
        let kind = message["type"].as_str().unwrap().to_owned();
        match kind.as_str() {
            "snapshot" => {
                self.turns = message["turns"].as_array().unwrap().clone();
                self.earlier = message["earlier"].as_bool().unwrap();
                self.cursor = message["cursor"].clone();
            }
            "changes" => {
                for change in message["changes"].as_array().unwrap() {
                    self.change(change);
                }
                self.cursor = message["cursor"].clone();
            }
            "early_status" | "status" => self.status = message["status"].clone(),
            other => panic!("{other} on a thread watch: {message}"),
        }
        self.kinds.push(kind);
    }

    fn change(&mut self, change: &Value) {
        if change["change"] == "put_turn" {
            let header = &change["turn"];
            match find(&mut self.turns, &header["id"]) {
                Some(turn) => {
                    let items = turn["items"].take();
                    *turn = header.clone();
                    turn["items"] = items;
                }
                None => {
                    let mut turn = header.clone();
                    turn["items"] = json!([]);
                    self.turns.push(turn);
                }
            }
            return;
        }
        let turn = find(&mut self.turns, &change["turn"]).expect("a turn for the change");
        let items = turn["items"].as_array_mut().unwrap();
        if change["change"] == "put_item" {
            let item = &change["item"];
            match find(items, &item["id"]) {
                Some(held) => *held = item.clone(),
                None => items.push(item.clone()),
            }
        } else {
            assert_eq!(change["change"], "append", "{change}");
            let held = find(items, &change["item"]).expect("an item to add to");
            let text = format!(
                "{}{}",
                held["text"].as_str().unwrap(),
                change["text"].as_str().unwrap()
            );
            held["text"] = text.into();
        }
    }

    /// Follows the watch until `done`.
    pub fn until(&mut self, phone: &mut Phone, done: impl Fn(&Self) -> bool) {
        while !done(self) {
            let message = phone.find(|message| message["watch"] == self.id.as_str());
            self.apply(&message);
        }
    }

    pub fn items(&self) -> impl Iterator<Item = &Value> {
        self.turns
            .iter()
            .flat_map(|turn| turn["items"].as_array().unwrap())
    }

    pub fn text(&self) -> String {
        self.items()
            .filter(|item| item["kind"] == "text")
            .filter_map(|item| item["text"].as_str())
            .collect()
    }

    /// Whether there are `turns` turns, all over.
    pub fn finished(&self, turns: usize) -> bool {
        let over = |turn: &Value| {
            matches!(
                turn["state"].as_str(),
                Some("completed" | "failed" | "interrupted" | "abandoned")
            )
        };
        self.turns.len() == turns && self.turns.iter().all(over)
    }

    /// The first open request, once there is one.
    pub fn request(&mut self, phone: &mut Phone) -> Value {
        self.until(phone, |w| w.status["requests"][0].is_object());
        self.status["requests"][0].clone()
    }
}
