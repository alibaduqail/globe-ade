//! One foreground controller holds a listener in this profile's host.
//! The Unix socket is the lease. The host receives only the token digest.

mod connection;
mod environment;
mod window;

use crate::socket::{HANDSHAKE, next, read, write};
pub use connection::{
    AuthAction, AuthResult, PairLink, ShareRoute, ShareStatus, manage_auth, pair, share_status,
};
use connection::{AuthRequest, PairRequest};
pub use environment::{environment_name, refresh_environment_name, set_environment_name};
use globe_engine::engine::{Engine, Space, request_service};
use globe_remote::{Forward, Problem, Tailscale};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead, BufReader, Read},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, mpsc},
    time::Duration,
};
pub use t3_host::{
    Access, Credential, CredentialKind, DEFAULT_ENVIRONMENT_NAME, Endpoint, Options, Suggestion,
    SuggestionState, token_digest,
};
use t3_host::{Listener, Prepared};
pub use window::WindowShare;

const STARTUP: Duration = Duration::from_secs(45);
const UNAVAILABLE: &str =
    "The local host did not accept the service. Check that it runs this build of Globe ADE.";
const MISSING: &str = "Select one active project by ID or root folder. See globe project list.";
const INCOMPLETE: &str =
    "The project is still loading or its history is incomplete. Check it in Globe ADE.";

#[derive(Serialize, Deserialize, Clone, Copy)]
enum Hello {
    Seed,
    Ready,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    project_id: String,
    access: Access,
    token_digest: [u8; 32],
    seed: Option<Space>,
    endpoint: Endpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    web_dist: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    tailscale: bool,
}

#[derive(Serialize, Deserialize)]
enum Control {
    Start(Box<Request>),
    Address,
    Status,
    RefreshName,
    Pair(PairRequest),
    Auth(AuthRequest),
}

type Reply = Result<(u16, String, Option<String>), String>;
type Link = Result<String, String>;

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub enum Pairing {
    Native,
    Web,
    Guest,
    Suggestions(uuid::Uuid),
    Agent,
    InteractiveWidgets,
    WorkflowAuthor,
    ContextTransfers,
    ContextMerge,
    Receive(uuid::Uuid),
    ReceivePatches(uuid::Uuid),
    RevokeAgents,
}

impl Pairing {
    pub fn local_operator_flag(self) -> Option<&'static str> {
        match self {
            Self::WorkflowAuthor => Some("--workflow-author"),
            Self::ContextTransfers => Some("--context-transfers"),
            Self::ContextMerge => Some("--context-merge"),
            _ => None,
        }
    }

    fn issue(self, listener: &Listener, access: Access, web: WebClient) -> Link {
        let code = match self {
            Self::Web if access.edit_issues => return Err("Use a native link for issue editing or remove issue editing from the web grant.".into()),
            Self::Native | Self::Web => listener.issue_pairing_code(access),
            Self::Guest => listener.issue_guest_code(),
            Self::Suggestions(thread) => listener.issue_suggestion_code(&thread.to_string()),
            Self::Agent => listener.issue_agent_code(access.operate),
            Self::InteractiveWidgets => listener.issue_interactive_widgets_code(),
            Self::WorkflowAuthor => listener.issue_workflow_author_code(),
            Self::ContextTransfers => listener.issue_context_transfers_code(),
            Self::ContextMerge => listener.issue_context_merge_code(),
            Self::Receive(source) => listener.issue_receive_code(source),
            Self::ReceivePatches(source) => listener.issue_receive_patches_code(source),
            Self::RevokeAgents => listener.revoke_agents().map(|()| String::new()),
        }
        .map_err(|error| match error.kind() {
            io::ErrorKind::InvalidInput if matches!(self, Self::Receive(_) | Self::ReceivePatches(_)) =>
                "Use the environment ID of a different Globe sender.",
            io::ErrorKind::PermissionDenied if matches!(self, Self::Receive(_) | Self::ReceivePatches(_)) =>
                "Receiving requires a writable native project, supervised access and permission to link environments.",
            io::ErrorKind::PermissionDenied if matches!(self, Self::Suggestions(_)) =>
                "Select a thread with a built-in provider and manual approvals for suggestions.",
            io::ErrorKind::NotFound if matches!(self, Self::Suggestions(_)) =>
                "Open a thread in the shared project before inviting suggestions.",
            io::ErrorKind::WouldBlock if matches!(self, Self::Suggestions(_)) =>
                "The thread is still loading. Try again in a moment.",
            io::ErrorKind::PermissionDenied => "The requested permissions exceed the active share.",
            _ => "Could not issue a pairing link.",
        })?;
        let origin = listener.origin();
        Ok(match self {
            Self::Agent
            | Self::InteractiveWidgets
            | Self::WorkflowAuthor
            | Self::ContextTransfers
            | Self::ContextMerge
            | Self::Receive(_)
            | Self::ReceivePatches(_)
            | Self::RevokeAgents => code,
            // The hosted T3 client does not understand Globe's suggestion
            // receipts. A native phone can also open the direct link.
            Self::Web | Self::Guest if web == WebClient::External => {
                let query = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("host", &format!("{origin}/"))
                    .finish();
                format!("https://app.t3.codes/pair?{query}#token={code}")
            }
            Self::Native | Self::Web | Self::Guest | Self::Suggestions(_) => {
                format!("{origin}/pair#token={code}")
            }
        })
    }
}

