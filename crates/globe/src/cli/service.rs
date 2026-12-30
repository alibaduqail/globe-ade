//! User-initiated control of the per-user Globe host. No registration on app startup.
mod manager;

use crate::spaces::Settings;
use globe_engine::engine::cli::{Command, Reply};
pub(crate) use manager::{Action, State};
use manager::{Manager, System};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitCode,
};

const HELP: &str = "Usage: globe service install|status|start|stop|restart|uninstall [--json]
       globe service install|uninstall --dry-run [--json]

Install starts or repairs the per-user host at login. It waits for any existing
desktop host and can run your enabled schedules and workflows. It does not
enable network access. Stop ends this session. Uninstall removes login startup.
Your projects, conversations and automation settings are preserved.

Preview install and uninstall with --dry-run. This checks the local definition
without changing files or contacting the login manager. Globe checks the
manager and any running work when you apply the change.";

fn parse(args: &[OsString]) -> Result<(Action, bool, bool), String> {
    let (name, flags) = args.split_first().ok_or(HELP)?;
    let action = match name.to_str() {
        Some("install") => Action::Install,
        Some("status") => Action::Status,
        Some("start") => Action::Start,
        Some("stop") => Action::Stop,
        Some("restart") => Action::Restart,
        Some("uninstall") => Action::Uninstall,
        _ => return Err(HELP.into()),
    };
    let json = flags.iter().any(|flag| flag == "--json");
    let preview = flags.iter().any(|flag| flag == "--dry-run");
    if flags.len() != usize::from(json) + usize::from(preview)
        || preview && !matches!(action, Action::Install | Action::Uninstall)
    {
        return Err(HELP.into());
    }
    Ok((action, json, preview))
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub state: State,
    pub moved: bool,
    pub startup_disabled: bool,
    pub waiting: bool,
    pub owns_profile: bool,
    pub unit: PathBuf,
    pub log: PathBuf,
}

impl Status {
    pub fn label(&self) -> &'static str {
        match self.state {
            State::Missing => "Not installed",
            State::Stopped => "Stopped",
            State::Failed => "Failed to start",
            _ if self.waiting => "Waiting for the existing host",
            State::Running if self.owns_profile => "Running",
            _ => "Starting",
        }
    }
}

fn current() -> Result<Manager, String> {
    if cfg!(test) {
        return Err("System services are disabled in test builds.".into());
    }
    if rustix::process::geteuid().is_root() {
        return Err("Manage the background service from your own login account.".into());
    }
    let profile = Settings::path().ok_or("Could not locate this Globe ADE profile.")?;
    let program = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|_| "Cannot locate this Globe executable.")?;
    let (system, unit, controller) = if cfg!(target_os = "macos") {
        let home = dirs::home_dir().ok_or("Cannot locate the user Library.")?;
        (
            System::Launchd(rustix::process::geteuid().as_raw()),
            home.join("Library/LaunchAgents/app.globe-ade.host.plist"),
            PathBuf::from("/bin/launchctl"),
        )
    } else if cfg!(target_os = "linux") {
        let config = dirs::config_dir().ok_or("Cannot locate your systemd user units.")?;
        let path = PathBuf::from("/usr/bin/systemctl");
        let command = if path.is_file() {
            path
        } else {
            PathBuf::from("/bin/systemctl")
        };
        (
            System::Systemd,
            config.join("systemd/user/globe-ade.service"),
            command,
        )
    } else {
        return Err("Background service control requires macOS or Linux with systemd.".into());
    };
    Ok(Manager {
        system,
        unit,
        controller,
        program,
        profile,
    })
}

fn busy(status: &str, queued: usize, waiting: bool) -> bool {
    waiting
        || queued != 0
        || !matches!(
            status,
            "error" | "failed" | "cutOff" | "stopped" | "completed" | "draft" | "new"
        )
}

