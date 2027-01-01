//! A client for a Simlock gateway the owner runs. It lists the pool, leases a
//! device through `agent-device`, renews the lease and returns it. Nothing here
//! runs until the owner presses a button, and every call but a watched
//! screen's stream is time limited.
//!
//! The agent token stays in memory. It reaches `curl` on standard input,
//! `agent-device` in its environment and the input socket in a header, never a
//! command line.
use super::live::{Process, Stopper};
use super::service::{Frame, output, safe_id, sdk_command, shown};
use globe_core::process;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};
use tungstenite::{WebSocket, stream::MaybeTlsStream};
use uuid::Uuid;

/// The variables Simlock tells its clients to set for `agent-device`.
const URL_VARIABLE: &str = "AGENT_DEVICE_DAEMON_BASE_URL";
const TOKEN_VARIABLE: &str = "AGENT_DEVICE_DAEMON_AUTH_TOKEN";
const AGENT_PATH: &str = "/v1/agent-device";
/// The gateway queues a lease request for up to five minutes when the pool is busy.
const OPEN_SECONDS: u64 = 7 * 60;
const COMMAND_SECONDS: u64 = 2 * 60;
const REQUEST_SECONDS: u64 = 15;
const ANSWER: usize = 1 << 20;
const MOST_OFFERS: usize = 64;
const OWNER_ONLY: u32 = 0o700;

const NOT_SET: &str = "Set AGENT_DEVICE_DAEMON_BASE_URL and AGENT_DEVICE_DAEMON_AUTH_TOKEN in your shell, as Simlock describes, then restart Globe.";
const BAD_URL: &str =
    "AGENT_DEVICE_DAEMON_BASE_URL must be an HTTPS Simlock address ending in /v1/agent-device.";
const BAD_TOKEN: &str = "AGENT_DEVICE_DAEMON_AUTH_TOKEN is not a usable token.";
const UNREACHABLE: &str = "Could not reach the Simlock gateway.";
const REFUSED: &str = "The Simlock gateway refused the agent token.";
const UNREADABLE: &str = "The Simlock gateway sent an answer Globe could not read.";
pub(super) const GONE: &str = "The pool no longer offers that device. Find pool devices again.";
const INPUT_FAILED: &str = "Could not connect input to the leased device. Watching continues.";
const INPUT_OFF: &str = "The pool takes no input for this device. Watching continues.";
const NOT_HOLDER: &str =
    "The gateway lets this token watch the device but not drive it. Watching continues.";
const OPEN_INPUT: Duration = Duration::from_secs(10);
/// How often the input socket stops reading to send what is queued, which is
/// the most a touch or key waits.
const INPUT_POLL: Duration = Duration::from_millis(10);

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Gateway {
    base: String,
    token: String,
}

impl Gateway {
    pub fn parse(daemon: &str, token: &str) -> Result<Self, &'static str> {
        let url = url::Url::parse(daemon.trim().trim_end_matches('/')).map_err(|_| BAD_URL)?;
        // Plain HTTP would send the token in the clear, so only this computer may use it.
        let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if !(url.scheme() == "https" || url.scheme() == "http" && local)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(BAD_URL);
        }
        let base = url.as_str().strip_suffix(AGENT_PATH).ok_or(BAD_URL)?;
        let token = token.trim();
        if token.is_empty()
            || token.len() > 4096
            || !token
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
        {
            return Err(BAD_TOKEN);
        }
        Ok(Self {
            base: base.into(),
            token: token.into(),
        })
    }

    pub fn address(&self) -> &str {
        &self.base
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Platform {
    Ios,
    Android,
}

impl Platform {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "ios" => Some(Self::Ios),
            "android" => Some(Self::Android),
            _ => None,
        }
    }

    fn argument(self) -> &'static str {
        match self {
            Self::Ios => "ios",
            Self::Android => "android",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Ios => "iOS",
            Self::Android => "Android",
        }
    }
}

