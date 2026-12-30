//! The native listener owns a foreground session, never a persistent handler.
//! An existing mapping, even one to this exact port, belongs to someone else.
use super::{Problem, SERVE_LIMIT, STATUS_LIMIT, Tailscale, accounts, diagnose};
use globe_core::process::stop_group;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read},
    os::unix::net::UnixStream,
    process::Child,
    sync::{Arc, Mutex, PoisonError, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

mod guard;
#[cfg(test)]
mod tests;

pub use guard::forward_guard;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Rules {
    #[serde(rename = "TCP")]
    tcp: BTreeMap<u16, Value>,
    web: BTreeMap<String, Site>,
    allow_funnel: BTreeMap<String, bool>,
    foreground: BTreeMap<String, Rules>,
    services: BTreeMap<String, Rules>,
}

#[derive(Deserialize)]
struct Site {
    #[serde(rename = "Handlers")]
    handlers: BTreeMap<String, Value>,
}

struct Route {
    host: String,
    https: u16,
    local: u16,
}

impl Route {
    fn target(&self) -> String {
        format!("http://127.0.0.1:{}", self.local)
    }

    fn reaches_listener(&self, target: &str) -> bool {
        let address = target
            .split_once("://")
            .map_or(target, |(_, address)| address);
        let address = address.split(['/', '?', '#']).next().unwrap_or_default();
        let Some((host, port)) = address.rsplit_once(':') else {
            return false;
        };
        port.parse::<u16>() == Ok(self.local)
            && (host.trim_end_matches('.').eq_ignore_ascii_case("localhost")
                || matches!(host, "127.0.0.1" | "0.0.0.0" | "[::ffff:127.0.0.1]"))
    }

    fn inspect(&self, rules: &Rules) -> Result<Option<String>, Problem> {
        let suffix = format!(":{}", self.https);
        let destination = format!("{}{}", self.host, suffix);
        let target = self.target();
        let port = |host: &str| host.rsplit_once(':')?.1.parse::<u16>().ok();
        let rulesets = || {
            std::iter::once((None, rules))
                .chain(rules.foreground.iter().map(|(id, rule)| (Some(id), rule)))
                .flat_map(|(id, rule)| {
                    std::iter::once((id, rule)).chain(rule.services.values().map(|s| (None, s)))
                })
        };
        // A stale proxy on a different port could expose a newly bound local
        // listener. Never share that listener with an existing route.
        let mut ports = BTreeSet::from([self.https]);
        for (_, rule) in rulesets() {
            for (&key, tcp) in &rule.tcp {
                if tcp["TCPForward"]
                    .as_str()
                    .is_some_and(|url| self.reaches_listener(url))
                {
                    ports.insert(key);
                }
            }
            for (host, site) in &rule.web {
                if site.handlers.values().any(|handler| {
                    handler["Proxy"]
                        .as_str()
                        .is_some_and(|url| self.reaches_listener(url))
                }) {
                    ports.insert(port(host).ok_or(Problem::Failed)?);
                }
            }
        }
        if rulesets().any(|(_, rule)| {
            rule.allow_funnel
                .iter()
                .any(|(host, public)| *public && port(host).is_none_or(|p| ports.contains(&p)))
        }) {
            return Err(Problem::Funnel);
        }
        if ports.len() != 1 {
            return Err(Problem::PortInUse);
        }
        let mut session = None;
        for (id, rule) in rulesets() {
            let tcp = rule.tcp.get(&self.https);
            let mut sites = rule
                .web
                .iter()
                .filter(|(host, _)| port(host) == Some(self.https));
            let site = sites.next();
            if tcp.is_none() && site.is_none() {
                continue;
            }
            let Some((host, handler)) = site else {
                return Err(Problem::PortInUse);
            };
            let proxy = handler
                .handlers
                .get("/")
                .filter(|root| root["Path"].is_null() && root["Text"].is_null())
                .and_then(|root| root["Proxy"].as_str());
            if session.is_some()
                || id.is_none_or(String::is_empty)
                || !host.eq_ignore_ascii_case(&destination)
                || sites.next().is_some()
                || handler.handlers.len() != 1
                || !tcp.is_some_and(|t| {
                    t["HTTPS"] == true && t["HTTP"] != true && t["TCPForward"].is_null()
                })
                || !proxy.is_some_and(|url| url.strip_suffix('/').unwrap_or(url) == target)
            {
                return Err(Problem::PortInUse);
            }
            session = id.cloned();
        }
        Ok(session)
    }

    fn verify(&self, client: &Tailscale, limit: Duration) -> Result<Option<String>, Problem> {
        let raw = client.run(&["serve", "status", "--json"], limit)?;
        let rules: Option<Rules> = serde_json::from_slice(&raw).map_err(|_| Problem::Failed)?;
        self.inspect(&rules.unwrap_or_default())
    }
}

struct Serving {
    process: Option<Child>,
    owner: UnixStream,
}

impl Serving {
    fn running(&mut self) -> bool {
        let Some(child) = &mut self.process else {
            return false;
        };
        match child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) => {
                // A reaped PID can be reused, so Drop must never signal it.
                self.process = None;
                false
            }
            Err(_) => {
                self.stop();
                false
            }
        }
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.process.take() {
            let _ = self.owner.shutdown(std::net::Shutdown::Write);
            let _ = self.owner.read(&mut [0]);
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = stop_group(&mut child);
            }
        }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Holds a private foreground Serve session. Dropping it ends only our command.