/// The same host binary with desktop-only startup deferred until a window links.
pub fn spawn(data: &Path) -> io::Result<()> {
    let mut host = Command::new(std::env::current_exe()?);
    host.args(["host", "--for-service"]).current_dir(data);
    crate::start(host)
}

pub fn select(spaces: &[Space], id: &str) -> Result<Space, String> {
    let mut found = spaces.iter().filter(|space| space.id() == id);
    let space = found.next().ok_or(MISSING)?;
    if found.next().is_some()
        || space.root.parent().is_none()
        || !space.root.is_dir()
        || space.root.canonicalize().as_ref().ok() != Some(&space.root)
    {
        return Err(MISSING.into());
    }
    Ok(space.clone())
}

pub fn fresh_token() -> Result<String, String> {
    use std::fmt::Write;
    const TOKEN: &str = "Could not create a local server token.";
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| TOKEN)?;
    let mut token = String::with_capacity(64);
    for byte in bytes {
        write!(&mut token, "{byte:02x}").map_err(|_| TOKEN)?;
    }
    Ok(token)
}

#[derive(Clone)]
pub enum Publication {
    Direct(Endpoint),
    PrivateNetwork { https: u16 },
}

fn network_error(problem: Problem) -> &'static str {
    match problem {
        Problem::NotInstalled => "Install Tailscale before using private network access.",
        Problem::NotRunning | Problem::NotSignedIn => {
            "Start Tailscale and sign in to your private network."
        }
        Problem::HttpsOff => "Enable HTTPS for your Tailscale network.",
        Problem::Funnel => "This port is public through Funnel. Choose a private port.",
        Problem::PortInUse => "This Tailscale port is already in use.",
        Problem::PermissionDenied => "Tailscale denied permission to start a private route.",
        Problem::Failed => "Could not verify a private route through Tailscale.",
    }
}

pub struct Controller {
    forward: Option<Forward>,
    pub origin: String,
    pub port: u16,
    pub environment_id: Option<String>,
    input: BufReader<UnixStream>,
}

impl Controller {
    fn incoming(&mut self) -> io::Result<bool> {
        let Some(forward) = &self.forward else {
            return Ok(true);
        };
        self.input
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(1)))?;
        while forward.is_alive() {
            match self.input.fill_buf() {
                Ok(bytes) => return Ok(!bytes.is_empty()),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::ErrorKind::ConnectionAborted.into())
    }

    pub fn pairing(&mut self, kind: Pairing) -> Link {
        write(self.input.get_ref(), &kind).map_err(|_| UNAVAILABLE)?;
        read::<Link>(&mut self.input, HANDSHAKE).map_err(|_| UNAVAILABLE)?
    }

    /// The token pipe may already be closed. Only this connection controls access.
    pub fn wait(mut self) -> io::Result<()> {
        if !self.incoming()? {
            return Ok(());
        }
        self.input.get_ref().set_read_timeout(None)?;
        match self.input.read_exact(&mut [0]) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(()),
            result => result,
        }
    }
}

/// Only a cold host can take projects from the saved profile. An empty
/// list from an initialized window is authoritative.
pub fn live_project_roots(data: &Path) -> Result<Option<Vec<std::path::PathBuf>>, String> {
    use globe_engine::engine::cli::{Command, Reply};
    if !crate::taken(data) {
        return Ok(None);
    }
    let connect = || crate::connect(data).map_err(|_| UNAVAILABLE);
    let build = crate::build_id();
    let mut input = request_service(connect()?, build.clone()).map_err(|_| UNAVAILABLE)?;
    let hello = read::<Hello>(&mut input, HANDSHAKE).map_err(|_| UNAVAILABLE)?;
    drop(input);
    if matches!(hello, Hello::Seed) {
        return Ok(None);
    }
    let Reply::Projects(rows) = Command::Projects.request(connect()?, build)? else {
        return Err(UNAVAILABLE.into());
    };
    Ok(Some(
        rows.into_iter().map(|row| row.workspace_root).collect(),
    ))
}

