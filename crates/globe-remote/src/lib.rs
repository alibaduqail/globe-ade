//! The network edge of Globe, for the phone app. It speaks the protocol to
//! phones and asks the engine for everything about a thread. It decides nothing
//! about threads itself.
//!
//! It listens on 127.0.0.1 only. Something in front of it, such as Tailscale,
//! has to bring the phone here and encrypt the way. A paired phone can approve
//! commands, so everything that arrives is untrusted until it has paired.
//!
//! Nothing listens until [`Listener::start`], and it costs nothing then.
//! [`Listener::close`], or dropping the [`Listener`], closes the port and every
//! connection before it returns. [`Tailscale`] brings a phone to the port.
//!
//! [`Channels`] is the other way in, for the devices of Globe Connect. It opens
//! no port: this computer goes to the relay itself. A device has proved who it
//! is before anything here hears from it.
//!
//! Which calls touch the disk, and so can take a moment:
//! [`Listener::start`] and [`Listener::remove_device`]. The others only wait for
//! a short lock. A save that a phone caused can hold that lock, so call
//! [`Listener::devices`] when [`Listener::changes`] fires and not on each frame.

mod access;
pub mod boards;
mod channels;
mod clock;
mod connection;
mod convert;
mod http;
mod tailscale;

pub use access::{Device, PairingOffer, one_line};
pub use channels::Channels;
pub use tailscale::{Forward, Problem, Tailscale, forward_guard};

