//! Puts the listener on the user's private Tailscale network with
//! `tailscale serve`, and takes it off again. The rules are T3 Code's (MIT),
//! rewritten. Each call runs a program, so keep it off the window's thread.
//!
//! What the program prints can hold keys, so none of it is kept, logged or
//! shown. A failure has a name from [`Problem`] and no more.

mod forward;

pub use forward::{Forward, forward_guard};

use globe_core::process::{Leftovers, Limit, capture};
use globe_engine::accounts;
use serde_json::Value;
use std::{io, path::PathBuf, process::Stdio, time::Duration};

const STATUS_LIMIT: Duration = Duration::from_millis(3_500);
const SERVE_LIMIT: Duration = Duration::from_secs(10);
/// A large network has a large status.
const OUTPUT_BYTES: usize = 16 << 20;

/// Where installers put the program, for an app whose `PATH` lacks them.
const PLACES: [&str; 4] = [
    "/opt/homebrew/bin/tailscale",
    "/usr/local/bin/tailscale",
    "/usr/bin/tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];

/// Why a phone can't be brought here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Problem {
    NotInstalled,
    NotSignedIn,
    NotRunning,
    /// The network has no HTTPS certificates.
    HttpsOff,
    PermissionDenied,
    /// The port already serves something that is not ours.
    PortInUse,
    /// The port is open to the public internet.
    Funnel,
    Failed,
}

pub struct Tailscale {
    program: PathBuf,
}

/// This computer, as Tailscale knows it.
struct Node {
    name: String,
    up: Result<(), Problem>,
    https: bool,
}

/// What `serve` does on one of its ports.
#[derive(Debug, PartialEq, Eq)]
struct Port {
    /// Open to the public internet.
    funnel: bool,
    /// Where our handler sends to, when the handler at `/` is ours.
    ours: Option<u16>,
    /// Something else is there, which is left alone.
    taken: bool,
}

impl Tailscale {
    pub fn find() -> Result<Self, Problem> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .map(|folder| folder.join("tailscale"))
            .chain(PLACES.map(PathBuf::from))
            .find(|program| program.is_absolute() && program.is_file())
            .map(Self::at)
            .ok_or(Problem::NotInstalled)
    }

    pub fn at(program: PathBuf) -> Self {
        Self { program }
    }

    /// Makes `https://<name>:<https>` on the network reach `127.0.0.1:<local>`,
    /// and returns the name. `before` are the ports of ours that an earlier
    /// handler may still send to. A handler that is not ours is never replaced.
    /// `serving` runs just before a handler is made, to note it down.
    pub fn publish(
        &self,
        https: u16,
        local: u16,
        before: &[u16],
        serving: impl FnOnce(),
    ) -> Result<String, Problem> {
        let node = self.node()?;
        node.up?;
        if !node.https {
            // `serve` would wait, or report success, and do nothing.
            return Err(Problem::HttpsOff);
        }
        let mut ours = before.to_vec();
        ours.push(local);
        let port = self.port(&node.name, https, &ours)?;
        if port.funnel {
            return Err(self.close_funnel(https, port));
        }
        if port.ours == Some(local) {
            return Ok(node.name);
        }
        if port.ours.is_none() && port.taken {
            return Err(Problem::PortInUse);
        }
        let https_flag = format!("--https={https}");
        let target = format!("http://127.0.0.1:{local}");
        serving();
        let served = self.run(&["serve", "--bg", &https_flag, &target], SERVE_LIMIT);
        // Only what `serve` says now counts.
        let port = self.port(&node.name, https, &ours)?;
        if port.funnel {
            return Err(self.close_funnel(https, port));
        }
        match port.ours == Some(local) {
            true => Ok(node.name),
            false => Err(served.err().unwrap_or(Problem::Failed)),
        }
    }

    /// Takes our handler off `https`, if it is there, and nothing else.
    pub fn unpublish(&self, https: u16, ours: &[u16]) -> Result<(), Problem> {
        let name = self.node()?.name;
        if self.port(&name, https, ours)?.ours.is_none() {
            return Ok(());
        }
        let removed = self.remove(https);
        match self.port(&name, https, ours)?.ours {
            None => Ok(()),
            Some(_) => Err(removed.err().unwrap_or(Problem::Failed)),
        }
    }

    /// Our handler must not stay where the internet can reach it.
    fn close_funnel(&self, https: u16, port: Port) -> Problem {
        if port.ours.is_some() {
            let _ = self.remove(https);
        }
        Problem::Funnel
    }

    /// Without the path, `off` removes every handler on the port.
    fn remove(&self, https: u16) -> Result<Vec<u8>, Problem> {
        let https = format!("--https={https}");
        self.run(&["serve", &https, "--set-path=/", "off"], SERVE_LIMIT)
    }

    fn run(&self, args: &[&str], limit: Duration) -> Result<Vec<u8>, Problem> {
        let mut command = accounts::command(self.program.clone());
        command
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let limit_bytes = Limit::Complete(OUTPUT_BYTES);
        let output = capture(&mut command, limit, limit_bytes, Leftovers::Stop, |_| false)
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => Problem::NotInstalled,
                io::ErrorKind::PermissionDenied => Problem::PermissionDenied,
                // Until its extension is allowed on a Mac, it never answers.
                io::ErrorKind::TimedOut if args.first() == Some(&"status") => Problem::NotRunning,
                _ => Problem::Failed,
            })?;
        match output.status.success() {
            true => Ok(output.stdout),
            false => Err(diagnose(&output.stderr)),
        }
    }

    fn json(&self, args: &[&str], limit: Duration) -> Result<Value, Problem> {
        serde_json::from_slice(&self.run(args, limit)?).map_err(|_| Problem::Failed)
    }

    fn node(&self) -> Result<Node, Problem> {
        let status = self.json(&["status", "--json"], STATUS_LIMIT)?;
        let up = match status["BackendState"].as_str() {
            Some("Running") | None => Ok(()),
            Some("NeedsLogin" | "NeedsMachineAuth") => Err(Problem::NotSignedIn),
            Some(_) => Err(Problem::NotRunning),
        };
        let name = status["Self"]["DNSName"].as_str().unwrap_or_default();
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        // It goes into a link and into the check of every request.
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
        if name.is_empty() || name.len() > 253 || !name.chars().all(plain) {
            up?;
            return Err(Problem::Failed);
        }
        // An old program reports no capabilities, and then `serve` is tried.
        let capabilities = status["Self"]["CapMap"].as_object();
        let https = capabilities.is_none_or(|map| map.contains_key("https"));
        Ok(Node { name, up, https })
    }

    fn port(&self, name: &str, https: u16, ours: &[u16]) -> Result<Port, Problem> {
        let config = self.json(&["serve", "status", "--json"], SERVE_LIMIT)?;
        Ok(port(&config, name, https, ours))
    }
}

