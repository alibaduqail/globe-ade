//! Bounded, non-streaming commands. The leader's exit determines completion,
//! even if another process inherited one of its output pipes.

use rustix::{
    io::ioctl_fionread,
    process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid},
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

/// Processes that outlive a command which exited by itself. A command that
/// fails here, times out or is cancelled always loses its whole group.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Leftovers {
    Stop,
    /// Git hooks and credential helpers can start work meant to continue.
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
    if cancelled() {
        return Err(io::Error::other("Command cancelled."));
    }
    capture_watched(command, timeout, limit, leftovers, |_| cancelled())
}

/// [`capture`] for a caller that looks at the running process, to decide whether
/// it has to end.
pub fn capture_watched(
    command: &mut Command,
    timeout: Duration,
    limit: Limit,
    leftovers: Leftovers,
    mut cancelled: impl FnMut(Pid) -> bool,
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
            if exited {
                return Ok(());
            }
            if cancelled(pid) {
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
        let output = capture(command, timeout, limit, Leftovers::Stop, || {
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
