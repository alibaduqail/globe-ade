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
//! Which calls touch the disk, and so can take a moment:
//! [`Listener::start`] and [`Listener::remove_device`]. The others only wait for
//! a short lock. A save that a phone caused can hold that lock, so call
//! [`Listener::devices`] when [`Listener::changes`] fires and not on each frame.

mod access;
mod clock;
mod codex_login;
mod connection;
mod convert;
mod http;
mod tailscale;

pub use access::{Device, PairingOffer};
pub use codex_login::CodexSignIn;
pub use tailscale::{Problem, Tailscale};

use access::Access;
use async_channel::{Receiver, Sender};
use async_io::Async;
use clock::Clock;
use futures_lite::FutureExt;
use globe_engine::engine::Engine;
use globe_protocol::{
    Hello, Host, HostId, VERSIONS,
    limits::{CONNECTIONS, SIGN_IN_LIMIT},
};
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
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
}

/// Why the listener ends a connection.
#[derive(Clone, Copy)]
enum End {
    Removed,
    Stopping,
}

struct Open {
    /// The phone, once it has signed in.
    device: Option<String>,
    end: Sender<End>,
    socket: TcpStream,
}

struct Shared {
    engine: Engine,
    codex: codex_login::Login,
    access: Access,
    clock: Clock,
    host: Host,
    public_name: Mutex<Option<String>>,
    open: Mutex<HashMap<u64, Open>>,
    #[cfg(feature = "test-support")]
    hooks: hooks::Hooks,
}