fn entries(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().into_iter().flatten()
}

/// The handlers of one port in what `serve status --json` prints.
fn port(config: &Value, name: &str, https: u16, ours: &[u16]) -> Port {
    let number = https.to_string();
    let suffix = format!(":{https}");
    let on_port = |host: &str| host.ends_with(&suffix);
    // A `tailscale serve` still running in a terminal has a config of its own.
    let sessions: Vec<&Value> = entries(&config["Foreground"]).map(|(_, c)| c).collect();
    let funnel = std::iter::once(config)
        .chain(sessions.iter().copied())
        .any(|c| entries(&c["AllowFunnel"]).any(|(host, on)| on_port(host) && *on == true));
    let in_session = sessions
        .iter()
        .any(|c| !c["TCP"][&number].is_null() || entries(&c["Web"]).any(|(host, _)| on_port(host)));
    let tcp = &config["TCP"][&number];
    let forwarded = !tcp["TCPForward"].is_null() || tcp["HTTP"] == true;
    let local = |handler: &Value| {
        let proxy = handler["Proxy"].as_str()?;
        let port = proxy.strip_prefix("http://127.0.0.1:")?;
        let port = port.trim_end_matches('/').parse().ok()?;
        ours.contains(&port).then_some(port)
    };
    let sites = || entries(&config["Web"]).filter(|(host, _)| on_port(host));
    let foreign = sites()
        .flat_map(|(_, site)| entries(&site["Handlers"]))
        .any(|(path, handler)| path != "/" || local(handler).is_none());
    let under_name = format!("{name}{suffix}");
    let mine = sites()
        .find(|(host, _)| host.eq_ignore_ascii_case(&under_name))
        .and_then(|(_, site)| local(&site["Handlers"]["/"]));
    Port {
        funnel,
        ours: mine.filter(|_| !forwarded),
        taken: in_session || forwarded || foreign,
    }
}

