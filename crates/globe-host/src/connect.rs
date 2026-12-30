//! Globe Connect: signing in, joining, the devices that belong together, and
//! the connection to the relay that lets them reach this computer. The rules are
//! in `globe-connect`, and the phones are served by `globe-remote`.
//!
//! One thread does all of it and is the only one that waits for the relay. A
//! screen only shows the [`Status`] this reports, and sends [`Ask`]s.

mod arrival;
pub(crate) mod cloud;
mod opened;
mod serve;

use crate::{alerts::Alerts, settings};
use futures_lite::FutureExt;
use globe_connect::{
    Members,
    list::{Device as Listed, Kind, List},
    relay::Relay,
};
use globe_core::policy::{self, Capability};
use globe_engine::engine::Engine;
use globe_remote::{Channels, Connections, boards::Service, one_line};
use opened::Opened;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    io,
    os::unix::{fs::MetadataExt, net::UnixStream},
    panic::{self, AssertUnwindSafe},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc},
    thread,
    time::Duration,
};

/// The longest that quitting waits for the thread.
const QUIT: Duration = Duration::from_secs(3);
/// How long it stays quiet after a bug ended it.
const AFTER_PANIC: Duration = Duration::from_secs(if cfg!(feature = "test-support") {
    1
} else {
    30
});

/// What the person at the computer asks for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Ask {
    /// Once this computer has joined. Off keeps the keys and closes everything.
    Switch(bool),
    /// Start to join. Also from [`Fix::JoinAgain`], where it forgets the old keys.
    SignIn,
    /// Give up joining.
    Cancel,
    /// The other device shows the same code. The number is that of
    /// [`State::Compare`], so that the answer is about the code that was seen.
    CodesMatch(u64),
    CodesDiffer,
    /// Delete the account's list and be its first device, while joining. It cuts
    /// every other device off.
    StartAgain,
    /// Show the code for this request of [`Status::requests`].
    Open(u64),
    /// Back from it without deciding, or done with one that is approved.
    Close(u64),
    /// The codes match, and the device may come in.
    Approve(u64),
    Refuse(u64),
    /// Cut devices off for good, all at once. `entries` is that of the
    /// [`Status`] that the person was asked about: whoever these devices let in
    /// since goes too.
    Remove {
        devices: Vec<String>,
        entries: usize,
    },
    /// Take this device off the list and delete its keys.
    Leave,
    /// Delete everything that the relay has, for every device.
    DeleteAccount,
    /// Try the relay now, instead of later.
    Retry,
    /// Say how things are, changed or not.
    Report,
}

/// What the person can do about [`State::Trouble`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fix {
    /// Nothing. It goes on trying by itself.
    Wait,
    /// Install a newer Globe.
    Update,
    /// Join again, with [`Ask::SignIn`].
    JoinAgain,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum State {
    /// This build knows no relay.
    #[default]
    NotSetUp,
    /// This device has not joined.
    SignedOut,
    /// Waits for the person to sign in at this address.
    SigningIn {
        link: String,
    },
    /// Signed in. Waits for one of the other devices to open the request.
    Waiting,
    /// Another device shows a code. The person says whether it is this one.
    Compare {
        round: u64,
        code: String,
        /// The name of the other device, if it is known.
        by: Option<String>,
        /// It has approved already, and only this answer is missing.
        approved: bool,
    },
    /// The codes match. Waits for the other device to approve.
    Confirmed {
        code: String,
        by: Option<String>,
    },
    /// Joined and switched off.
    Off,
    /// Switched on, and not connected yet.
    Connecting,
    On,
    /// Switched on, but no device can reach this one.
    Trouble {
        why: String,
        fix: Fix,
    },
    /// Tells the other devices that this one goes. Its keys are deleted already.
    Leaving,
}

