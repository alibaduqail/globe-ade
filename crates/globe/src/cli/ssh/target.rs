//! Shared non-interactive SSH policy for the desktop and the move command.
use std::{
    net::Ipv6Addr,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
};

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Destination {
    pub(crate) host: String,
    pub(crate) port: Option<u16>,
}

impl Destination {
    pub(crate) fn parse(host: &str, port: &str) -> Result<Self, &'static str> {
        let name = |s: &str| {
            s.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        };
        let (user, address) = match host.split_once('@') {
            Some((user, address)) => (Some(user), address),
            None => (None, host),
        };
        if host.len() > 320
            || user.is_some_and(|s| !name(s))
            || !(name(address) || address.parse::<Ipv6Addr>().is_ok())
        {
            return Err("Enter an SSH host or alias, optionally with a username like dev@work.");
        }
        let port = if port.is_empty() {
            None
        } else {
            Some(
                port.parse::<u16>()
                    .ok()
                    .filter(|n| *n != 0 && port.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or("Enter an SSH port between 1 and 65535 or leave it blank.")?,
            )
        };
        Ok(Self {
            host: host.into(),
            port,
        })
    }

    pub(crate) fn label(&self) -> String {
        match self.port {
            Some(port) => format!("{} · port {port}", self.host),
            None => format!("{} · configured SSH port", self.host),
        }
    }
}

pub(crate) fn session(program: &Path, destination: &Destination, socket: Option<&Path>) -> Command {
    let mut command = ssh(program, socket.unwrap_or_else(|| Path::new("none")));
    command.args(["-T", "-x", "-e", "none"]);
    for option in [
        if socket.is_some() {
            "ControlMaster=yes"
        } else {
            "ControlMaster=no"
        },
        "ControlPersist=no",
        "ForkAfterAuthentication=no",
        "StdinNull=no",
        "ClearAllForwardings=yes",
        "GatewayPorts=no",
        "Tunnel=no",
        "PermitLocalCommand=no",
        "ForwardAgent=no",
        "UpdateHostKeys=no",
        "VerifyHostKeyDNS=no",
        "PreferredAuthentications=publickey",
        "PasswordAuthentication=no",
        "KbdInteractiveAuthentication=no",
        "ConnectTimeout=15",
        "ServerAliveInterval=15",
        "ServerAliveCountMax=3",
    ] {
        command.args(["-o", option]);
    }
    if let Some(port) = destination.port {
        command.arg("-p").arg(port.to_string());
    }
    command.args(["--", &destination.host]);
    command
}

pub(crate) fn ssh(program: &Path, socket: &Path) -> Command {
    let mut command = Command::new(program);
    globe_core::credentials::strip(&mut command);
    command
        .current_dir("/")
        .process_group(0)
        .env_remove("SSH_ASKPASS")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-S",
        ])
        .arg(socket);
    command
}