/// Names a failure from what the program wrote about it.
fn diagnose(stderr: &[u8]) -> Problem {
    let text = String::from_utf8_lossy(stderr).to_lowercase();
    let says = |words: &[&str]| words.iter().any(|word| text.contains(word));
    // A dial can also fail for want of permission.
    let no_daemon = says(&["failed to connect to local tailscale"])
        && says(&["connection refused", "no such file or directory"]);
    if says(&["not logged in", "logged out", "needs login", "needslogin"]) {
        Problem::NotSignedIn
    } else if no_daemon
        || says(&[
            "doesn't appear to be running",
            "tailscaled.service not running",
            "tailscale is stopped",
        ])
    {
        Problem::NotRunning
    } else if says(&[
        "permission denied",
        "access denied",
        "must be root",
        "operation not permitted",
    ]) {
        Problem::PermissionDenied
    } else if says(&["listener already exists"]) {
        Problem::PortInUse
    } else if says(&[
        "serve is not enabled",
        "https is not enabled",
        "enable https",
    ]) {
        Problem::HttpsOff
    } else {
        Problem::Failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NAME: &str = "studio.tail-net.ts.net";

    fn web(host: &str, path: &str, proxy: &str) -> Value {
        json!({"TCP": {"8790": {"HTTPS": true}}, "Web": {host: {"Handlers": {path: {"Proxy": proxy}}}}})
    }

    #[test]
    fn a_port_is_ours_only_at_its_root_under_our_name() {
        let here = format!("{NAME}:8790");
        let free = |funnel| Port {
            funnel,
            ours: None,
            taken: false,
        };
        let taken = Port {
            taken: true,
            ..free(false)
        };
        for empty in [Value::Null, json!({})] {
            assert_eq!(port(&empty, NAME, 8790, &[4000]), free(false));
        }
        // Another port is none of our business.
        let elsewhere = web(&format!("{NAME}:443"), "/", "http://127.0.0.1:3000");
        assert_eq!(port(&elsewhere, NAME, 8790, &[4000]), free(false));

        let ours = web(&here, "/", "http://127.0.0.1:4000");
        assert_eq!(port(&ours, NAME, 8790, &[4000]).ours, Some(4000));
        for theirs in [
            web(&here, "/", "http://127.0.0.1:3000"),
            web(&here, "/", "http://localhost:4000"),
            web(&here, "/", "http://10.0.0.1:4000"),
            web(&here, "/docs", "http://127.0.0.1:4000"),
            json!({"TCP": {"8790": {"TCPForward": "127.0.0.1:22"}}}),
            json!({"TCP": {"8790": {"HTTP": true}}}),
            json!({"Foreground": {"session": web(&here, "/", "http://127.0.0.1:4000")}}),
        ] {
            assert_eq!(port(&theirs, NAME, 8790, &[4000]), taken, "{theirs}");
        }
        // Left under an earlier name of this computer, which blocks nothing.
        let renamed = web("old.tail-net.ts.net:8790", "/", "http://127.0.0.1:4000");
        assert_eq!(port(&renamed, NAME, 8790, &[4000]), free(false));

        let public = json!({"AllowFunnel": {&here: true}});
        assert_eq!(port(&public, NAME, 8790, &[4000]), free(true));
        let session = json!({"Foreground": {"s": {"AllowFunnel": {&here: true}}}});
        assert_eq!(port(&session, NAME, 8790, &[4000]), free(true));
        let other = json!({"AllowFunnel": {format!("{NAME}:443"): true}});
        assert_eq!(port(&other, NAME, 8790, &[4000]), free(false));
    }

    #[test]
    fn a_failure_is_named_without_its_words() {
        for (stderr, problem) in [
            ("Logged out.", Problem::NotSignedIn),
            (
                "failed to connect to local tailscaled; it doesn't appear to be running",
                Problem::NotRunning,
            ),
            (
                "Failed to connect to local Tailscale daemon: connection refused",
                Problem::NotRunning,
            ),
            (
                "Failed to connect to local Tailscale daemon: permission denied",
                Problem::PermissionDenied,
            ),
            (
                "Access denied: serve config denied",
                Problem::PermissionDenied,
            ),
            (
                "error: listener already exists for port 8790",
                Problem::PortInUse,
            ),
            ("Serve is not enabled on your tailnet.", Problem::HttpsOff),
            ("tskey-auth-secret went wrong", Problem::Failed),
        ] {
            assert_eq!(diagnose(stderr.as_bytes()), problem, "{stderr}");
        }
    }
}