/// A device on the list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    /// Chosen by the device. It is one line, and still untrusted.
    pub name: String,
    pub kind: Kind,
    /// It is this one.
    pub this: bool,
    /// It has a connection to this one now.
    pub connected: bool,
    /// The relay says that it can be reached. Only computers and servers can.
    pub online: bool,
    /// The name of the device that approved it, if that is still on the list.
    pub added_by: Option<String>,
    /// The ids of the devices that it let in, that those let in, and so on.
    pub let_in: Vec<String>,
    /// It was removed here and has no access. The others don't know yet.
    pub removing: bool,
}

/// Somebody wants to join.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub join: u64,
    /// For [`Ask::Remove`], if the person sees too late that the codes differ.
    pub device: String,
    pub name: String,
    pub kind: Kind,
    /// The person has opened it here.
    pub open: bool,
    /// Comes soon after that.
    pub code: Option<String>,
    /// It is on the list now. The person may still have to compare the code on
    /// the new device, so this stays until [`Ask::Close`].
    pub approved: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub state: State,
    /// The name of the account, only to show.
    pub who: Option<String>,
    /// Something that went wrong and does not change the state above.
    pub notice: Option<String>,
    pub devices: Vec<Device>,
    /// How long the list of the devices is, for [`Ask::Remove`].
    pub entries: usize,
    pub requests: Vec<Request>,
}

/// What it starts with.
#[derive(Clone)]
pub struct Setup {
    /// Where threads are saved. The keys go into `connect` below it.
    pub folder: PathBuf,
    /// What this installation of Globe is.
    pub kind: Kind,
    /// What the other devices call it.
    pub name: String,
    pub relay: Option<Arc<Relay>>,
    /// The same as phone access has.
    pub connections: Connections,
    /// Whoever has the message boards.
    pub boards: Option<Service>,
    /// What waits for the phones. Without one, there are no alerts.
    pub alerts: Option<Arc<Alerts>>,
}

impl Setup {
    /// A saved membership can enable remote access without a window. Refuse
    /// a link to another profile and keys that another user can read.
    fn membership(&self) -> io::Result<PathBuf> {
        let folder = self.folder.join("connect");
        if let Some(file) = settings::open(&folder, "device.json", 4 << 20)?
            && file.metadata()?.mode() & 0o077 != 0
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(folder)
    }
}

enum Job {
    Ask(Ask),
    Stop(mpsc::Sender<()>),
}

/// This device while it is on the list.
#[derive(Clone)]
struct Joined {
    members: Arc<Members>,
    channels: Arc<Channels>,
    opened: Arc<Opened>,
}

/// What the thread and the callers share. Nobody holds the lock for longer than
/// it takes to read it.
#[derive(Default)]
struct Kept(Mutex<Option<Joined>>);

impl Kept {
    fn lock(&self) -> MutexGuard<'_, Option<Joined>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self) -> Option<Joined> {
        self.lock().clone()
    }
}

/// Globe Connect, running on a thread of its own.
pub struct Connect {
    jobs: async_channel::Sender<Job>,
    kept: Arc<Kept>,
}

type Report = dyn Fn(&Status) + Send;

impl Connect {
    /// Starts it, on again when it was left on. `report` hears each change.
    pub fn start(engine: Engine, setup: Setup, report: impl Fn(&Status) + Send + 'static) -> Self {
        Self::with_cloud(engine, setup, None, report)
    }