/// A cold host asks for a single saved space. A busy startup claim means
/// another process may be opening a window, so the CLI can try again.
pub fn acquire(
    stream: UnixStream,
    build: &str,
    project_id: &str,
    access: Access,
    token_digest: [u8; 32],
    saved: impl FnOnce() -> Result<Option<Space>, String>,
) -> Result<Option<Controller>, String> {
    acquire_on(
        stream,
        build,
        project_id,
        access,
        token_digest,
        &Publication::Direct(Endpoint::Local),
        saved,
    )
}

pub fn acquire_on(
    stream: UnixStream,
    build: &str,
    project_id: &str,
    access: Access,
    token_digest: [u8; 32],
    route: &Publication,
    saved: impl FnOnce() -> Result<Option<Space>, String>,
) -> Result<Option<Controller>, String> {
    acquire_configured(
        stream,
        build,
        Options {
            project_id: project_id.into(),
            access,
            token_digest,
        },
        route,
        None,
        saved,
    )
}

pub fn acquire_configured(
    stream: UnixStream,
    build: &str,
    options: Options,
    route: &Publication,
    web_dist: Option<&Path>,
    saved: impl FnOnce() -> Result<Option<Space>, String>,
) -> Result<Option<Controller>, String> {
    let (endpoint, forwarding) = match route {
        Publication::Direct(endpoint) => (endpoint.clone(), None),
        Publication::PrivateNetwork { https } => {
            let service = Tailscale::find().map_err(network_error)?;
            let origin = service.private_origin(*https).map_err(network_error)?;
            (
                Endpoint::Proxy {
                    origin: origin.clone(),
                    port: 0,
                },
                Some((service, *https, origin)),
            )
        }
    };
    let mut input = request_service(stream, build.into()).map_err(|_| UNAVAILABLE)?;
    let seed = match read::<Hello>(&mut input, STARTUP).map_err(|_| UNAVAILABLE)? {
        Hello::Ready => None,
        Hello::Seed => match saved()? {
            Some(space) => Some(space),
            None => return Ok(None),
        },
    };
    let request = Request {
        project_id: options.project_id,
        access: options.access,
        token_digest: options.token_digest,
        seed,
        endpoint,
        web_dist: web_dist.map(Path::to_owned),
        tailscale: forwarding.is_some(),
    };
    write(input.get_ref(), &Control::Start(Box::new(request))).map_err(|_| UNAVAILABLE)?;
    let (port, origin, environment_id) =
        read::<Reply>(&mut input, STARTUP).map_err(|_| UNAVAILABLE)??;
    let forward = if let Some((service, https, expected)) = forwarding {
        let lease = service
            .forward_private(https, port)
            .map_err(network_error)?;
        if lease.origin() != expected || !lease.is_alive() {
            return Err("Tailscale’s address changed while connecting.".into());
        }
        write(input.get_ref(), &ShareRoute::Tailscale).map_err(|_| UNAVAILABLE)?;
        read::<()>(&mut input, HANDSHAKE).map_err(|_| UNAVAILABLE)?;
        Some(lease)
    } else {
        None
    };
    input
        .get_ref()
        .set_read_timeout(None)
        .map_err(|_| UNAVAILABLE)?;
    Ok(Some(Controller {
        port,
        input,
        origin,
        environment_id,
        forward,
    }))
}

/// Inspect the current share without starting a host or extending its lease.
pub fn mcp_url(data: &Path) -> Result<String, String> {
    connection::lookup::<Link>(data, Control::Address)?
}

type Peer = Arc<UnixStream>;

/// The controller chooses where browser links go for the lifetime of this share.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WebClient {
    External,
    SameOrigin,
}

pub(super) enum Event {
    Address(mpsc::Sender<Link>),
    Status(mpsc::Sender<Option<ShareStatus>>),
    RefreshName(mpsc::Sender<()>),
    Pair(PairRequest, mpsc::Sender<Result<PairLink, String>>),
    Auth(AuthRequest, mpsc::Sender<Result<AuthResult, String>>),
    Reserve(Peer, WebClient, mpsc::Sender<Result<(), &'static str>>),
    Start(Peer, Options, Box<Prepared>, ShareRoute),
    Published(Peer),
    Issue(Peer, Pairing, mpsc::Sender<Link>),
    Release(Peer),
}

struct Lease {
    peer: Peer,
    web: WebClient,
    listener: Option<Listener>,
    access: Access,
    route: Option<ShareRoute>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(listener) = self.listener.as_mut() {
            listener.close();
        }
        let _ = self.peer.shutdown(Shutdown::Both);
    }
}

