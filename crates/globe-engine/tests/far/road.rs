//! What lies between the two computers of a test: a real socket that the test
//! can cut at any message, and a computer that says what the test wants.

use async_channel::{Receiver, Sender, bounded};
use async_io::{Async, Timer};
use async_tungstenite::{WebSocketStream, client_async, tungstenite::Message};
use futures_lite::{StreamExt, future};
use globe_engine::engine::{Auth, Carrier, Computer, Engine, Feed, Reach, ThreadHandle};
use globe_protocol::{DeviceId, DeviceKey, HostId};
use serde_json::{Value, json};
use std::{
    net::TcpStream,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

/// How long anything may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(30);

pub fn within<T>(wait: impl Future<Output = T>) -> Option<T> {
    let late = async {
        Timer::after(PATIENCE).await;
        None
    };
    future::block_on(future::or(async { Some(wait.await) }, late))
}

/// Waits for news of a thread until `done`.
pub fn until(thread: &ThreadHandle, what: &str, done: impl Fn(&ThreadHandle) -> bool) {
    let wake = thread.wake();
    while !done(thread) {
        let woken = within(wake.recv());
        if woken.is_none() {
            let shown = thread.read(|t| (t.state(), t.error().map(str::to_owned), t.current()));
            panic!("never {what}: {shown:?}");
        }
    }
}

/// A window's engine for another computer, and what it hears.
pub struct Window {
    pub engine: Engine,
    pub feed: Receiver<Feed>,
}

impl Window {
    pub fn open(folder: &Path, auth: Auth, dial: impl FnMut() -> Carrier + Send + 'static) -> Self {
        let engine = Engine::far(Computer {
            id: "studio".into(),
            name: "Studio".into(),
            auth,
            dial: Box::new(dial),
            folder: folder.into(),
        });
        let feed = engine.feed();
        Self { engine, feed }
    }

    pub fn until(&self, what: &str, done: impl Fn(&Engine) -> bool) {
        while !done(&self.engine) {
            let heard = within(self.feed.recv());
            assert!(heard.is_some(), "never {what}: {:?}", self.engine.reach());
        }
    }

    pub fn connected(&self) {
        self.until("connected", |engine| {
            engine.reach() == Some(Reach::Connected) && !engine.spaces().is_empty()
        });
    }

    /// The only thread there is, once there is one.
    pub fn only_thread(&self) -> ThreadHandle {
        self.until("listed", |engine| {
            !engine.watch_threads().threads.is_empty()
        });
        let threads = self.engine.watch_threads().threads;
        assert_eq!(threads.len(), 1, "{threads:?}");
        self.engine.thread(&threads[0].id).unwrap()
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

/// Where a connection ends, by the first message that has this text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cut {
    /// The computer never gets it.
    Before(&'static str),
    /// The computer gets it, and nothing comes back.
    After(&'static str),
    /// The window never gets it.
    Unheard(&'static str),
    /// It is the last thing the window gets.
    Heard(&'static str),
}

#[derive(Default)]
struct Plan {
    port: u16,
    closed: bool,
    cut: Option<Cut>,
    /// Ends the connection there is.
    live: Option<Sender<()>>,
}

/// A road to a real listener.
#[derive(Clone, Default)]
pub struct Road(Arc<Mutex<Plan>>);

impl Road {
    pub fn to(port: u16) -> Self {
        let road = Self::default();
        road.lead_to(port);
        road
    }

    pub fn lead_to(&self, port: u16) {
        self.0.lock().unwrap().port = port;
    }

    pub fn cut_at(&self, cut: Cut) {
        self.0.lock().unwrap().cut = Some(cut);
    }

    pub fn was_cut(&self) -> bool {
        self.0.lock().unwrap().cut.is_none()
    }

    /// Ends the connection, and lets none through until it opens again.
    pub fn close(&self) {
        let mut plan = self.0.lock().unwrap();
        plan.closed = true;
        plan.live = None;
    }

    pub fn open(&self) {
        self.0.lock().unwrap().closed = false;
    }

    pub fn dial(&self) -> Carrier {
        let (outgoing, out) = bounded(1024);
        let (heard, incoming) = bounded(1024);
        let (live, ended) = bounded(1);
        let mut plan = self.0.lock().unwrap();
        if !plan.closed {
            plan.live = Some(live);
            let (road, port) = (self.clone(), plan.port);
            thread::spawn(move || {
                let carry = road.carry(port, &out, &heard);
                let ended = async {
                    let _ = ended.recv().await;
                    None
                };
                future::block_on(future::or(ended, carry));
            });
        }
        Carrier {
            outgoing,
            incoming,
            activity: None,
        }
    }

    /// Whether the message goes through, and whether the road is there after it.
    fn passes(&self, out: bool, text: &str) -> (bool, bool) {
        let mut plan = self.0.lock().unwrap();
        let (hit, passes) = match plan.cut {
            Some(Cut::Before(part)) => (out && text.contains(part), false),
            Some(Cut::After(part)) => (out && text.contains(part), true),
            Some(Cut::Unheard(part)) => (!out && text.contains(part), false),
            Some(Cut::Heard(part)) => (!out && text.contains(part), true),
            None => (false, true),
        };
        if hit {
            plan.cut = None;
        }
        (passes || !hit, !hit)
    }

    async fn carry(&self, port: u16, out: &Receiver<String>, heard: &Sender<String>) -> Option<()> {
        let stream = Async::<TcpStream>::connect(([127, 0, 0, 1], port)).await;
        let address = format!("ws://127.0.0.1:{port}/ws");
        let (mut socket, _) = client_async(address, stream.ok()?).await.ok()?;
        loop {
            let sent = async { Ok(out.recv().await) };
            match future::or(sent, async { Err(socket.next().await) }).await {
                Ok(text) => {
                    let text = text.ok()?;
                    let (passes, open) = self.passes(true, &text);
                    if passes {
                        socket.send(Message::text(text)).await.ok()?;
                    }
                    if !open {
                        return farewell(socket).await;
                    }
                }
                Err(message) => {
                    let Message::Text(text) = message?.ok()? else {
                        continue;
                    };
                    let (passes, open) = self.passes(false, &text);
                    if passes {
                        heard.send(text.to_string()).await.ok()?;
                    }
                    if !open {
                        return None;
                    }
                }
            }
        }
    }
}

/// Ends a socket so that what was sent still arrives.
async fn farewell(mut socket: WebSocketStream<Async<TcpStream>>) -> Option<()> {
    socket.close(None).await.ok()?;
    while let Some(Ok(_)) = socket.next().await {}
    None
}

/// The key a phone gets from pairing.
pub fn key(host: &str, device: &str, key: &str) -> Auth {
    Auth::Key {
        host: HostId::try_from(host.to_owned()).unwrap(),
        device: DeviceId::try_from(device.to_owned()).unwrap(),
        key: DeviceKey::try_from(key.to_owned()).unwrap(),
    }
}

/// The other end of a connection, in the test's hands.
pub struct End {
    pub incoming: Receiver<String>,
    pub outgoing: Sender<String>,
}

/// A computer that is only a script. Each dial gives the test an [`End`].
pub fn puppet() -> (impl FnMut() -> Carrier + Send + 'static, Receiver<End>) {
    let (ends, dials) = async_channel::unbounded();
    let dial = move || {
        let (outgoing, incoming) = bounded(1024);
        let (theirs, ours) = bounded(1024);
        let _ = ends.try_send(End {
            incoming,
            outgoing: theirs,
        });
        Carrier {
            outgoing,
            incoming: ours,
            activity: None,
        }
    };
    (dial, dials)
}

pub fn hello(min: u32, max: u32) -> Value {
    json!({"type": "hello", "protocol": {"min": min, "max": max},
        "host": {"id": "host-1", "name": "Studio"}, "globe": "9.0.0", "features": []})
}

impl End {
    pub fn say(&self, message: &Value) {
        self.outgoing.send_blocking(message.to_string()).unwrap();
    }

    /// The next message with this `op`.
    pub fn asked(&self, op: &str) -> Value {
        loop {
            let text = within(self.incoming.recv()).unwrap_or_else(|| panic!("no {op}"));
            let message: Value = serde_json::from_str(&text.expect("still open")).unwrap();
            if message["op"] == op {
                return message;
            }
        }
    }

    pub fn reply(&self, to: &Value, result: Value) {
        self.say(&json!({"type": "reply", "id": to["id"], "result": result}));
    }

    /// Greets, and gives a list with these threads in one space. Returns the
    /// watch of the list.
    pub fn greet(&self, threads: &[&str]) -> Value {
        self.greet_as(&[], threads)
    }

    /// Greets as a Globe with these optional parts.
    pub fn greet_as(&self, features: &[&str], threads: &[&str]) -> Value {
        let mut hello = hello(1, 1);
        hello["features"] = json!(features);
        self.say(&hello);
        let watch = self.asked("watch_threads");
        let threads: Vec<Value> = threads.iter().map(|id| listed(id, "done")).collect();
        let space = json!({"id": "space-1", "name": "paper-planes", "symbol": "PP",
            "colors": ["#ffaf8c", "#bba6ff"], "model": {"provider": "claude", "id": "opus"}});
        self.say(
            &json!({"type": "list", "watch": watch["id"], "spaces": [space],
            "threads": threads}),
        );
        watch["id"].clone()
    }

    /// Answers a watch with one turn whose reply streams, and a status.
    pub fn show(&self, state: &str) -> Value {
        let watch = self.asked("watch_thread");
        self.reply(&watch, json!({"kind": "done"}));
        let item = json!({"id": "1", "kind": "text", "text": "", "state": "streaming"});
        let turn = json!({"id": "1", "prompt": "Go.", "state": "running", "items": [item]});
        self.say(&json!({"type": "snapshot", "watch": watch["id"],
            "cursor": {"run": "run-1", "seq": 1}, "turns": [turn], "earlier": false}));
        self.status(&watch, state);
        watch
    }

    pub fn status(&self, watch: &Value, state: &str) {
        let settings = json!({"model": {"provider": "claude", "id": "opus"},
            "effort": "high", "permissions": "manual"});
        self.say(&json!({"type": "status", "watch": watch["id"], "status": {
            "state": state, "queue": {"paused": false, "prompts": []}, "requests": [],
            "settings": settings, "unread": false}}));
    }
}

pub fn listed(id: &str, state: &str) -> Value {
    json!({"id": id, "space": "space-1", "title": format!("Thread {id}"), "state": state,
        "pinned": false, "settled": false, "archived": false, "unread": false,
        "needs_attention": false, "active_ms": 1})
}