    pub(crate) fn with_cloud(
        engine: Engine,
        mut setup: Setup,
        cloud: Option<Arc<cloud::CloudLink>>,
        report: impl Fn(&Status) + Send + 'static,
    ) -> Self {
        // A saved membership must not contact the relay when a managed
        // installation has disabled Connect since the last run.
        if !policy::current().allows(Capability::Connect) {
            setup.relay = None;
        }
        let (jobs, asked) = async_channel::unbounded();
        let kept = Arc::<Kept>::default();
        let (changed, changes) = async_channel::bounded(1);
        let mut worker = Worker {
            engine,
            setup,
            cloud,
            kept: kept.clone(),
            asked,
            changed,
            changes,
            state: State::SignedOut,
            who: None,
            notice: None,
            online: HashSet::new(),
            requests: Vec::new(),
            let_in: Vec::new(),
            adding: None,
            reported: None,
            report: Box::new(report),
        };
        // Without its thread nobody comes in, which is the safe way to fail.
        let _ = thread::Builder::new()
            .name("globe connect".into())
            .spawn(move || {
                worker.load();
                // Agents run in this process, so a bug here must not end it.
                while panic::catch_unwind(AssertUnwindSafe(|| worker.run())).is_err() {
                    worker.pause();
                }
            });
        Self { jobs, kept }
    }

    /// Whether this device has joined and is switched on.
    pub fn on(&self) -> bool {
        self.kept.get().is_some_and(|joined| joined.members.on())
    }

    /// Queues what was asked. A switch is saved, and switching off cuts every
    /// device off, before this returns.
    pub fn ask(&self, ask: Ask) {
        if let (Ask::Switch(on), Some(joined)) = (&ask, self.kept.get()) {
            joined.members.switch(*on);
            if !on {
                joined.channels.close();
            }
        }
        let _ = self.jobs.try_send(Job::Ask(ask));
    }

    /// Carries a window's texts to another computer and back, until one of them
    /// ends it or this device may not any more. Blocks, so give it a thread.
    pub(crate) fn carry(&self, window: UnixStream, device: &str) {
        if policy::current().allows(Capability::LinkedEnvironments)
            && let Some(joined) = self.kept.get()
        {
            joined.opened.carry(window, device);
        }
    }

    /// Cuts every device off. Call it before the engine shuts down.
    pub fn shutdown(&self) {
        let (done, finished) = mpsc::channel();
        if self.jobs.try_send(Job::Stop(done)).is_ok() {
            let _ = finished.recv_timeout(QUIT);
        }
        self.jobs.close();
        if let Some(joined) = self.kept.get() {
            joined.opened.close();
            joined.channels.close();
        }
    }
}

/// What the thread does next.
enum Next {
    /// Nothing, until somebody asks.
    Rest,
    SignIn,
    Serve,
    Leave,
    Stop(Option<mpsc::Sender<()>>),
}

/// What woke it.
enum Woken<T> {
    Done(T),
    Asked(Ask),
    /// The list or the connected devices changed.
    Changed,
    Stop(Option<mpsc::Sender<()>>),
}

impl<T> Woken<T> {
    fn map<U>(self, change: impl FnOnce(T) -> U) -> Woken<U> {
        match self {
            Self::Done(done) => Woken::Done(change(done)),
            Self::Asked(ask) => Woken::Asked(ask),
            Self::Changed => Woken::Changed,
            Self::Stop(done) => Woken::Stop(done),
        }
    }
}

struct Worker {
    engine: Engine,
    cloud: Option<Arc<cloud::CloudLink>>,
    setup: Setup,
    kept: Arc<Kept>,
    asked: async_channel::Receiver<Job>,
    /// Fires when the list changed, whoever changed it.
    changed: async_channel::Sender<()>,
    changes: async_channel::Receiver<()>,
    state: State,
    who: Option<String>,
    notice: Option<String>,
    online: HashSet<String>,
    requests: Vec<Request>,
    /// The ones that were approved, until the person closes them.
    let_in: Vec<Request>,
    /// A device that was signed in here and is not on the list yet.
    adding: Option<Listed>,
    reported: Option<Status>,
    report: Box<Report>,
}

const CANNOT_REACH: &str = "Globe can’t reach Globe Connect. Check this computer’s internet \
     connection. Globe goes on trying.";
const UNSAVED: &str = "Globe couldn’t save its devices on this computer. Until it can, a restart \
     undoes the last change: a device that you removed could connect again.";
const NOT_INVITED: &str =
    "Your account may not use this Globe Connect. Ask the person who runs it.";
