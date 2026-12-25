//! A machine for `globe-server`: a home folder, a stand-in for systemd and
//! stand-ins for both CLIs, all in one temporary folder.

#![allow(clippy::disallowed_methods, clippy::unwrap_used, dead_code)]

use std::{
    env,
    ffi::OsStr,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

pub const PROGRAM: &str = env!("CARGO_BIN_EXE_globe-server");
const PATIENCE: Duration = Duration::from_secs(40);

/// Runs the unit it finds as systemd does: again whenever it ends, until it is
/// disabled. Leaves a line for each call in `systemctl.log`.
const SYSTEMCTL: &str = r#"#!/bin/sh
cd '@DIR@'
echo "$*" >> systemctl.log
unit=home/.config/systemd/user/globe-server.service
case "$*" in
    *show-environment) [ ! -f no-systemd ] ;;
    *daemon-reload) ;;
    *is-enabled*) [ -f enabled ] && echo enabled ;;
    *is-active*) [ -f enabled ] ;;
    *enable\ --now*)
        [ -f enabled ] && exit 0
        touch enabled
        command=$(sed -n 's/^ExecStart=//p' $unit | tr -d '"')
        while [ -f enabled ]; do
            $command &
            echo $! > pid
            wait $!
            sleep 0.05
        done > host.out 2>&1 &
        ;;
    *disable\ --now*)
        rm -f enabled
        kill -TERM "$(cat pid)"
        while kill -0 "$(cat pid)" 2>/dev/null; do sleep 0.02; done
        ;;
    *) exit 1 ;;
esac
"#;

const LOGINCTL: &str = r#"#!/bin/sh
cd '@DIR@'
case "$*" in
    show-user*) if [ -f linger ]; then echo Linger=yes; else echo Linger=no; fi ;;
    *enable-linger) [ ! -f no-linger ] && touch linger ;;
    *) exit 1 ;;
esac
"#;

/// Is signed in unless `signed-out` is there, offers no model, and talks as
/// `talk` does.
const CLAUDE: &str = r#"#!/bin/sh
case "$*" in
    'auth status --json')
        if [ -f '@DIR@/signed-out' ]; then echo '{"loggedIn":false}'
        else echo '{"loggedIn":true,"authMethod":"claude.ai","email":"someone@example.com"}'; fi ;;
    *--no-session-persistence*) echo models >> '@DIR@/claude.log' ;;
    *) exec '@DIR@/talk' "$@" ;;
esac
"#;

pub struct Machine {
    _dir: tempfile::TempDir,
    pub folder: PathBuf,
    relay: String,
    started: Vec<Child>,
}

pub struct Said {
    pub worked: bool,
    pub text: String,
}

impl Machine {
    pub fn new(relay: &str, talk: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        for name in ["home", "bin", "clis", "releases"] {
            fs::create_dir(folder.join(name)).unwrap();
        }
        let here = folder.to_str().unwrap();
        for (path, script) in [
            ("bin/systemctl", SYSTEMCTL),
            ("bin/loginctl", LOGINCTL),
            ("clis/claude", CLAUDE),
            ("talk", talk),
        ] {
            globe_testing::script(&folder.join(path), &script.replace("@DIR@", here));
        }
        Self {
            _dir: dir,
            folder,
            relay: relay.into(),
            started: Vec::new(),
        }
    }

    pub fn data(&self) -> PathBuf {
        self.folder.join("home/.local/share/globe-server")
    }

    /// Makes a folder in the home folder, to work in.
    pub fn project(&self, name: &str) -> PathBuf {
        let project = self.folder.join("home").join(name);
        fs::create_dir_all(&project).unwrap();
        project
    }

