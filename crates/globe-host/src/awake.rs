//! Keeps the computer from going to sleep by itself while an agent works, or while a
//! thread waits for the time at which it goes on. Only on power, and never against a
//! lid that somebody closes. A program of the system does it for as long as it runs,
//! and it ends with this process, also after a crash.
use std::{
    process::{Child, Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// How long to leave it after that program ended by itself, or on battery, and how often
/// to look whether the plug is still in.
const REST: Duration = Duration::from_secs(60);
/// A night. A limit of the week can start again days from now.
const SOON: Duration = Duration::from_secs(12 * 60 * 60);

/// Whether a thread that continues then, in milliseconds since 1970, is a reason to stay
/// awake for.
pub(crate) fn is_soon(at_ms: u64) -> bool {
    let until = (SystemTime::now() + SOON).duration_since(UNIX_EPOCH);
    until.is_ok_and(|until| u128::from(at_ms) < until.as_millis())
}

type Holds = fn(u32) -> Option<Command>;

pub(crate) struct Awake {
    holds: Holds,
    holder: Option<Child>,
    /// The next start, or the next look at the power, is not before then.
    rests: Option<Instant>,
}

impl Default for Awake {
    fn default() -> Self {
        Self::by(holds)
    }
}

impl Awake {
    fn by(holds: Holds) -> Self {
        Self {
            holds,
            holder: None,
            rests: None,
        }
    }

    /// Call it often. It costs nothing while nothing changes.
    pub fn follow(&mut self, wanted: bool) {
        if let Some(holder) = &mut self.holder
            && !matches!(holder.try_wait(), Ok(None))
        {
            self.holder = None;
            self.rests = Some(Instant::now() + REST);
        }
        if !wanted {
            self.end();
            self.rests = None;
        } else if self.rests.is_none_or(|until| Instant::now() >= until) {
            self.rests = Some(Instant::now() + REST);
            let command = (self.holds)(std::process::id());
            if self.holder.is_some() {
                // Without power, there is nothing to hold it with.
                if command.is_none() {
                    self.end();
                }
                return;
            }
            let quiet = |mut command: Command| {
                globe_core::credentials::strip(&mut command);
                command
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok()
            };
            self.holder = command.and_then(quiet);
        }
    }

    fn end(&mut self) {
        if let Some(mut holder) = self.holder.take() {
            let _ = holder.kill();
            let _ = holder.wait();
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.end();
    }
}

/// `-s` counts only on power, and macOS sees to that while it runs.
#[cfg(target_os = "macos")]
fn holds(process: u32) -> Option<Command> {
    let mut command = Command::new("/usr/bin/caffeinate");
    command.args(["-s", "-w", &process.to_string()]);
    Some(command)
}

/// systemd ends the hold with the program that it runs, which ends with this process.
#[cfg(not(target_os = "macos"))]
fn holds(process: u32) -> Option<Command> {
    if !on_power(std::path::Path::new("/sys/class/power_supply")) {
        return None;
    }
    let mut command = Command::new(globe_core::login_shell::find("systemd-inhibit")?);
    let tail = globe_core::login_shell::find("tail")?;
    command
        .args(["--what=idle:sleep", "--mode=block", "--who=Globe"])
        .arg("--why=Agents are at work")
        .arg(tail)
        .args(["-f", "/dev/null"])
        .arg(format!("--pid={process}"));
    Some(command)
}

/// Whether a plug is in, or there is no battery at all.
#[cfg(any(test, not(target_os = "macos")))]
fn on_power(supplies: &std::path::Path) -> bool {
    let read = |file: std::path::PathBuf| std::fs::read_to_string(file).unwrap_or_default();
    let supplies = std::fs::read_dir(supplies).into_iter().flatten().flatten();
    let supplies = supplies.map(|supply| {
        let supply = supply.path();
        let kind = read(supply.join("type"));
        (
            kind.trim() == "Battery",
            read(supply.join("online")).trim() == "1",
        )
    });
    let (mut battery, mut plugged) = (false, false);
    for (is_battery, online) in supplies {
        battery |= is_battery;
        plugged |= !is_battery && online;
    }
    plugged || !battery
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::disallowed_methods)] // Files that only a test reads.
mod tests {
    use super::{Awake, is_soon, on_power};
    use std::{
        fs,
        process::Command,
        sync::atomic::{AtomicBool, Ordering},
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn it_holds_only_while_something_is_at_work() {
        let mut awake = Awake::by(|_| {
            let mut command = Command::new("/bin/sleep");
            command.arg("60");
            Some(command)
        });
        awake.follow(false);
        assert!(awake.holder.is_none());
        awake.follow(true);
        let first = awake.holder.as_ref().unwrap().id();
        awake.follow(true);
        assert_eq!(awake.holder.as_ref().unwrap().id(), first);
        awake.follow(false);
        assert!(awake.holder.is_none());
        awake.follow(true);
        assert_ne!(awake.holder.as_ref().unwrap().id(), first);
    }

    /// Such as on a system that doesn't let anybody hold it.
    #[test]
    fn a_program_that_ends_at_once_is_not_started_again_and_again() {
        let mut awake = Awake::by(|_| Some(Command::new("/usr/bin/true")));
        awake.follow(true);
        let mut holder = awake.holder.take().unwrap();
        holder.wait().unwrap();
        awake.holder = Some(holder);
        for _ in 0..3 {
            awake.follow(true);
            assert!(awake.holder.is_none() && awake.rests.is_some());
        }
    }

    /// Somebody pulls the plug, or puts it in.
    #[test]
    fn it_lets_go_once_there_is_no_power() {
        static PLUGGED: AtomicBool = AtomicBool::new(true);
        let mut awake = Awake::by(|_| {
            let mut command = Command::new("/bin/sleep");
            command.arg("60");
            PLUGGED.load(Ordering::Relaxed).then_some(command)
        });
        awake.follow(true);
        PLUGGED.store(false, Ordering::Relaxed);
        awake.follow(true);
        assert!(awake.holder.is_some(), "it looks now and then");
        awake.rests = None;
        awake.follow(true);
        assert!(awake.holder.is_none());
        PLUGGED.store(true, Ordering::Relaxed);
        awake.rests = None;
        awake.follow(true);
        assert!(awake.holder.is_some());
    }

    #[test]
    fn a_time_days_from_now_is_no_reason() {
        let hours = |hours: u64| {
            let at = SystemTime::now() + Duration::from_secs(hours * 60 * 60);
            at.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
        };
        assert!(is_soon(hours(0)) && is_soon(hours(11)));
        assert!(!is_soon(hours(13)) && !is_soon(u64::MAX));
    }

    #[test]
    fn a_battery_alone_is_no_power() {
        let temp = tempfile::tempdir().unwrap();
        assert!(on_power(temp.path()), "a desktop");
        let supply = |name: &str, kind: &str, online: &str| {
            let folder = temp.path().join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("type"), format!("{kind}\n")).unwrap();
            fs::write(folder.join("online"), format!("{online}\n")).unwrap();
        };
        supply("BAT0", "Battery", "");
        supply("AC", "Mains", "0");
        assert!(!on_power(temp.path()));
        supply("AC", "Mains", "1");
        assert!(on_power(temp.path()));
    }
}
