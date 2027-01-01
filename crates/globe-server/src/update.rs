//! Replacing this program with the newest release. The installer does the
//! download and checks it, so there is one way to do that.

use crate::{Outcome, agents, ask, question, runs, service, until};
use globe_core::process::{Leftovers, Limit, capture};
use globe_engine::engine;
use globe_host::server::{Answer, Ask, Status};
use std::{
    env, fs,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

const INSTALLER: &str = include_str!("../../../scripts/install-server.sh");

pub enum Restart {
    Running,
    Pending,
}

pub fn is_installed(status: &Status) -> bool {
    match &status.build {
        Some(build) => build == &globe_host::build_id(),
        None => status.version == env!("CARGO_PKG_VERSION"),
    }
}

/// Finishes a replacement that reached disk before the old host was stopped.
pub fn finish_installed(data: &Path) -> Outcome<Option<Restart>> {
    let Some(Answer::Status(status)) = ask(data, &Ask::Status)? else {
        return Ok(None);
    };
    if is_installed(&status) {
        return Ok(None);
    }
    let version = env!("CARGO_PKG_VERSION");
    println!("Globe {version} is installed.");
    restart(data, stop_now(version, status.working)).map(Some)
}

/// Has a Globe that runs start again, for what changed in its unit.
pub fn start_again(data: &Path) -> Outcome<Restart> {
    println!("Globe has new settings, such as the address of the relay.");
    restart(data, stop_now("with them", working(data)))
}

pub fn working(data: &Path) -> usize {
    match ask(data, &Ask::Status) {
        Ok(Some(Answer::Status(status))) => status.working,
        _ => 0,
    }
}

pub fn update(data: &Path) -> Outcome {
    if finish_installed(data)?.is_some() {
        return Ok(());
    }
    let program = env::current_exe().map_err(|error| error.to_string())?;
    let folder = program.parent().unwrap_or(Path::new("/"));
    // Beside the program, so that replacing it is one step.
    let new = tempfile::Builder::new()
        .prefix(".globe-server-")
        .tempdir_in(folder)
        .map_err(|error| format!("Globe can't write to {}: {error}", folder.display()))?;
    let installed = Command::new("/bin/sh")
        .args(["-c", INSTALLER, "install-server.sh"])
        .arg(new.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status();
    if !installed.is_ok_and(|status| status.success()) {
        return Err("Nothing was changed.".into());
    }
    let file = new.path().join("globe-server");
    let same = || Ok::<_, std::io::Error>(fs::read(&file)? == fs::read(&program)?);
    if same().map_err(|error| error.to_string())? {
        println!("This is the newest Globe, {}.", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let version = version(&file).ok_or("The new Globe doesn't start here. Nothing was changed.")?;

    let now = stop_now(&version, working(data));
    fs::rename(&file, &program)
        .map_err(|error| format!("Globe can't replace {}: {error}", program.display()))?;
    println!("Globe {version} is installed.");
    if runs(data) {
        restart(data, now)?;
    }
    Ok(())
}

fn stop_now(what: &str, working: usize) -> bool {
    if working == 0 {
        return true;
    }
    let answer = question(&format!(
        "{} Globe can start {what} when they have finished and takes no new prompts until \
         then, or stop them now. An agent that waits for your answer is stopped either way. \
         [finish/now]",
        agents(working)
    ));
    answer.as_deref() == Some("now")
}

fn restart(data: &Path, now: bool) -> Outcome<Restart> {
    let again = service::active();
    let host = globe_host::connect(data);
    let previous = host.as_ref().ok().and_then(globe_host::peer_pid);
    let ended = host.map(|stream| engine::end(stream, now));
    if !matches!(ended, Ok(Ok(()))) {
        return Err(
            "The old one still runs. To replace it: globe-server down && globe-server up".into(),
        );
    }
    // The same executable can already be listening again by our first poll.
    // A different peer proves the old host left even if we missed the gap.
    let stopped = || match globe_host::connect(data) {
        Err(error) => crate::absent(&error),
        Ok(stream) => previous
            .zip(globe_host::peer_pid(&stream))
            .is_some_and(|(old, new)| old != new),
    };
    if !again {
        println!("The old one ends. Then start `globe-server run` again.");
        Ok(Restart::Pending)
    } else if !now {
        println!("It starts when the agents have finished.");
        Ok(Restart::Pending)
    } else if until(Duration::from_secs(60), stopped)
        && until(Duration::from_secs(60), || runs(data))
    {
        println!("It runs.");
        Ok(Restart::Running)
    } else {
        Err("It didn't start. To see why: journalctl --user -u globe-server".into())
    }
}

/// The version of a program that starts on this machine.
fn version(program: &Path) -> Option<String> {
    let mut command = Command::new(program);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let limit = Limit::Prefix(256);
    let said = capture(
        &mut command,
        Duration::from_secs(10),
        limit,
        Leftovers::Stop,
        |_| false,
    );
    let said = said.ok().filter(|said| said.status.success())?;
    let version = String::from_utf8(said.stdout).ok()?.trim().to_owned();
    (!version.is_empty() && !version.contains(char::is_control)).then_some(version)
}
