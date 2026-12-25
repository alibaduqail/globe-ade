//! Bounded, non-streaming commands. The leader's exit determines completion,
//! even if another process inherited one of its output pipes.

use rustix::{
    io::ioctl_fionread,
    process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, test_kill_process, waitid},
};
use std::{
    io::{self, Read},
    os::{fd::AsFd, unix::process::CommandExt},
    process::{Child, Command, Output},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub enum Limit {
    /// Close the pipe after capturing this many bytes.
    Prefix(usize),
    /// Reject the command if either stream exceeds this many bytes.
    Complete(usize),
}

impl Limit {
    fn drain(&self, stream: &mut Option<impl Read + AsFd>, data: &mut Vec<u8>) -> io::Result<bool> {
        let Some(reader) = stream else {
            return Ok(false);
        };
        let available = ioctl_fionread(&*reader)? as usize;
        if available == 0 {
            return Ok(false);
        }
        let (Self::Prefix(limit) | Self::Complete(limit)) = *self;
        let remaining = limit - data.len();
        if available > remaining && matches!(self, Self::Complete(_)) {
            return Err(io::Error::other(format!(
                "Command output exceeds {limit} bytes."
            )));
        }
        reader
            .take(available.min(remaining) as u64)
            .read_to_end(data)?;
        if data.len() == limit && matches!(self, Self::Prefix(_)) {
            *stream = None;
        }
        Ok(true)
    }
}

/// How long Git may clean up after it was told to end.
const GRACE: Duration = Duration::from_secs(2);

/// Processes that outlive a command which exited by itself. A command that
/// fails here, times out or is cancelled always loses its whole group.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Leftovers {
    Stop,
    /// Git hooks and credential helpers can start work meant to continue. A
    /// command that has to end gets a moment to remove its lock files first.
    Keep,
}

/// Capture the streams configured with Stdio::piped(). Run off the UI thread.
pub fn capture(
    command: &mut Command,
    timeout: Duration,
    limit: Limit,
    leftovers: Leftovers,
    cancelled: impl Fn() -> bool,
) -> io::Result<Output> {
    capture_with_progress(command, timeout, limit, leftovers, cancelled, |_| {})
}

/// Report cumulative stderr while a command is waiting for user interaction.
pub(crate) fn capture_with_progress(
    command: &mut Command,
    timeout: Duration,
    limit: Limit,
    leftovers: Leftovers,
    cancelled: impl Fn() -> bool,
    mut progress: impl FnMut(&[u8]),
) -> io::Result<Output> {
    if cancelled() {
        return Err(io::Error::other("Command cancelled."));
    }
    let deadline = Instant::now() + timeout;
    let mut child = command.process_group(0).spawn()?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let pid = Pid::from_child(&child);
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    let result = (|| -> io::Result<()> {
        loop {
            // Take one final snapshot of both pipes after observing exit. Waiting
            // for EOF can hang forever, and reaping now would release the PID.
            let exited = waitid(WaitId::Pid(pid), options)?.is_some();
            let out = limit.drain(&mut child.stdout, &mut stdout)?;
            let err = limit.drain(&mut child.stderr, &mut stderr)?;
            if err {
                progress(&stderr);
            }
            if exited {
                return Ok(());
            }
            if cancelled() {
                return Err(io::Error::other("Command cancelled."));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Command timed out. Check the result before retrying.",
                ));
            }
            if !out && !err {
                thread::sleep(Duration::from_millis(5));
            }
        }
    })();
    let status = if result.is_ok() && leftovers == Leftovers::Keep {
        child.wait()
    } else {
        if leftovers == Leftovers::Keep && result.is_err() {
            let _ = kill_process_group(pid, Signal::TERM);
            let grace = Instant::now() + GRACE;
            while Instant::now() < grace && matches!(waitid(WaitId::Pid(pid), options), Ok(None)) {
                thread::sleep(Duration::from_millis(5));
            }
        }
        stop_group(&mut child)
    };
    result?;
    Ok(Output {
        status: status?,
        stdout,
        stderr,
    })
}

/// The child must lead its own process group and must not have been reaped.
pub fn stop_group(child: &mut Child) -> io::Result<std::process::ExitStatus> {
    let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
    let _ = child.kill();
    child.wait()
}

/// When a process started, in words that mean something only when compared. The
/// system gives a process id to a new process sooner or later, and this tells
/// the two apart. Nothing when no such process runs, or it can't be read.
pub fn birth(id: u32) -> Option<String> {
    let id = Pid::from_raw(id.try_into().ok()?)?;
    // Most ids from an earlier run are free, and asking costs far less than `ps`.
    test_kill_process(id).ok()?;
    read_birth(id)
}

/// The boot, and the clock ticks from there. `ps` works the time of day out
/// anew on each call, and can be a second off.
#[cfg(target_os = "linux")]
fn read_birth(id: Pid) -> Option<String> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", id.as_raw_nonzero())).ok()?;
    // The program's name comes before this bracket and can hold spaces.
    let (_, fields) = stat.rsplit_once(')')?;
    let ticks = fields.split_whitespace().nth(19)?;
    Some(format!("{} {ticks}", boot.trim()))
}

#[cfg(not(target_os = "linux"))]
fn read_birth(id: Pid) -> Option<String> {
    use std::process::Stdio;

    let mut ps = Command::new("/bin/ps");
    ps.args(["-o", "lstart=", "-p", &id.as_raw_nonzero().to_string()])
        // The next Globe may run in another language or time zone.
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let timeout = Duration::from_secs(2);
    let limit = Limit::Complete(4096);
    let output = capture(&mut ps, timeout, limit, Leftovers::Stop, || false).ok()?;
    let time = String::from_utf8(output.stdout).ok()?;
    Some(time.trim().to_owned()).filter(|time| !time.is_empty())
}

/// Ends the group of a process that an earlier Globe started, if the process
/// with this id is still that one. Returns whether it was.
pub fn end_leftover(id: u32, born: &str) -> bool {
    birth(id).is_some_and(|birth| birth == born)
        && i32::try_from(id)
            .ok()
            .and_then(Pid::from_raw)
            .is_some_and(|id| kill_process_group(id, Signal::KILL).is_ok())
}