use access::Access;
use async_channel::{Receiver, Sender};
use async_io::Async;
use clock::Clock;
use connection::{Connection, Socket};
use futures_lite::FutureExt;
use globe_connect::Members;
use globe_engine::engine::Engine;
use globe_protocol::{
    BOARD, BOARD_ACTIONS, FEATURES, Hello, Host, HostId, VERSIONS,
    limits::{CONNECTIONS, SIGN_IN_LIMIT},
};
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, RwLockReadGuard,
        atomic::{AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// Room beyond the limit, so that a phone that is turned away hears why.
const TURNED_AWAY: usize = 4;

/// What the listener starts with.
pub struct Options {
    /// Where the paired phones are kept. It holds nothing else of the caller's.
    pub folder: PathBuf,
    /// What the phone calls this computer.
    pub name: String,
    /// The port on 127.0.0.1. `0` takes any free one.
    pub port: u16,
    /// The same as every other way in has, so that one limit holds for all.
    pub connections: Connections,
    /// Without it, this computer has no message boards for a phone.
    pub boards: Option<boards::Service>,
}

/// How many connections are open, over the listener and [`Channels`] together.
#[derive(Clone, Default)]
pub struct Connections(Arc<AtomicUsize>);

/// The place of one connection. Dropping it makes room.
struct Place(Connections);

impl Connections {
    /// Takes a place, and says how many were taken before.
    fn enter(&self) -> (Place, usize) {
        let before = self.0.fetch_add(1, Ordering::Relaxed);
        (Place(self.clone()), before)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        (self.0).0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What only the listener has.
struct Pairing {
    access: Access,
    public_name: Mutex<Option<String>>,
}

impl Pairing {
    fn public_name(&self) -> MutexGuard<'_, Option<String>> {
        self.public_name
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Who may connect.
enum Way {
    /// Phones that paired here.
    Paired(Arc<Pairing>),
    /// The devices of Globe Connect, which have proved who they are.
    Connect(Arc<Members>),
}

/// While it lives, a removal waits.
#[allow(dead_code)] // It is only held.
enum Admitted<'a> {
    Paired(RwLockReadGuard<'a, Vec<access::Paired>>),
    Connect(globe_connect::Admitted<'a>),
}

/// Why this computer ends a connection.
#[derive(Clone, Copy)]
enum End {
    Removed,
    Stopping,
}

struct Open {
    /// The phone, once it has signed in.
    device: Option<String>,
    end: Sender<End>,
    /// Of a connection to the listener, to end it from another thread.
    socket: Option<TcpStream>,
}

struct Shared {
    engine: Engine,
    way: Way,
    clock: Clock,
    host: Host,
    connections: Connections,
    boards: Option<boards::Service>,
    open: Mutex<HashMap<u64, Open>>,
    #[cfg(feature = "test-support")]
    hooks: hooks::Hooks,
}

impl Shared {
    fn open(&self) -> MutexGuard<'_, HashMap<u64, Open>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether this device still has access.
    fn allows(&self, device: &str) -> bool {
        match &self.way {
            Way::Paired(pairing) => pairing.access.allows(device, &self.clock),
            Way::Connect(members) => members.allows(device),
        }
    }

    /// The same, held, so that nothing a removed device asked for starts after
    /// its removal returned.
    fn admit(&self, device: &str) -> Option<Admitted<'_>> {
        match &self.way {
            Way::Paired(pairing) => {
                let admitted = pairing.access.admit(device, &self.clock);
                admitted.map(Admitted::Paired)
            }
            Way::Connect(members) => members.admit(device).map(Admitted::Connect),
        }
    }

    /// Why a device without access has none.
    fn end(&self) -> End {
        match &self.way {
            Way::Connect(members) if !members.serves() => End::Stopping,
            _ => End::Removed,
        }
    }

    fn hello(&self) -> Hello {
        Hello {
            protocol: VERSIONS,
            host: self.host.clone(),
            globe: env!("CARGO_PKG_VERSION").into(),
            features: {
                let board = self
                    .boards
                    .as_ref()
                    .into_iter()
                    .flat_map(|_| [BOARD, BOARD_ACTIONS]);
                FEATURES
                    .into_iter()
                    .chain(board)
                    .map(String::from)
                    .collect()
            },
        }
    }

    fn signed_in(&self, connection: u64, device: &str) {
        if let Some(open) = self.open().get_mut(&connection) {
            open.device = Some(device.into());
        }
    }

    /// Removes a paired phone and ends its connections, except the one that asked.
    fn remove(&self, access: &Access, device: &str, asking: Option<u64>) -> Result<(), String> {
        let removed = access.remove(device);
        for (number, open) in self.open().iter() {
            if open.device.as_deref() == Some(device) && asking != Some(*number) {
                let _ = open.end.try_send(End::Removed);
            }
        }
        removed
    }

    /// Ends every connection that is open now. Each one's thread goes by itself.
    fn end_all(&self) {
        for open in self.open().values() {
            let _ = open.end.try_send(End::Stopping);
            if let Some(socket) = &open.socket {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }

    /// The turns in one snapshot.
    fn page(&self) -> usize {
        #[cfg(feature = "test-support")]
        if let Some(page) = self.hooks.page() {
            return page;
        }
        globe_protocol::limits::SNAPSHOT_TURNS
    }
}

/// The id that a phone knows this computer by, however it comes in.
fn host(folder: &Path, name: String) -> io::Result<Host> {
    let id = HostId::try_from(access::host_id(folder)?)
        .map_err(|_| io::Error::other("Invalid computer id"))?;
    Ok(Host { id, name })
}

/// A running listener. Drop it to stop.
pub struct Listener {
    shared: Arc<Shared>,
    pairing: Arc<Pairing>,
    port: u16,
    stop: Sender<()>,
    accepting: Mutex<Option<JoinHandle<Vec<JoinHandle<()>>>>>,
}

impl Listener {
    /// Binds the port and reads the paired phones. Reads and writes the disk.
    pub fn start(engine: Engine, options: Options) -> io::Result<Self> {
        globe_core::policy::current()
            .require(globe_core::policy::Capability::Remote)
            .map_err(|reason| io::Error::new(io::ErrorKind::PermissionDenied, reason))?;
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, options.port))?;
        Self::start_bound(engine, options, socket)
    }

    fn start_bound(engine: Engine, options: Options, socket: TcpListener) -> io::Result<Self> {
        let port = socket.local_addr()?.port();
        let socket = Async::new(socket)?;
        let clock = Clock::default();
        let host = host(&options.folder, options.name)?;
        let pairing = Arc::new(Pairing {
            access: Access::load(options.folder, &clock),
            public_name: Mutex::default(),
        });
        let shared = Arc::new(Shared {
            engine,
            way: Way::Paired(pairing.clone()),
            clock,
            host,
            connections: options.connections,
            boards: options.boards,
            open: Mutex::default(),
            #[cfg(feature = "test-support")]
            hooks: hooks::Hooks::default(),
        });
        let (stop, stopped) = async_channel::bounded(1);
        let accepting = thread::Builder::new().name("globe-remote".into()).spawn({
            let (shared, pairing) = (shared.clone(), pairing.clone());
            move || accept(&shared, &pairing, &socket, &stopped)
        })?;
        Ok(Self {
            shared,
            pairing,
            port,
            stop,
            accepting: Mutex::new(Some(accepting)),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Why the list of paired phones could not be read at the start. Show it:
    /// every phone has to pair again.
    pub fn problem(&self) -> Option<&str> {
        self.pairing.access.problem.as_deref()
    }

    /// The one name besides this computer's own that a request may be for,
    /// such as its Tailscale name.
    pub fn set_public_name(&self, name: Option<&str>) {
        *self.pairing.public_name() = name
            .map(|name| name.trim().trim_end_matches('.').to_ascii_lowercase())
            .filter(|name| !name.is_empty());
    }

    /// Makes the code that pairs one phone, in place of any before it. Only
    /// the person at the computer should be able to ask for one.
    pub fn new_code(&self) -> PairingOffer {
        self.pairing.access.new_code(&self.shared.clock)
    }

    /// The code that still works.
    pub fn code(&self) -> Option<PairingOffer> {
        self.pairing.access.code(&self.shared.clock)
    }

    pub fn cancel_code(&self) {
        self.pairing.access.cancel_code();
    }

    /// The paired phones.
    pub fn devices(&self) -> Vec<Device> {
        self.pairing.access.devices(&self.shared.clock)
    }

    /// Cuts off a phone at once, and returns once that is on disk. On an error
    /// the phone has no access, stays listed and can be removed again. Writes
    /// the disk.
    pub fn remove_device(&self, id: &str) -> Result<(), String> {
        self.shared.remove(&self.pairing.access, id, None)
    }

    /// Fires when a phone paired or was removed, or the code was made, used or
    /// cancelled. It does not fire when a code runs out: it says when it ends.
    pub fn changes(&self) -> Receiver<()> {
        self.pairing.access.changes()
    }

    /// Closes the port and every connection, for a caller that shares the
    /// listener and can't just drop it.
    pub fn close(&self) {
        // No new connection starts once the accepting thread is gone.
        self.stop.close();
        // Concurrent callers all wait for the same shutdown to finish.
        let mut accepting = self
            .accepting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let threads = accepting.take().and_then(|a| a.join().ok());
        self.shared.end_all();
        for thread in threads.unwrap_or_default() {
            let _ = thread.join();
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.close();
    }
}

/// Takes a connection off the list however its thread ends, a panic included.
struct Leave {
    shared: Arc<Shared>,
    number: u64,
}

impl Drop for Leave {
    fn drop(&mut self) {
        self.shared.open().remove(&self.number);
        #[cfg(feature = "test-support")]
        self.shared.hooks.left();
    }
}

/// Gives each connection a thread, until the listener stops. Returns them.
fn accept(
    shared: &Arc<Shared>,
    pairing: &Arc<Pairing>,
    socket: &Async<TcpListener>,
    stopped: &Receiver<()>,
) -> Vec<JoinHandle<()>> {
    let mut threads: Vec<JoinHandle<()>> = Vec::new();
    for number in 0.. {
        let next = async {
            let _ = stopped.recv().await;
            None
        }
        .or(async { Some(socket.accept().await) });
        let Some(accepted) = async_io::block_on(next) else {
            break;
        };
        let Ok((stream, _)) = accepted else {
            // As when the process is out of files.
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        threads.retain(|thread| !thread.is_finished());
        let Ok(handle) = stream.get_ref().try_clone() else {
            continue;
        };
        let (end, ended) = async_channel::bounded(1);
        // Counted from here, so that a slow thread start gives no extra time.
        let deadline = shared.clock.now() + SIGN_IN_LIMIT;
        let (place, before) = shared.connections.enter();
        if before >= CONNECTIONS + TURNED_AWAY {
            continue;
        }
        let crowded = before >= CONNECTIONS;
        let open = Open {
            device: None,
            end,
            socket: Some(handle),
        };
        shared.open().insert(number, open);
        let shared = shared.clone();
        let leave = Leave { shared, number };
        let pairing = pairing.clone();
        let spawned = thread::Builder::new()
            .name("globe-phone".into())
            .spawn(move || {
                let _place = place;
                let shared = &leave.shared;
                let socket = connection::upgrade(shared, &pairing, stream, deadline);
                async_io::block_on(async {
                    if let Some(socket) = socket.await {
                        let socket = Socket::Plain(Box::new(socket));
                        let connection = Connection::new(shared, number, socket, ended, deadline);
                        connection.serve(crowded).await;
                    }
                });
            });
        threads.extend(spawned.ok());
    }
    #[cfg(target_os = "linux")]
    globe_core::process::stop_accepting(socket.get_ref());
    threads
}

/// What a test can do that a caller can't.
#[cfg(feature = "test-support")]
mod hooks {
    use super::{Listener, PoisonError, Shared};
    use async_channel::{Receiver, Sender};
    use std::{
        sync::{
            Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        time::Duration,
    };

    #[derive(Default)]
    pub(super) struct Hooks {
        page: AtomicUsize,
        panic: AtomicBool,
        left: Mutex<Option<Sender<()>>>,
    }

    impl Hooks {
        pub(super) fn page(&self) -> Option<usize> {
            Some(self.page.load(Ordering::Relaxed)).filter(|page| *page > 0)
        }

        pub(super) fn left(&self) {
            let left = self.left.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(left) = &*left {
                let _ = left.try_send(());
            }
        }
    }

    impl Shared {
        pub(crate) fn panic_if_asked(&self) {
            assert!(
                !self.hooks.panic.swap(false, Ordering::Relaxed),
                "a test asked this connection to panic"
            );
        }
    }

    impl Listener {
        /// Moves the listener's clock forward.
        pub fn advance(&self, by: Duration) {
            self.shared.clock.advance(by);
        }

        /// Puts this many turns in a snapshot.
        pub fn set_page(&self, turns: usize) {
            self.shared.hooks.page.store(turns, Ordering::Relaxed);
        }

        /// The next message of any connection panics its thread.
        pub fn panic_on_next_message(&self) {
            self.shared.hooks.panic.store(true, Ordering::Relaxed);
        }

        pub fn connections(&self) -> usize {
            self.shared.open().len()
        }

        /// Hears once for each connection that ends from now on.
        pub fn ended(&self) -> Receiver<()> {
            let (sender, receiver) = async_channel::unbounded();
            let mut left = self
                .shared
                .hooks
                .left
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *left = Some(sender);
            receiver
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
#[allow(clippy::unwrap_used)]
fn a_listener_stops_even_if_a_starting_child_holds_a_copy_of_its_socket() {
    let folder = tempfile::tempdir().unwrap();
    let options = Options {
        folder: folder.path().to_owned(),
        name: "Example".into(),
        port: 0,
        connections: Connections::default(),
        boards: None,
    };
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = socket.local_addr().unwrap();
    // A concurrent child inherits this open file description until exec.
    let inherited = socket.try_clone().unwrap();
    let listener = Listener::start_bound(Engine::new(None), options, socket).unwrap();
    listener.close();
    assert!(TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err());
    drop(inherited);
}