const NOT_CONNECTED: &str = "Globe isn’t connected to Globe Connect now. Try again in a moment.";

impl Worker {
    /// What an earlier run kept.
    fn load(&mut self) {
        if self.setup.relay.is_none() {
            return;
        }
        match self.setup.membership().and_then(|dir| Members::load(&dir)) {
            Ok(None) => {}
            Ok(Some(members)) => {
                if let Err(why) = self.keep(members) {
                    self.notice = Some(why);
                }
            }
            Err(error) => {
                self.notice = Some(format!(
                    "Globe couldn’t read what this computer keeps for Globe Connect. Sign in \
                     again. ({})",
                    error.kind()
                ));
            }
        }
    }

    fn keep(&mut self, members: Members) -> Result<(), String> {
        let Some(relay) = self.setup.relay.clone() else {
            return Err(NOT_CONNECTED.into());
        };
        if let Some(device) = members.list().device(members.id())
            && (device.kind != self.setup.kind || device.channel != members.keys().channel())
        {
            return Err("The saved device does not match this installation. Sign in again.".into());
        }
        let members = Arc::new(members);
        let changed = self.changed.clone();
        members.on_change(move || {
            let _ = changed.try_send(());
        });
        let channels = Channels::new(
            self.engine.clone(),
            // Where the listener keeps the id that phones know this computer by.
            &self.setup.folder.join("phone"),
            self.setup.name.clone(),
            self.setup.connections.clone(),
            self.setup.boards.clone(),
            relay.clone(),
            members.clone(),
        );
        let channels = channels
            .map_err(|error| format!("Globe Connect couldn’t start: {}", error.kind()))?
            .into();
        let opened = Opened::new(relay, members.clone());
        *self.kept.lock() = Some(Joined {
            members,
            channels,
            opened,
        });
        Ok(())
    }

    fn run(&mut self) {
        async_io::block_on(async {
            let mut next = match (&self.setup.relay, self.kept.get()) {
                (Some(_), Some(_)) => Next::Serve,
                _ => {
                    self.state = State::SignedOut;
                    Next::Rest
                }
            };
            loop {
                next = match next {
                    Next::Rest => self.rest().await,
                    Next::SignIn => self.sign_in().await,
                    Next::Serve => self.serve().await,
                    Next::Leave => self.leave().await,
                    Next::Stop(done) => {
                        if let Some(done) = done {
                            let _ = done.send(());
                        }
                        return;
                    }
                };
                self.online.clear();
                self.requests.clear();
            }
        });
    }

    /// After a bug: nobody stays connected, and it starts over in a while.
    fn pause(&mut self) {
        if let Some(joined) = self.kept.get() {
            joined.channels.close();
        }
        self.online.clear();
        self.requests.clear();
        self.trouble(
            "Something went wrong in Globe Connect. It starts again by itself.",
            Fix::Wait,
        );
        self.tell();
        thread::sleep(AFTER_PANIC);
    }

    fn trouble(&mut self, why: &str, fix: Fix) {
        self.state = State::Trouble {
            why: why.into(),
            fix,
        };
    }

    /// Ends joining, and says why.
    fn give_up(&mut self, why: &str) -> Next {
        self.state = State::SignedOut;
        self.who = None;
        self.notice = Some(why.into());
        Next::Rest
    }

    /// Deletes the keys here, whatever anybody else knows about it.
    fn forget(&mut self) {
        let joined = self.kept.lock().take();
        if let Some(joined) = joined {
            if joined.members.leave().is_err() {
                self.notice = Some(
                    "Globe couldn’t delete what this computer keeps for Globe Connect. Remove this \
                     computer on one of your other devices."
                        .into(),
                );
            }
            joined.channels.close();
        }
        self.let_in.clear();
        self.state = State::SignedOut;
        self.who = None;
    }

