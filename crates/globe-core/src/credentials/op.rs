//! Read a single field without a shell. Only op sees headless authorization.
use super::{Result, check_account, check_reference};
use crate::{
    login_shell,
    process::{Leftovers, Limit, capture_with_environment},
};
use std::{
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use zeroize::Zeroizing;

const UNAVAILABLE: &str = "Couldn’t read this field. Check 1Password or enter the value directly.";
const AUTH: &str = "Configure either a 1Password service account or a Connect host and token.";
pub const TIMEOUT: Duration = Duration::from_secs(45);
const SERVICE: &str = "OP_SERVICE_ACCOUNT_TOKEN";
const HOST: &str = "OP_CONNECT_HOST";
const TOKEN: &str = "OP_CONNECT_TOKEN";

pub fn read(
    account: Option<&str>,
    reference: &str,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<Zeroizing<Vec<u8>>> {
    if cfg!(test) {
        return Err(UNAVAILABLE);
    }
    let tool = ["/opt/homebrew/bin/op", "/usr/local/bin/op", "/usr/bin/op"]
        .into_iter()
        .map(Path::new)
        .find(|path| {
            path.is_file()
                && path
                    .canonicalize()
                    .is_ok_and(|real| !login_shell::in_project(path, &real))
        })
        .ok_or("Install the 1Password CLI or enter the value directly.")?;
    let home = std::env::home_dir().ok_or(UNAVAILABLE)?;
    invoke(tool, &home, account, reference, timeout, cancelled, |key| {
        std::env::var_os(key).map(|v| v.into_string().unwrap_or_default())
    })
}

fn connect_host(text: &str) -> bool {
    let Ok(host) = url::Url::parse(text) else {
        return false;
    };
    let local = matches!(host.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    (host.scheme() == "https" || local && host.scheme() == "http")
        && host.host().is_some()
        && host.username().is_empty()
        && host.password().is_none()
        && host.query().is_none()
        && host.fragment().is_none()
        && !text.chars().any(char::is_whitespace)
}

pub(super) fn invoke(
    tool: &Path,
    home: &Path,
    account: Option<&str>,
    reference: &str,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
    variable: impl Fn(&str) -> Option<String>,
) -> Result<Zeroizing<Vec<u8>>> {
    check_reference(reference)?;
    if timeout.is_zero() || cancelled() {
        return Err(UNAVAILABLE);
    }
    let mut command = Command::new(tool);
    command
        .current_dir("/")
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .args(["--cache=false", "read"]);
    if let Some(name) = account {
        check_account(name)?;
        command.arg(format!("--account={name}"));
    }
    let service = variable(SERVICE).map(Zeroizing::new);
    let host = variable(HOST);
    let token = variable(TOKEN).map(Zeroizing::new);
    let valid =
        |s: &str| !s.is_empty() && s.len() <= 64 * 1024 && s.bytes().all(|b| b.is_ascii_graphic());
    match (service.as_deref(), host.as_deref(), token.as_deref()) {
        (None, None, None) => {}
        (Some(s), None, None) if valid(s) => {
            command.env(SERVICE, s);
        }
        (None, Some(url), Some(s)) if connect_host(url) && valid(s) => {
            command.env(HOST, url).env(TOKEN, s);
        }
        _ => return Err(AUTH),
    }
    command
        .args(["--no-newline", reference])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let output = capture_with_environment(
        &mut command,
        timeout.min(TIMEOUT),
        Limit::Complete(64 * 1024),
        Leftovers::Stop,
        |_| cancelled(),
    )
    .map_err(|_| UNAVAILABLE)?;
    let value = Zeroizing::new(output.stdout);
    if !output.status.success()
        || cancelled()
        || value.contains(&0)
        || value.iter().all(u8::is_ascii_whitespace)
    {
        return Err(UNAVAILABLE);
    }
    Ok(value)
}
