//! Foreground Serve outlives a dead parent unless someone closes it. The same
//! executable holds the command and watches an unnamed socket for owner EOF.
use super::{Route, Serving, Tailscale, accounts};
use std::{
    env,
    ffi::OsStr,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{fs::MetadataExt, net::UnixStream, process::CommandExt},
    },
    path::Path,
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

const SWITCH: &str = "--globe-private-forward";

fn identity(path: &Path) -> io::Result<[u8; 16]> {
    let metadata = path.metadata()?;
    let mut id = [0; 16];
    id[..8].copy_from_slice(&metadata.dev().to_be_bytes());
    id[8..].copy_from_slice(&metadata.ino().to_be_bytes());
    Ok(id)
}

pub(super) fn spawn(client: &Tailscale, route: &Route, output: UnixStream) -> io::Result<Serving> {
    let (mut owner, control) = UnixStream::pair()?;
    owner.set_read_timeout(Some(Duration::from_millis(300)))?;
    owner.write_all(&identity(&client.program)?)?;
    owner.write_all(&route.https.to_be_bytes())?;
    owner.write_all(&route.local.to_be_bytes())?;
    let mut command = Command::new(env::current_exe()?);
    #[cfg(not(test))]
    command.arg(SWITCH);
    #[cfg(test)]
    {
        let stand_in = client.program.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let path = env::join_paths([stand_in, Path::new("/usr/bin"), Path::new("/bin")])
            .map_err(io::Error::other)?;
        command
            .args([
                "--exact",
                "tailscale::forward::guard::guard_entry",
                "--nocapture",
            ])
            .env("GLOBE_TEST_PRIVATE_FORWARD", "1")
            .env("PATH", path);
    }
    let process = command
        .current_dir("/")
        .env("PWD", "/")
        .stdin(Stdio::from(OwnedFd::from(control)))
        .stderr(Stdio::from(OwnedFd::from(output.try_clone()?)))
        .stdout(Stdio::from(OwnedFd::from(output)))
        .process_group(0)
        .spawn()?;
    Ok(Serving {
        process: Some(process),
        owner,
    })
}

/// Recognizes only the internal foreground-lease entry point. Call before
/// initializing the application or parsing its public command line.
pub fn forward_guard() -> Option<ExitCode> {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(SWITCH)) {
        return None;
    }
    Some(if args.next().is_none() && hold().is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn hold() -> io::Result<()> {
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    if !socket.local_addr()?.is_unnamed() || !socket.peer_addr()?.is_unnamed() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut expected = [0; 16];
    let (mut https, mut local) = ([0; 2], [0; 2]);
    socket.read_exact(&mut expected)?;
    socket.read_exact(&mut https)?;
    socket.read_exact(&mut local)?;
    let (https, local) = (u16::from_be_bytes(https), u16::from_be_bytes(local));
    let client = Tailscale::find().map_err(|_| io::ErrorKind::NotFound)?;
    if https == 0 || local == 0 || identity(&client.program)? != expected {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    // Our group also contains the CLI, so the owner can stop both if this
    // watchdog fails to respond. Only the command we spawn is ever signaled.
    let mut command = accounts::command(client.program)
        .args([
            "serve",
            &format!("--https={https}"),
            &format!("http://127.0.0.1:{local}"),
        ])
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()?;
    loop {
        match socket.read(&mut [0]) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                match command.try_wait() {
                    Ok(Some(_)) => return Ok(()),
                    Ok(None) => continue,
                    Err(_) => break,
                }
            }
            _ => break,
        }
    }
    let _ = command.kill();
    command.wait().map(|_| ())
}

#[test]
fn guard_entry() {
    if env::var_os("GLOBE_TEST_PRIVATE_FORWARD").is_some() {
        assert!(hold().is_ok());
    } else {
        assert!(forward_guard().is_none());
    }
}