    pub fn mark(&self, name: &str) {
        fs::write(self.folder.join(name), "").unwrap();
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.folder.join(name)).unwrap_or_default()
    }

    /// The host that systemd runs.
    pub fn pid(&self) -> String {
        self.read("pid").trim().into()
    }

    pub fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new(program);
        let path = format!(
            "{}:/usr/bin:/bin:/usr/sbin:/sbin",
            self.folder.join("bin").display()
        );
        command
            .env_clear()
            .env("HOME", self.folder.join("home"))
            .env("USER", "someone")
            .env("PATH", path)
            // No test finds the real CLIs or reaches the real relay.
            .env("GLOBE_TEST_CLIS", self.folder.join("clis"))
            .env("GLOBE_RELAY", &self.relay)
            .env(
                "GLOBE_DOWNLOAD",
                format!("file://{}", self.folder.join("releases").display()),
            )
            .current_dir(self.folder.join("home"));
        command
    }

    pub fn start(&self, program: impl AsRef<OsStr>, args: &[&str]) -> Terminal {
        Terminal::start(self.command(program).args(args))
    }

    /// Runs `globe-server` to its end, with nobody to answer it.
    #[track_caller]
    pub fn globe(&self, args: &[&str]) -> Said {
        let mut terminal = self.start(PROGRAM, args);
        terminal.input = None;
        terminal.ended()
    }

    /// A host in the foreground, which [`Machine`] ends at the latest.
    pub fn run_by_hand(&mut self) {
        let host = self
            .command(PROGRAM)
            .arg("run")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn();
        self.started.push(host.unwrap());
        until("host", || globe_host::connect(&self.data()).is_ok());
    }

    /// Every process that runs a program of this machine.
    pub fn processes(&self, name: &str) -> usize {
        let ps = Command::new("ps").args(["-A", "-o", "args="]).output();
        let text = String::from_utf8_lossy(&ps.unwrap().stdout).into_owned();
        let path = self.folder.join(name);
        let path = path.to_str().unwrap();
        text.lines().filter(|line| line.contains(path)).count()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.folder.join("enabled"));
        if let Ok(stream) = globe_host::connect(&self.data()) {
            let _ = globe_engine::engine::end(stream, true);
        }
        let ends = Instant::now() + Duration::from_secs(10);
        while globe_host::connect(&self.data()).is_ok() && Instant::now() < ends {
            thread::sleep(Duration::from_millis(20));
        }
        for child in &mut self.started {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[track_caller]
pub fn until(what: &str, mut done: impl FnMut() -> bool) {
    let ends = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < ends, "no {what} after {PATIENCE:?}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// A command that a person runs and answers.
pub struct Terminal {
    child: Child,
    pub input: Option<ChildStdin>,
    text: Arc<Mutex<String>>,
    readers: Vec<thread::JoinHandle<()>>,
}

impl Terminal {
    fn start(command: &mut Command) -> Self {
        let pipes = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = pipes.spawn().unwrap();
        let text = Arc::<Mutex<String>>::default();
        let follow = |mut from: Box<dyn Read + Send>| {
            let text = text.clone();
            thread::spawn(move || {
                let mut bytes = [0; 4096];
                while let Ok(count @ 1..) = from.read(&mut bytes) {
                    let new = String::from_utf8_lossy(&bytes[..count]);
                    text.lock().unwrap().push_str(&new);
                }
            })
        };
        // These commands end, and their children don't get the pipes.
        let (out, error) = (child.stdout.take(), child.stderr.take());
        let readers = vec![
            follow(Box::new(out.unwrap())),
            follow(Box::new(error.unwrap())),
        ];
        Self {
            input: child.stdin.take(),
            child,
            text,
            readers,
        }
    }

    pub fn text(&self) -> String {
        self.text.lock().unwrap().clone()
    }

    /// Waits until this is on the screen, and returns what came after it.
    #[track_caller]
    pub fn shows(&mut self, wanted: &str) -> String {
        let ends = Instant::now() + PATIENCE;
        loop {
            let text = self.text();
            if let Some((_, after)) = text.split_once(wanted) {
                return after.into();
            }
            let over = self.child.try_wait().unwrap().is_some();
            assert!(
                Instant::now() < ends && !(over && self.text() == text),
                "no {wanted:?} in: {text}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn types(&mut self, line: &str) {
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
    }

    #[track_caller]
    pub fn ended(mut self) -> Said {
        let mut status = None;
        until("end of the command", || {
            status = self.child.try_wait().unwrap();
            status.is_some()
        });
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
        if env::var_os("GLOBE_TEST_SHOW").is_some() {
            println!("----\n{}", self.text());
        }
        Said {
            worked: status.unwrap().success(),
            text: self.text(),
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Puts a release into `releases`, with this as its program.
pub fn release(machine: &Machine, archive: &str, program: &str) {
    let folder = machine.folder.join("release");
    fs::create_dir_all(&folder).unwrap();
    globe_testing::script(&folder.join("globe-server"), program);
    pack(machine, archive, &folder);
}

/// Puts the `globe-server` of this folder into `releases`.
pub fn pack(machine: &Machine, archive: &str, folder: &Path) {
    let releases = machine.folder.join("releases");
    let made = Command::new("sh")
        .args(["-ec", MAKE, "sh", archive])
        .arg(folder)
        .current_dir(releases)
        .status();
    assert!(made.unwrap().success());
}

/// As the release workflow does it.
const MAKE: &str = r#"
tar -czf "$1" -C "$2" globe-server
if command -v sha256sum > /dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi > "$1.sha256"
"#;

pub fn installer() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install-server.sh")
}
