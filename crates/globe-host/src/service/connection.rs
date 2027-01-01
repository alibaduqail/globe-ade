//! One-shot requests on the same-user socket never own or extend a controller lease.
use super::{
    Access, Control, Event, HANDSHAKE, Hello, Listener, Pairing, UNAVAILABLE, WebClient, read,
    write,
};
use globe_core::policy::{Capability, current};
use globe_engine::engine::request_service;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{io, os::unix::net::UnixStream, path::Path, sync::mpsc};
use t3_host::{Credential, CredentialKind, Decision, IssuedSession, Suggestion, SuggestionState};

const OFF: &str = "Start sharing a project first. See globe setup.";

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShareRoute {
    Loopback,
    Https,
    Tailscale,
}

impl ShareRoute {
    pub fn allowed(self) -> bool {
        current().allows(match self {
            Self::Loopback => Capability::LocalBrowser,
            Self::Https | Self::Tailscale => Capability::Remote,
        })
    }

    fn check(self, local: bool, remote: bool) -> Result<(), String> {
        let caller = if self == Self::Loopback {
            local
        } else {
            remote
        };
        if !caller || !self.allowed() {
            return Err("Managed policy disables this connection method.".into());
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub struct ShareStatus {
    pub origin: String,
    pub route: ShareRoute,
    pub access: Access,
}

pub fn share_status(data: &Path) -> Result<Option<ShareStatus>, String> {
    if !crate::taken(data) {
        return Ok(None);
    }
    lookup(data, Control::Status)
}

#[derive(Serialize, Deserialize)]
pub struct PairLink {
    pub url: String,
    pub target: ShareStatus,
    pub id: String,
    pub expires_at: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PairRequest {
    kind: Pairing,
    access: Option<Access>,
    tailscale: bool,
    allow_local: bool,
    allow_remote: bool,
}

/// Check both policies inside the same event that selects the live lease.
/// The command may have loaded a stricter policy since the host started.
pub fn pair(
    data: &Path,
    kind: Pairing,
    access: Option<Access>,
    tailscale: bool,
) -> Result<PairLink, String> {
    if !crate::taken(data) {
        return Err(OFF.into());
    }
    let request = PairRequest {
        kind,
        access,
        tailscale,
        allow_local: current().allows(Capability::LocalBrowser),
        allow_remote: current().allows(Capability::Remote),
    };
    lookup::<Result<PairLink, String>>(data, Control::Pair(request))?
}

impl PairRequest {
    pub(super) fn issue(
        self,
        active: Option<(&Listener, ShareStatus, WebClient)>,
    ) -> Result<PairLink, String> {
        let (listener, mut target, web) = active.ok_or(OFF)?;
        target.route.check(self.allow_local, self.allow_remote)?;
        if self.tailscale && target.route != ShareRoute::Tailscale {
            return Err("Start a Tailscale HTTPS share first. See globe serve --help.".into());
        }
        target.access = match self.kind {
            Pairing::Native | Pairing::Web => self.access.unwrap_or(target.access),
            Pairing::Guest | Pairing::Suggestions(_) if self.access.is_none() => Access::default(),
            _ => return Err("Invalid pairing request.".into()),
        };
        let url = self.kind.issue(listener, target.access, web)?;
        let code = listener
            .credentials(CredentialKind::Pairing)
            .ok()
            .and_then(|mut pending| pending.pop())
            .ok_or("The pairing code is no longer active.")?;
        Ok(PairLink {
            url,
            target,
            id: code.id,
            expires_at: code.expires_at,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub enum AuthAction {
    List(CredentialKind),
    Revoke(CredentialKind, String),
    Issue {
        access: Access,
        seconds: u64,
    },
    Suggestions,
    Review {
        id: String,
        digest: String,
        send: bool,
    },
}

#[derive(Serialize, Deserialize)]
pub enum AuthResult {
    Listed(Vec<Credential>),
    Revoked(bool),
    Issued(IssuedSession),
    Suggestions(Vec<Suggestion>),
    Reviewed(SuggestionState),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AuthRequest {
    action: AuthAction,
    allow_local: bool,
    allow_remote: bool,
}

/// `build` names the caller's build, which the host must share. A window
/// passes the build it linked with, and the command line its own.
pub fn manage_auth(data: &Path, build: &str, action: AuthAction) -> Result<AuthResult, String> {
    let request = AuthRequest {
        action,
        allow_local: current().allows(Capability::LocalBrowser),
        allow_remote: current().allows(Capability::Remote),
    };
    if !crate::taken(data) {
        return request.apply(None);
    }
    lookup_as(data, build, Control::Auth(request))?
}

impl AuthRequest {
    pub(super) fn apply(
        self,
        active: Option<(&Listener, ShareStatus, WebClient)>,
    ) -> Result<AuthResult, String> {
        let Some((listener, share, _)) = active else {
            return match self.action {
                AuthAction::List(_) => Ok(AuthResult::Listed(Vec::new())),
                AuthAction::Revoke(..) => Ok(AuthResult::Revoked(false)),
                AuthAction::Suggestions => Ok(AuthResult::Suggestions(Vec::new())),
                AuthAction::Issue { .. } | AuthAction::Review { .. } => Err(OFF.into()),
            };
        };
        // Always allow the local owner to review or withdraw an existing grant.
        match self.action {
            AuthAction::List(kind) => listener.credentials(kind).map(AuthResult::Listed),
            AuthAction::Suggestions => Ok(AuthResult::Suggestions(listener.suggestions())),
            AuthAction::Review { id, digest, send } => {
                let decision = if send {
                    share.route.check(self.allow_local, self.allow_remote)?;
                    Decision::Send
                } else {
                    Decision::Decline
                };
                return listener.review(&id, &digest, decision)
                    .map(AuthResult::Reviewed)
                    .map_err(|error| match error.kind() {
                        io::ErrorKind::PermissionDenied => "The guest session ended.".into(),
                        io::ErrorKind::NotFound => "That suggestion is no longer pending.".into(),
                        io::ErrorKind::InvalidData => "The suggestion changed. Review it again.".into(),
                        _ => "Check the thread and the suggestion before trying again.".into(),
                    });
            }
            AuthAction::Revoke(kind, id) => listener.revoke(kind, &id).map(AuthResult::Revoked),
            AuthAction::Issue { access, seconds } => {
                share.route.check(self.allow_local, self.allow_remote)?;
                listener.issue_session(access, seconds).map(AuthResult::Issued)
            }
        }.map_err(|error| match error.kind() {
            io::ErrorKind::PermissionDenied => "The requested permissions exceed the active share.".into(),
            io::ErrorKind::InvalidInput => "Invalid credential ID, permissions or lifetime.".into(),
            _ => "The share could not complete that request. Check globe status and globe auth session list.".into(),
        })
    }
}

pub(super) fn lookup<T: DeserializeOwned>(data: &Path, request: Control) -> Result<T, String> {
    lookup_as(data, &crate::build_id(), request)
}

fn lookup_as<T: DeserializeOwned>(data: &Path, build: &str, request: Control) -> Result<T, String> {
    let stream =
        crate::socket::query(data).map_err(|_| "Cannot reach the private Globe ADE host.")?;
    let mut input = request_service(stream, build.into()).map_err(|_| UNAVAILABLE)?;
    read::<Hello>(&mut input, HANDSHAKE).map_err(|_| UNAVAILABLE)?;
    write(input.get_ref(), &request).map_err(|_| UNAVAILABLE)?;
    read(&mut input, HANDSHAKE).map_err(|_| UNAVAILABLE.into())
}

pub(super) fn answer<T: Serialize>(
    peer: &UnixStream,
    send: impl Fn(Event) -> bool,
    event: impl FnOnce(mpsc::Sender<T>) -> Event,
) {
    let (answer, wait) = mpsc::channel();
    if send(event(answer))
        && let Ok(result) = wait.recv_timeout(HANDSHAKE)
    {
        let _ = write(peer, &result);
    }
}
