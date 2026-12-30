//! Direct routes in packages/contracts/src/environmentHttp.ts and apps/server/src/auth/EnvironmentAuth.ts.
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use async_channel::Receiver;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned, pki_types::ServerName};
use serde::{Deserialize, de::DeserializeOwned};
use tungstenite::{
    WebSocket,
    client::client_with_config,
    handshake::HandshakeError,
    http::{HeaderValue, Uri},
    protocol::WebSocketConfig,
    stream::MaybeTlsStream,
};
use ureq::{
    Agent,
    tls::{Certificate, TlsConfig},
    unversioned::{
        resolver::{ResolvedSocketAddrs, Resolver},
        transport::{ConnectionDetails, Connector, NextTimeout, TcpConnector},
    },
};

use crate::{Command, Error};

const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
const SOCKET_POLL: Duration = Duration::from_millis(60);
const MAX_FRAME: usize = 64 * 1024 * 1024;

/// Canonical address suitable for a saved route. This accepts the same input
/// as a direct connection, including /ws but never a pairing link.
pub fn direct_origin(address: &str) -> Result<String, Error> {
    let endpoint = Endpoint::parse(address)?;
    let scheme = if endpoint.secure { "https" } else { "http" };
    Ok(format!(
        "{scheme}://{}",
        endpoint.authority.to_ascii_lowercase()
    ))
}

#[derive(Clone)]
pub(super) struct Endpoint {
    secure: bool,
    host: String,
    port: u16,
    authority: String,
    forward: Option<SshForward>,
}

/// A loopback-only route installed by the desktop's private SSH master.
/// The owner sets `revoked` before releasing the local listener.
#[derive(Clone, Debug)]
pub struct SshForward {
    pub local_port: u16,
    pub remote_port: u16,
    pub revoked: Arc<AtomicBool>,
}

impl SshForward {
    fn revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }
}

// Keep the original authority for every HTTP request, including history reads.
// Only the socket destination changes. Never resolve a revoked route normally.
impl Resolver for SshForward {
    fn resolve(
        &self,
        uri: &Uri,
        _: &ureq::config::Config,
        _: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if self.revoked()
            || uri.scheme_str() != Some("http")
            || uri.host() != Some("127.0.0.1")
            || uri.port_u16() != Some(self.remote_port)
        {
            return Err(ureq::Error::HostNotFound);
        }
        let mut addresses = self.empty();
        addresses.push(SocketAddr::from((Ipv4Addr::LOCALHOST, self.local_port)));
        Ok(addresses)
    }
}

impl Connector for SshForward {
    type Out = <TcpConnector as Connector>::Out;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let transport = TcpConnector::default().connect(details, chained)?;
        // The master may have released the port between resolution and connect.
        if self.revoked() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(transport)
    }
}

pub(super) enum Credential {
    Pairing(String),
    Bearer(HeaderValue),
}

impl Credential {
    pub fn bearer(token: &str) -> Result<Self, Error> {
        authorization(token).map(Self::Bearer)
    }

    pub fn pairing(endpoint: &Endpoint, input: &str) -> Result<Self, Error> {
        let code = if let Some((origin, token)) = input.split_once("/pair#token=") {
            let origin = Endpoint::parse(origin)?;
            if endpoint.forward.is_some()
                || origin.secure != endpoint.secure
                || origin.authority != endpoint.authority
                || token.contains(['&', '#', '?'])
            {
                return Err(Error::Authentication);
            }
            token
        } else {
            input
        };
        if code.is_empty() || code.contains("://") || !code.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Authentication);
        }
        Ok(Self::Pairing(code.to_owned()))
    }
}

fn authorization(token: &str) -> Result<HeaderValue, Error> {
    if token.is_empty() || token.contains("://") || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Error::Authentication);
    }
    let mut header =
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| Error::Authentication)?;
    header.set_sensitive(true);
    Ok(header)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Descriptor {
    pub environment_id: String,
    pub label: String,
    #[serde(default)]
    pub server_version: String,
    pub orchestration_protocol_version: Option<u32>,
    #[serde(default)]
    pub capabilities: Capabilities,
}

