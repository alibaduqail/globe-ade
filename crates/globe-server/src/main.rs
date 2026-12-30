//! `globe-server`: Globe on a machine without a window. `run` is the host that
//! owns the agents, and every other command talks to it over its socket. See
//! `docs/server.md`.

// The engine launches the same per-thread MCP bridge in both binaries.
// Keep its tool schemas and session authorization in one place.
#[path = "../../globe/src/cli"]
mod cli {
    mod mcp;

    pub(super) fn bridge(args: &[std::ffi::OsString]) -> std::process::ExitCode {
        match args {
            [flag, ..] if flag == "--thread" => mcp::run(args),
            [flag] if flag == globe_core::runtime::servers::StdioRoute::FLAG => mcp::gateway(),
            _ => std::process::ExitCode::FAILURE,
        }
    }
}
mod join;
mod service;
mod status;
mod update;

use globe_core::{
    login_shell,
    policy::{self, Capability},
};
use globe_engine::engine;
use globe_host::{
    Spaces,
    server::{self, Answer, Ask},
};
use service::Boot;
use std::{
    env,
    fs::DirBuilder,
    io::{self, IsTerminal, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

const USAGE: &str = "\
Globe runs your coding agents on this machine all the time.

  globe-server up               Start Globe, now and with the machine, and join
                                Globe Connect
  globe-server status           What runs, and what is missing
  globe-server add <folder>     Let agents work in this folder
  globe-server remove <folder>  Take a folder off the list. Deletes nothing
  globe-server update           Get the newest version
  globe-server leave            Leave Globe Connect and delete the keys
  globe-server down             Stop Globe, and don't start it with the machine
  globe-server run              Run in this terminal or container, without systemd
  globe-server --version";

/// How long a host may take to start, with many threads to read.
const START: Duration = Duration::from_secs(60);

/// What went wrong, as the person reads it.
type Outcome<T = ()> = Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let words: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap_or("")).collect();
    // A broken policy must not prevent the owner from stopping the service.
    if !matches!(
        words.as_slice(),
        [] | ["help" | "--help" | "-h" | "--version" | "down"]
    ) && let Err(why) = policy::initialize()
    {
        eprintln!("Globe could not apply the managed policy. {why}");
        return ExitCode::FAILURE;
    }
    login_shell::use_controller_path();
    let folder = || PathBuf::from(args.last().cloned().unwrap_or_default());
    let done = match words.as_slice() {
        [] | ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["--version"] => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["run"] => match data_folder() {
            Ok(data) => return run(data),
            Err(why) => Err(why),
        },
        ["mcp", ..] => return cli::bridge(&args[1..]),
        ["up"] => policy::current()
            .require(Capability::Connect)
            .and_then(|()| data_folder())
            .and_then(|data| up(&data)),
        ["down"] => data_folder().and_then(|data| down(&data)),
        ["status"] => data_folder().and_then(|data| status::show(&data)),
        ["add", _] => data_folder().and_then(|data| add(&data, &folder())),
        ["remove", _] => data_folder().and_then(|data| remove(&data, &folder())),
        ["leave"] => data_folder().and_then(|data| join::leave(&data)),
        ["update"] => policy::current()
            .require(Capability::Updates)
            .and_then(|()| data_folder())
            .and_then(|data| update::update(&data)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

/// Where the server keeps everything. The window has a folder of its own, so
/// the two never meet on one machine.
fn data_folder() -> Outcome<PathBuf> {
    let named = env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let base = named.filter(|folder| folder.is_absolute());
    let base = base.or_else(|| Some(dirs::home_dir()?.join(".local/share")));
    let data = base
        .ok_or("This user has no home folder, so Globe has nowhere to save.")?
        .join("globe-server");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&data)
        .map_err(|error| format!("Globe can't make its folder {}: {error}", data.display()))?;
    let folder = globe_core::workspace_files::open_root(&data)
        .and_then(|folder| folder.metadata())
        .map_err(|_| "Globe needs a private, unlinked server folder.")?;
    if folder.uid() != rustix::process::geteuid().as_raw() || folder.mode() & 0o022 != 0 {
        return Err("Only the owner may write to Globe's server folder.".into());
    }
    if let Ok(spaces) = Spaces::open(&data) {
        login_shell::set_projects(spaces.folders());
    }
    Ok(data)
}

/// Asks the host. Nothing when none runs.
fn ask(data: &Path, ask: &Ask) -> Outcome<Option<Answer>> {
    match server::ask(data, ask) {
        Ok(mut answers) => answers.next().map(Some).ok_or_else(|| {
            "The Globe that runs is another version than this command. It is replaced once its \
             agents have finished. To replace it now: globe-server down && globe-server up"
                .into()
        }),
        Err(error) if absent(&error) => Ok(None),
        Err(error) => Err(format!("Globe runs, but can't be asked: {error}")),
    }
}

fn absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

fn runs(data: &Path) -> bool {
    globe_host::connect(data).is_ok()
}

/// Waits until a host answers, or none does. Returns whether that came.
fn until(data: &Path, running: bool, limit: Duration) -> bool {
    let ends = Instant::now() + limit;
    while runs(data) != running {
        if Instant::now() >= ends {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Asks on the terminal, and reads the answer in small letters. Nothing when
/// nobody is there to answer.
fn question(text: &str) -> Option<String> {
    print!("{text} ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    match io::stdin().read_line(&mut line) {
        Ok(1..) => Some(line.trim().to_ascii_lowercase()),
        _ => {
            println!();
            None
        }
    }
}

fn agents(count: usize) -> String {
    match count {
        0 => "No agent works.".into(),
        1 => "1 agent works.".into(),
        many => format!("{many} agents work."),
    }
}

fn run(data: PathBuf) -> ExitCode {
    if io::stdout().is_terminal() {
        println!("Globe runs until you press Ctrl-C. In another terminal: globe-server up");
    }
    globe_host::main_of_server(data)
}

fn up(data: &Path) -> Outcome {
    if rustix::process::geteuid().is_root() {
        println!(
            "Warning: you are root. Every agent can then read, change and delete everything on \
             this machine. A user of its own for Globe is safer."
        );
    }
    let (boot, changed) = service::install()?;
    if boot == Boot::Never && !runs(data) {
        return Err(
            "This machine has no systemd that Globe can use, so Globe can't start by \
             itself here. Keep `globe-server run` running in another way, such as the command of \
             your container. Then run `globe-server up` again to join Globe Connect."
                .into(),
        );
    }
    if !until(data, true, START) {
        return Err("Globe didn't start. To see why: journalctl --user -u globe-server".into());
    }
    if changed && matches!(update::start_again(data)?, update::Restart::Pending) {
        return Ok(());
    }
    if matches!(
        update::finish_installed(data)?,
        Some(update::Restart::Pending)
    ) {
        return Ok(());
    }
    println!("{}", join::join(data)?);
    println!(
        "{}",
        match boot {
            Boot::Always => "It starts by itself when the machine does.",
            Boot::LoggedIn => service::LINGER,
            Boot::Never => "It is there for as long as `globe-server run` runs.",
        }
    );
    status::show_accounts(data)?;
    if Spaces::open(data)?.folders().is_empty() {
        println!("Next, let agents work in a project: globe-server add <folder>");
    }
    Ok(())
}

fn down(data: &Path) -> Outcome {
    let working = update::working(data);
    service::remove()?;
    // One that was started by hand.
    if let Ok(stream) = globe_host::connect(data) {
        let _ = engine::end(stream, true);
    }
    if !until(data, false, START) {
        return Err("Globe still runs. Try again in a moment.".into());
    }
    if working > 0 {
        println!("{} Their turns were stopped.", agents(working));
    }
    println!(
        "Globe has stopped and doesn't start with the machine any more. Your threads are saved. \
         To start it again: globe-server up"
    );
    Ok(())
}

/// Changes the spaces through the host, or in their file when none runs.
fn change(
    data: &Path,
    asked: &Ask,
    alone: impl Fn(&mut Spaces) -> Outcome<bool>,
) -> Outcome<Answer> {
    let ends = Instant::now() + START;
    loop {
        if let Some(answer) = ask(data, asked)? {
            return match answer {
                Answer::Failed(why) => Err(why),
                answer => Ok(answer),
            };
        }
        match server::change_spaces(data, &alone) {
            Ok(changed) => return changed.map(Answer::Done),
            // A host has the folder already and answers soon.
            Err(_) if Instant::now() < ends => thread::sleep(Duration::from_millis(100)),
            Err(error) => return Err(error.to_string()),
        }
    }
}

fn add(data: &Path, folder: &Path) -> Outcome {
    let found = folder.canonicalize();
    let folder = found.map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => format!("There is no folder {}.", folder.display()),
        _ => format!("Globe can't open {}: {error}", folder.display()),
    })?;
    if !folder.is_dir() {
        return Err(format!("{} is a file, not a folder.", folder.display()));
    }
    let added = change(data, &Ask::Add(folder.clone()), |spaces| {
        spaces.add(&folder)
    })?;
    let folder = folder.display();
    match added {
        Answer::Done(false) => println!("{folder} is a space already."),
        _ => println!("Added {folder}. Your other devices can start threads there."),
    }
    Ok(())
}

fn remove(data: &Path, folder: &Path) -> Outcome {
    // The folder may be gone already.
    let folder = folder
        .canonicalize()
        .or_else(|_| std::path::absolute(folder))
        .map_err(|error| error.to_string())?;
    let ask = |confirmed| Ask::Remove {
        folder: folder.clone(),
        confirmed,
    };
    let alone = |spaces: &mut Spaces| spaces.remove(&folder);
    let mut removed = change(data, &ask(Vec::new()), alone)?;
    while let Answer::Working(working) = removed {
        let answer = question(&format!(
            "{} Stop there and remove the space? [y/n]",
            agents(working.len())
        ));
        if !matches!(answer.as_deref(), Some("y" | "yes")) {
            return Err("Nothing was changed.".into());
        }
        removed = change(data, &ask(working), alone)?;
    }
    match removed {
        Answer::Done(true) => println!(
            "Removed {} from the list. The folder and its threads are still there.",
            folder.display()
        ),
        _ => {
            return Err(format!(
                "{} is not a space. `globe-server status` lists them.",
                folder.display()
            ));
        }
    }
    Ok(())
}
