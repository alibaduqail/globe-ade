//! Starting with the machine: a systemd unit of this user's own, and the
//! permission to run while the user is not logged in.

use crate::Outcome;
use globe_core::{
    credentials, login_shell,
    process::{Leftovers, Limit, capture},
};
use globe_engine::saved_file;
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const UNIT: &str = "globe-server.service";
/// Longer than the unit gives a host to stop.
const PATIENCE: Duration = Duration::from_secs(120);

pub const LINGER: &str = "\
But it runs only while you are logged in: this machine doesn't let you keep programs running.
To let Globe run all the time, run this once:
  sudo loginctl enable-linger \"$USER\"";

/// When Globe starts by itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Boot {
    /// With the machine.
    Always,
    /// With this user's first login, and it ends with the last one.
    LoggedIn,
    Never,
}

/// Runs a command of systemd's. An error is what it said.
fn tell(program: &str, args: &[&str]) -> Outcome<String> {
    let executable = login_shell::find(program).ok_or_else(|| format!("Cannot find {program}."))?;
    let mut command = Command::new(executable);
    credentials::strip(&mut command);
    command
        .current_dir("/")
        .env("PATH", login_shell::agent_path())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // `su` and `sudo` leave it out, and `systemctl --user` needs it.
    let folder = PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw()));
    if env::var_os("XDG_RUNTIME_DIR").is_none() && folder.is_dir() {
        command.env("XDG_RUNTIME_DIR", folder);
    }
    let limit = Limit::Prefix(64 * 1024);
    let said = capture(&mut command, PATIENCE, limit, Leftovers::Keep, |_| false)
        .map_err(|error| format!("{program}: {error}"))?;
    if said.status.success() {
        Ok(String::from_utf8_lossy(&said.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&said.stderr).trim().to_owned())
    }
}

fn user(args: &[&str]) -> Outcome<String> {
    tell("systemctl", &[&["--user"], args].concat())
}

fn lingers() -> bool {
    let user = rustix::process::getuid().as_raw().to_string();
    let said = tell("loginctl", &["show-user", &user, "--property=Linger"]);
    said.is_ok_and(|said| said.trim() == "Linger=yes")
}

fn unit_file() -> Outcome<PathBuf> {
    let home = dirs::home_dir().ok_or("This user has no home folder.")?;
    Ok(home.join(".config/systemd/user").join(UNIT))
}

/// Text as a unit file takes it between quotes.
fn quoted(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", text.replace('%', "%%"))
}

/// The unit, without the line for `PATH`.
fn unit(program: &str, variables: &[(&str, String)]) -> String {
    let given: String = variables
        .iter()
        .map(|(name, value)| format!("Environment={}\n", quoted(&format!("{name}={value}"))))
        .collect();
    // Only a command line replaces variables, so only there `$` is special.
    let program = quoted(program).replace('$', "$$");
    format!(
        "\
# `globe-server up` writes this file. For changes of your own:
#   systemctl --user edit globe-server
[Unit]
Description=Globe, which runs your coding agents
StartLimitIntervalSec=0

[Service]
Type=exec
ExecStart={program} run
{given}Restart=always
RestartSec=2
# Globe stops its agents itself and saves what they said. What is left goes after.
KillMode=mixed
TimeoutStopSec=60
# An agent that runs out of memory must not take the others with it.
OOMPolicy=continue

[Install]
WantedBy=default.target
"
    )
}

/// Whether the file says everything that `unit` does.
fn says(file: &str, unit: &str) -> bool {
    unit.lines().all(|line| file.lines().any(|has| has == line))
}

