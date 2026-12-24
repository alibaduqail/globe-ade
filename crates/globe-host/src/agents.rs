//! A record of every agent process that runs, so that a host that died leaves
//! none behind: the next one ends them before anything can resume.

use crate::log::Log;
use globe_engine::saved_file;
use rustix::process::{Pid, Signal, kill_process_group};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

/// What tells one process from a later one that got the same id.
#[derive(PartialEq, Eq)]
struct Identity {
    group: u32,
    started: String,
}

/// The process that has this id now, unless there is none. An error means that
/// nobody can tell.
#[cfg(target_os = "linux")]
fn identity(pid: u32) -> io::Result<Option<Identity>> {
    let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                // It went between the opening and the reading.
                || error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    // Field 3 on. The name before them can hold spaces and brackets.
    let fields: Vec<_> = stat
        .rsplit_once(") ")
        .map_or("", |s| s.1)
        .split(' ')
        .collect();
    let (Some(&state), Some(group), Some(started)) = (
        fields.first(),
        fields.get(2).and_then(|group| group.parse().ok()),
        fields.get(19),
    ) else {
        return Err(io::Error::other("unreadable process state"));
    };
    // The start counts from the boot, so name the boot too.
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    Ok((state != "Z").then(|| Identity {
        group,
        started: format!("{} {started}", boot.trim()),
    }))
}

#[cfg(not(target_os = "linux"))]
fn identity(pid: u32) -> io::Result<Option<Identity>> {
    use globe_core::process::{Leftovers, Limit, capture};
    use std::process::{Command, Stdio};
    let mut ps = Command::new("/bin/ps");
    ps.args(["-o", "stat=,pgid=,lstart=", "-p", &pid.to_string()])
        // The same words for the same start, whoever asks and whenever.
        .env_clear()
        .env("LC_ALL", "C")
        .env("TZ", "UTC0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let limit = Limit::Complete(4096);
    let timeout = Duration::from_secs(5);
    let out = capture(&mut ps, timeout, limit, Leftovers::Stop, || false)?;
    let line = String::from_utf8_lossy(&out.stdout);
    let mut words = line.split_whitespace();
    let (Some(state), Some(group)) = (words.next(), words.next()) else {
        // It says nothing and fails when no process has the id.
        return Ok(None);
    };
    let group = group.parse().map_err(io::Error::other)?;
    let started = words.collect::<Vec<_>>().join(" ");
    Ok((!state.starts_with('Z') && !started.is_empty()).then_some(Identity { group, started }))
}

struct Record(PathBuf);

impl Drop for Record {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn record(folder: &Path, pid: u32) -> io::Result<Box<dyn Send>> {
    let Some(identity) = identity(pid)? else {
        return Ok(Box::new(()));
    };
    let path = folder.join(pid.to_string());
    saved_file::prepare(folder, |file| {
        writeln!(file, "{pid}\n{}\n{}", identity.group, identity.started)
    })?
    .persist(&path)?;
    Ok(Box::new(Record(path)))
}

/// Records each agent that starts from now on, before it gets a prompt.
pub(crate) fn watch(folder: PathBuf) {
    globe_core::runtime::watch_processes(move |pid| record(&folder, pid));
}

/// Ends every recorded agent that still runs. A process that only has a
/// recorded id is somebody else's, and is left alone.
pub(crate) fn end_leftovers(folder: &Path, log: &Log) {
    let Ok(records) = fs::read_dir(folder) else {
        return;
    };
    for entry in records.flatten() {
        let path = entry.path();
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let mut lines = text.lines();
        let mut number = || lines.next().and_then(|line| line.parse::<u32>().ok());
        let (pid, group) = (number(), number());
        if let (Some(pid), Some(group), Some(started)) = (pid, group, lines.next()) {
            let recorded = Identity {
                group,
                started: started.into(),
            };
            match end(pid, &recorded) {
                Ok(true) => log.line(&format!("ended a leftover agent, process {pid}")),
                Ok(false) => {}
                // Kept for the next start.
                Err(error) => {
                    log.line(&format!("couldn't end process {pid}: {}", error.kind()));
                    continue;
                }
            }
        }
        let _ = fs::remove_file(&path);
    }
}

/// Whether there was such an agent to end.
fn end(pid: u32, recorded: &Identity) -> io::Result<bool> {
    // Every agent leads its own group. Never signal group 0 or 1.
    let leader = (pid > 1 && recorded.group == pid)
        .then(|| i32::try_from(pid).ok().and_then(Pid::from_raw))
        .flatten();
    let Some(group) = leader else {
        return Ok(false);
    };
    if identity(pid)?.as_ref() != Some(recorded) {
        return Ok(false);
    }
    kill_process_group(group, Signal::KILL)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while identity(pid)?.as_ref() == Some(recorded) {
        if Instant::now() > deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(true)
}
