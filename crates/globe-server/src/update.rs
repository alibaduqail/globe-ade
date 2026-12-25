//! Replacing this program with the newest release. The installer does the
//! download and checks it, so there is one way to do that.

use crate::{Outcome, agents, ask, question, runs, service, until};
use globe_core::process::{Leftovers, Limit, capture};
use globe_engine::engine;
use globe_host::server::{Answer, Ask};
use std::{
    env, fs,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

const INSTALLER: &str = include_str!("../../../scripts/install-server.sh");

pub fn update(data: &Path) -> Outcome {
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

    let working = match ask(data, &Ask::Status) {
        Ok(Some(Answer::Status(status))) => status.working,
        _ => 0,
    };
    let mut now = true;
    if working > 0 {
        let answer = question(&format!(
            "{} Globe can start {version} when they have finished and takes no new prompts until \
             then, or stop them now. An agent that waits for your answer is stopped either way. \
             [finish/now]",
            agents(working)
        ));
        now = answer.as_deref() == Some("now");
    }
    fs::rename(&file, &program)
        .map_err(|error| format!("Globe can't replace {}: {error}", program.display()))?;
    println!("Globe {version} is installed.");
    if !runs(data) {
        return Ok(());
    }
    let again = service::active();
    let ended = globe_host::connect(data).map(|stream| engine::end(stream, now));
    if !matches!(ended, Ok(Ok(()))) {
        return Err(
            "The old one still runs. To replace it: globe-server down && globe-server up".into(),
        );
    }
    if !again {
        println!("The old one ends. Then start `globe-server run` again.");
    } else if !now {
        println!("It starts when the agents have finished.");
    } else if until(data, false, Duration::from_secs(60))
        && until(data, true, Duration::from_secs(60))
    {
        println!("It runs.");
    } else {
        return Err("It didn't start. To see why: journalctl --user -u globe-server".into());
    }
    Ok(())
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
        || false,
    );
    let said = said.ok().filter(|said| said.status.success())?;
    let version = String::from_utf8(said.stdout).ok()?.trim().to_owned();
    (!version.is_empty() && !version.contains(char::is_control)).then_some(version)
}