/// The host's wait loop owns the reservation, listener and all transitions.
#[derive(Default)]
pub(super) struct Service(Option<Lease>);

impl Service {
    fn running(&self, draining: bool) -> Option<(&Listener, ShareStatus, WebClient)> {
        let lease = self.0.as_ref().filter(|_| !draining)?;
        let listener = lease.listener.as_ref().filter(|s| !s.is_closed())?;
        Some((
            listener,
            ShareStatus {
                origin: listener.origin().into(),
                access: lease.access,
                route: lease.route?,
            },
            lease.web,
        ))
    }

    pub(super) fn operating(&self) -> bool {
        self.running(false)
            .is_some_and(|(_, share, _)| share.access.operate)
    }

    pub(super) fn close(&mut self) {
        self.0 = None;
    }

    pub(super) fn active(&mut self) -> bool {
        if self
            .0
            .as_ref()
            .and_then(|lease| lease.listener.as_ref())
            .is_some_and(Listener::is_closed)
        {
            self.close();
        }
        self.0.is_some()
    }

    pub(super) fn handle(&mut self, engine: &Engine, event: Event, draining: bool) {
        match event {
            Event::Address(answer) => {
                let url = self
                    .running(draining)
                    .map(|(_, status, _)| format!("{}/mcp", status.origin))
                    .ok_or_else(|| "Start sharing a project in Globe ADE first.".into());
                let _ = answer.send(url);
            }
            Event::Status(answer) => {
                let status = self.running(draining).map(|(_, status, _)| status);
                let _ = answer.send(status);
            }
            Event::RefreshName(answer) => {
                if let Some(listener) = self.0.as_ref().and_then(|lease| lease.listener.as_ref()) {
                    listener.set_environment_name(environment::active(engine));
                }
                let _ = answer.send(());
            }
            Event::Pair(request, answer) => {
                let result = request.issue(self.running(draining));
                let _ = answer.send(result);
            }
            Event::Auth(request, answer) => {
                let _ = answer.send(request.apply(self.running(draining)));
            }
            Event::Reserve(peer, web, answer) => {
                let permit = if draining {
                    Err("The local host is shutting down.")
                } else if self.active() {
                    Err("This host is already serving a project.")
                } else {
                    self.0 = Some(Lease {
                        peer,
                        web,
                        listener: None,
                        access: Access::default(),
                        route: None,
                    });
                    Ok(())
                };
                let _ = answer.send(permit);
            }
            Event::Start(peer, options, endpoint, route) => {
                let Some(lease) = self.0.as_mut().filter(|l| Arc::ptr_eq(&l.peer, &peer)) else {
                    return;
                };
                let reply: Reply = if !engine.service_ready(&options.project_id) {
                    Err(INCOMPLETE.into())
                } else {
                    lease.access = options.access;
                    let project = options.project_id.clone();
                    // Tailscale can verify its forwarding rule only after the listener binds.
                    lease.route = (route != ShareRoute::Tailscale).then_some(route);
                    Listener::start_on(engine.clone(), options, *endpoint)
                        .map(|listener| {
                            if lease.access.operate {
                                engine.enable_workflow_hooks(&project);
                            }
                            listener.set_environment_name(environment::active(engine));
                            let address = (
                                listener.port(),
                                listener.origin().to_owned(),
                                listener.environment_id().map(str::to_owned),
                            );
                            lease.listener = Some(listener);
                            address
                        })
                        .map_err(|_| "Could not start the local listener.".into())
                };
                if write(&peer, &reply).is_err() || reply.is_err() {
                    self.close();
                }
            }
            Event::Published(peer) => {
                if let Some(lease) = self.0.as_mut().filter(|l| Arc::ptr_eq(&l.peer, &peer))
                    && lease.route.is_none()
                    && lease
                        .listener
                        .as_ref()
                        .is_some_and(|listener| !listener.is_closed())
                    && !draining
                {
                    lease.route = Some(ShareRoute::Tailscale);
                    if write(&peer, &()).is_err() {
                        self.close();
                    }
                }
            }
            Event::Issue(peer, kind, answer) => {
                if self.0.as_ref().is_some_and(|l| Arc::ptr_eq(&l.peer, &peer))
                    && let Some((listener, share, web)) = self.running(draining)
                {
                    let _ = answer.send(kind.issue(listener, share.access, web));
                }
            }
            Event::Release(peer) => {
                if self
                    .0
                    .as_ref()
                    .is_some_and(|lease| Arc::ptr_eq(&lease.peer, &peer))
                {
                    self.close();
                }
            }
        }
    }
}