pub struct Forward {
    origin: String,
    child: Arc<Mutex<Serving>>,
    stop: mpsc::SyncSender<()>,
    guard: Option<JoinHandle<()>>,
    _output: UnixStream,
}

impl Forward {
    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn is_alive(&self) -> bool {
        self.child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .running()
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        let _ = self.stop.try_send(());
        self.child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stop();
        if let Some(guard) = self.guard.take() {
            let _ = guard.join();
        }
    }
}

impl Tailscale {
    fn private_name(&self, https: u16) -> Result<String, Problem> {
        if https == 0 {
            return Err(Problem::Failed);
        }
        let node = self.node()?;
        node.up?;
        if !node.https {
            return Err(Problem::HttpsOff);
        }
        if !node.name.ends_with(".ts.net")
            || node.name.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
            })
        {
            return Err(Problem::Failed);
        }
        Ok(node.name)
    }

    pub fn private_origin(&self, https: u16) -> Result<String, Problem> {
        Ok(format!("https://{}:{https}", self.private_name(https)?))
    }

    /// Call off the UI thread, after binding the HTTP listener to IPv4 loopback.
    pub fn forward_private(&self, https: u16, local: u16) -> Result<Forward, Problem> {
        if local == 0 {
            return Err(Problem::Failed);
        }
        let route = Route {
            host: self.private_name(https)?,
            https,
            local,
        };
        if route.verify(self, STATUS_LIMIT)?.is_some() {
            return Err(Problem::PortInUse);
        }
        let (mut input, output) = UnixStream::pair().map_err(|_| Problem::Failed)?;
        // macOS rejects SO_RCVTIMEO once the peer has already exited.
        input
            .set_read_timeout(Some(Duration::from_secs(1)))
            .map_err(|_| Problem::Failed)?;
        let mut child = guard::spawn(self, &route, output).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => Problem::NotInstalled,
            io::ErrorKind::PermissionDenied => Problem::PermissionDenied,
            _ => Problem::Failed,
        })?;
        let session = self.registered(&route, &mut child, &mut input)?;
        let origin = format!("https://{}:{https}", route.host);
        let child = Arc::new(Mutex::new(child));
        let owned = Arc::clone(&child);
        let (stop, end) = mpsc::sync_channel(1);
        let client = Self::at(self.program.clone());
        let guard = thread::Builder::new()
            .name("Private Serve".into())
            .spawn(move || {
                while end.recv_timeout(Duration::from_secs(15))
                    == Err(mpsc::RecvTimeoutError::Timeout)
                {
                    let lock = || owned.lock().unwrap_or_else(PoisonError::into_inner);
                    if !lock().running() {
                        break;
                    }
                    if !matches!(route.verify(&client, STATUS_LIMIT), Ok(Some(id)) if id == session)
                    {
                        lock().stop();
                        break;
                    }
                }
            })
            .map_err(|_| Problem::Failed)?;
        Ok(Forward {
            origin,
            child,
            stop,
            guard: Some(guard),
            _output: input,
        })
    }

    fn registered(
        &self,
        route: &Route,
        child: &mut Serving,
        pipe: &mut UnixStream,
    ) -> Result<String, Problem> {
        let deadline = Instant::now() + SERVE_LIMIT;
        let mut output = [0; 8192];
        let mut count = 0;
        // The launch banner is only a wakeup. Serve status is authoritative.
        for _ in 0..12 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining < Duration::from_secs(1) || count == output.len() {
                break;
            }
            match pipe.read(&mut output[count..]) {
                Ok(0) => break,
                Ok(n) => count += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(_) => return Err(Problem::Failed),
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if !child.running() || remaining.is_zero() {
                break;
            }
            if let Some(id) = route.verify(self, remaining.min(STATUS_LIMIT))? {
                return child.running().then_some(id).ok_or(Problem::Failed);
            }
        }
        Err(diagnose(&output[..count]))
    }
}