/// A kind of device the pool can lease now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Offer {
    pub platform: Platform,
    pub model: String,
    pub version: String,
    /// An enrolled phone or tablet, which keeps its data between leases.
    pub physical: bool,
}

impl Offer {
    pub fn id(&self) -> String {
        let Self {
            platform,
            model,
            version,
            physical,
        } = self;
        format!("{}:{physical}:{version}:{model}", platform.argument())
    }

    pub fn detail(&self) -> String {
        let kind = if self.physical {
            "Physical device"
        } else {
            "Virtual device"
        };
        format!("{} {} · {kind}", self.platform.name(), self.version)
    }
}

/// A value from the gateway that can be passed to `agent-device` and shown as it is.
fn plain(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && !value.starts_with('-') && shown(value) == value
}

#[derive(Deserialize)]
struct Catalog {
    platforms: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    platform: String,
    model_runtimes: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    model_classes: BTreeMap<String, String>,
    model_workers: Option<BTreeMap<String, Vec<String>>>,
    virtual_devices: Option<bool>,
}

#[derive(Default, Deserialize)]
struct Status {
    #[serde(default)]
    devices: Vec<Phone>,
    #[serde(default)]
    workers: Vec<Worker>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Phone {
    spec: Spec,
    state: String,
    physical: bool,
    class: Option<String>,
    worker_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    platform: String,
    model: String,
    os_version: String,
}

#[derive(Deserialize)]
struct Worker {
    id: String,
    connection: String,
    drained: bool,
}

fn handheld(class: Option<&str>) -> bool {
    matches!(class, None | Some("phone" | "tablet"))
}

fn virtual_offers(catalog: Catalog) -> Vec<Offer> {
    let mut offers = Vec::new();
    for entry in catalog.platforms {
        let Some(platform) = Platform::parse(&entry.platform) else {
            continue;
        };
        if entry.virtual_devices == Some(false) {
            continue;
        }
        for (model, runtimes) in entry.model_runtimes {
            let staffed = entry
                .model_workers
                .as_ref()
                .and_then(|workers| workers.get(&model))
                .is_none_or(|workers| !workers.is_empty());
            let Some(version) = runtimes.last().filter(|v| plain(v)) else {
                continue;
            };
            if staffed
                && plain(&model)
                && handheld(entry.model_classes.get(&model).map(String::as_str))
            {
                offers.push(Offer {
                    platform,
                    version: version.clone(),
                    model,
                    physical: false,
                });
            }
        }
    }
    offers
}

fn phone_offers(status: Status) -> Vec<Offer> {
    let usable: HashSet<_> = status
        .workers
        .into_iter()
        .filter(|w| w.connection == "connected" && !w.drained)
        .map(|w| w.id)
        .collect();
    let mut offers: Vec<Offer> = Vec::new();
    for phone in status.devices {
        let Some(platform) = Platform::parse(&phone.spec.platform) else {
            continue;
        };
        if !phone.physical
            || !handheld(phone.class.as_deref())
            || !matches!(phone.state.as_str(), "ready" | "leased" | "reclaiming")
            || phone.worker_id.is_some_and(|id| !usable.contains(&id))
            || !plain(&phone.spec.model)
            || !plain(&phone.spec.os_version)
        {
            continue;
        }
        let offer = Offer {
            platform,
            model: phone.spec.model,
            version: phone.spec.os_version,
            physical: true,
        };
        if !offers.contains(&offer) {
            offers.push(offer);
        }
    }
    offers
}

#[derive(Default)]
pub(super) struct Listing {
    pub offers: Vec<Offer>,
    pub partial: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Renewal {
    Kept,
    /// The gateway no longer knows the lease.
    Ended,
}

#[derive(Clone)]
pub(super) struct Client {
    curl: PathBuf,
    agent: PathBuf,
    /// Decodes an H.264 screen. Without it a watch shows screenshots.
    ffmpeg: Option<PathBuf>,
    pub gateway: Gateway,
}

impl Client {
    /// Reads the shell's variables and finds the tools. Run off the UI thread.
    #[cfg(not(test))]
    pub fn locate(projects: &[PathBuf]) -> Result<Self, &'static str> {
        use globe_core::login_shell;
        login_shell::wait();
        let variables = login_shell::variables();
        let value = |name: &str| {
            variables
                .as_ref()
                .and_then(|all| all.iter().find(|(key, _)| key == name))
                .map(|(_, value)| value.clone())
                .or_else(|| std::env::var_os(name))
                .and_then(|value| value.into_string().ok())
                .filter(|value| !value.is_empty())
        };
        let (Some(url), Some(token)) = (value(URL_VARIABLE), value(TOKEN_VARIABLE)) else {
            return Err(NOT_SET);
        };
        let gateway = Gateway::parse(&url, &token)?;
        let outside = |path: &PathBuf| {
            path.canonicalize()
                .is_ok_and(|real| !projects.iter().any(|root| real.starts_with(root)))
        };
        let agent = login_shell::find("agent-device")
            .filter(outside)
            .ok_or("Install agent-device to lease pool devices.")?;
        Ok(Self {
            curl: PathBuf::from("/usr/bin/curl"),
            agent,
            ffmpeg: login_shell::find("ffmpeg").filter(outside),
            gateway,
        })
    }