/// Writes the unit unless it is right already. Returns whether it did.
fn write_unit(file: &Path) -> Outcome<bool> {
    let text = |name: &str| env::var(name).ok().filter(|value| !value.contains('\n'));
    let program = env::current_exe().ok();
    let program = program.as_deref().and_then(Path::to_str);
    let program = program.ok_or("Globe can't tell where its own program is.")?;
    let given = ["XDG_DATA_HOME", "GLOBE_RELAY"];
    let given = given.iter().filter_map(|name| Some((*name, text(name)?)));
    let unit = unit(program, &given.collect::<Vec<_>>());
    if fs::read_to_string(file).is_ok_and(|now| says(&now, &unit)) {
        return Ok(false);
    }
    // So that agents find the same tools as this shell. It differs from one
    // login to the next, so that alone doesn't change a file.
    let path = text("PATH").map(|path| quoted(&format!("PATH={path}")));
    let path = path.map_or(String::new(), |path| format!("Environment={path}\n"));
    let unit = unit.replacen("Restart=always\n", &format!("{path}Restart=always\n"), 1);
    let folder = file.parent().unwrap_or(Path::new("/"));
    saved_file::prepare(folder, |out| out.write_all(unit.as_bytes()))
        .and_then(|new| Ok(new.persist(file)?))
        .map_err(|error| format!("Globe can't write {}: {error}", file.display()))?;
    Ok(true)
}

/// Makes Globe start now and by itself, as far as this machine lets it. Also
/// whether a Globe that runs already has an older unit than the one there now.
pub fn install() -> Outcome<(Boot, bool)> {
    // First, since it also starts the systemd of a user who isn't logged in.
    let lingers = lingers() || tell("loginctl", &["--no-ask-password", "enable-linger"]).is_ok();
    let ends = Instant::now() + Duration::from_secs(if lingers { 5 } else { 0 });
    while user(&["show-environment"]).is_err() {
        if Instant::now() < ends {
            thread::sleep(Duration::from_millis(200));
            continue;
        }
        if Path::new("/run/systemd/system").is_dir() {
            return Err(
                "This machine has systemd, but not for you in this session. Log in as \
                 this user over SSH, instead of with su or sudo, and run `globe-server up` again."
                    .into(),
            );
        }
        return Ok((Boot::Never, false));
    }
    let file = unit_file()?;
    let runs = file.exists() && active();
    let new = write_unit(&file)?;
    if new {
        user(&["daemon-reload"])?;
    }
    user(&["enable", "--now", UNIT])
        .map_err(|why| format!("systemd couldn't start Globe: {why}"))?;
    let boot = if lingers {
        Boot::Always
    } else {
        Boot::LoggedIn
    };
    Ok((boot, new && runs))
}

/// How it is now, without a change.
pub fn boot() -> Boot {
    let enabled = user(&["is-enabled", UNIT]);
    match enabled.is_ok_and(|said| said.trim() == "enabled") {
        true if lingers() => Boot::Always,
        true => Boot::LoggedIn,
        false => Boot::Never,
    }
}

/// Whether systemd keeps the host running, and so starts it again.
pub fn active() -> bool {
    user(&["is-active", UNIT]).is_ok()
}

/// Stops Globe, and doesn't start it any more. Nothing to do without a unit.
pub fn remove() -> Outcome {
    if !unit_file()?.exists() {
        return Ok(());
    }
    user(&["disable", "--now", UNIT])
        .map(|_| ())
        .map_err(|why| format!("systemd couldn't stop Globe: {why}"))
}

#[cfg(test)]
mod tests {
    use super::{says, unit};

    #[test]
    fn a_unit_quotes_what_systemd_would_read_as_its_own() {
        let relay = ("GLOBE_RELAY", "https://relay.example.invalid".to_owned());
        let text = unit("/home/a b/100%/$x/globe-server", &[relay]);
        assert!(
            text.contains("\nExecStart=\"/home/a b/100%%/$$x/globe-server\" run\n"),
            "{text}"
        );
        assert!(
            text.contains("\nEnvironment=\"GLOBE_RELAY=https://relay.example.invalid\"\n"),
            "{text}"
        );
    }

    #[test]
    fn a_unit_with_more_in_it_is_left_alone() {
        let plain = unit("/bin/globe-server", &[]);
        let relay = ("GLOBE_RELAY", "https://relay.example.invalid".to_owned());
        let more = unit("/bin/globe-server", &[relay]);
        assert!(says(&more, &plain));
        assert!(!says(&plain, &more));
        assert!(!says(&plain, &unit("/opt/globe-server", &[])));
    }
}