fn prepare(
    engine: &Engine,
    peer: &UnixStream,
    hello: Hello,
    request: Request,
) -> Result<(Options, Prepared, ShareRoute), String> {
    let Request {
        project_id,
        access,
        token_digest,
        seed,
        endpoint,
        web_dist,
        tailscale,
    } = request;
    let route = match &endpoint {
        Endpoint::Local => ShareRoute::Loopback,
        Endpoint::Proxy { .. } if tailscale => ShareRoute::Tailscale,
        _ => ShareRoute::Https,
    };
    if web_dist.is_some() && access.edit_issues {
        return Err("A custom frontend can’t edit issues. Turn off issue editing first.".into());
    }
    let mut endpoint = endpoint.prepare()?;
    if let Some(directory) = web_dist {
        endpoint = endpoint.with_web_dist(&directory)?;
    }
    match (hello, seed) {
        (Hello::Seed, Some(space)) => {
            let space = select(&[space], &project_id)?;
            engine.seed_service(space, peer)?;
        }
        (Hello::Ready, None) => {
            select(&engine.spaces(), &project_id)?;
        }
        _ => return Err(UNAVAILABLE.into()),
    }
    Ok((
        Options {
            project_id,
            access,
            token_digest,
        },
        endpoint,
        route,
    ))
}

/// The connection worker owns all waiting for the controller or the archive.
pub(super) fn serve(
    engine: &Engine,
    mut input: BufReader<UnixStream>,
    send: impl Fn(Event) -> bool,
) {
    let Ok(stream) = input.get_ref().try_clone() else {
        return;
    };
    let peer = Arc::new(stream);
    // A second controller may reach a cold host before the one holding
    // window.lock. Only a complete request can reserve or retire that host.
    let hello = if engine.needs_spaces() {
        Hello::Seed
    } else {
        Hello::Ready
    };
    if peer.set_write_timeout(Some(HANDSHAKE)).is_err() || write(&peer, &hello).is_err() {
        return;
    }
    let Ok(control) = read::<Control>(&mut input, HANDSHAKE) else {
        return;
    };
    if !input.buffer().is_empty() || peer.set_read_timeout(None).is_err() {
        return;
    }
    let request = match control {
        Control::Start(request) => request,
        Control::Address => return connection::answer(&peer, send, Event::Address),
        Control::Status => return connection::answer(&peer, send, Event::Status),
        Control::RefreshName => return connection::answer(&peer, send, Event::RefreshName),
        Control::Pair(request) => {
            return connection::answer(&peer, send, |tx| Event::Pair(request, tx));
        }
        Control::Auth(request) => {
            return connection::answer(&peer, send, |tx| Event::Auth(request, tx));
        }
    };
    let (answer, wait) = mpsc::channel();
    let web = if request.web_dist.is_some() {
        WebClient::SameOrigin
    } else {
        WebClient::External
    };
    if !send(Event::Reserve(peer.clone(), web, answer)) {
        return;
    }
    if let Ok(permit) = wait.recv_timeout(HANDSHAKE) {
        match permit
            .map_err(str::to_owned)
            .and_then(|_| prepare(engine, &peer, hello, *request))
        {
            Ok((options, endpoint, route)) => {
                if send(Event::Start(
                    peer.clone(),
                    options,
                    Box::new(endpoint),
                    route,
                )) {
                    if route == ShareRoute::Tailscale
                        && (!matches!(read(&mut input, STARTUP), Ok(ShareRoute::Tailscale))
                            || !send(Event::Published(peer.clone())))
                    {
                        send(Event::Release(peer));
                        return;
                    }
                    while let Ok(kind) = next(&mut input) {
                        let (tx, rx) = mpsc::channel();
                        if !send(Event::Issue(peer.clone(), kind, tx)) {
                            break;
                        }
                        let Ok(link) = rx.recv_timeout(HANDSHAKE) else {
                            break;
                        };
                        if write(&peer, &link).is_err() {
                            break;
                        }
                    }
                }
            }
            Err(error) => {
                let _ = write(&peer, &Reply::Err(error));
            }
        }
    }
    send(Event::Release(peer));
}
