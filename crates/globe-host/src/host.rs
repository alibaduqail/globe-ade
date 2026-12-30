//! The host's life: take the data folder, end what an earlier host left, serve
//! windows, and know when to stop.

mod agents;

use crate::{
    Ask, Say,
    awake::{self, Awake},
    board::Boards,
    connect::{self, Connect},
    crash, far,
    log::Log,
    notify,
    phone::{self, Phone, Setup},
    server::Server,
    service::{self, Service},
    socket::{OWNER_ONLY, first_byte, same_user, socket_path},
};
use globe_connect::{list::Kind, relay::Relay};
use globe_core::login_shell;
use globe_engine::{
    archive::Worker,
    engine::{Engine, Left, Space},
};
use rustix::fs::{Mode as FileMode, OFlags};
use signal_hook::{
    consts::{SIGINT, SIGTERM},
    iterator::Signals,
    low_level,
};
use std::{
    fs::{self, File, Permissions},
    io,
    os::unix::{fs::PermissionsExt, net::UnixListener},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

/// How often the host looks whether it still has something to do.
const LOOK: Duration = Duration::from_millis(250);

/// How long a host with no window waits after the last turn.
const IDLE: Duration = Duration::from_secs(10 * 60);

pub struct Options {
    /// Where threads are saved.
    pub data: PathBuf,
    /// Only a window of the same build may link. See [`crate::build_id`].
    pub build: String,
    /// How long the host stays with no window and nothing to do.
    pub idle: Duration,
    /// Runs this program in place of the installed CLIs.
    #[cfg(feature = "test-support")]
    pub program: Option<PathBuf>,
    /// Stands in for `tailscale`, and the listener takes any free port. A test
    /// never reaches the real program.
    #[cfg(feature = "test-support")]
    pub tailscale: PathBuf,
    /// Takes a line for each notification, which a test never really shows.
    #[cfg(feature = "test-support")]
    pub shown: Option<PathBuf>,
}

enum Mode {
    Window,
    Controller,
    Server,
    Background(Box<dyn FnOnce() -> Result<Vec<Space>, String>>),
}

/// One device list and one phone listener for all windows of a host.
struct Devices {
    phone: Phone,
    connect: Connect,
}

#[derive(Default)]
struct Clients {
    devices: OnceLock<Devices>,
    server: Option<Arc<Server>>,
    background: bool,
}

fn options(data: PathBuf) -> Options {
    Options {
        data,
        build: crate::build_id(),
        idle: IDLE,
        #[cfg(feature = "test-support")]
        program: None,
        #[cfg(feature = "test-support")]
        tailscale: "/no-tailscale".into(),
        #[cfg(feature = "test-support")]
        shown: None,
    }
}

/// `globe host <data>`: a host of this build over that data folder.
pub fn main(data: PathBuf, headless: bool) -> ExitCode {
    let mode = if headless {
        login_shell::use_controller_path();
        Mode::Controller
    } else {
        login_shell::learn();
        Mode::Window
    };
    start(options(data), mode)
}

/// A foreground host for globe-server. Its own profile and systemd unit keep
/// it independent of the desktop's per-user login service.
pub fn main_of_server(data: PathBuf) -> ExitCode {
    // A fixture uses only the tools passed by its synthetic machine.
    if cfg!(feature = "test-support") && std::env::var_os("GLOBE_TEST_CLIS").is_some() {
        login_shell::use_controller_path();
    } else {
        login_shell::learn();
    }
    start(options(data), Mode::Server)
}

/// A per-user login service. Read the saved profile only after the previous
/// host has released it, even if the desktop ran for hours after installation.
pub fn background(
    data: PathBuf,
    load: impl FnOnce() -> Result<Vec<Space>, String> + 'static,
) -> ExitCode {
    start(options(data), Mode::Background(Box::new(load)))
}

/// Runs a host until it has nothing left to do, or is told to end.
pub fn run(options: Options) -> ExitCode {
    start(options, Mode::Window)
}

fn start(options: Options, mode: Mode) -> ExitCode {
    // Its own session, so that no terminal's Ctrl-C or closing reaches it. It
    // fails for a host that was started by hand in a shell, which may stay.
    if matches!(mode, Mode::Window | Mode::Controller) {
        let _ = rustix::process::setsid();
    }
    match serve(options, mode) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // A window's host has no terminal. This is for one started by hand.
            eprintln!("globe host: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Whether a host has this data folder. It asks for no more than to read, so a
/// full disk doesn't hide one.
pub fn taken(data: &Path) -> bool {
    held(data, "lock")
}

/// Distinguish an active login service from one waiting for the desktop.
pub fn background_active(data: &Path) -> bool {
    held(data, "background-lock")
}

fn profile_lock(path: &Path, access: OFlags) -> io::Result<File> {
    let flags = OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW | access;
    let file = File::from(rustix::fs::open(
        path,
        flags,
        FileMode::RUSR | FileMode::WUSR,
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The profile lock must be a regular file.",
        ));
    }
    Ok(file)
}

fn held(data: &Path, name: &str) -> bool {
    let lock = profile_lock(&data.join(name), OFlags::RDONLY);
    lock.is_ok_and(|lock| matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)))
}

