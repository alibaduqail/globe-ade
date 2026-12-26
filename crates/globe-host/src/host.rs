//! The host's life: take the data folder, end what an earlier host left, serve
//! windows, and know when to stop.

use crate::{
    Asked, Said,
    awake::{self, Awake},
    board::Boards,
    connect::{self, Connect},
    crash, far,
    log::Log,
    notify,
    phone::{self, Phone, Setup, computer_name},
    server::Server,
    socket::{OWNER_ONLY, private, same_user, socket_path},
    tools,
};
use globe_connect::{list::Kind, relay::Relay};
use globe_core::login_shell;
use globe_engine::{
    archive::Worker,
    engine::{Engine, Left},
};
use signal_hook::{
    consts::{SIGINT, SIGTERM},
    iterator::Signals,
    low_level,
};
use std::{
    fs::{self, File, Permissions},
    io,
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        net::UnixListener,
    },
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc,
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
    /// What this installation is. A server has no window to look after it, and
    /// stays until it is told to end.
    pub kind: Kind,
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
    /// Runs in place of this program as the bridge between an agent and its
    /// board.
    #[cfg(feature = "test-support")]
    pub bridge: Option<PathBuf>,
}

/// `globe host <data>`: a host of this build over that data folder.
pub fn main(data: PathBuf) -> ExitCode {
    start(data, Kind::Computer)
}

/// The host of a machine with no window, in the foreground.
pub fn main_of_server(data: PathBuf) -> ExitCode {
    start(data, Kind::Server)
}

fn start(data: PathBuf, kind: Kind) -> ExitCode {
    // The agents start here, so the host has to find what the user's terminal
    // finds.
    login_shell::learn();
    run(Options {
        data,
        build: crate::build_id(),
        kind,
        idle: IDLE,
        #[cfg(feature = "test-support")]
        program: None,
        #[cfg(feature = "test-support")]
        tailscale: "/no-tailscale".into(),
        #[cfg(feature = "test-support")]
        shown: None,
        #[cfg(feature = "test-support")]
        bridge: None,
    })
}

