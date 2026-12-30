//! Bounded commands and streaming helpers. The leader's exit determines completion,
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

/// Stop accepting before dropping the listener. On Linux a process being
/// launched concurrently can keep the port listening between fork and exec,
/// even on a close-on-exec socket. Shutdown applies to all those descriptors.
#[cfg(target_os = "linux")]
pub fn stop_accepting(socket: &std::net::TcpListener) {
    let _ = rustix::net::shutdown(socket, rustix::net::Shutdown::Both);
}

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
///
/// Asks `cancelled` all the time whether to end the command, and shows it what
/// stderr has said so far, for a command that waits for the user.
pub fn capture(
    command: &mut Command,
    timeout: Duration,
    limit: Limit,
    leftovers: Leftovers,
    cancelled: impl FnMut(&[u8]) -> bool,
) -> io::Result<Output> {
    crate::credentials::strip(command);
    capture_with_environment(command, timeout, limit, leftovers, cancelled)
}

/// Only the 1Password adapter may pass its isolated authorization environment.
pub(crate) fn capture_with_environment(
    command: &mut Command,
    timeout: Duration,
    limit: Limit,
    leftovers: Leftovers,
    mut cancelled: impl FnMut(&[u8]) -> bool,
) -> io::Result<Output> {
    if cancelled(&[]) {
        return Err(io::Error::other("Command cancelled."));
    }
    capture_child(command, timeout, limit, leftovers, |_, stderr| {
        cancelled(stderr)
    })
}

/// Monitor the running command by pid, including while it waits for input.
/// Like `capture`, this never passes provider credentials to the child.
pub(crate) fn capture_watched(
    command: &mut Command,
    timeout: Duration,
    limit: Limit,
    leftovers: Leftovers,
    cancelled: impl FnMut(Pid, &[u8]) -> bool,
) -> io::Result<Output> {
    crate::credentials::strip(command);
    capture_child(command, timeout, limit, leftovers, cancelled)
}

fn capture_child(
    command: &mut Command,
    timeout: Duration,
    limit: Limit,
    leftovers: Leftovers,
    mut cancelled: impl FnMut(Pid, &[u8]) -> bool,
) -> io::Result<Output> {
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
            let cancelled = cancelled(pid, &stderr);
            if exited {
                return Ok(());
            }
            if cancelled {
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

/// A streaming helper with a private channel. Keep the child unreaped until
/// the reader has stopped. A descendant holding stdout cannot keep it open.
pub fn companion(mut command: Command) -> io::Result<(Child, impl Read + Send + 'static)> {
    use std::{
        os::{fd::OwnedFd, unix::net::UnixStream},
        process::Stdio,
    };

    struct Stream {
        socket: UnixStream,
        pid: Pid,
    }
    impl Read for Stream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            loop {
                match self.socket.read(buffer) {
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        let flags =
                            WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
                        if waitid(WaitId::Pid(self.pid), flags)?.is_some()
                            && ioctl_fionread(&self.socket)? == 0
                        {
                            return Ok(0);
                        }
                    }
                    result => return result,
                }
            }
        }
    }

    let (socket, output) = UnixStream::pair()?;
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::from(OwnedFd::from(output)))
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let pid = Pid::from_child(&child);
    Ok((child, Stream { socket, pid }))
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
    let output = capture(&mut ps, timeout, limit, Leftovers::Stop, |_| false).ok()?;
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

#[cfg(test)]
mod tests {
    use super::{Leftovers, Limit, capture};
    use std::{
        io::{Read, pipe},
        process::{Command, Stdio},
        sync::atomic::{AtomicBool, Ordering},
        thread,
        time::{Duration, Instant},
    };

    const LIMIT: usize = 64 * 1024;

    /// What the command wrote, unless it was cancelled or ran out of time.
    fn run(command: &mut Command, timeout: Duration, cancelled: &AtomicBool) -> Option<String> {
        let limit = Limit::Prefix(LIMIT);
        let output = capture(command, timeout, limit, Leftovers::Stop, |_| {
            cancelled.load(Ordering::Relaxed)
        });
        let output = output.ok()?;
        String::from_utf8([output.stdout, output.stderr].concat()).ok()
    }

    #[test]
    fn a_command_returns_its_output_unless_it_was_already_cancelled() {
        let echo = |cancelled| {
            run(
                Command::new("/bin/echo")
                    .arg("hello")
                    .stdout(Stdio::piped()),
                Duration::from_secs(10),
                &AtomicBool::new(cancelled),
            )
        };
        assert_eq!(echo(false).as_deref(), Some("hello\n"));
        assert_eq!(echo(true), None);
    }

    #[test]
    fn output_stops_at_the_limit_even_if_the_command_keeps_writing() {
        let result = run(
            Command::new("/usr/bin/yes").arg("x").stdout(Stdio::piped()),
            Duration::from_secs(3),
            &AtomicBool::new(false),
        );
        assert_eq!(result.unwrap().len(), LIMIT);
    }

    #[test]
    fn a_command_ends_while_its_child_holds_the_output_open() {
        let (mut witness, writer) = pipe().expect("a pipe");
        let mut cli = Command::new("/bin/sh");
        cli.args(["-c", "sleep 4 & echo 'Logged in using ChatGPT' >&2"])
            .stdout(writer)
            .stderr(Stdio::piped());
        let start = Instant::now();
        let result = run(&mut cli, Duration::from_secs(2), &AtomicBool::new(false));
        drop(cli);
        // The sleeper inherits both pipes. Its stdout closes when the group is gone.
        witness.read_to_end(&mut Vec::new()).expect("a closed pipe");
        assert_eq!(result.as_deref(), Some("Logged in using ChatGPT\n"));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    /// The shell starts `sleep` as its own child, like the npm wrapper does with the real CLI.
    /// Both hold the pipe, so it closes only when both are gone.
    fn assert_stops_everything(timeout: Duration, cancel_after: Option<Duration>) {
        let (mut reader, writer) = pipe().expect("a pipe");
        let cancelled = AtomicBool::new(false);
        let start = Instant::now();
        thread::scope(|scope| {
            if let Some(delay) = cancel_after {
                let cancelled = &cancelled;
                scope.spawn(move || {
                    thread::sleep(delay);
                    cancelled.store(true, Ordering::Relaxed);
                });
            }
            let mut sleeper = Command::new("/bin/sh");
            sleeper.args(["-c", "sleep 30; true"]).stdout(writer);
            assert_eq!(run(&mut sleeper, timeout, &cancelled), None);
        });
        reader.read_to_end(&mut Vec::new()).expect("a closed pipe");
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_timeout_stops_the_command_and_its_children() {
        assert_stops_everything(Duration::from_millis(300), None);
    }

    #[test]
    fn cancelling_stops_the_command_and_its_children() {
        assert_stops_everything(Duration::from_secs(60), Some(Duration::from_millis(300)));
    }
}
