use globe_core::process::{self, Leftovers, Limit};
use globe_engine::saved_file;
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum System {
    Launchd(u32),
    Systemd,
}

pub(super) struct Manager {
    pub system: System,
    pub unit: PathBuf,
    pub program: PathBuf,
    pub profile: PathBuf,
    pub controller: PathBuf,
}

const LABEL: &str = "app.globe-ade.host";
const UNIT: &str = "globe-ade.service";
const OWNER: &str = "Managed by Globe ADE · local host v1";

fn argument(value: &Path) -> Result<&str, String> {
    value
        .to_str()
        .filter(|s| value.is_absolute() && !s.chars().any(char::is_control))
        .ok_or_else(|| {
            "Service paths must be absolute UTF-8 paths without control characters.".into()
        })
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
fn systemd(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$")
}

impl Manager {
    fn definition(&self) -> Result<String, String> {
        argument(&self.unit)?;
        let program = argument(&self.program)?;
        let profile = argument(&self.profile)?;
        Ok(match self.system {
            System::Launchd(_) => format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- {OWNER} -->
<plist version="1.0">
<dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key>
<array><string>{}</string><string>service</string><string>run</string><string>{}</string></array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><true/>
<key>ThrottleInterval</key><integer>10</integer>
<key>ProcessType</key><string>Background</string>
<key>WorkingDirectory</key><string>/</string>
<key>Umask</key><integer>63</integer>
<key>ExitTimeOut</key><integer>90</integer>
<key>StandardOutPath</key><string>/dev/null</string>
<key>StandardErrorPath</key><string>/dev/null</string>
</dict>
</plist>
"#,
                xml(program),
                xml(profile)
            ),
            System::Systemd => format!(
                r#"# {OWNER}
[Unit]
Description=Globe ADE local host

[Service]
Type=exec
ExecStart="{}" service run "{}"
WorkingDirectory=/
Restart=always
RestartSec=10
TimeoutStopSec=90
KillMode=mixed
UMask=0077
StandardOutput=null
StandardError=null

[Install]
WantedBy=default.target
"#,
                systemd(program),
                systemd(profile)
            ),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Status,
    Install,
    Start,
    Stop,
    Restart,
    Uninstall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum State {
    Missing,
    Stopped,
    Running,
    Starting,
    Failed,
}

#[derive(Debug)]
pub(super) struct Report {
    pub state: State,
    pub moved: bool,
    pub startup_disabled: bool,
}

const FOREIGN: &str = "Another file or service uses this name. Globe left it untouched.";
const WRITE: &str = "Cannot write the private user service definition. Check folder permissions.";

struct Registration {
    state: State,
    loaded: bool,
    enabled: bool,
}

impl Registration {
    fn absent() -> Self {
        Self {
            state: State::Stopped,
            loaded: false,
            enabled: false,
        }
    }
    fn running(&self) -> bool {
        matches!(self.state, State::Running | State::Starting)
    }
}

impl Manager {
    fn have(&self, unit: &str) -> Result<Option<String>, String> {
        use rustix::fs::{Mode, OFlags};
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let file = match rustix::fs::open(&self.unit, flags, Mode::empty()) {
            Ok(fd) => fs::File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(_) => return Err(FOREIGN.into()),
        };
        let metadata = file.metadata().map_err(|_| FOREIGN)?;
        if !metadata.is_file()
            || metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.nlink() != 1
            || metadata.mode() & 0o022 != 0
            || metadata.len() > 65536
        {
            return Err(FOREIGN.into());
        }
        let mut installed = String::new();
        file.take(65537)
            .read_to_string(&mut installed)
            .map_err(|_| FOREIGN)?;
        if installed.len() > 65536 {
            return Err(FOREIGN.into());
        }
        if installed != unit {
            // A moved executable can be repaired only when the rest of our
            // definition, including the selected profile, still matches.
            let (key, old) = match self.system {
                System::Launchd(_) => ("<array><string>", xml(argument(&self.program)?)),
                System::Systemd => ("ExecStart=\"", systemd(argument(&self.program)?)),
            };
            let (before, tail) = unit.split_once(key).ok_or(FOREIGN)?;
            let suffix = tail.strip_prefix(&old).ok_or(FOREIGN)?;
            let path = installed
                .strip_prefix(before)
                .and_then(|s| s.strip_prefix(key))
                .and_then(|s| s.strip_suffix(suffix))
                .ok_or(FOREIGN)?;
            if !path.starts_with('/')
                || path.chars().any(char::is_control)
                || match self.system {
                    System::Launchd(_) => path.contains(['<', '>']),
                    System::Systemd => path.replace("\\\\", "").replace("\\\"", "").contains('"'),
                }
            {
                return Err(FOREIGN.into());
            }
        }
        Ok(Some(installed))
    }

    pub fn authorize(&self, profile: &Path) -> Result<(), String> {
        let definition = self.definition()?;
        if self.profile != profile || self.have(&definition)?.as_deref() != Some(&definition) {
            return Err("Install or repair this Globe ADE background service first.".into());
        }
        Ok(())
    }

    pub fn preview(&self, action: Action) -> Result<&'static str, String> {
        let definition = self.definition()?;
        let existing = self.have(&definition)?;
        Ok(match (action, existing) {
            (Action::Install, None) => {
                "Create the private service definition, enable login startup and start the local host."
            }
            (Action::Install, Some(old)) if old != definition => {
                "Replace the moved executable path and restart the local host."
            }
            (Action::Install, Some(_)) => {
                "Keep the existing definition and ensure login startup and the local host are active."
            }
            (Action::Uninstall, Some(_)) => {
                "Stop the service and remove its login definition. Preserve projects, conversations and settings."
            }
            (Action::Uninstall, None) => "No service definition to remove.",
            _ => return Err("Preview is available for install and uninstall.".into()),
        })
    }

    fn manager_error(&self) -> String {
        match self.system {
            System::Launchd(_) => "Check Login Items and run Globe from your Mac login session.",
            System::Systemd => {
                "Check that systemd user services are available in this login session."
            }
        }
        .into()
    }

    fn call(&self, args: &[&str]) -> Result<(i32, String), String> {
        let mut cmd = Command::new(&self.controller);
        cmd.current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("LC_ALL", "C");
        #[cfg(not(test))]
        for key in [
            "HOME",
            "USER",
            "TMPDIR",
            "XDG_RUNTIME_DIR",
            "XDG_CONFIG_HOME",
            "DBUS_SESSION_BUS_ADDRESS",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        if self.system == System::Systemd {
            cmd.arg("--user");
        }
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let result = process::capture(
            &mut cmd,
            Duration::from_secs(25),
            Limit::Complete(512 << 10),
            Leftovers::Stop,
            |_| false,
        )
        .map_err(|_| self.manager_error())?;
        // launchctl print includes arbitrary environment values. They never
        // appear in a user-visible report or error.
        Ok((
            result.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&result.stdout).into_owned(),
        ))
    }

    fn perform(&self, args: &[&str]) -> Result<(), String> {
        if self.call(args)?.0 == 0 {
            Ok(())
        } else {
            Err(self.manager_error())
        }
    }

    fn verify_path(&self, path: &str) -> Result<(), String> {
        let reported = Path::new(path);
        if reported == self.unit
            || self
                .unit
                .canonicalize()
                .is_ok_and(|unit| reported.canonicalize().is_ok_and(|p| p == unit))
        {
            Ok(())
        } else {
            Err(FOREIGN.into())
        }
    }

    fn inspect(&self) -> Result<Registration, String> {
        match self.system {
            System::Launchd(uid) => {
                let (code, text) = self.call(&["print", &format!("gui/{uid}/{LABEL}")])?;
                if code == 113 {
                    return Ok(Registration::absent());
                }
                if code != 0 {
                    return Err(self.manager_error());
                }
                let field = |key: &str| {
                    text.lines()
                        .find_map(|line| line.trim_start().strip_prefix(key))
                };
                self.verify_path(field("path = ").ok_or(FOREIGN)?)?;
                let state = match field("state = ") {
                    Some("running") => State::Running,
                    Some("not running" | "exited") => State::Failed,
                    _ => State::Starting,
                };
                Ok(Registration {
                    state,
                    loaded: true,
                    enabled: true,
                })
            }
            System::Systemd => {
                let (code, text) = self.call(&[
                    "show",
                    "--property=LoadState,ActiveState,FragmentPath,UnitFileState",
                    UNIT,
                ])?;
                let field = |key: &str| text.lines().find_map(|line| line.strip_prefix(key));
                if field("LoadState=") == Some("not-found") {
                    return Ok(Registration::absent());
                }
                if code != 0 || field("LoadState=").is_none() {
                    return Err(self.manager_error());
                }
                self.verify_path(field("FragmentPath=").ok_or(FOREIGN)?)?;
                let state = match field("ActiveState=") {
                    Some("active" | "reloading") => State::Running,
                    Some("activating" | "deactivating") => State::Starting,
                    Some("inactive") => State::Stopped,
                    _ => State::Failed,
                };
                Ok(Registration {
                    state,
                    loaded: true,
                    enabled: field("UnitFileState=") == Some("enabled"),
                })
            }
        }
    }

    fn stop(&self, uninstall: bool) -> Result<(), String> {
        match self.system {
            System::Launchd(uid) => self.perform(&["bootout", &format!("gui/{uid}/{LABEL}")]),
            System::Systemd if uninstall => self.perform(&["disable", "--now", UNIT]),
            System::Systemd => self.perform(&["stop", UNIT]),
        }
    }

    fn start(&self, install: bool, restart: bool) -> Result<(), String> {
        match self.system {
            System::Launchd(uid) => {
                let domain = format!("gui/{uid}");
                self.perform(&["enable", &format!("{domain}/{LABEL}")])?;
                self.perform(&["bootstrap", &domain, argument(&self.unit)?])
            }
            System::Systemd if install => {
                self.perform(&["daemon-reload"])?;
                self.perform(&["enable", "--now", UNIT])
            }
            System::Systemd => self.perform(&[if restart { "restart" } else { "start" }, UNIT]),
        }
    }

    fn write(&self, text: &str, old: Option<&str>) -> Result<(), String> {
        let dir = self.unit.parent().ok_or(WRITE)?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|_| WRITE)?;
        let file =
            saved_file::prepare(dir, |out| out.write_all(text.as_bytes())).map_err(|_| WRITE)?;
        file.as_file().sync_all().map_err(|_| WRITE)?;
        if let Some(old) = old {
            if self.have(text)?.as_deref() != Some(old) {
                return Err(FOREIGN.into());
            }
            file.persist(&self.unit).map_err(|_| WRITE)?;
        } else {
            file.persist_noclobber(&self.unit).map_err(|_| WRITE)?;
        }
        Ok(())
    }

    fn rollback(&self, definition: &str) -> Result<(), String> {
        let current = self.inspect()?;
        if current.running() || self.have(definition)?.as_deref() != Some(definition) {
            return Err(FOREIGN.into());
        }
        if current.loaded && (current.enabled || self.system != System::Systemd) {
            self.stop(true)?;
        }
        if self.have(definition)?.as_deref() != Some(definition) {
            return Err(FOREIGN.into());
        }
        fs::remove_file(&self.unit).map_err(|_| WRITE)?;
        if self.system == System::Systemd {
            self.perform(&["daemon-reload"])?;
        }
        Ok(())
    }

    pub fn apply(
        &self,
        action: Action,
        may_stop: impl Fn() -> Result<(), String>,
    ) -> Result<Report, String> {
        let definition = self.definition()?;
        let existing = self.have(&definition)?;
        let moved = existing.as_ref().is_some_and(|file| file != &definition);
        let missing = Report {
            state: State::Missing,
            moved: false,
            startup_disabled: false,
        };
        if existing.is_none() && action != Action::Install {
            return match action {
                Action::Status | Action::Uninstall | Action::Stop => Ok(missing),
                _ => Err("Install the background service first.".into()),
            };
        }
        let current = self.inspect()?;
        if existing.is_none() && current.loaded {
            return Err(FOREIGN.into());
        }
        let report = Report {
            state: current.state,
            moved,
            startup_disabled: self.system == System::Systemd && !current.enabled,
        };
        match action {
            Action::Status => return Ok(report),
            Action::Start | Action::Restart if moved => {
                return Err("Globe moved. Repair the background service first.".into());
            }
            Action::Start if current.running() => return Ok(report),
            Action::Install if !moved && current.running() && current.enabled => return Ok(report),
            Action::Stop
                if !current.loaded
                    || (self.system == System::Systemd && current.state == State::Stopped) =>
            {
                return Ok(report);
            }
            _ => {}
        }
        let replace = action == Action::Install && moved;
        if current.running()
            && (replace || matches!(action, Action::Stop | Action::Restart | Action::Uninstall))
        {
            may_stop()?;
        }
        if action == Action::Uninstall {
            if current.loaded || self.system == System::Systemd {
                self.stop(true)?;
            }
            if self.have(&definition)? != existing {
                return Err(FOREIGN.into());
            }
            fs::remove_file(&self.unit).map_err(|_| WRITE)?;
            if self.system == System::Systemd {
                self.perform(&["daemon-reload"])?;
            }
            return Ok(missing);
        }
        if action == Action::Stop {
            self.stop(false)?;
        } else {
            if current.loaded && (replace || self.system != System::Systemd) {
                self.stop(false)?;
            }
            if action == Action::Install && (existing.is_none() || moved) {
                self.write(&definition, existing.as_deref())?;
            }
            if let Err(error) = self.start(action == Action::Install, action == Action::Restart) {
                if existing.is_none() && self.rollback(&definition).is_err() {
                    return Err(format!(
                        "{error} Setup may be incomplete. Check service status before trying again."
                    ));
                }
                return Err(error);
            }
        }
        let after = self.inspect()?;
        Ok(Report {
            state: after.state,
            moved: moved && action != Action::Install,
            startup_disabled: self.system == System::Systemd && !after.enabled,
        })
    }
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