/// Runs a host until it has nothing left to do, or is told to end.
pub fn run(options: Options) -> ExitCode {
    // Its own session, so that no terminal's Ctrl-C or closing reaches it. It
    // fails for a host that was started by hand in a shell, which may stay. A
    // server stays with what started it: systemd, a container or a shell.
    if options.kind != Kind::Server {
        let _ = rustix::process::setsid();
    }
    match serve(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // A window's host has no terminal. This is for one started by hand.
            eprintln!("Globe couldn't start: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Whether a host has this data folder. It asks for no more than to read, so a
/// full disk doesn't hide one.
pub fn taken(data: &Path) -> bool {
    let lock = File::open(data.join("lock"));
    lock.is_ok_and(|lock| matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)))
}

/// The lock that says whose threads these are. It is held while the file is open.
pub(crate) fn lock(data: &Path) -> io::Result<File> {
    #[allow(clippy::disallowed_methods)] // Holds no data, and only the owner reads it.
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(data.join("lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(io::Error::other(
            "Another Globe host already has this data folder.",
        )),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

fn serve(options: Options) -> io::Result<()> {
    fs::create_dir_all(&options.data)?;
    let data = options.data.canonicalize()?;
    // The copies of projects are in it too, with the modes that Git gives them.
    fs::set_permissions(&data, fs::Permissions::from_mode(OWNER_ONLY))?;
    let _lock = lock(&data)?;
    crash::log_to(&data);
    // Now, before an update can replace the program's file.
    let program = std::env::current_exe()?;
    #[cfg(feature = "test-support")]
    let program = options.bridge.unwrap_or(program);
    let log = Log(data.join("host.log"));
    log.line(&format!("start, process {}", std::process::id()));
    // From here on one of these stops the agents and saves, and doesn't just end
    // the process.
    let signals = Signals::new([SIGINT, SIGTERM])?;

    let socket = socket_path(&data)?;
    // Only the holder of the lock may remove a socket: it is nobody's now.
    match fs::remove_file(&socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, Permissions::from_mode(0o600))?;

    let worker = Worker::start(data.clone());
    if worker.crashed {
        log.line("the last host didn't stop in good order, and its agents were ended");
    }
    // What the last host's agents read, now that they have ended.
    fs::create_dir_all(data.join("host"))?;
    let kits = data.join("host").join("kits");
    private(&kits)?;
    tools::clear(&kits)?;
    let engine = Engine::new(Some(worker));
    #[cfg(feature = "test-support")]
    if let Some(program) = options.program {
        engine.use_program(program);
    }

    let boards = Boards::start(engine.clone(), &data, program, kits, log.clone())?;

    // Before anybody can come in and find threads missing.
    let server = (options.kind == Kind::Server).then(|| {
        Server::start(
            engine.clone(),
            data.clone(),
            options.build.clone(),
            log.clone(),
        )
    });

    let setup = Setup {
        boards: Some(boards.service()),
        ..Setup::new(data.clone())
    };
    #[cfg(feature = "test-support")]
    let setup = Setup {
        program: Some(options.tailscale),
        port: 0,
        ..setup
    };
    let connections = setup.connections.clone();
    let window = engine.clone();
    let phone = Arc::new(Phone::start(engine.clone(), setup, move |status| {
        say(&window, &Said::Phone(status.clone()));
    }));
    let window = engine.clone();
    let setup = connect::Setup {
        folder: data,
        kind: options.kind,
        name: computer_name(),
        relay: Relay::of_this_build().map(Arc::new),
        connections,
        boards: Some(boards.service()),
        alerts: Some(boards.alerts.clone()),
    };
    let tells = server.clone();
    let connect = Connect::with_cloud(
        engine.clone(),
        setup,
        Some(boards.cloud.clone()),
        move |status| {
            if let Some(server) = &tells {
                server.tell(status);
            }
            say(&window, &Said::Connect(status.clone()));
        },
    );
    let connect = Arc::new(connect);
    let asked = (phone.clone(), connect.clone(), boards.clone());
    // Off until the first window says what the user chose.
    let notify = Arc::new(AtomicBool::new(false));
    let wanted = notify.clone();
    let awake = Arc::new(AtomicBool::new(options.kind == Kind::Server));
    let stays = awake.clone();
    let showing = Arc::new(AtomicBool::new(false));
    let shows = showing.clone();
    engine.on_window_ask(move |ask| match serde_json::from_value(ask) {
        Ok(Asked::Phone(ask)) => asked.0.ask(ask),
        Ok(Asked::Connect(ask)) => asked.1.ask(ask),
        Ok(Asked::Board(say)) => asked.2.say(*say),
        Ok(Asked::Notify(on)) => {
            wanted.store(on, Ordering::Relaxed);
            // The user is back. The system can take a while, and the window's next
            // action comes in on this thread.
            if showing.swap(false, Ordering::Relaxed) {
                thread::spawn(notify::clear);
            }
        }
        Ok(Asked::StayAwake(on)) => stays.store(on, Ordering::Relaxed),
        Err(_) => {}
    });
    let clicked = engine.clone();
    let show = move |news| {
        let engine = clicked.clone();
        shows.store(true, Ordering::Relaxed);
        notify::show(news, move |thread| match engine.has_window() {
            true => say(&engine, &Said::Open(thread)),
            false => drop(crate::open(&thread)),
        });
    };
    #[cfg(feature = "test-support")]
    let show = move |news: notify::Notification| match &options.shown {
        Some(file) => write_down(file, &news),
        None => show(news),
    };
    notify::follow(engine.clone(), notify.clone(), show)?;

    if let Some(server) = server.clone() {
        let connect = connect.clone();
        engine.on_command(move |ask, stream, tell| {
            if let Ok(ask) = serde_json::from_value(ask) {
                server.answer(ask, &connect, stream, &mut |answer| {
                    serde_json::to_value(answer).is_ok_and(&mut *tell)
                });
            }
        });
    }

    let (left, gone) = mpsc::channel();
    end_on(signals, left.clone())?;
    let serving = (engine.clone(), connect.clone());
    accept(listener, serving, options.build, left, log.clone())?;
    let stays = || server.is_some() || phone.on() || connect.on();
    let look = || {
        if let Some(server) = &server {
            server.look();
        }
    };
    let on = (&*phone, &*boards);
    let why = wait(&engine, on, stays, look, &gone, options.idle, &awake);
    // First, so that a new window starts its own host and doesn't link here.
    let _ = fs::remove_file(&socket);
    log.line(&format!("stop: {why}"));
    // Stopping cuts off every reply, which is no news.
    notify.store(false, Ordering::Relaxed);
    // Phones first, so that none asks a stopping engine for anything.
    phone.shutdown();
    connect.shutdown();
    boards.shutdown();
    engine.shutdown();
    log.line("stopped");
    Ok(())
}

fn say(window: &Engine, what: &Said) {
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

enum Leaving {
    Window(Left),
    Signal,
}

/// Ends the host as **Stop All Agents and Quit** does when the system asks it to
/// end, as at a logout.
fn end_on(mut signals: Signals, left: mpsc::Sender<Leaving>) -> io::Result<()> {
    let ends = thread::Builder::new().name("signals".into());
    ends.spawn(move || {
        let mut again = false;
        for signal in signals.forever() {
            if again {
                // Stopping got stuck, and whoever asks means it.
                let _ = low_level::emulate_default_handler(signal);
            }
            again = true;
            let _ = left.send(Leaving::Signal);
        }
    })?;
    Ok(())
}

/// Serves each window on a thread of its own, and says how each one left.
fn accept(
    listener: UnixListener,
    (engine, connect): (Engine, Arc<Connect>),
    build: String,
    left: mpsc::Sender<Leaving>,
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
            let connect = connect.clone();
            let served = thread::Builder::new().name("window".into()).spawn(move || {
                if far::is_asked(&stream) {
                    // For another computer, so it is no window of the engine's.
                    if let Some(device) = far::asked(&stream, &build) {
                        connect.carry(stream, &device);
                    }
                    return;
                }
                // Another build, or a second window, is told and nothing else.
                if let Ok(how) = engine.serve(stream, &build) {
                    let _ = left.send(Leaving::Window(how));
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
    (phone, boards): (&Phone, &Boards),
    stays: impl Fn() -> bool,
    look: impl Fn(),
    gone: &mpsc::Receiver<Leaving>,
    idle: Duration,
    stay_awake: &AtomicBool,
) -> &'static str {
    let mut since = Instant::now();
    let mut awake = Awake::default();
    let mut draining = false;
    loop {
        let how = gone.recv_timeout(LOOK);
        look();
        let later = engine.goes_on_ms();
        // In this order: a board goes on until it has noted how a turn ended.
        let working =
            engine.working() > 0 || boards.busy() || later.is_some() || engine.holds_unwritten();
        // A thread that waits for an answer can wait until the user is back.
        let busy = engine.progressing() || later.is_some_and(awake::is_soon);
        awake.follow(stay_awake.load(Ordering::Relaxed) && busy);
        if matches!(how, Ok(Leaving::Window(Left::Bye | Left::Lost))) && !engine.has_window() {
            // Nobody sees the code any more.
            phone.ask(phone::Ask::CancelPairing);
        }
        match how {
            Ok(Leaving::Signal) => return "a signal",
            Ok(Leaving::Window(Left::End { now: true })) => return "asked to",
            Ok(Leaving::Window(Left::End { now: false })) => {
                draining = true;
                boards.drain();
                engine.drain();
            }
            // The window closed. With nothing to carry on, so does the host.
            Ok(Leaving::Window(Left::Bye)) if !working && !stays() && !engine.has_window() => {
                return "the window closed";
            }
            // A window that crashed leaves the host to the idle time.
            Ok(Leaving::Window(Left::Bye | Left::Lost)) | Err(RecvTimeoutError::Timeout) => {}
            // Nothing can reach it any more.
            Err(RecvTimeoutError::Disconnected) => return "the socket failed",
        }
        // A new window can't answer this host's requests, so a turn that waits
        // for one would keep it for ever.
        if draining && !engine.progressing() {
            return "replaced by another build";
        }
        // With phone access or Globe Connect on, it stays until the user stops it.
        if working || stays() || engine.has_window() {
            since = Instant::now();
        } else if since.elapsed() >= idle {
            return "nothing to do";
        }
    }
}
