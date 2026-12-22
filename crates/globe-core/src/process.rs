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