    /// Reports what differs from the last report.
    fn tell(&mut self) {
        let joined = self.kept.get();
        let status = Status {
            state: match self.setup.relay {
                Some(_) => self.state.clone(),
                None => State::NotSetUp,
            },
            who: match &joined {
                Some(joined) => Some(one_line(joined.members.who())),
                None => self.who.clone(),
            },
            notice: policy::current()
                .require(Capability::Connect)
                .err()
                .or_else(|| self.notice.clone())
                .or_else(|| {
                    let unsaved = joined.as_ref().is_some_and(|one| one.members.unsaved());
                    unsaved.then(|| UNSAVED.into())
                }),
            entries: joined
                .as_ref()
                .map_or(0, |joined| joined.members.list().entries().len()),
            devices: joined.map_or_else(Vec::new, |joined| self.devices(&joined)),
            requests: [self.let_in.clone(), self.requests.clone()].concat(),
        };
        if self.reported.as_ref() != Some(&status) {
            (self.report)(&status);
            self.reported = Some(status);
        }
    }

    fn devices(
        &self,
        Joined {
            members, channels, ..
        }: &Joined,
    ) -> Vec<Device> {
        let (list, removing) = (members.list(), members.removing());
        let connected = channels.connected();
        let show = |device: &Listed| {
            let by = list.added_by(&device.id).filter(|by| *by != device.id);
            Device {
                id: device.id.clone(),
                name: one_line(&device.name),
                kind: device.kind,
                this: device.id == members.id(),
                connected: connected.contains(&device.id),
                online: self.online.contains(&device.id),
                added_by: by.and_then(|by| name_of(&list, by)),
                let_in: list.let_in_by(&device.id, members.id()),
                removing: removing.contains(&device.id),
            }
        };
        list.devices().iter().map(show).collect()
    }

    /// Tells how things are, and waits for `work` or for something else to do.
    /// The caller may go on with `work` after that.
    async fn or<T>(&mut self, work: impl Future<Output = T>) -> Woken<T> {
        self.tell();
        let joined = self.kept.get();
        let alerts = self.setup.alerts.clone();
        if let Some(alerts) = &alerts
            && !joined.as_ref().is_some_and(|one| one.members.on())
        {
            // No phone is told anything from here.
            alerts.keep(|_, _| false);
        }
        let alerted = async {
            match &alerts {
                Some(alerts) => alerts.changed().await,
                None => std::future::pending().await,
            }
        };
        let came = joined.map(|joined| joined.channels.changes());
        let channels = async {
            match came {
                Some(came) => came.recv().await,
                None => std::future::pending().await,
            }
        };
        let asked = async {
            match self.asked.recv().await {
                Ok(Job::Ask(ask)) => Woken::Asked(ask),
                Ok(Job::Stop(done)) => Woken::Stop(Some(done)),
                Err(_) => Woken::Stop(None),
            }
        };
        let changed = async {
            let listed = async {
                let _ = self.changes.recv().or(channels).await;
            };
            listed.or(alerted).await;
            Woken::Changed
        };
        // The person comes first, however much the relay sends.
        let woken = asked.or(changed).or(async { Woken::Done(work.await) });
        match woken.await {
            Woken::Asked(Ask::Report) => {
                self.reported = None;
                Woken::Changed
            }
            Woken::Asked(ask) => {
                self.notice = None;
                Woken::Asked(ask)
            }
            other => other,
        }
    }

    async fn rest(&mut self) -> Next {
        loop {
            match self.or(std::future::pending::<()>()).await {
                Woken::Asked(Ask::SignIn) if self.setup.relay.is_some() => return Next::SignIn,
                Woken::Stop(done) => return Next::Stop(done),
                _ => {}
            }
        }
    }
}

async fn pause(time: Duration) {
    async_io::Timer::after(time).await;
}

/// The name of a device on `list`, to show.
fn name_of(list: &List, id: &str) -> Option<String> {
    let name = one_line(&list.device(id)?.name);
    Some(name).filter(|name| !name.is_empty())
}
