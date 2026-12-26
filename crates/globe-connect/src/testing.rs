//! What the tests share, also those of other crates: the made-up devices of the
//! fixtures and their lists, and a stand-in for the relay's streams.

#![allow(
    clippy::disallowed_methods,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use crate::{
    Keys, Members,
    bytes::{decode, encode, random},
    list::{Change, Device, Kind, List, values},
    relay::Relay,
};
use async_channel::{Receiver, Sender};
use async_io::{Async, block_on};
use async_tungstenite::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
};
use futures_lite::{FutureExt, StreamExt};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
};

pub fn folder() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/globe-connect"
    ))
}

pub fn fixture<T: DeserializeOwned>(name: &str) -> T {
    let text = fs::read_to_string(folder().join(name)).expect("fixture");
    serde_json::from_str(&text).expect("fixture JSON")
}

pub struct Known {
    pub device: Device,
    pub keys: Keys,
}

/// A device of `devices.json`.
pub fn known(name: &str) -> Known {
    let all: Value = fixture("devices.json");
    let found = &all["devices"][name];
    let secret = |field: &str| {
        decode(found[field].as_str().expect("secret")).expect("a secret has 32 bytes")
    };
    let keys = Keys::from_secrets(secret("signSecret"), secret("channelSecret"));
    let device: Device = serde_json::from_value(found.clone()).expect("device");
    assert_eq!(keys.id(), device.id);
    assert_eq!(keys.channel(), device.channel);
    Known { device, keys }
}

pub fn extend(list: &mut List, change: &Change, by: &Known) {
    let at = 1_800_000_000_000 + list.entries().len() as u64;
    let entry = list.sign(change, &by.keys, at);
    assert_eq!(list.merge(&values(&[entry])), Ok(1));
}

/// A phone, a computer and a server, all added by the phone.
pub fn household() -> List {
    let phone = known("phone");
    let mut list = List::default();
    for name in ["phone", "computer", "server"] {
        extend(&mut list, &Change::Add(known(name).device), &phone);
    }
    assert_eq!(list.devices()[2].kind, Kind::Server);
    list
}

/// A device that has joined, with its file in a folder of its own.
pub struct Kept {
    pub members: Arc<Members>,
    pub folder: tempfile::TempDir,
}

impl Kept {
    pub fn new(known: Known, list: List) -> Self {
        let folder = tempfile::tempdir().expect("folder");
        let (account, who) = ("account".into(), "octocat".into());
        let members = Members::join(folder.path(), known.keys, account, who, list);
        Self {
            members: Arc::new(members.expect("saved")),
            folder,
        }
    }
}

type Socket = WebSocketStream<Async<TcpStream>>;

/// Joins the two ends of a stream, as the relay does. It lets everybody in, so
/// all that keeps a stranger out is the channel.
pub struct Streams {
    port: u16,
    /// The streams that somebody opened, for the computer to accept.
    pub opened: Receiver<String>,
}

impl Default for Streams {
    fn default() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("port");
        let port = listener.local_addr().expect("address").port();
        let (open, opened) = async_channel::unbounded();
        let waiting: Arc<Mutex<HashMap<String, Sender<Socket>>>> = Arc::default();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (open, waiting) = (open.clone(), waiting.clone());
                thread::spawn(move || {
                    let mut path = String::new();
                    // The library's own signature for this.
                    #[allow(clippy::result_large_err)]
                    let note = |request: &Request, response: Response| {
                        path = request.uri().path().to_owned();
                        Ok(response)
                    };
                    let stream = Async::new(stream).expect("socket");
                    let socket = block_on(accept_hdr_async(stream, note));
                    let Ok(mut socket) = socket else { return };
                    if let Some(name) = path.strip_prefix("/v1/accept/") {
                        let opener = waiting.lock().expect("streams").remove(name);
                        if let Some(opener) = opener {
                            let _ = opener.send_blocking(socket);
                        }
                        return;
                    }
                    let name = encode(&random().expect("random")[..16]);
                    let (accept, accepted) = async_channel::bounded(1);
                    waiting
                        .lock()
                        .expect("streams")
                        .insert(name.clone(), accept);
                    let _ = open.send_blocking(name);
                    block_on(async {
                        let Ok(other) = accepted.recv().await else {
                            return;
                        };
                        let _ = socket.send(Message::text("open")).await;
                        let (to_opener, from_opener) = socket.split();
                        let (to_computer, from_computer) = other.split();
                        pass(from_opener, to_computer)
                            .or(pass(from_computer, to_opener))
                            .await;
                    });
                });
            }
        });
        Self { port, opened }
    }
}

type Reads = async_tungstenite::WebSocketReceiver<Async<TcpStream>>;
type Writes = async_tungstenite::WebSocketSender<Async<TcpStream>>;

async fn pass(mut from: Reads, mut to: Writes) {
    while let Some(Ok(message @ Message::Binary(_))) = from.next().await {
        if to.send(message).await.is_err() {
            return;
        }
    }
    let _ = to.close(None).await;
}

impl Streams {
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn relay(&self) -> Relay {
        Relay::at(&self.origin()).expect("address")
    }
}
