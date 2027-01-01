//! Only this connection's private master can install the loopback forward.
//! The project and permissions travel on stdin, never in a remote shell command.
use crate::cli::ssh::protocol::{HEARTBEAT, Pair, Request, readable};
pub(super) use crate::cli::ssh::target::Destination;
use crate::cli::ssh::target::{session, ssh};
use async_channel::{Receiver, Sender};
use globe_core::process::{self, Leftovers, Limit};
use std::{
    fs::Permissions,
    io::{self, Write},
    net::{Ipv4Addr, Shutdown, TcpListener},
    os::{
        fd::OwnedFd,
        unix::{fs::PermissionsExt, net::UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use t3_client::SshForward;

const START: &str = "Couldn’t start OpenSSH on this computer.";
const PAIR: &str = "No pairing code received. Check the host key, key-based sign-in, remote Globe installation and project.";
const FORWARD: &str = "Couldn’t open the loopback tunnel. Retry for a new port or check that the SSH host allows forwarding.";
const CLOSED: &str = "The SSH connection ended. Connect again to start a fresh session.";

struct Control {
    stream: UnixStream,
    stopped: Arc<AtomicBool>,
}

impl Control {
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

pub(super) struct Tunnel {
    control: Arc<Control>,
    worker: Option<JoinHandle<()>>,
}

pub(in crate::shell) struct Lease(Arc<Control>);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.revoke();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) enum Event {
    Forwarded {
        forward: SshForward,
        code: String,
        lease: Lease,
    },
    Ended(Option<&'static str>),
}

impl Tunnel {
    pub(super) fn start(
        program: PathBuf,
        destination: Destination,
        request: Request,
    ) -> io::Result<(Self, Receiver<Event>)> {
        globe_core::policy::current()
            .require(globe_core::policy::Capability::LinkedEnvironments)
            .map_err(|message| io::Error::new(io::ErrorKind::PermissionDenied, message))?;
        let (stream, peer) = UnixStream::pair()?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let control = Arc::new(Control {
            stream,
            stopped: Arc::new(AtomicBool::new(false)),
        });
        let owner = control.clone();
        let (send, events) = async_channel::bounded(2);
        let worker = thread::Builder::new()
            .name("globe-ssh".into())
            .spawn(move || {
                let result = run(&program, &destination, request, peer, &owner, &send);
                owner.stop();
                let _ = send.try_send(Event::Ended(result.err()));
            })?;
        Ok((
            Self {
                control,
                worker: Some(worker),
            },
            events,
        ))
    }

    pub(super) fn revoke(&self) {
        self.control.stop();
    }

    pub(super) fn stopped(&self) -> bool {
        self.control.stopped()
    }
}

fn run(
    program: &Path,
    destination: &Destination,
    request: Request,
    peer: UnixStream,
    control: &Arc<Control>,
    events: &Sender<Event>,
) -> Result<(), &'static str> {
    // The socket path must fit macOS's sockaddr_un, even with OpenSSH's suffix.
    const PRIVATE_DIRECTORY: u32 = 0o700;
    let dir = tempfile::Builder::new()
        .prefix("globe-ssh-")
        .permissions(Permissions::from_mode(PRIVATE_DIRECTORY))
        .tempdir_in("/tmp")
        .map_err(|_| START)?;
    let socket = dir.path().join("control");
    let mut data = serde_json::to_vec(&request).map_err(|_| START)?;
    data.push(b'\n');
    if control.stopped() {
        return Ok(());
    }
    let mut master = session(program, destination, Some(&socket))
        .arg("exec globe --ssh-serve")
        .stdin(OwnedFd::from(peer.try_clone().map_err(|_| START)?))
        .stdout(OwnedFd::from(peer))
        .spawn()
        .map_err(|_| START)?;
    let result = (|| {
        let mut stream = &control.stream;
        stream.write_all(&data).map_err(|_| PAIR)?;
        let pair = Pair::read(stream).ok_or(PAIR)?;
        let local_port = forward(program, &socket, destination, pair.port, control)?;
        if control.stopped()
            || !matches!(master.try_wait(), Ok(None))
            || readable(stream, Duration::ZERO).map_err(|_| CLOSED)?
        {
            return Err(CLOSED);
        }
        events
            .try_send(Event::Forwarded {
                forward: SshForward {
                    local_port,
                    remote_port: pair.port,
                    revoked: control.stopped.clone(),
                },
                code: pair.code,
                lease: Lease(control.clone()),
            })
            .map_err(|_| CLOSED)?;
        while !control.stopped() && !readable(stream, HEARTBEAT).map_err(|_| CLOSED)? {
            stream.write_all(b".").map_err(|_| CLOSED)?;
        }
        Err(CLOSED)
    })();
    let result = if control.stopped() { Ok(()) } else { result };
    // A queued Forwarded event may reach the window while the child exits.
    control.stop();
    reap(&mut master);
    result
}

pub(super) fn projects(
    program: &Path,
    destination: &Destination,
    cancelled: &AtomicBool,
) -> Result<Vec<String>, &'static str> {
    const FAILED: &str = "Couldn’t list remote projects. Check the SSH host and Globe installation, or enter a project path.";
    globe_core::policy::current()
        .require(globe_core::policy::Capability::LinkedEnvironments)
        .map_err(|_| "SSH connections are disabled by policy.")?;
    let mut command = session(program, destination, None);
    command
        .arg("exec globe --ssh-projects")
        .stdout(Stdio::piped());
    let result = process::capture(
        &mut command,
        Duration::from_secs(25),
        Limit::Complete(1024 * 1024),
        Leftovers::Stop,
        |_| cancelled.load(Ordering::Acquire),
    )
    .map_err(|_| FAILED)?;
    if !result.status.success() || cancelled.load(Ordering::Acquire) {
        return Err(FAILED);
    }
    let mut projects: Vec<String> = serde_json::from_slice(&result.stdout).map_err(|_| FAILED)?;
    if projects.len() > 4096 || projects.iter().any(|root| !Request::listed_project(root)) {
        return Err(FAILED);
    }
    projects.sort_unstable();
    projects.dedup();
    Ok(projects)
}

fn forward(
    program: &Path,
    socket: &Path,
    destination: &Destination,
    remote_port: u16,
    control: &Control,
) -> Result<u16, &'static str> {
    // OpenSSH must claim the chosen port itself. If it was taken after the
    // probe, ExitOnForwardFailure prevents publication of the pairing code.
    let local_port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .map_err(|_| FORWARD)?
        .port();
    let mut command = ssh(program, socket);
    command
        .args([
            "-F",
            "none",
            "-o",
            "ExitOnForwardFailure=yes",
            "-O",
            "forward",
            "-L",
        ])
        .arg(format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}"))
        .args(["--", &destination.host]);
    let result = process::capture(
        &mut command,
        Duration::from_secs(5),
        Limit::Complete(0),
        Leftovers::Stop,
        |_| control.stopped(),
    )
    .map_err(|_| FORWARD)?;
    result.status.success().then_some(local_port).ok_or(FORWARD)
}

fn reap(child: &mut Child) {
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests;