    /// Tests never read the shell or find a real tool.
    #[cfg(test)]
    pub fn locate(_projects: &[PathBuf]) -> Result<Self, &'static str> {
        Err(NOT_SET)
    }

    #[cfg(test)]
    pub fn scripted(
        curl: PathBuf,
        agent: PathBuf,
        ffmpeg: Option<PathBuf>,
        gateway: Gateway,
    ) -> Self {
        Self {
            curl,
            agent,
            ffmpeg,
            gateway,
        }
    }

    /// One request, without redirects or `.curlrc`. Returns the status and body.
    fn request(
        &self,
        method: &str,
        route: &str,
        seconds: u64,
        cancel: &AtomicBool,
    ) -> Result<(u16, Vec<u8>), &'static str> {
        let (input, mut config) = std::io::pipe().map_err(|_| UNREACHABLE)?;
        // Far smaller than a pipe's buffer, so this does not wait for curl.
        writeln!(
            config,
            "header = \"Authorization: Bearer {}\"",
            self.gateway.token
        )
        .map_err(|_| UNREACHABLE)?;
        drop(config);
        let mut command = sdk_command(&self.curl);
        command
            .args(["-q", "--silent", "--proto", "=http,https", "--max-time"])
            .arg(seconds.to_string())
            .args(["--request", method, "--write-out", "\n%{http_code}"])
            .args(["--config", "-", "--url"])
            .arg(format!("{}{route}", self.gateway.base))
            .stdin(input);
        let mut body = output(&mut command, cancel, seconds + 2, ANSWER).ok_or(UNREACHABLE)?;
        let split = body.iter().rposition(|b| *b == b'\n').ok_or(UNREADABLE)?;
        let status = std::str::from_utf8(&body[split + 1..])
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or(UNREADABLE)?;
        body.truncate(split);
        Ok((status, body))
    }

    fn get<T: serde::de::DeserializeOwned>(
        &self,
        route: &str,
        cancel: &AtomicBool,
    ) -> Result<T, &'static str> {
        match self.request("GET", route, REQUEST_SECONDS, cancel)? {
            (200, body) => serde_json::from_slice(&body).map_err(|_| UNREADABLE),
            (401 | 403, _) => Err(REFUSED),
            _ => Err(UNREADABLE),
        }
    }

    pub fn list(&self, cancel: &AtomicBool) -> Result<Listing, &'static str> {
        let mut listing = Listing {
            offers: virtual_offers(self.get("/v1/catalog", cancel)?),
            partial: None,
        };
        match self.get("/v1/status", cancel) {
            Ok(status) => listing.offers.extend(phone_offers(status)),
            Err(_) => listing.partial = Some("The pool's phones could not be listed."),
        }
        listing.offers.truncate(MOST_OFFERS);
        Ok(listing)
    }

    fn agent(&self, state: &Path, session: &LeaseKey) -> Command {
        let mut command = sdk_command(&self.agent);
        command
            .env(URL_VARIABLE, format!("{}{AGENT_PATH}", self.gateway.base))
            .env(TOKEN_VARIABLE, &self.gateway.token)
            .env("AGENT_DEVICE_STATE_DIR", state)
            .env("AGENT_DEVICE_SESSION", &session.0)
            .env("AGENT_DEVICE_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1");
        command
    }

    /// Leases one device of the offered kind, after checking that the pool still
    /// offers exactly that. A failed or cancelled open closes its own session.
    pub fn lease(&self, offer: &Offer, cancel: &AtomicBool) -> Result<Lease, &'static str> {
        use std::os::unix::fs::PermissionsExt;
        if !self.list(cancel)?.offers.contains(offer) {
            return Err(GONE);
        }
        let state = tempfile::Builder::new()
            .prefix("globe-simlock-")
            .permissions(std::fs::Permissions::from_mode(OWNER_ONLY))
            .tempdir()
            .map_err(|_| "Could not make a private folder for the lease.")?;
        let mut lease = Lease {
            offer: offer.clone(),
            key: LeaseKey(format!("globe-{}", Uuid::new_v4().simple())),
            id: String::new(),
            state,
            client: self.clone(),
        };
        match lease.open(cancel) {
            Ok(id) => {
                lease.id = id;
                Ok(lease)
            }
            Err(why) => {
                // Cancelling the open must not cancel its cleanup.
                let _ = lease.close();
                Err(why)
            }
        }
    }
}