impl Descriptor {
    // Earlier servers can ignore ifRevisions and unconditionally replace a file.
    pub(super) fn supports_file_saves(&self) -> bool {
        semver::Version::parse(&self.server_version).is_ok_and(|version| {
            version.pre.is_empty() && version >= semver::Version::new(0, 1, 18)
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Capabilities {
    #[serde(default)]
    pub vcs_branch_status: bool,
    #[serde(default)]
    pub thread_visited_tracking: bool,
    #[serde(default)]
    pub attachment_uploads: bool,
    #[serde(default)]
    pub question_attachments: bool,
    #[serde(default)]
    pub inline_message_context: bool,
    #[serde(default)]
    pub thread_pinning: bool,
    #[serde(default)]
    pub thread_groups: bool,
    #[serde(default)]
    pub thread_settlement: bool,
    #[serde(default)]
    pub thread_snooze: bool,
}

#[derive(Deserialize)]
struct AccessToken {
    access_token: String,
    token_type: String,
}

#[derive(Deserialize)]
struct Grants {
    authenticated: bool,
    permissions: Option<Vec<String>>,
    #[serde(default)]
    scopes: Vec<String>,
}

pub(super) struct Session {
    pub socket: WebSocket<Upgrade>,
    pub history: HistoryClient,
    pub environment_id: String,
    pub can_operate: bool,
    pub can_read_files: bool,
    pub can_read_issues: bool,
    pub can_edit_issues: bool,
    pub can_write_files: bool,
    pub can_read_git: bool,
    pub can_write_git: bool,
    pub can_upload_images: bool,
    pub can_upload_files: bool,
    pub can_upload_answers: bool,
    pub can_use_terminal: bool,
    pub can_remember: bool,
    pub threads: crate::ThreadFeatures,
}

#[derive(Clone)]
pub(super) struct HistoryClient {
    agent: Agent,
    origin: String,
    environment_id: String,
    bearer: HeaderValue,
}

impl HistoryClient {
    pub(super) fn read(
        &self,
        thread: &str,
        cursor: &str,
        cancelled: impl Fn() -> bool,
    ) -> Result<crate::history::Page, Error> {
        if thread.is_empty()
            || thread.len() > 1024
            || matches!(thread, "." | "..")
            || thread.contains(['/', '\\'])
            || thread.chars().any(char::is_control)
        {
            return Err(Error::Protocol);
        }
        let descriptor: Descriptor = response(
            self.agent
                .get(format!("{}/.well-known/t3/environment", self.origin))
                .call(),
        )?;
        if descriptor.environment_id != self.environment_id {
            return Err(Error::EnvironmentChanged);
        }
        if descriptor.orchestration_protocol_version != Some(2) {
            return Err(Error::Incompatible);
        }
        if cancelled() {
            return Err(Error::Closed);
        }
        let mut segment = String::new();
        for byte in thread.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                segment.push(char::from(byte));
            } else {
                use std::fmt::Write as _;
                write!(&mut segment, "%{byte:02X}").map_err(|_| Error::Protocol)?;
            }
        }
        let mut reply = self
            .agent
            .get(format!(
                "{}/api/orchestration/threads/{segment}/history",
                self.origin
            ))
            .query("cursor", cursor)
            .header("authorization", self.bearer.clone())
            .header("x-t3-orchestration-protocol", "2")
            .call()
            .map_err(|_| Error::Unavailable)?;
        match reply.status().as_u16() {
            200 => reply
                .body_mut()
                .with_config()
                .limit(MAX_FRAME as u64)
                .read_json()
                .map_err(|_| Error::Protocol),
            400 | 404 => Err(Error::StaleSelection),
            status => Err(http_error(status)),
        }
    }
}

impl Endpoint {
    pub fn parse(endpoint: &str) -> Result<Self, Error> {
        if endpoint.contains(['@', '#', '?', '%', '\\']) {
            return Err(Error::InvalidEndpoint);
        }
        let uri: Uri = endpoint.parse().map_err(|_| Error::InvalidEndpoint)?;
        let secure = match uri.scheme_str() {
            Some("https" | "wss") => true,
            Some("http" | "ws") => false,
            _ => return Err(Error::InvalidEndpoint),
        };
        let authority = uri.authority().ok_or(Error::InvalidEndpoint)?;
        let host = authority.host();
        let port = authority
            .port_u16()
            .unwrap_or(if secure { 443 } else { 80 });
        if host.is_empty()
            || port == 0
            || !matches!(uri.path(), "/" | "/ws")
            || !(authority.as_str() == host || authority.as_str() == format!("{host}:{port}"))
        {
            return Err(Error::InvalidEndpoint);
        }
        let host = host.trim_start_matches('[').trim_end_matches(']');
        // Never ask DNS or a proxy where to send a plaintext credential.
        let host = if !secure && host.eq_ignore_ascii_case("localhost") {
            "127.0.0.1"
        } else {
            host
        };
        if !secure && !host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
            return Err(Error::InsecureEndpoint);
        }
        let authority = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        Ok(Self {
            secure,
            host: host.to_owned(),
            port,
            authority,
            forward: None,
        })
    }

    pub(super) fn ssh(forward: SshForward) -> Result<Self, Error> {
        if forward.local_port == 0 || forward.remote_port == 0 {
            return Err(Error::InvalidEndpoint);
        }
        let mut endpoint = Self::parse(&format!("http://127.0.0.1:{}", forward.remote_port))?;
        endpoint.forward = Some(forward);
        Ok(endpoint)
    }

    pub(super) fn revoked(&self) -> bool {
        self.forward.as_ref().is_some_and(SshForward::revoked)
    }

    pub(super) fn direct(&self) -> bool {
        self.forward.is_none()
    }

    pub fn open(
        &self,
        credential: &mut Credential,
        expected: &mut Option<String>,
        commands: &Receiver<Command>,
    ) -> Result<Session, Error> {
        let (agent, tls) = transports(self.secure, self.forward.as_ref())?;
        let scheme = if self.secure { "https" } else { "http" };
        let origin = format!("{scheme}://{}", self.authority);
        let descriptor: Descriptor = response(
            agent
                .get(format!("{origin}/.well-known/t3/environment"))
                .call(),
        )?;
        if descriptor.environment_id.trim().is_empty() {
            return Err(Error::Protocol);
        }
        if expected
            .as_ref()
            .is_some_and(|id| id != &descriptor.environment_id)
        {
            return Err(Error::EnvironmentChanged);
        }
        *expected = Some(descriptor.environment_id.clone());
        if descriptor.orchestration_protocol_version != Some(2) {
            return Err(Error::Incompatible);
        }
        if commands.is_closed() {
            return Err(Error::Closed);
        }
        let bearer = match credential {
            Credential::Bearer(bearer) => bearer.clone(),
            Credential::Pairing(code) => {
                let issued: AccessToken =
                    response(agent.post(format!("{origin}/oauth/token")).send_form([
                        (
                            "grant_type",
                            "urn:ietf:params:oauth:grant-type:token-exchange",
                        ),
                        ("subject_token", code.as_str()),
                        (
                            "subject_token_type",
                            "urn:t3:params:oauth:token-type:environment-bootstrap",
                        ),
                        (
                            "requested_token_type",
                            "urn:ietf:params:oauth:token-type:access_token",
                        ),
                        ("client_label", "T3 Code Native"),
                        ("client_device_type", "desktop"),
                    ]))?;
                if issued.token_type != "Bearer" {
                    return Err(Error::Authentication);
                }
                let bearer = authorization(&issued.access_token)?;
                *credential = Credential::Bearer(bearer.clone());
                bearer
            }
        };
        if commands.is_closed() {
            return Err(Error::Closed);
        }
        let reply = agent
            .get(format!("{origin}/api/auth/session"))
            .header("authorization", bearer.clone())
            .call();
        let supports = |name: &str| {
            reply
                .as_ref()
                .ok()
                .and_then(|response| response.headers().get("x-orbit-features"))
                .and_then(|value| value.to_str().ok())
                .is_some_and(|list| list.split(',').any(|feature| feature.trim() == name))
        };
        let question_uploads = supports("question-uploads-v1");
        let file_uploads = supports("message-files-v1");
        let thread_copy = supports("thread-copy-v1");
        let topic_snooze = supports("topic-snooze-v1");
        let can_read_issues = supports("project-issues-v1");
        let can_edit_issues = can_read_issues && supports("project-issue-edits-v1");
        let grants: Grants = response(reply)?;
        if !grants.authenticated {
            return Err(Error::Authentication);
        }
        let permissions = grants.permissions.unwrap_or(grants.scopes);
        let has = |permission| permissions.iter().any(|p| p == permission);
        if !has("orchestration:read") {
            return Err(Error::PermissionDenied);
        }
        if commands.is_closed() {
            return Err(Error::Closed);
        }
        let can_read_files = has("filesystem:read");
        let can_write_git = has("source-control:write");
        let can_write_files =
            can_read_files && has("filesystem:write") && descriptor.supports_file_saves();
        Ok(Session {
            history: HistoryClient {
                agent,
                origin,
                environment_id: descriptor.environment_id.clone(),
                bearer: bearer.clone(),
            },
            socket: self.upgrade(bearer, tls)?,
            environment_id: descriptor.environment_id,
            can_operate: has("orchestration:operate"),
            can_read_files,
            can_read_issues,
            can_edit_issues,
            can_write_files,
            // Public capabilities describe the listener. The authenticated
            // config can narrow these per-session grants before reads begin.
            can_read_git: can_read_files || can_write_git,
            can_write_git,
            can_upload_images: false,
            can_upload_files: has("orchestration:operate") && file_uploads,
            can_upload_answers: has("orchestration:operate") && question_uploads,
            can_use_terminal: has("terminal:operate") && has("terminal:read"),
            can_remember: has("settings:write"),
            threads: crate::ThreadFeatures {
                portable_copy: has("orchestration:operate") && thread_copy,
                topic_snooze: has("orchestration:operate") && topic_snooze,
                ..Default::default()
            },
        })
    }

    fn upgrade(
        &self,
        bearer: HeaderValue,
        tls: Option<ClientConfig>,
    ) -> Result<WebSocket<Upgrade>, Error> {
        let deadline = Instant::now() + OPEN_TIMEOUT;
        let dial_port = self.forward.as_ref().map_or(self.port, |f| f.local_port);
        let stream = (self.host.as_str(), dial_port)
            .to_socket_addrs()
            .map_err(|_| Error::Unavailable)?
            .find_map(|addr| {
                TcpStream::connect_timeout(
                    &addr,
                    deadline.saturating_duration_since(Instant::now()),
                )
                .ok()
            })
            .ok_or(Error::Unavailable)?;
        if self.revoked() {
            return Err(Error::Closed);
        }
        stream.set_nodelay(true).map_err(|_| Error::Unavailable)?;
        stream
            .set_read_timeout(Some(OPEN_TIMEOUT))
            .map_err(|_| Error::Unavailable)?;
        stream
            .set_write_timeout(Some(OPEN_TIMEOUT))
            .map_err(|_| Error::Unavailable)?;
        let timeout = stream.try_clone().map_err(|_| Error::Unavailable)?;
        let (scheme, transport) = if let Some(config) = tls {
            let name =
                ServerName::try_from(self.host.clone()).map_err(|_| Error::InvalidEndpoint)?;
            let client =
                ClientConnection::new(Arc::new(config), name).map_err(|_| Error::Unavailable)?;
            (
                "wss",
                MaybeTlsStream::Rustls(StreamOwned::new(client, stream)),
            )
        } else {
            ("ws", MaybeTlsStream::Plain(stream))
        };
        let uri = format!("{scheme}://{}/ws?orchestrationProtocol=2", self.authority);
        let upgrade = Upgrade {
            transport,
            bearer: Some(bearer),
        };
        let config = WebSocketConfig::default()
            .max_frame_size(Some(MAX_FRAME))
            .max_message_size(Some(MAX_FRAME));
        // client_with_config operates on this single stream and never follows redirects.
        let (socket, _) = client_with_config(uri, upgrade, Some(config)).map_err(|e| match e {
            HandshakeError::Failure(tungstenite::Error::Http(response)) => {
                http_error(response.status().as_u16())
            }
            _ => Error::Unavailable,
        })?;
        timeout
            .set_read_timeout(Some(SOCKET_POLL))
            .map_err(|_| Error::Unavailable)?;
        Ok(socket)
    }
}

fn transports(
    secure: bool,
    forward: Option<&SshForward>,
) -> Result<(Agent, Option<ClientConfig>), Error> {
    let mut agent = Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(OPEN_TIMEOUT));
    if let Some(forward) = forward {
        return Ok((
            Agent::with_parts(agent.build(), forward.clone(), forward.clone()),
            None,
        ));
    }
    let socket_tls = if secure {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let certs = rustls_native_certs::load_native_certs().certs;
        let http_roots = certs
            .iter()
            .map(|cert| Certificate::from_der(cert).to_owned());
        agent = agent.tls_config(
            TlsConfig::builder()
                .unversioned_rustls_crypto_provider(provider.clone())
                .root_certs(http_roots.into())
                .build(),
        );
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(certs);
        if roots.is_empty() {
            return Err(Error::Unavailable);
        }
        Some(
            ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(|_| Error::Unavailable)?
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    } else {
        None
    };
    Ok((agent.build().into(), socket_tls))
}

fn response<T: DeserializeOwned>(
    result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<T, Error> {
    let mut response = result.map_err(|_| Error::Unavailable)?;
    if !response.status().is_success() {
        return Err(http_error(response.status().as_u16()));
    }
    response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_json()
        .map_err(|_| Error::Protocol)
}

fn http_error(status: u16) -> Error {
    match status {
        400 | 401 => Error::Authentication,
        403 => Error::PermissionDenied,
        426 => Error::Incompatible,
        _ => Error::Unavailable,
    }
}

// Tungstenite 0.30 traces its serialized upgrade, including sensitive headers.
// Insert authorization below that logger, once, on the chosen transport. Fail
// closed if a future version no longer writes the whole request in one buffer.
pub(super) struct Upgrade {
    transport: MaybeTlsStream<TcpStream>,
    bearer: Option<HeaderValue>,
}

impl Write for Upgrade {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(bearer) = self.bearer.take() {
            let request = bytes
                .strip_suffix(b"\r\n\r\n")
                .ok_or(io::ErrorKind::InvalidData)?;
            self.transport.write_all(request)?;
            self.transport.write_all(b"\r\nAuthorization: ")?;
            self.transport.write_all(bearer.as_bytes())?;
            self.transport.write_all(b"\r\n\r\n")?;
            return Ok(bytes.len());
        }
        self.transport.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.transport.flush()
    }
}

impl Read for Upgrade {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.transport.read(buffer)
    }
}
