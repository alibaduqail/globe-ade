//! Phone access: the switch, what it takes to reach this computer, pairing and
//! the paired phones. The listener decides who gets in. One thread does all of
//! the Tailscale work in order, so that taking the handler down comes last.
//!
//! The page in the app only shows the [`Status`] this reports, and sends
//! [`Ask`]s.

use crate::settings;
use globe_core::policy::{self, Capability};
use globe_engine::{engine::Engine, saved_file};
pub use globe_remote::Problem;
use globe_remote::{Connections, Listener, Options, Tailscale, boards::Service};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

/// The port on the Tailscale network, and the one the listener prefers here.
/// Funnel can't open it to the internet.
pub const PORT: u16 = 8790;
/// How soon to look again after a trouble that can pass by itself, as after a restart
/// of the computer when it comes up later than Globe.
const AGAIN: Duration = Duration::from_secs(30);
/// The longest that quitting waits for Tailscale.
const QUIT: Duration = Duration::from_secs(3);
/// How often a change in the listener is looked for.
const LOOK: Duration = Duration::from_millis(100);

/// What the person at the computer asks for.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Ask {
    Switch(bool),
    /// Look again, as when the page is shown.
    Check,
    Pair,
    CancelPairing,
    Remove(String),
    /// Say how things are, changed or not.
    Report,
}