/// Globe's name for one lease: the `agent-device` session it made for it. Each
/// lease gets a fresh one, so a name never comes to mean another lease.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct LeaseKey(String);

impl crate::press::Subject for LeaseKey {}

/// A device this Globe leased. It ends the lease with what opened it, even if
/// the shell's variables have changed since.
pub(super) struct Lease {
    pub offer: Offer,
    pub key: LeaseKey,
    id: String,
    state: tempfile::TempDir,
    client: Client,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    lease_id: String,
}

impl Lease {
    fn run(&self, args: &[&str], seconds: u64, cancel: &AtomicBool) -> Option<Vec<u8>> {
        let mut command = self.client.agent(self.state.path(), &self.key);
        command
            .args(args)
            .args(["--session", &self.key.0, "--json"]);
        output(&mut command, cancel, seconds, ANSWER)
    }

    fn open(&self, cancel: &AtomicBool) -> Result<String, &'static str> {
        const FAILED: &str = "agent-device could not open a pool device. Check that the pool has one free and try again.";
        let daemon = format!("{}{AGENT_PATH}", self.client.gateway.base);
        self.run(
            &["connect", "proxy", "--daemon-base-url", &daemon],
            COMMAND_SECONDS,
            cancel,
        )
        .ok_or(FAILED)?;
        let offer = &self.offer;
        let mut args = vec![
            "open",
            "--platform",
            offer.platform.argument(),
            "--device",
            &offer.model,
        ];
        if offer.physical {
            args.extend(["--physical", "--os", &offer.version]);
        }
        self.run(&args, OPEN_SECONDS, cancel).ok_or(FAILED)?;
        let record = self
            .state
            .path()
            .join("remote-connections")
            .join(format!("{}.json", self.key.0));
        std::fs::read(record)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
            .map(|record| record.lease_id)
            // It goes into a request path.
            .filter(|id| safe_id(id) && !id.starts_with('.'))
            .ok_or("agent-device recorded no Simlock lease.")
    }

    fn close(&self) -> Option<Vec<u8>> {
        self.run(&["close"], REQUEST_SECONDS, &AtomicBool::new(false))
    }

    fn route(&self) -> String {
        format!("/v1/leases/{}", self.id)
    }

    /// Ends the lease over HTTP. A lease the gateway already ended counts.
    pub fn delete(&self, seconds: u64) -> Result<(), &'static str> {
        const FAILED: &str = "Could not return the device. It stays leased until you try again or Simlock expires it.";
        match self
            .client
            .request("DELETE", &self.route(), seconds, &AtomicBool::new(false))
        {
            Ok((200..=299 | 404, _)) => Ok(()),
            _ => Err(FAILED),
        }
    }

    /// Ends the lease through its session, or over HTTP when the session is gone.
    pub fn release(&self) -> Result<(), &'static str> {
        match self.close() {
            Some(_) => Ok(()),
            None => self.delete(REQUEST_SECONDS),
        }
    }

    pub fn renew(&self) -> Result<Renewal, &'static str> {
        const FAILED: &str = "Could not renew a pool lease. Simlock may end it.";
        let route = format!("{}/renew", self.route());
        match self
            .client
            .request("POST", &route, REQUEST_SECONDS, &AtomicBool::new(false))
        {
            Ok((200..=299, _)) => Ok(Renewal::Kept),
            Ok((404, _)) => Ok(Renewal::Ended),
            _ => Err(FAILED),
        }
    }

    /// Removes the lease's folder now, for a process that is about to end.
    pub fn discard(&self) {
        let _ = std::fs::remove_dir_all(self.state.path());
    }

    pub fn screenshot(&self, cancel: &AtomicBool) -> Result<Frame, &'static str> {
        const FAILED: &str = "Could not take a screenshot of the leased device.";
        let scratch = tempfile::tempdir_in(self.state.path()).map_err(|_| FAILED)?;
        let file = scratch.path().join("screen.png");
        let path = file.to_str().ok_or(FAILED)?;
        self.run(&["screenshot", path], COMMAND_SECONDS, cancel)
            .ok_or(FAILED)?;
        Frame::read(&file)
    }

    pub fn ffmpeg(&self) -> Option<&Path> {
        self.client.ffmpeg.as_deref()
    }

    /// Opens the lease's screen stream through `curl`, with no time limit. The
    /// answer's head comes first, then the body. The stopper ends it.
    pub fn stream(
        &self,
        stopper: &Arc<Stopper>,
    ) -> Result<(Process, impl Read + Send + 'static), &'static str> {
        let mut command = sdk_command(&self.client.curl);
        command
            .args(["-q", "--silent", "--no-buffer", "--proto", "=http,https"])
            .args(["--connect-timeout", "15", "--request", "GET"])
            .args(["--dump-header", "-", "--config", "-", "--url"])
            .arg(format!(
                "{}{}/stream",
                self.client.gateway.base,
                self.route()
            ));
        let (mut child, body) = process::companion(command).map_err(|_| UNREACHABLE)?;
        let config = child.stdin.take();
        let curl = stopper.adopt(child).ok_or(UNREACHABLE)?;
        let mut config = config.ok_or(UNREACHABLE)?;
        // Far smaller than a pipe's buffer, so this does not wait for curl.
        writeln!(
            config,
            "header = \"Authorization: Bearer {}\"",
            self.client.gateway.token
        )
        .map_err(|_| UNREACHABLE)?;
        drop(config);
        Ok((curl, body))
    }

    /// Opens the lease's input socket. Reads on it time out quickly, so the
    /// caller can send between them and notice a stop.
    pub fn input(&self, stopper: &Stopper) -> Result<WebSocket<MaybeTlsStream<TcpStream>>, Denied> {
        use tungstenite::{
            HandshakeError,
            client::IntoClientRequest,
            http::{HeaderValue, header::AUTHORIZATION},
            protocol::WebSocketConfig,
        };
        const FAILED: Denied = Denied::Off(INPUT_FAILED);
        let address = format!("{}{}/input", self.client.gateway.base, self.route());
        let mut url = url::Url::parse(&address).map_err(|_| FAILED)?;
        let secure = url.scheme() == "https";
        let addresses = url.socket_addrs(|| None).map_err(|_| FAILED)?;
        url.set_scheme(if secure { "wss" } else { "ws" })
            .map_err(|()| FAILED)?;
        let deadline = Instant::now() + OPEN_INPUT;
        let socket = addresses
            .iter()
            .find_map(|at| {
                TcpStream::connect_timeout(at, deadline.saturating_duration_since(Instant::now()))
                    .ok()
            })
            .ok_or(FAILED)?;
        let poll = socket.try_clone().map_err(|_| FAILED)?;
        for result in [
            socket.set_nodelay(true),
            socket.set_read_timeout(Some(OPEN_INPUT)),
            socket.set_write_timeout(Some(OPEN_INPUT)),
        ] {
            result.map_err(|_| FAILED)?;
        }
        if stopper.stopped() {
            return Err(FAILED);
        }
        let mut request = url.as_str().into_client_request().map_err(|_| FAILED)?;
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", self.client.gateway.token))
            .map_err(|_| Denied::Off(BAD_TOKEN))?;
        bearer.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, bearer);
        let connector = if secure {
            tungstenite::Connector::Rustls(Arc::new(tls().map_err(|_| FAILED)?))
        } else {
            tungstenite::Connector::Plain
        };
        let config = WebSocketConfig::default()
            .max_frame_size(Some(1 << 20))
            .max_message_size(Some(1 << 20));
        // This works on the one socket dialled above and never follows a redirect.
        let (input, _) =
            tungstenite::client_tls_with_config(request, socket, Some(config), Some(connector))
                .map_err(|error| match error {
                    HandshakeError::Failure(tungstenite::Error::Http(answer)) => {
                        let code = refusal(answer.body().as_deref().unwrap_or_default());
                        match (answer.status().as_u16(), code.as_deref()) {
                            (401, _) => Denied::Token,
                            (403, _) => Denied::Off(NOT_HOLDER),
                            (404, Some("UNKNOWN_LEASE")) => Denied::Lease,
                            (404, _) | (503, Some("INPUT_UNAVAILABLE")) => Denied::Off(INPUT_OFF),
                            _ => FAILED,
                        }
                    }
                    _ => FAILED,
                })?;
        poll.set_read_timeout(Some(INPUT_POLL))
            .map_err(|_| FAILED)?;
        Ok(input)
    }
}

/// TLS with this computer's trusted certificates, as other Globe clients use.
fn tls() -> Result<rustls::ClientConfig, &'static str> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    if roots.is_empty() {
        return Err(INPUT_FAILED);
    }
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| INPUT_FAILED)?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Why the input socket did not open.
pub(super) enum Denied {
    /// The gateway does not accept the token.
    Token,
    /// The gateway no longer knows the lease.
    Lease,
    /// Input is off, and why. The screen may still show.
    Off(&'static str),
}

/// The code of a refusal, which Simlock answers as `{"error":{"code","message"}}`.
fn refusal(body: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Answer {
        error: Error,
    }
    #[derive(Deserialize)]
    struct Error {
        code: String,
    }
    serde_json::from_slice::<Answer>(body)
        .ok()
        .map(|answer| answer.error.code)
}

/// Whether a refusal says the gateway does not know the lease. A 404 without
/// this code means the route is off.
pub(super) fn lease_unknown(body: &[u8]) -> bool {
    refusal(body).as_deref() == Some("UNKNOWN_LEASE")
}

/// Shared with the jobs that use a lease off the UI thread.
pub(super) type Shared = Arc<Lease>;

#[cfg(test)]
#[path = "simlock_tests.rs"]
pub(super) mod tests;
