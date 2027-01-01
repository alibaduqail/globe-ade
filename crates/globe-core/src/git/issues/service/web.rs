//! One HTTPS request at a time through the system's curl. The address, the login and the
//! body travel over a pipe, so none of them appears in the process list or on disk.
//! A request to the user's own server goes straight to the address they typed, never through
//! a proxy from the environment.
use super::super::{Client, FAILED, INVALID, MAX_RESPONSE, UNKNOWN};
use super::{Connection, Service, encode, origin::Origin};
use crate::{
    credentials,
    git::Stop,
    login_shell,
    process::{Leftovers, Limit, capture},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde_json::Value;
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const TOO_LONG: &str = "This text is too long to send from Globe. Shorten it or use the tracker.";
/// Releases of curl before 8 stop reading a configuration line at 100 KB.
const MAX_LINE: usize = 95_000;

pub fn curl() -> Result<PathBuf, String> {
    let system = Path::new("/usr/bin/curl");
    if system.is_file() {
        return Ok(system.into());
    }
    login_shell::wait();
    login_shell::find("curl").ok_or_else(|| "Install curl to use this tracker.".into())
}

pub(in super::super) struct Web<'a> {
    client: &'a Client,
    connection: &'a Connection,
    stop: &'a Stop,
    authorization: Zeroizing<String>,
    deadline: Instant,
}

