//! Where a window and its host meet, and the checks on who is there.

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    net::{RecvFlags, recv},
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, DirBuilder, Permissions},
    io::{self, BufRead, BufReader, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;

/// The longest path a Unix socket takes: macOS has 104 bytes with the last zero.
const LONGEST: usize = 103;
/// Lets the owner of a folder, and no one else, list and enter it.
pub(crate) const OWNER_ONLY: u32 = 0o700;

/// The socket of this data folder, which must exist, in a folder that only the
/// owner can enter. A folder too deep for a socket gets one under `/tmp`, at a
/// path that any process can work out from the folder alone.
pub fn socket_path(data: &Path) -> io::Result<PathBuf> {
    locate(data, private)
}

fn locate(data: &Path, directory: impl Fn(&Path) -> io::Result<()>) -> io::Result<PathBuf> {
    let data = data.canonicalize()?;
    let near = data.join("host").join("globe.sock");
    if near.as_os_str().len() <= LONGEST {
        directory(&data.join("host"))?;
        return Ok(near);
    }
    let folder = PathBuf::from(format!("/tmp/globe-{}", user()));
    directory(&folder)?;
    let name = Uuid::new_v5(&Uuid::NAMESPACE_URL, data.as_os_str().as_encoded_bytes());
    Ok(folder.join(format!("{}.sock", name.simple())))
}

/// Makes `folder` one that only this user can enter. Anybody can make a name in
/// `/tmp` first, so a link or another user's folder is refused.
fn private(folder: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(OWNER_ONLY).create(folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let found = fs::symlink_metadata(folder)?;
    if !found.is_dir() || found.uid() != user() {
        return Err(io::Error::other(
            "The folder for Globe’s socket belongs to someone else.",
        ));
    }
    fs::set_permissions(folder, Permissions::from_mode(OWNER_ONLY))
}

fn user() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Refuses a peer of another user. The socket's mode is the first guard.
pub(crate) fn same_user(stream: &UnixStream) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    let peer = rustix::net::sockopt::socket_peercred(stream)?.uid.as_raw();
    #[cfg(not(target_os = "linux"))]
    let peer = nix::unistd::getpeereid(stream)?.0.as_raw();
    if peer == user() {
        return Ok(());
    }
    Err(io::Error::other("Another user is on Globe’s socket."))
}

/// Connects to the host of this data folder, if one answers there.
pub fn connect(data: &Path) -> io::Result<UnixStream> {
    connect_to(socket_path(data)?)
}

/// The process on the other end of a connected socket, when the OS reports it.
pub fn peer_pid(stream: &UnixStream) -> Option<rustix::process::Pid> {
    #[cfg(target_os = "linux")]
    {
        Some(rustix::net::sockopt::socket_peercred(stream).ok()?.pid)
    }
    #[cfg(target_vendor = "apple")]
    {
        use nix::sys::socket::{getsockopt, sockopt::LocalPeerPid};
        let pid = getsockopt(stream, LocalPeerPid)
            .ok()
            .filter(|pid| *pid > 0)?;
        rustix::process::Pid::from_raw(pid)
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = stream;
        None
    }
}

/// Observing an existing service must never create directories or change their permissions.
pub(crate) fn query(data: &Path) -> io::Result<UnixStream> {
    let check = |folder: &Path| {
        let found = fs::symlink_metadata(folder)?;
        if !found.is_dir() || found.uid() != user() || found.mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    };
    check(data)?;
    connect_to(locate(data, check)?)
}

fn connect_to(path: PathBuf) -> io::Result<UnixStream> {
    let stream = UnixStream::connect(path)?;
    same_user(&stream)?;
    Ok(stream)
}

/// Peek before dispatch. A length-prefixed bridge starts with zero, a
/// server command with an array and a desktop link with a JSON object.
pub(crate) fn first_byte(stream: &UnixStream) -> Option<u8> {
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut first = [0];
    let (_, count) =
        rustix::io::retry_on_intr(|| recv(stream, &mut first, RecvFlags::PEEK)).ok()?;
    let [byte] = first;
    (count == 1).then_some(byte)
}

pub(crate) const HANDSHAKE: Duration = Duration::from_secs(5);
const LIMIT: usize = 64 << 10;

fn read_timeout(stream: &UnixStream, timeout: Option<Duration>) -> io::Result<()> {
    let Err(error) = stream.set_read_timeout(timeout) else {
        return Ok(());
    };
    // macOS rejects SO_RCVTIMEO after the peer closes. A queued reply is
    // still readable, and a hangup guarantees that reading it cannot block.
    if error.kind() == io::ErrorKind::InvalidInput {
        let mut fds = [PollFd::new(stream, PollFlags::IN)];
        rustix::io::retry_on_intr(|| poll(&mut fds, Some(&Timespec::default())))?;
        let [fd] = fds;
        if fd.revents().contains(PollFlags::HUP) {
            return Ok(());
        }
    }
    Err(error)
}

/// Wait indefinitely between frames. Bound both the size and duration of a partial frame.
pub(crate) fn next<T: DeserializeOwned>(input: &mut BufReader<UnixStream>) -> io::Result<T> {
    read_timeout(input.get_ref(), None)?;
    if input.fill_buf()?.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    read(input, HANDSHAKE)
}

pub(crate) fn write(mut out: &UnixStream, value: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(value)?;
    if line.len() >= LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    line.push(b'\n');
    out.write_all(&line)
}

pub(crate) fn read<T: DeserializeOwned>(
    input: &mut BufReader<UnixStream>,
    timeout: Duration,
) -> io::Result<T> {
    let until = Instant::now() + timeout;
    let mut line = Vec::new();
    loop {
        let left = until
            .checked_duration_since(Instant::now())
            .ok_or(io::ErrorKind::TimedOut)?;
        read_timeout(input.get_ref(), Some(left))?;
        let bytes = match input.fill_buf() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if bytes.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let end = bytes.iter().position(|b| *b == b'\n');
        let take = end.map_or(bytes.len(), |i| i + 1);
        if line.len() + take > LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        line.extend_from_slice(bytes.get(..take).unwrap_or(bytes));
        input.consume(take);
        if end.is_some() {
            return serde_json::from_slice(&line).map_err(|_| io::ErrorKind::InvalidData.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_socket_keeps_complete_frames_and_rejects_a_truncated_one() -> io::Result<()> {
        let (client, mut host) = UnixStream::pair()?;
        host.write_all(b"1\n2\n3")?;
        drop(host);
        let mut input = BufReader::new(client);
        assert_eq!(next::<u8>(&mut input)?, 1);
        assert_eq!(next::<u8>(&mut input)?, 2);
        assert!(matches!(next::<u8>(&mut input),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof));
        Ok(())
    }

    #[test]
    fn an_open_socket_still_times_out_on_a_partial_frame() -> io::Result<()> {
        let (client, mut host) = UnixStream::pair()?;
        host.write_all(b"1\n2")?;
        let mut input = BufReader::new(client);
        assert_eq!(read::<u8>(&mut input, HANDSHAKE)?, 1);
        let reply = read::<u8>(&mut input, Duration::from_millis(20));
        assert!(matches!(reply,
            Err(error) if matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)));
        Ok(())
    }
}