struct Claim {
    _background: Option<File>,
    _host: File,
}

fn claim(data: &Path, background: bool) -> io::Result<Claim> {
    let host = lock(data, "lock", background)?;
    Ok(Claim {
        _background: background
            .then(|| lock(data, "background-lock", false))
            .transpose()?,
        _host: host,
    })
}

/// The lock that says whose threads these are. It is held while the file is open.
pub(crate) fn lock(data: &Path, name: &str, wait: bool) -> io::Result<File> {
    let file = profile_lock(&data.join(name), OFlags::WRONLY | OFlags::CREATE)?;
    if wait {
        file.lock()?;
        return Ok(file);
    }
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(io::Error::other(
            "Another Globe host already has this data folder.",
        )),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

fn restore(engine: &Engine, spaces: Vec<Space>) -> Result<(), String> {
    engine.set_spaces(spaces.clone());
    agents::register(engine, true);
    for space in spaces {
        engine.load(&space.root, space.model)?;
    }
    engine.enable_schedules();
    engine.enable_workflows();
    Ok(())
}

fn serve(options: Options, mode: Mode) -> io::Result<()> {
    fs::create_dir_all(&options.data)?;
    let data = options.data.canonicalize()?;
    // The copies of projects are in it too, with the modes that Git gives them.
    fs::set_permissions(&data, fs::Permissions::from_mode(OWNER_ONLY))?;
    let background = matches!(mode, Mode::Background(_));
    let controller = matches!(mode, Mode::Controller);
    let server = matches!(mode, Mode::Server);
    let _lock = claim(&data, background)?;
    crash::log_to(&data);
    let log = Log(data.join("host.log"));
    log.line(&format!("start, process {}", std::process::id()));
    // From here on one of these stops the agents and saves, and doesn't just end
    // the process.
    let signals = Signals::new([SIGINT, SIGTERM])?;
    let spaces = if let Mode::Background(load) = mode {
        login_shell::learn();
        match load() {
            Ok(spaces) => spaces,
            Err(error) => {
                log.line("could not read the background profile");
                return Err(io::Error::other(error));
            }
        }
    } else {
        Vec::new()
    };

    let socket = socket_path(&data)?;
    // Only the holder of the lock may remove a socket: it is nobody's now.
    match fs::remove_file(&socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, Permissions::from_mode(0o600))?;

    let worker = Worker::start(data.clone()).with_agent_tools(std::env::current_exe()?);
    if worker.crashed {
        log.line("the last host didn't stop in good order, and its agents were ended");
    }
    let engine = Engine::new(Some(worker));
    if !background && !server {
        agents::register(&engine, controller);
    }
    #[cfg(feature = "test-support")]
    if let Some(program) = options.program {
        engine.use_program(program);
    }
    if background && let Err(error) = restore(&engine, spaces) {
        log.line("could not read saved project threads");
        engine.shutdown();
        return Err(io::Error::other(error));
    }

    // Off until the first window says what the user chose.
    let notify = Arc::new(AtomicBool::new(false));
    let wanted = notify.clone();
    let awake = Arc::new(AtomicBool::new(server));
    let stays = awake.clone();
    let showing = Arc::new(AtomicBool::new(false));
    let shows = showing.clone();
    let clicked = engine.clone();
    let show = move |news| {
        let engine = clicked.clone();
        shows.store(true, Ordering::Relaxed);
        notify::show(news, move |thread| match engine.has_window() {
            true => say(&engine, &Say::Open(thread)),
            false => drop(crate::open(&thread)),
        });
    };
    #[cfg(feature = "test-support")]
    let show = move |news: notify::Notification| match &options.shown {
        Some(file) => write_down(file, &news),
        None => show(news),
    };
    let boards = Boards::start(
        engine.clone(),
        &data,
        log.clone(),
        notify.clone(),
        show.clone(),
    )?;
    // Read saved projects before a remote client can see a partial list.
    let clients = Arc::new(Clients {
        devices: OnceLock::new(),
        background,
        server: server.then(|| {
            Server::start(
                engine.clone(),
                data.clone(),
                options.build.clone(),
                log.clone(),
                &boards,
            )
        }),
    });
    let setup = Setup {
        boards: Some(boards.service()),
        #[cfg(feature = "test-support")]
        program: Some(options.tailscale),
        #[cfg(feature = "test-support")]
        port: 0,
        ..Setup::new(data)
    };
    let owner = engine.clone();
    let reports = clients.server.clone();
    let network_boards = boards.clone();
    let start_devices = move || {
        owner.enable_schedules();
        owner.enable_workflows();
        if controller {
            login_shell::learn();
        }
        let window = owner.clone();
        let phone = Phone::start(owner.clone(), setup.clone(), move |status| {
            say(&window, &Say::Phone(status.clone()));
        });
        let connect = connect::Setup {
            folder: setup.folder.clone(),
            kind: if server { Kind::Server } else { Kind::Computer },
            name: phone::computer_name(&setup.folder),
            relay: Relay::of_this_build().map(Arc::new),
            connections: setup.connections.clone(),
            boards: setup.boards.clone(),
            alerts: Some(network_boards.alerts.clone()),
        };
        let window = owner.clone();
        let reports = reports.clone();
        let connect = Connect::with_cloud(
            owner.clone(),
            connect,
            Some(network_boards.cloud.clone()),
            move |status| {
                if let Some(server) = &reports {
                    server.tell(status);
                }
                say(&window, &Say::Connect(status.clone()));
            },
        );
        Devices { phone, connect }
    };
    // Only a desktop or dedicated server may resume saved network access.
    // An isolated controller or login service waits for a linked window.
    if !controller && !background {
        clients.devices.get_or_init(&start_devices);
    }
    let asked = clients.clone();
    let boards_asked = boards.clone();
    let window = engine.clone();
    engine.on_window_ask(move |ask| match serde_json::from_value(ask) {
        Ok(Ask::Board(ask)) => {
            if let Some(why) = boards_asked.say(*ask) {
                say(&window, &Say::Board(why));
            }
        }
        Ok(Ask::Phone(ask)) => asked.devices.get_or_init(&start_devices).phone.ask(ask),
        Ok(Ask::Connect(ask)) => asked.devices.get_or_init(&start_devices).connect.ask(ask),
        Ok(Ask::Notify(on)) => {
            wanted.store(on, Ordering::Relaxed);
            // The user is back. The system can take a while, and the window's next
            // action comes in on this thread.
            if showing.swap(false, Ordering::Relaxed) {
                thread::spawn(notify::clear);
            }
        }
        Ok(Ask::StayAwake(on)) => stays.store(on, Ordering::Relaxed),
        Err(_) => {}
    });
    let changed = boards.clone();
    notify::follow(engine.clone(), notify.clone(), show, move || changed.wake())?;

    let (left, gone) = mpsc::channel();
    end_on(signals, left.clone())?;
    let events = left.clone();
    engine.on_service(move |engine, input| {
        service::serve(engine, input, |event| {
            events.send(Event::Service(event)).is_ok()
        });
    });
    accept(
        listener,
        engine.clone(),
        clients.clone(),
        options.build,
        left,
        log.clone(),
    )?;
    let why = wait(&engine, &clients, &boards, &gone, options.idle, &awake);
    // First, so that a new window starts its own host and doesn't link here.
    let _ = fs::remove_file(&socket);
    log.line(&format!("stop: {why}"));
    // Stopping cuts off every reply, which is no news.
    notify.store(false, Ordering::Relaxed);
    boards.drain();
    engine.drain();
    // Phones first, so that none asks a stopping engine for anything.
    if let Some(devices) = clients.devices.get() {
        devices.phone.shutdown();
        devices.connect.shutdown();
    }
    boards.shutdown();
    engine.shutdown();
    log.line("stopped");
    Ok(())
}

pub(super) fn say(window: &Engine, what: &Say) {
    if let Ok(what) = serde_json::to_value(what) {
        window.tell_window_of_host(what);
    }
}

#[cfg(feature = "test-support")]
#[allow(clippy::disallowed_methods)] // Only a test has this file.
fn write_down(file: &Path, news: &notify::Notification) {
    let file = fs::OpenOptions::new().create(true).append(true).open(file);
    if let Ok(mut file) = file {
        let _ = io::Write::write_all(
            &mut file,
            format!("{} | {} | {}\n", news.thread, news.title, news.body).as_bytes(),
        );
    }
}

enum Event {
    Left(Left),
    Service(service::Event),
    Signal,
}

/// Ends the host as **Stop All Agents and Quit** does when the system asks it to
/// end, as at a logout.
fn end_on(mut signals: Signals, left: mpsc::Sender<Event>) -> io::Result<()> {
    let ends = thread::Builder::new().name("signals".into());
    ends.spawn(move || {
        let mut again = false;
        for signal in signals.forever() {
            if again {
                // Stopping got stuck, and whoever asks means it.
                let _ = low_level::emulate_default_handler(signal);
            }
            again = true;
            let _ = left.send(Event::Signal);
        }
    })?;
    Ok(())
}

/// Serves each window on a thread of its own, and says how each one left.
fn accept(
    listener: UnixListener,
    engine: Engine,
    clients: Arc<Clients>,
    build: String,
    left: mpsc::Sender<Event>,
    log: Log,
) -> io::Result<()> {
    let accept = thread::Builder::new().name("windows".into());
    accept.spawn(move || {
        for stream in listener.incoming() {
            let stream = match stream.and_then(|s| same_user(&s).map(|()| s)) {
                Ok(stream) => stream,
                Err(error) => {
                    log.line(&format!("refused a connection: {}", error.kind()));
                    thread::sleep(LOOK);
                    continue;
                }
            };
            let (engine, build, left) = (engine.clone(), build.clone(), left.clone());
            let clients = clients.clone();
            let served = thread::Builder::new().name("window".into()).spawn(move || {
                // Network bridges and server commands have their own short
                // greetings. Neither can register as an engine window.
                match first_byte(&stream) {
                    Some(0) => {
                        if let Some(devices) = clients.devices.get()
                            && let Some(device) = far::asked(&stream, &build)
                        {
                            devices.connect.carry(stream, &device);
                        }
                        return;
                    }
                    Some(b'[') => {
                        if let Some(server) = &clients.server
                            && let Some(devices) = clients.devices.get()
                        {
                            server.serve(stream, &devices.connect);
                        }
                        return;
                    }
                    Some(_) => {}
                    None => return,
                }
                // Another build, or a second window, is told and nothing else.
                if let Ok(how) = engine.serve(stream, &build) {
                    let _ = left.send(Event::Left(how));
                }
            });
            if let Err(error) = served {
                log.line(&format!("couldn't serve a window: {}", error.kind()));
            }
        }
    })?;
    Ok(())
}

/// Returns when the host is done, with the reason.
fn wait(
    engine: &Engine,
    clients: &Clients,
    boards: &Boards,
    gone: &mpsc::Receiver<Event>,
    idle: Duration,
    stay_awake: &AtomicBool,
) -> &'static str {
    let mut since = Instant::now();
    let mut awake = Awake::default();
    let mut draining = false;
    let mut service = Service::default();
    let mut controller_seen = false;
    loop {
        let how = match gone.recv_timeout(LOOK) {
            Ok(Event::Signal) => return "a signal",
            Ok(Event::Left(how)) => Ok(how),
            Ok(Event::Service(event)) => {
                controller_seen |= matches!(event, service::Event::Reserve(..));
                service.handle(engine, event, draining);
                Ok(Left::Command)
            }
            Err(error) => Err(error),
        };
        let devices = clients.devices.get();
        let listening = clients.background
            || clients.server.is_some()
            || service.active()
            || devices.is_some_and(|devices| devices.phone.on() || devices.connect.on());
        let open = !draining
            && !matches!(
                how,
                Ok(Left::End { .. }) | Err(RecvTimeoutError::Disconnected)
            );
        if open && let Some(server) = &clients.server {
            server.look();
        }
        let accepting = open && (clients.background || devices.is_some());
        let operating = accepting || open && service.operating();
        let scheduled = operating && engine.poll_schedules();
        let workflows = operating && engine.poll_workflows();
        let reviews = accepting && engine.poll_reviews();
        let later = engine.goes_on_ms();
        // A board can still be noting how the last turn ended.
        let working = scheduled
            || workflows
            || reviews
            || engine.working() > 0
            || boards.busy()
            || later.is_some()
            || engine.holds_unwritten();
        // A thread that waits for an answer can wait until the user is back.
        let busy = engine.progressing() || later.is_some_and(awake::is_soon);
        awake.follow(stay_awake.load(Ordering::Relaxed) && busy);
        if matches!(how, Ok(Left::Bye | Left::Lost))
            && !engine.has_window()
            && let Some(devices) = devices
        {
            // Nobody sees the code any more.
            devices.phone.ask(phone::Ask::CancelPairing);
        }
        match how {
            Ok(Left::Command) => since = Instant::now(),
            Ok(Left::End { now: true }) => return "asked to",
            Ok(Left::End { now: false }) => {
                draining = true;
                service.close();
                boards.drain();
                engine.drain();
            }
            // The window closed. With nothing to carry on, so does the host.
            Ok(Left::Bye) if !working && !listening && !engine.has_window() => {
                return "the window closed";
            }
            // A window that crashed leaves the host to the idle time.
            Ok(Left::Bye | Left::Lost) | Err(RecvTimeoutError::Timeout) => {}
            // Nothing can reach it any more.
            Err(RecvTimeoutError::Disconnected) => return "the socket failed",
        }
        // A new window can't answer this host's requests, so a turn that waits
        // for one would keep it for ever.
        if draining && !engine.progressing() {
            return "replaced by another build";
        }
        if working || listening || engine.has_window() {
            since = Instant::now();
        } else if devices.is_none()
            && (controller_seen || since.elapsed() >= Duration::from_secs(30))
        {
            // A controller-only host has no window to reconnect. It also
            // expires if its caller died before sending the first greeting.
            return "no controller";
        } else if since.elapsed() >= idle {
            return "nothing to do";
        }
    }
}