impl Shared {
    fn open(&self) -> MutexGuard<'_, HashMap<u64, Open>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn public_name(&self) -> MutexGuard<'_, Option<String>> {
        self.public_name
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn hello(&self) -> Hello {
        Hello {
            protocol: VERSIONS,
            host: self.host.clone(),
            globe: env!("CARGO_PKG_VERSION").into(),
            features: vec!["codex_account".into()],
        }
    }

    fn signed_in(&self, connection: u64, device: &str) {
        if let Some(open) = self.open().get_mut(&connection) {
            open.device = Some(device.into());
        }
    }

    /// Removes a phone and ends its connections, except the one that asked.
    fn remove(&self, device: &str, asking: Option<u64>) -> Result<(), String> {
        let removed = self.access.remove(device);
        self.codex.cancel(device);
        for (number, open) in self.open().iter() {
            if open.device.as_deref() == Some(device) && asking != Some(*number) {
                let _ = open.end.try_send(End::Removed);
            }
        }
        removed
    }

    /// The Codex CLI of a test. Otherwise it is the one that is installed.
    fn codex_program(&self) -> Option<PathBuf> {
        #[cfg(feature = "test-support")]
        return self.hooks.codex();
        #[cfg(not(feature = "test-support"))]
        None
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

/// A running listener. Drop it to stop.
pub struct Listener {
    shared: Arc<Shared>,
    port: u16,
    stop: Sender<()>,
    accepting: Mutex<Option<JoinHandle<Vec<JoinHandle<()>>>>>,
}

impl Listener {
    /// Binds the port and reads the paired phones. Reads and writes the disk.
    pub fn start(engine: Engine, options: Options) -> io::Result<Self> {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, options.port))?;
        let port = socket.local_addr()?.port();
        let socket = Async::new(socket)?;
        let clock = Clock::default();
        let id = HostId::try_from(access::host_id(&options.folder)?)
            .map_err(|_| io::Error::other("Invalid computer id"))?;
        let access = Access::load(options.folder, &clock);
        let shared = Arc::new(Shared {
            engine,
            codex: codex_login::Login::new(access.watchers.clone()),
            access,
            clock,
            host: Host {
                id,
                name: options.name,
            },
            public_name: Mutex::default(),
            open: Mutex::default(),
            #[cfg(feature = "test-support")]
            hooks: hooks::Hooks::default(),
        });
        let (stop, stopped) = async_channel::bounded(1);
        let accepting = thread::Builder::new().name("globe-remote".into()).spawn({
            let shared = shared.clone();
            move || accept(&shared, &socket, &stopped)
        })?;
        Ok(Self {
            shared,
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
        self.shared.access.problem.as_deref()
    }

    /// The one name besides this computer's own that a request may be for,
    /// such as its Tailscale name.
    pub fn set_public_name(&self, name: Option<&str>) {
        *self.shared.public_name() = name
            .map(|name| name.trim().trim_end_matches('.').to_ascii_lowercase())
            .filter(|name| !name.is_empty());
    }

    /// Makes the code that pairs one phone, in place of any before it. Only
    /// the person at the computer should be able to ask for one.
    pub fn new_code(&self) -> PairingOffer {
        self.shared.access.new_code(&self.shared.clock)
    }

    /// The code that still works.
    pub fn code(&self) -> Option<PairingOffer> {
        self.shared.access.code(&self.shared.clock)
    }

    pub fn cancel_code(&self) {
        self.shared.access.cancel_code();
    }

    /// The paired phones.
    pub fn devices(&self) -> Vec<Device> {
        self.shared.access.devices(&self.shared.clock)
    }

    /// Cuts off a phone at once, and returns once that is on disk. On an error
    /// the phone has no access, stays listed and can be removed again. Writes
    /// the disk.
    pub fn remove_device(&self, id: &str) -> Result<(), String> {
        self.shared.remove(id, None)
    }

    /// The last time that a phone signed this computer's Codex in to ChatGPT,
    /// since the listener started. Show it: nobody may be at the computer.
    pub fn codex_sign_in(&self) -> Option<CodexSignIn> {
        self.shared.codex.signed_in()
    }

    /// Fires when a phone paired, was removed or signed Codex in, or the code was
    /// made, used or cancelled. It does not fire when a code runs out: it says
    /// when it ends.
    pub fn changes(&self) -> Receiver<()> {
        self.shared.access.watchers.watch()
    }

    /// Closes the port and every connection, and ends a Codex sign-in that a
    /// phone started. For a caller that shares the listener and can't just drop it.
    pub fn close(&self) {
        // No new connection starts once the accepting thread is gone.
        self.stop.close();
        let accepting = self
            .accepting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let threads = accepting.and_then(|a| a.join().ok());
        for open in self.shared.open().values() {
            let _ = open.end.try_send(End::Stopping);
            let _ = open.socket.shutdown(Shutdown::Both);
        }
        for thread in threads.unwrap_or_default() {
            let _ = thread.join();
        }
        self.shared.codex.close();
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.close();
    }
}

/// Takes a connection off the list however its thread ends, a panic included.
struct Leave(Arc<Shared>, u64);

impl Drop for Leave {
    fn drop(&mut self) {
        self.0.open().remove(&self.1);
        #[cfg(feature = "test-support")]
        self.0.hooks.left();
    }
}

/// Gives each connection a thread, until the listener stops. Returns them.
fn accept(
    shared: &Arc<Shared>,
    socket: &Async<TcpListener>,
    stopped: &Receiver<()>,
) -> Vec<JoinHandle<()>> {
    let mut threads: Vec<JoinHandle<()>> = Vec::new();
    for number in 0.. {
        let next = async { Some(socket.accept().await) }.or(async {
            let _ = stopped.recv().await;
            None
        });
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
        let crowded = {
            let mut open = shared.open();
            if open.len() >= CONNECTIONS + TURNED_AWAY {
                continue;
            }
            let crowded = open.len() >= CONNECTIONS;
            let device = None;
            open.insert(
                number,
                Open {
                    device,
                    end,
                    socket: handle,
                },
            );
            crowded
        };
        let leave = Leave(shared.clone(), number);
        let spawned = thread::Builder::new()
            .name("globe-phone".into())
            .spawn(move || {
                let (shared, number) = (&leave.0, leave.1);
                let serve = connection::serve(shared, number, stream, ended, crowded, deadline);
                async_io::block_on(serve);
            });
        threads.extend(spawned.ok());
    }
    threads
}

/// What a test can do that a caller can't.
#[cfg(feature = "test-support")]
mod hooks {
    use super::{Listener, PoisonError, Shared};
    use async_channel::{Receiver, Sender};
    use globe_protocol::AccountState;
    use std::{
        path::PathBuf,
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
        codex: Mutex<Option<PathBuf>>,
    }

    impl Hooks {
        pub(super) fn page(&self) -> Option<usize> {
            Some(self.page.load(Ordering::Relaxed)).filter(|page| *page > 0)
        }

        pub(super) fn codex(&self) -> Option<PathBuf> {
            let codex = self.codex.lock().unwrap_or_else(PoisonError::into_inner);
            codex.clone()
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

        /// Asks this program in place of the Codex CLI that is installed.
        pub fn use_codex(&self, program: PathBuf) {
            let codex = &self.shared.hooks.codex;
            *codex.lock().unwrap_or_else(PoisonError::into_inner) = Some(program);
        }

        /// What the phone that asked about Codex would hear now.
        pub fn codex_state(&self) -> Option<AccountState> {
            self.shared.codex.state()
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
