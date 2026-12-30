use rustix::event::{PollFd, PollFlags, Timespec, poll};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io,
    os::fd::AsFd,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(crate) const HEARTBEAT: Duration = Duration::from_secs(15);

pub(crate) fn readable(input: &impl AsFd, timeout: Duration) -> io::Result<bool> {
    let mut fds = [PollFd::new(input, PollFlags::IN)];
    let until = Instant::now() + timeout;
    loop {
        let remaining = Timespec::try_from(until.saturating_duration_since(Instant::now()))
            .map_err(io::Error::other)?;
        match poll(&mut fds, Some(&remaining)) {
            Err(rustix::io::Errno::INTR) => continue,
            result => return Ok(result? != 0),
        }
    }
}

fn line(input: &impl AsFd, limit: usize, timeout: Duration) -> Option<String> {
    let until = Instant::now() + timeout;
    let mut bytes = vec![0; limit];
    let mut used = 0;
    while used < limit && readable(input, until.checked_duration_since(Instant::now())?).ok()? {
        let n = rustix::io::retry_on_intr(|| rustix::io::read(input, &mut bytes[used..])).ok()?;
        if n == 0 {
            return None;
        }
        used += n;
        if bytes[used - 1] == b'\n' {
            bytes.truncate(used - 1);
            return String::from_utf8(bytes).ok();
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Permission {
    Operate,
    Changes,
    Issues,
    EditIssues,
    Files,
    EditFiles,
    GitWrite,
    Terminal,
}

#[derive(Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub project: String,
    pub permissions: BTreeSet<Permission>,
}

pub(crate) struct Pair {
    pub port: u16,
    pub code: String,
}

impl Pair {
    pub(crate) fn read(input: &impl AsFd) -> Option<Self> {
        let line = line(input, 71, Duration::from_secs(60))?;
        let (port, code) = line.split_once(' ')?;
        if !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let port: u16 = port.parse().ok()?;
        if port == 0 || code.len() != 64 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self {
            port,
            code: code.into(),
        })
    }
}

impl Request {
    pub(crate) fn listed_project(project: &str) -> bool {
        project.starts_with('/')
            && Self::valid_project(project)
            && !project.split('/').any(|part| matches!(part, "." | ".."))
    }

    pub(crate) fn valid_project(project: &str) -> bool {
        Uuid::try_parse(project).is_ok()
            || (project.starts_with('/')
                && (2..=4096).contains(&project.len())
                && !project.chars().any(|c| {
                    c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                }))
    }

    pub(crate) fn read(input: &impl AsFd) -> Option<Self> {
        let line = line(input, 16 * 1024, Duration::from_secs(15))?;
        let request: Self = serde_json::from_str(&line).ok()?;
        Self::valid_project(&request.project).then_some(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, os::unix::net::UnixStream};

    fn input(text: &str) -> UnixStream {
        let (mut writer, reader) = UnixStream::pair().unwrap();
        writer.write_all(text.as_bytes()).unwrap();
        reader
    }

    #[test]
    fn only_an_explicit_remote_project_and_grants_can_start_sharing() {
        let request = Request::read(&input(
            "{\"project\":\"/srv/Team's work\",\"permissions\":[\"changes\"]}\n",
        ))
        .expect("a project with one inspection grant");
        assert_eq!(request.project, "/srv/Team's work");
        assert!(request.permissions == BTreeSet::from([Permission::Changes]));
        for line in [
            "{\"project\":\".\",\"permissions\":[]}\n",
            "{\"project\":\"/srv/app\",\"permissions\":[\"admin\"]}\n",
            "{\"project\":\"/srv/app\",\"permissions\":[],\"terminal\":true}\n",
            "{\"project\":\"/srv/app\",\"permissions\":[]}",
        ] {
            assert!(Request::read(&input(line)).is_none());
        }
    }

    #[test]
    fn a_reply_can_supply_only_a_port_and_a_native_one_time_code() {
        let code = "a0".repeat(32);
        let line = format!("47891 {code}\n");
        let pair = Pair::read(&input(&line)).expect("a one-time code");
        assert_eq!(pair.port, 47891);
        assert!(pair.code == code);
        for line in [
            format!("0 {code}\n"),
            format!("65536 {code}\n"),
            format!("evil.invalid:8080 {code}\n"),
            format!("47891 {code}extra\n"),
            format!("47891 {code}"),
            format!("47891 {}\n", "z".repeat(64)),
        ] {
            assert!(Pair::read(&input(&line)).is_none());
        }
    }
}