#[cfg(test)]
mod background_tests {
    use super::*;

    #[test]
    fn restores_enabled_schedules_only_after_the_profile_is_loaded() -> io::Result<()> {
        use globe_engine::engine::cli::{
            Command, Reply,
            schedules::{Action, Destination, Schedule, Spec},
        };
        use std::os::unix::net::UnixStream;
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("project");
        fs::create_dir(&root)?;
        let space = Space {
            root: root.canonicalize()?,
            name: "Test".into(),
            symbol: "T".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: None,
        };
        let open = || {
            let engine = Engine::new(Some(Worker::start(dir.path().join("data"))));
            engine.use_program(dir.path().join("unused-test-provider"));
            engine
        };
        let request = |engine: &Engine, action| -> io::Result<_> {
            let (client, host) = UnixStream::pair()?;
            thread::scope(|scope| {
                scope.spawn(move || {
                    let _ = engine.serve(host, "fixture");
                });
                let reply = Command::Schedules(Box::new(action))
                    .request(client, "fixture".into())
                    .map_err(io::Error::other)?;
                let Reply::Schedules(items) = reply else {
                    return Err(io::Error::other("expected schedules"));
                };
                Ok(items)
            })
        };
        let desktop = open();
        desktop.set_spaces(vec![space.clone()]);
        desktop
            .load(&space.root, space.model.clone())
            .map_err(io::Error::other)?;
        desktop.enable_schedules();
        let tasks = request(
            &desktop,
            Action::Create {
                id: "c474722d-c962-4eda-933a-7d7efe092b54".into(),
                spec: Spec {
                    title: "Check".into(),
                    prompt: "Review".into(),
                    project: space.id(),
                    model: space.model.clone(),
                    schedule: Schedule::Interval { minutes: 60 },
                    destination: Destination::New {
                        worktree: false,
                        plan: true,
                    },
                },
            },
        )?;
        desktop.shutdown();
        let managed = open();
        assert!(!managed.poll_schedules());
        assert!(request(&managed, Action::List).is_err());
        restore(&managed, vec![space]).map_err(io::Error::other)?;
        assert!(!managed.has_window());
        assert!(!managed.loading_threads());
        assert!(managed.poll_schedules());
        assert_eq!(request(&managed, Action::List)?, tasks);
        assert_eq!(managed.working(), 0);
        managed.shutdown();
        Ok(())
    }