/// Where a phone would find this computer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Link {
    #[default]
    Off,
    Busy(String),
    /// The name and port that Tailscale serves.
    Ready(String),
    Problem(Problem),
    /// The listener did not start.
    Broken(String),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Pairing {
    #[default]
    None,
    Code {
        code: String,
        ends: SystemTime,
    },
    /// No phone can use the code any more.
    Ended,
    Paired(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub last_used: SystemTime,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub on: bool,
    pub link: Link,
    /// Something that went wrong and does not change the state above.
    pub notice: Option<String>,
    /// What the listener itself says is wrong.
    pub problem: Option<String>,
    /// The listener's port, once it listens.
    pub port: Option<u16>,
    pub pairing: Pairing,
    pub devices: Vec<Device>,
}

/// Where phone access keeps its files and how it reaches Tailscale.
#[derive(Clone)]
pub struct Setup {
    /// The folder of the app's settings.
    pub folder: PathBuf,
    /// Instead of the `tailscale` that is found.
    pub program: Option<PathBuf>,
    /// The port the listener prefers.
    pub port: u16,
    /// How soon to look again after a trouble that can pass by itself.
    pub again: Duration,
    /// Tailscale and Globe Connect share one limit for incoming phones.
    pub connections: Connections,
    pub boards: Option<Service>,
}

impl Setup {
    /// What Globe uses on a real computer.
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            program: None,
            port: PORT,
            again: AGAIN,
            connections: Connections::default(),
            boards: None,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    on: bool,
    /// The ports of ours that a Tailscale handler may still send to.
    ports: Vec<u16>,
}

/// What is kept between runs.
struct Store {
    folder: PathBuf,
    blocked: bool,
    on: AtomicBool,
    ports: Mutex<Vec<u16>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Store {
    const FILE: &str = "phone-access.json";

    /// Off unless the file says that it is on.
    fn read(folder: PathBuf) -> Self {
        let read = settings::read::<Saved>(&folder, Self::FILE, 1 << 20);
        let blocked = read.is_err();
        let saved = read.unwrap_or_default();
        Self {
            folder,
            blocked,
            on: saved.on.into(),
            ports: Mutex::new(saved.ports),
        }
    }

    fn on(&self) -> bool {
        self.on.load(Ordering::Relaxed) && policy::current().allows(Capability::Remote)
    }

    /// Writes what is wanted now, whatever order the writes run in.
    fn write(&self) -> io::Result<()> {
        if self.blocked {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let ports = lock(&self.ports);
        let saved = Saved {
            on: self.on.load(Ordering::Relaxed),
            ports: ports.clone(),
        };
        saved_file::prepare(&self.folder, |out| {
            out.write_all(&serde_json::to_vec(&saved)?)
        })?
        .persist(self.folder.join(Self::FILE))?;
        Ok(())
    }
}

enum Job {
    Ask(Ask),
    /// Answered once everything before it is done and reported.
    #[cfg(feature = "test-support")]
    Sync(mpsc::Sender<()>),
    Stop(mpsc::Sender<()>),
}

/// The listener that runs now, which any thread may close at once.
type Listening = Arc<Mutex<Option<Arc<Listener>>>>;

/// Phone access, running on a thread of its own.
pub struct Phone {
    jobs: mpsc::Sender<Job>,
    store: Arc<Store>,
    listening: Listening,
}

impl Phone {
    /// Starts it, on again when it was left on. `report` hears each change.
    pub fn start(engine: Engine, setup: Setup, report: impl Fn(&Status) + Send + 'static) -> Self {
        let (jobs, queued) = mpsc::channel();
        let store = Arc::new(Store::read(setup.folder.clone()));
        let listening = Listening::default();
        let worker = Worker {
            engine,
            setup,
            store: store.clone(),
            listening: listening.clone(),
            status: Status::default(),
            reported: None,
            again: None,
            doubted: false,
            report: Box::new(report),
        };
        // Without its thread nothing listens, which is the safe way to fail.
        let _ = thread::Builder::new()
            .name("phone access".into())
            .spawn(move || worker.run(queued));
        Self {
            jobs,
            store,
            listening,
        }
    }

    /// Whether the switch is on.
    pub fn on(&self) -> bool {
        self.store.on()
    }

    /// Queues what was asked. A switch is saved, and switching off cuts every
    /// phone off, before this returns.
    pub fn ask(&self, ask: Ask) {
        if let Ask::Switch(on) = ask {
            if on && (self.store.blocked || !policy::current().allows(Capability::Remote)) {
                let _ = self.jobs.send(Job::Ask(Ask::Report));
                return;
            }
            self.store.on.store(on, Ordering::Relaxed);
            if !on {
                self.close();
            }
        }
        let _ = self.jobs.send(Job::Ask(ask));
    }

    fn close(&self) {
        let listener = lock(&self.listening).take();
        if let Some(listener) = listener {
            listener.close();
        }
    }

    /// Cuts every phone off and takes the handler down. While Globe is closed
    /// any program may take its port, and a handler left behind would show that
    /// program to the Tailscale network. Call it before the engine shuts down.
    pub fn shutdown(&self) {
        self.close();
        let (done, finished) = mpsc::channel();
        if self.jobs.send(Job::Stop(done)).is_ok() {
            let _ = finished.recv_timeout(QUIT);
        }
    }

    /// Waits until everything asked so far is done and reported.
    #[cfg(feature = "test-support")]
    pub fn sync(&self) {
        let (done, finished) = mpsc::channel();
        if self.jobs.send(Job::Sync(done)).is_ok() {
            let _ = finished.recv_timeout(Duration::from_secs(20));
        }
    }

    /// The listener, for a test to move its clock.
    #[cfg(feature = "test-support")]
    pub fn listener(&self) -> Option<Arc<Listener>> {
        lock(&self.listening).clone()
    }
}

struct Worker {
    engine: Engine,
    setup: Setup,
    store: Arc<Store>,
    listening: Listening,
    status: Status,
    /// Nothing until the first report, so that one goes out even when it says
    /// that everything is off.
    reported: Option<Status>,
    /// When to look for Tailscale again.
    again: Option<Instant>,
    /// The last check of a link that worked failed, so the next one decides.
    doubted: bool,
    report: Box<dyn Fn(&Status) + Send>,
}

/// What the phone calls this computer.
pub fn computer_name(profile: &std::path::Path) -> String {
    if let Ok(Some(name)) = crate::service::environment_name(profile) {
        return name;
    }
    let system = rustix::system::uname();
    let name = system.nodename().to_string_lossy();
    match name.strip_suffix(".local").unwrap_or(&name) {
        "" => "Computer".into(),
        name => name.into(),
    }
}

#[test]
fn phone_startup_reads_the_shared_environment_name() -> Result<(), String> {
    let profile = tempfile::tempdir().map_err(|e| e.to_string())?;
    globe_testing::make_private(profile.path());
    crate::service::set_environment_name(profile.path(), Some("Tools desk"), false)?;
    assert_eq!(computer_name(profile.path()), "Tools desk");
    Ok(())
}

#[test]
fn redirected_phone_settings_cannot_claim_a_tailscale_handler() -> io::Result<()> {
    use std::{fs, os::unix::fs::symlink};

    let profile = tempfile::tempdir()?;
    let elsewhere = profile.path().join("elsewhere");
    let path = profile.path().join(Store::FILE);
    let settings = br#"{"on":true,"ports":[8790]}"#;
    saved_file::prepare(profile.path(), |out| out.write_all(settings))?.persist(&elsewhere)?;
    symlink(&elsewhere, &path)?;
    let store = Store::read(profile.path().into());
    assert!(!store.on());
    assert!(lock(&store.ports).is_empty());
    assert!(store.write().is_err());
    assert!(path.is_symlink());
    assert_eq!(fs::read(&elsewhere)?.as_slice(), settings);
    fs::remove_file(&path)?;
    fs::rename(elsewhere, path)?;
    let verified = Store::read(profile.path().into());
    assert!(verified.on());
    assert_eq!(*lock(&verified.ports), vec![8790]);
    Ok(())
}

impl Worker {
    fn run(mut self, queued: mpsc::Receiver<Job>) {
        if self.store.on() {
            self.start();
        } else if !lock(&self.store.ports).is_empty() {
            // A handler that could not be removed before.
            self.unpublish();
        }
        self.tell();
        loop {
            // Switched off, it sleeps until it is asked something.
            let quiet = self.listener().is_none() && self.again.is_none();
            let look = if quiet { Duration::MAX } else { LOOK };
            match queued.recv_timeout(look) {
                Ok(Job::Ask(ask)) => self.carry_out(ask),
                #[cfg(feature = "test-support")]
                Ok(Job::Sync(done)) => {
                    self.tell();
                    let _ = done.send(());
                }
                Ok(Job::Stop(done)) => {
                    self.stop();
                    let _ = done.send(());
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return self.stop(),
            }
            if self.again.is_some_and(|at| Instant::now() >= at) {
                self.publish();
            }
            self.tell();
        }
    }

    fn listener(&self) -> Option<Arc<Listener>> {
        lock(&self.listening).clone()
    }

    /// Reports what differs from the last report.
    fn tell(&mut self) {
        let listener = self.listener();
        self.status.on = self.store.on();
        if let Err(why) = policy::current().require(Capability::Remote) {
            self.status.notice = Some(why);
        } else if self.store.blocked {
            self.status.notice = Some("Globe couldn’t verify phone-access.json. Repair or move it, then restart Globe to enable phone access.".into());
        }
        self.status.port = listener.as_ref().map(|listener| listener.port());
        self.status.problem = listener
            .as_ref()
            .and_then(|listener| listener.problem().map(str::to_owned));
        let devices: Vec<Device> = listener.as_ref().map_or_else(Vec::new, |listener| {
            let devices = listener.devices().into_iter();
            devices
                .map(|device| Device {
                    id: device.id,
                    name: device.name,
                    last_used: device.last_used,
                })
                .collect()
        });
        if matches!(self.status.pairing, Pairing::Code { .. })
            && listener.as_ref().is_some_and(|l| l.code().is_none())
        {
            let known = |id: &str| self.status.devices.iter().any(|old| old.id == id);
            self.status.pairing = match devices.iter().find(|device| !known(&device.id)) {
                Some(device) => Pairing::Paired(device.name.clone()),
                None => Pairing::Ended,
            };
        }
        self.status.devices = devices;
        if self.reported.as_ref() != Some(&self.status) {
            (self.report)(&self.status);
            self.reported = Some(self.status.clone());
        }
    }

    fn carry_out(&mut self, ask: Ask) {
        match ask {
            Ask::Switch(on) => {
                self.status.notice =
                    self.store.write().err().map(|_| {
                        "Globe couldn’t save this setting, so a restart may undo it.".into()
                    });
                if on {
                    if self.listener().is_none() {
                        self.start();
                    }
                } else {
                    self.forget();
                    self.status.link = Link::Off;
                    self.tell();
                    self.unpublish();
                }
            }
            Ask::Check => match self.status.link {
                Link::Ready(_) => self.publish(),
                Link::Problem(_) => {
                    self.status.link = Link::Busy("Checking Tailscale…".into());
                    self.tell();
                    self.publish();
                }
                Link::Broken(_) if self.store.on() => self.start(),
                _ => {}
            },
            Ask::Pair => {
                if let (Some(listener), Link::Ready(_)) = (self.listener(), &self.status.link) {
                    let offer = listener.new_code();
                    self.status.pairing = Pairing::Code {
                        code: offer.code,
                        ends: offer.ends,
                    };
                }
            }
            Ask::CancelPairing => {
                if let Some(listener) = self.listener() {
                    listener.cancel_code();
                }
                self.status.pairing = Pairing::None;
            }
            Ask::Remove(device) => {
                if let Some(listener) = self.listener() {
                    self.status.notice = listener.remove_device(&device).err();
                }
            }
            Ask::Report => self.reported = None,
        }
    }

    /// Lets go of everything that belongs to a running listener.
    fn forget(&mut self) {
        self.again = None;
        self.doubted = false;
        self.status.pairing = Pairing::None;
        let listener = lock(&self.listening).take();
        if let Some(listener) = listener {
            listener.close();
        }
    }

    fn start(&mut self) {
        self.forget();
        self.status.link = Link::Busy("Starting…".into());
        self.tell();
        let folder = self.store.folder.join("phone");
        let listen = |port| {
            let options = Options {
                folder: folder.clone(),
                name: computer_name(&self.store.folder),
                port,
                connections: self.setup.connections.clone(),
                boards: self.setup.boards.clone(),
            };
            Listener::start(self.engine.clone(), options)
        };
        // Another program may hold the usual port. Any other one does.
        let started = listen(self.setup.port).or_else(|_| listen(0));
        match started {
            Ok(listener) => {
                {
                    let mut listening = lock(&self.listening);
                    // It may have been switched off meanwhile.
                    if !self.store.on() {
                        return;
                    }
                    *listening = Some(Arc::new(listener));
                }
                self.status.link = Link::Busy("Checking Tailscale…".into());
                self.tell();
                self.publish();
            }
            Err(error) => {
                let why = format!("Globe couldn’t start phone access: {error}");
                self.status.link = Link::Broken(why);
            }
        }
    }

    fn tailscale(&self) -> Result<Tailscale, Problem> {
        let program = self.setup.program.clone();
        program.map_or_else(Tailscale::find, |program| Ok(Tailscale::at(program)))
    }

    /// Has Tailscale bring phones to the listener, or says why it can't.
    fn publish(&mut self) {
        self.again = None;
        let Some(listener) = self.listener() else {
            return;
        };
        let local = listener.port();
        let store = &self.store;
        let before = lock(&store.ports).clone();
        // On disk before the handler exists, so that a crash leaves a trace.
        let note = || {
            if !before.contains(&local) {
                lock(&store.ports).push(local);
            }
            let _ = store.write();
        };
        let published = self
            .tailscale()
            .and_then(|tailscale| tailscale.publish(PORT, local, &before, note));
        if published.is_ok() {
            *lock(&store.ports) = vec![local];
            let _ = store.write();
        }
        // Switched off while Tailscale answered. The next job takes it down.
        if !self.store.on() {
            return;
        }
        let passing = matches!(
            published,
            Err(Problem::NotRunning | Problem::NotSignedIn | Problem::Failed)
        );
        self.again = passing.then(|| Instant::now() + self.setup.again);
        // One slow answer from Tailscale must not shut out a phone that got in
        // until now. Nobody may be at the computer to try again.
        self.doubted = matches!(published, Err(Problem::Failed))
            && matches!(self.status.link, Link::Ready(_))
            && !self.doubted;
        if self.doubted {
            return;
        }
        match published {
            Ok(name) => {
                listener.set_public_name(Some(&name));
                self.status.link = Link::Ready(format!("{name}:{PORT}"));
            }
            Err(problem) => {
                listener.set_public_name(None);
                listener.cancel_code();
                self.status.pairing = Pairing::None;
                self.status.link = Link::Problem(problem);
            }
        }
    }

    /// Takes down the handler that may send to one of our ports, if one may.
    fn remove_handler(&self) -> Result<(), Problem> {
        let ports = lock(&self.store.ports).clone();
        if ports.is_empty() {
            return Ok(());
        }
        let removed = self
            .tailscale()
            .and_then(|tailscale| tailscale.unpublish(PORT, &ports));
        match removed {
            // Without Tailscale there is no handler.
            Ok(()) | Err(Problem::NotInstalled) => {
                lock(&self.store.ports).clear();
                let _ = self.store.write();
                Ok(())
            }
            Err(problem) => Err(problem),
        }
    }

    fn unpublish(&mut self) {
        if self.remove_handler().is_err() {
            self.status.notice = Some(format!(
                "Globe couldn’t remove its Tailscale handler. It tries again at its next start. \
                 To remove it now, run `tailscale serve --https={PORT} --set-path=/ off`."
            ));
        }
    }

    fn stop(&mut self) {
        self.forget();
        let _ = self.remove_handler();
    }
}