fn may_stop(data: &Path) -> Result<(), String> {
    // A queued login agent has no turns of its own. Its manager cannot
    // stop the desktop process holding the profile.
    if !globe_host::background_active(data) {
        return Ok(());
    }
    let unavailable = "Cannot confirm that background work has finished. Wait for Globe to reconnect and try again.";
    let stream = globe_host::connect(data).map_err(|_| unavailable)?;
    let threads = Command::Threads {
        project: None,
        all: true,
    };
    let Reply::Threads(rows) = threads
        .request(stream, globe_host::build_id())
        .map_err(|_| unavailable)?
    else {
        return Err(unavailable.into());
    };
    if rows
        .iter()
        .any(|t| busy(&t.status, t.queued, t.waiting_for_input))
    {
        return Err("Finish or stop active and queued threads before changing the service.".into());
    }
    Ok(())
}

pub(crate) fn execute(action: Action) -> Result<Status, String> {
    let service = current()?;
    let data = service
        .profile
        .parent()
        .ok_or("Missing Globe ADE profile directory.")?;
    let report = service.apply(action, || may_stop(data))?;
    let owns_profile = globe_host::background_active(data);
    let waiting = matches!(report.state, State::Starting | State::Running)
        && !owns_profile
        && globe_host::taken(data);
    Ok(Status {
        state: report.state,
        moved: report.moved,
        startup_disabled: report.startup_disabled,
        waiting,
        owns_profile,
        unit: service.unit,
        log: data.join("host.log"),
    })
}

fn main(args: &[OsString]) -> Result<ExitCode, String> {
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        println!("{HELP}");
        return Ok(ExitCode::SUCCESS);
    }
    if let [run, profile] = args
        && run == "run"
    {
        let service = current()?;
        service.authorize(Path::new(profile))?;
        let file = service.profile;
        let data = file
            .parent()
            .ok_or("Missing Globe ADE profile directory.")?
            .to_owned();
        return Ok(globe_host::background(data, move || {
            super::threads::saved_spaces(&file)
        }));
    }
    let (action, json, preview) = parse(args)?;
    if preview {
        let manager = current()?;
        let change = manager.preview(action)?;
        let command = if action == Action::Install {
            "install"
        } else {
            "uninstall"
        };
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "dryRun":true, "action":command, "unit":manager.unit, "plan":change,
                })
            );
        } else {
            println!("Preview only. {change}");
            println!("Definition   {}", manager.unit.display());
            println!(
                "Run globe service {command} to apply. Check the result with globe service status."
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    let status = execute(action)?;
    if json {
        println!(
            "{}",
            serde_json::to_string(&status).map_err(|e| e.to_string())?
        );
    } else {
        println!("Globe ADE background service · {}", status.label());
        if status.moved {
            println!("Globe moved. Run globe service install to repair its executable path.")
        }
        if status.startup_disabled {
            println!("Login startup is disabled. Run globe service install to enable it.")
        }
        println!("Definition   {}", status.unit.display());
        println!("Host log     {}", status.log.display());
    }
    if status.state == State::Failed
        && matches!(action, Action::Start | Action::Restart | Action::Install)
    {
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    match main(args) {
        Ok(code) => code,
        Err(error) => {
            if args.iter().any(|flag| flag == "--json") {
                eprintln!("{}", serde_json::json!({"error":error}));
            } else {
                eprintln!("{error}");
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn management_commands_are_explicit_and_take_no_arbitrary_flags() {
        let parse = |args: &[&str]| parse(&args.iter().map(OsString::from).collect::<Vec<_>>());
        assert_eq!(
            parse(&["status", "--json"]),
            Ok((Action::Status, true, false))
        );
        assert_eq!(parse(&["uninstall"]), Ok((Action::Uninstall, false, false)));
        assert_eq!(
            parse(&["install", "--json", "--dry-run"]),
            Ok((Action::Install, true, true))
        );
        for args in [
            &[][..],
            &["start", "--root"],
            &["install", "--force"],
            &["uninstall", "--dry-run", "--dry-run"],
            &["restart", "--dry-run"],
            &["run", "/tmp/other"],
            &["--json"],
        ] {
            assert!(parse(args).is_err());
        }
    }

    #[test]
    fn an_unavailable_or_busy_host_blocks_a_disruptive_command() {
        for status in [
            "running",
            "preparing",
            "waiting",
            "stopping",
            "background",
            "future-state",
        ] {
            assert!(busy(status, 0, false));
        }
        assert!(busy("completed", 1, false));
        assert!(busy("stopped", 0, true));
        assert!(!busy("completed", 0, false));
        assert!(!busy("draft", 0, false));
    }
}