/// Quotes a value for curl's configuration.
fn quoted(out: &mut String, name: &str, value: &str) {
    out.push_str(name);
    out.push_str(" = \"");
    for ch in value.chars() {
        if matches!(ch, '"' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push_str("\"\n");
}

impl<'a> Web<'a> {
    pub(super) fn open(client: &'a Client, stop: &'a Stop) -> Result<Self, String> {
        let link = client.link.as_ref().ok_or(INVALID)?;
        let connection = &link.connection;
        client.verify()?;
        let token = connection.token(
            &link.profile,
            client.workspace.project(),
            credentials::TIMEOUT,
            || stop.stopped(),
        )?;
        let basic = |user: &str| {
            let pair = Zeroizing::new(format!("{user}:{}", token.as_str()));
            Zeroizing::new(format!("Basic {}", BASE64_STANDARD.encode(pair.as_bytes())))
        };
        let authorization = match connection.service() {
            // A personal key goes in as it is. Bearer is for OAuth.
            Service::Linear => token.clone(),
            Service::Azure | Service::AzureServer => basic(""),
            Service::Jira | Service::Bitbucket => basic(connection.email()),
            // Personal access tokens of Jira, and HTTP access tokens of Bitbucket.
            Service::JiraDataCenter | Service::BitbucketDataCenter => {
                Zeroizing::new(format!("Bearer {}", token.as_str()))
            }
        };
        Ok(Self {
            client,
            connection,
            stop,
            authorization,
            deadline: Instant::now() + Duration::from_secs(55),
        })
    }

    pub(super) fn client(&self) -> &Client {
        self.client
    }

    pub(super) fn connection(&self) -> &Connection {
        self.connection
    }

    pub(super) fn base(&self) -> Result<String, String> {
        Ok(match self.connection.service() {
            Service::Linear => "https://api.linear.app".into(),
            Service::Jira => format!("https://{}", self.connection.site()),
            Service::Azure => {
                format!("https://dev.azure.com/{}", encode(self.connection.site()))
            }
            Service::Bitbucket => "https://api.bitbucket.org/2.0".into(),
            Service::JiraDataCenter | Service::AzureServer | Service::BitbucketDataCenter => {
                Origin::typed(self.connection.site())
                    .map_err(|_| INVALID)?
                    .base()
            }
        })
    }

    pub(super) fn get(&self, path: &str) -> Result<Value, String> {
        self.send("GET", path, None, false, || Ok(()))
    }

    /// Reads one header of the answer as well, such as the account that Bitbucket Data Center
    /// names nowhere else.
    pub(super) fn get_with(
        &self,
        path: &str,
        header: &str,
    ) -> Result<(Value, Option<String>), String> {
        self.exchange("GET", path, None, false, Some(header), || Ok(()))
    }

    /// A search or a GraphQL query, which changes nothing.
    pub(super) fn query(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.send("POST", path, Some(body), false, || Ok(()))
    }

    /// Sent once. An answer that never arrives is reported as unknown.
    pub(super) fn write(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        authorize: impl FnOnce() -> Result<(), String>,
    ) -> Result<Value, String> {
        self.send(method, path, body, true, authorize)
    }

    fn configuration(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        seconds: u64,
        headers: bool,
    ) -> Result<Zeroizing<String>, String> {
        let base = self.base()?;
        let address = format!("{base}{path}");
        // Paths are built from checked names. Make sure that none of them left its service.
        let url = url::Url::parse(&address).map_err(|_| INVALID)?;
        if url.as_str() != address || !path.starts_with('/') {
            return Err(INVALID.into());
        }
        let mut body_text = String::new();
        if let Some(value) = body {
            body_text = serde_json::to_string(value).map_err(|_| INVALID)?;
        }
        // Growing a string would leave copies of the login behind.
        let mut config = Zeroizing::new(String::with_capacity(
            2 * (address.len() + body_text.len() + self.authorization.len()) + 1024,
        ));
        quoted(&mut config, "url", &address);
        quoted(&mut config, "request", method);
        quoted(&mut config, "proto", "=https");
        config.push_str("max-redirs = 0\nsilent\ngloboff\ntlsv1.2\n");
        if self.connection.service().self_managed() {
            // Neither a proxy nor the login it may carry from the environment gets the request.
            quoted(&mut config, "noproxy", "*");
        }
        if headers {
            quoted(&mut config, "dump-header", "-");
        }
        config.push_str(&format!("max-time = {seconds}\n"));
        quoted(&mut config, "user-agent", "Globe");
        quoted(&mut config, "header", "Accept: application/json");
        quoted(&mut config, "header", "Expect:");
        let mut header = Zeroizing::new(String::with_capacity(self.authorization.len() + 20));
        header.push_str("Authorization: ");
        header.push_str(&self.authorization);
        quoted(&mut config, "header", &header);
        if let Some(value) = body {
            // Azure takes its work item edits as a JSON patch, the only bodies that are lists.
            let kind = if value.is_array() {
                "Content-Type: application/json-patch+json"
            } else {
                "Content-Type: application/json"
            };
            quoted(&mut config, "header", kind);
            let start = config.len();
            quoted(&mut config, "data-binary", &body_text);
            if config.len() - start > MAX_LINE {
                return Err(TOO_LONG.into());
            }
        } else if method != "GET" {
            quoted(&mut config, "header", "Content-Type:");
            quoted(&mut config, "data-binary", "");
        }
        config.push_str("write-out = \"\\n%{http_code}\"\n");
        Ok(config)
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        writing: bool,
        authorize: impl FnOnce() -> Result<(), String>,
    ) -> Result<Value, String> {
        self.exchange(method, path, body, writing, None, authorize)
            .map(|(value, _)| value)
    }

    fn exchange(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        writing: bool,
        header: Option<&str>,
        authorize: impl FnOnce() -> Result<(), String>,
    ) -> Result<(Value, Option<String>), String> {
        if self.stop.stopped() {
            return Err(FAILED.into());
        }
        self.client.verify()?;
        let left = self
            .deadline
            .checked_duration_since(Instant::now())
            .ok_or(FAILED)?
            .min(Duration::from_secs(25));
        let config =
            self.configuration(method, path, body, left.as_secs().max(1), header.is_some())?;
        let (input, mut writer) = std::io::pipe().map_err(|_| FAILED)?;
        let mut command = Command::new(&self.client.program);
        // `-q` comes first, or curl would read ~/.curlrc.
        command
            .args(["-q", "--config", "-"])
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let proxies: &[&str] = if self.connection.service().self_managed() {
            &[]
        } else {
            &[
                "https_proxy",
                "HTTPS_PROXY",
                "all_proxy",
                "ALL_PROXY",
                "no_proxy",
                "NO_PROXY",
            ]
        };
        // The certificates that the user's system trusts, which may include their company's.
        for name in proxies.iter().chain(&["SSL_CERT_FILE", "SSL_CERT_DIR"]) {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        authorize()?;
        // The pipe holds less than a long description. Writing ends when curl has it all, or
        // fails when the command and its end of the pipe are gone.
        std::thread::spawn(move || {
            let _ = writer.write_all(config.as_bytes());
        });
        let lost = if writing { UNKNOWN } else { FAILED };
        let output = capture(
            &mut command,
            left,
            Limit::Complete(MAX_RESPONSE),
            Leftovers::Stop,
            |_| self.stop.stopped(),
        )
        .map_err(|_| lost)?;
        if !output.status.success() {
            return Err(lost.into());
        }
        let split = output
            .stdout
            .iter()
            .rposition(|b| *b == b'\n')
            .ok_or(lost)?;
        let (answer, status) = output.stdout.split_at(split);
        let (answer, found) = match header {
            Some(name) => {
                let (block, rest) = headers(answer).ok_or(lost)?;
                (rest, named(block, name))
            }
            None => (answer, None),
        };
        let status: u16 = std::str::from_utf8(&status[1..])
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .ok_or(lost)?;
        let name = self.connection.service().name();
        let value = match status {
            204 => Ok(Value::Null),
            // Azure answers 203 with its sign-in page when it does not take the token.
            401 | 203 => Err(format!(
                "{name} did not accept this login. Check its token under Tracker."
            )),
            403 => Err(format!(
                "{name} does not allow this. Check the token's permissions and your access."
            )),
            404 | 410 => Err(format!(
                "{name} could not find this, or your account cannot see it."
            )),
            429 => Err(format!(
                "{name} limits how often you can ask. Try again later."
            )),
            200..=299 if answer.iter().all(u8::is_ascii_whitespace) => Ok(Value::Null),
            200..=299 => serde_json::from_slice(answer)
                .map_err(|_| if writing { UNKNOWN } else { INVALID }.into()),
            400..=499 if writing => Err(format!(
                "{name} refused this change. The tracker may require another field, or the item may have changed."
            )),
            _ => Err(lost.into()),
        }?;
        Ok((value, found))
    }
}

/// With `dump-header`, curl writes the headers of each answer before the body. Only the last
/// block belongs to the final answer.
fn headers(mut out: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut last = None;
    while out.starts_with(b"HTTP/") {
        let end = out.windows(4).position(|w| w == b"\r\n\r\n")?;
        last = Some(&out[..end]);
        out = &out[end + 4..];
    }
    Some((last?, out))
}

/// One header's value, which must be plain text.
fn named(block: &[u8], name: &str) -> Option<String> {
    let text = std::str::from_utf8(block).ok()?;
    let mut values = text.split("\r\n").skip(1).filter_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then_some(value.trim())
    });
    let value = values.next()?;
    let plain = values.next().is_none()
        && (1..=320).contains(&value.len())
        && !value.chars().any(char::is_control);
    plain.then(|| value.to_owned())
}