    #[test]
    fn only_the_service_survives_an_idle_window_close_and_responds_to_stop() -> io::Result<()> {
        for (managed, expected) in [(false, "the window closed"), (true, "asked to")] {
            let engine = Engine::new(None);
            let (send, receive) = mpsc::channel();
            send.send(Event::Left(Left::Bye))
                .map_err(|_| io::Error::other("closed"))?;
            send.send(Event::Left(Left::End { now: true }))
                .map_err(|_| io::Error::other("closed"))?;
            let root = tempfile::tempdir()?;
            let boards = Boards::start(
                engine.clone(),
                root.path(),
                Log(root.path().join("host.log")),
                Arc::new(AtomicBool::new(false)),
                |_| {},
            )?;
            let reason = wait(
                &engine,
                &Clients {
                    background: managed,
                    ..Clients::default()
                },
                &boards,
                &receive,
                Duration::ZERO,
                &AtomicBool::new(false),
            );
            assert_eq!(reason, expected);
            boards.shutdown();
            engine.shutdown();
        }
        Ok(())
    }

    #[test]
    fn login_agent_waits_for_desktop_ownership_and_only_marks_its_own_session() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path();
        let desktop = claim(data, false)?;
        assert!(taken(data));
        assert!(!background_active(data));
        assert!(claim(data, false).is_err());

        thread::scope(|scope| -> io::Result<()> {
            let (starting, start) = mpsc::channel();
            let (claimed, ready) = mpsc::channel();
            scope.spawn(move || {
                let _ = starting.send(());
                let _ = claimed.send(claim(data, true));
            });
            start.recv().map_err(io::Error::other)?;
            assert!(matches!(ready.try_recv(), Err(mpsc::TryRecvError::Empty)));
            assert!(!background_active(data));
            drop(desktop);
            let service = ready.recv().map_err(io::Error::other)??;
            assert!(taken(data));
            assert!(background_active(data));
            assert!(claim(data, false).is_err());
            drop(service);
            assert!(!background_active(data));
            assert!(!taken(data));
            Ok(())
        })
    }
}
