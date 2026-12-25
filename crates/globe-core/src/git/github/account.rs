//! GitHub CLI owns the credentials used by both Settings and the pull request view.
use super::Gh;
use crate::process::{Leftovers, Limit, capture_with_progress};
use std::{process::Stdio, time::Duration};

#[derive(Debug, PartialEq, Eq)]
pub enum Account {
    Missing,
    SignedOut,
    Connected(String),
    Unavailable,
}

/// Runs off the UI thread. Only return the public login, never CLI diagnostics.
pub fn account() -> Account {
    let Ok(gh) = Gh::find() else {
        return Account::Missing;
    };
    gh.account()
}

impl Gh {
    fn account(&self) -> Account {
        match self.api("user", &[]) {
            Ok(value) => value["login"]
                .as_str()
                .filter(|name| {
                    !name.is_empty()
                        && name.len() <= 39
                        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
                .map_or(Account::Unavailable, |name| {
                    Account::Connected(name.to_owned())
                }),
            Err(_) => {
                let mut command = self.command();
                command.args(["auth", "status", "--hostname", "github.com"]);
                match super::bounded(&mut command, "GitHub CLI", Duration::from_secs(10)) {
                    Ok(output) if !output.status.success() => Account::SignedOut,
                    _ => Account::Unavailable,
                }
            }
        }
    }
}

/// GitHub CLI prints the user code before waiting for approval. Keep the rest
/// of its output private, including browser URLs and any credential diagnostics.
fn device_code(stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    text.lines().find_map(|line| {
        let (_, tail) = line.split_once("one-time code: ")?;
        let code = tail.trim();
        (code.len() == 9
            && code.as_bytes()[4] == b'-'
            && code
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 4 || b.is_ascii_uppercase() || b.is_ascii_digit()))
        .then(|| code.to_owned())
    })
}

/// Start only from an explicit sign-in click. The UI opens the known GitHub
/// device page after the user has had a chance to copy the code.
pub fn sign_in(cancelled: impl Fn() -> bool, show: impl FnOnce(String)) -> Account {
    let Ok(gh) = Gh::find() else {
        return Account::Missing;
    };
    gh.sign_in(cancelled, show)
}

impl Gh {
    fn sign_in(&self, cancelled: impl Fn() -> bool, show: impl FnOnce(String)) -> Account {
        let mut command = self.command();
        command
            .args(["auth", "login", "--hostname", "github.com", "--web"])
            .env("NO_COLOR", "1")
            .env("LC_ALL", "C")
            .env("GH_BROWSER", "/usr/bin/true")
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .stdout(Stdio::null());
        let mut pending = Some(show);
        let result = capture_with_progress(
            &mut command,
            Duration::from_secs(600),
            Limit::Complete(65536),
            Leftovers::Stop,
            &cancelled,
            |bytes| {
                if pending.is_some()
                    && let Some(code) = device_code(bytes)
                    && let Some(send) = pending.take()
                {
                    send(code);
                }
            },
        );
        if result.is_ok_and(|output| output.status.success()) && !cancelled() {
            self.account()
        } else {
            Account::Unavailable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Account, Gh, device_code};

    #[test]
    fn browser_login_reports_a_code_then_checks_the_same_cli_account() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("gh");
        globe_testing::script(
            &program,
            r#"#!/bin/sh
set -eu
test "$PWD" = /
case "$1 $2" in
    'auth login')
        test "$3 $4 $5" = '--hostname github.com --web'
        printf '! First copy your one-time code: AB12-CD34\n' >&2
        ;;
    'api user')
        printf '{"login":"octocat"}'
        ;;
    *) exit 1 ;;
esac
"#,
        );
        let cli = Gh(program);
        let mut shown = None;
        let status = cli.sign_in(|| false, |code| shown = Some(code));
        assert_eq!(shown.as_deref(), Some("AB12-CD34"));
        assert_eq!(status, Account::Connected("octocat".into()));
        assert_eq!(
            cli.sign_in(|| true, |_| panic!("cancelled")),
            Account::Unavailable
        );
    }

    #[test]
    fn only_the_complete_user_code_is_shown() {
        assert_eq!(
            device_code(b"! First copy your one-time code: AB12-CD34\nextra").as_deref(),
            Some("AB12-CD34")
        );
        for text in [
            "one-time code: AB12-CD",
            "one-time code: AB12-CD34secret",
            "token: AB12-CD34",
        ] {
            assert!(device_code(text.as_bytes()).is_none());
        }
    }
}
