//! The way in through Globe Connect: sealed channels that the relay carries.
//! This computer fetches each one, so no port is open here.

use crate::{
    Connections, End, Leave, Open, Shared, Way,
    boards::Service,
    clock::Clock,
    connection::{Connection, Socket},
    host,
};
use async_channel::{Receiver, Sender};
use futures_lite::FutureExt;
use globe_connect::{Members, relay::Relay};
use globe_engine::engine::Engine;
use globe_protocol::limits::{CONNECTIONS, SIGN_IN_LIMIT};
use std::{
    collections::HashSet,
    io,
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
};

/// How many may be proving who they are at once. The relay can announce as many
/// as it likes, so these don't count as connections: it could keep every phone
/// of the listener out.
const UNPROVEN: usize = 8;

/// The devices of Globe Connect that are connected to this computer.
pub struct Channels {
    shared: Arc<Shared>,
    relay: Arc<Relay>,
    members: Arc<Members>,
    numbers: AtomicU64,
    threads: Mutex<Vec<JoinHandle<()>>>,
    changed: (Sender<()>, Receiver<()>),
}

impl Channels {
    /// `folder` keeps the id that a phone knows this computer by. It is the
    /// listener's folder, so that both ways lead to one computer. Reads and may
    /// write the disk.
    pub fn new(
        engine: Engine,
        folder: &Path,
        name: String,
        connections: Connections,
        boards: Option<Service>,
        relay: Arc<Relay>,
        members: Arc<Members>,
    ) -> io::Result<Self> {
        globe_core::policy::current()
            .require(globe_core::policy::Capability::Connect)
            .map_err(|reason| io::Error::new(io::ErrorKind::PermissionDenied, reason))?;
        let shared = Arc::new(Shared {
            engine,
            way: Way::Connect(members.clone()),
            clock: Clock::default(),
            host: host(folder, name)?,
            connections,
            boards,
            open: Mutex::default(),
            #[cfg(feature = "test-support")]
            hooks: crate::hooks::Hooks::default(),
        });
        // Runs before a removal returns, on the thread that removed.
        let weak = Arc::downgrade(&shared);
        members.on_change(move || {
            if let Some(shared) = weak.upgrade() {
                end_strangers(&shared);
            }
        });
        Ok(Self {
            shared,
            relay,
            members,
            numbers: AtomicU64::new(0),
            threads: Mutex::default(),
            changed: async_channel::bounded(1),
        })
    }

    fn threads(&self) -> MutexGuard<'_, Vec<JoinHandle<()>>> {
        self.threads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Fetches the stream that the relay announced, on a thread of its own, and
    /// serves the device at its other end once that has proved who it is.
    pub fn answer(&self, stream: String) {
        // Register the channel and its worker together so close cannot miss either.
        let mut threads = self.threads();
        let (end, ended) = async_channel::bounded(1);
        let number = self.numbers.fetch_add(1, Ordering::Relaxed);
        {
            let mut open = self.shared.open();
            if open.values().filter(|one| one.device.is_none()).count() >= UNPROVEN {
                return;
            }
            let one = Open {
                device: None,
                end,
                socket: None,
            };
            open.insert(number, one);
        }
        let shared = self.shared.clone();
        let leave = Leave { shared, number };
        let (relay, members) = (self.relay.clone(), self.members.clone());
        let changed = self.changed.0.clone();
        let spawned = thread::Builder::new()
            .name("globe-channel".into())
            .spawn(move || {
                let told = Told(changed);
                // Dropped before `told`, so that whoever hears of it finds it gone.
                let leave = leave;
                async_io::block_on(serve(&leave, &relay, &members, &stream, ended, &told));
            });
        threads.retain(|thread| !thread.is_finished());
        threads.extend(spawned.ok());
    }

    /// The devices that are connected now.
    pub fn connected(&self) -> HashSet<String> {
        let open = self.shared.open();
        open.values().filter_map(|one| one.device.clone()).collect()
    }

    /// Fires when a device came or went.
    pub fn changes(&self) -> Receiver<()> {
        self.changed.1.clone()
    }

    /// Ends every channel, and returns once each is over. New ones may come.
    pub fn close(&self) {
        let mut threads = self.threads();
        self.shared.end_all();
        for thread in threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for Channels {
    fn drop(&mut self) {
        self.close();
    }
}

/// Says that a device went, however its thread ends.
struct Told(Sender<()>);

impl Told {
    fn tell(&self) {
        let _ = self.0.try_send(());
    }
}

impl Drop for Told {
    fn drop(&mut self) {
        self.tell();
    }
}

/// Ends the channels of devices that have no access any more.
fn end_strangers(shared: &Shared) {
    // Asked first, so that no lock is held within another.
    let open: Vec<_> = shared
        .open()
        .values()
        .map(|one| (one.device.clone(), one.end.clone()))
        .collect();
    for (device, end) in open {
        if device.is_some_and(|device| !shared.allows(&device)) {
            let _ = end.try_send(shared.end());
        }
    }
}

async fn serve(
    leave: &Leave,
    relay: &Relay,
    members: &Members,
    stream: &str,
    ended: Receiver<End>,
    told: &Told,
) {
    let (shared, number) = (&leave.shared, leave.number);
    let deadline = shared.clock.now() + SIGN_IN_LIMIT;
    let accepted = async { globe_connect::accept(relay, members, stream).await.ok() }
        .or(async {
            let _ = ended.recv().await;
            None
        })
        .or(async {
            shared.clock.until(deadline).await;
            None
        });
    let Some((sealed, device)) = accepted.await else {
        return;
    };
    let (_place, before) = shared.connections.enter();
    let socket = Socket::Sealed(Box::new(sealed));
    let mut connection = Connection::new(shared, number, socket, ended, deadline);
    connection.signed_in(device.id);
    told.tell();
    connection.serve(before >= CONNECTIONS).await;
}

#[cfg(feature = "test-support")]
impl Channels {
    /// Moves the clock of the channels forward.
    pub fn advance(&self, by: std::time::Duration) {
        self.shared.clock.advance(by);
    }
}
