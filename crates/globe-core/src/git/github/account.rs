//! GitHub CLI owns the credentials used by both Settings and the pull request view.
use super::Gh;
use crate::process::{Leftovers, Limit, capture};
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
        let mut command = self.command();
        command.args(["api", "user", "--hostname", "github.com"]);
        let Ok(output) = super::bounded(&mut command, "GitHub CLI", Duration::from_secs(30)) else {
            return Account::Unavailable;
        };
        match output.status.code() {
            Some(0) => login(&output.stdout).map_or(Account::Unavailable, Account::Connected),
            // `gh help exit-codes`: it needs a login. Without a network it is 1.
            Some(4) => Account::SignedOut,
            _ => Account::Unavailable,
        }
    }
}

fn login(answer: &[u8]) -> Option<String> {
    let answer: serde_json::Value = serde_json::from_slice(answer).ok()?;
    public_login(&answer).map(str::to_owned)
}

/// The name in GitHub's answer, if it can be part of an address. One that a
/// company manages ends in `_` and the short name of the company.
pub(super) fn public_login(user: &serde_json::Value) -> Option<&str> {
    let name = user["login"].as_str()?;
    let fits = (1..=39).contains(&name.len());
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    (fits && name.bytes().all(plain)).then_some(name)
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
        let result = capture(
            &mut command,
            Duration::from_secs(600),
            Limit::Complete(65536),
            Leftovers::Stop,
            |said| {
                if pending.is_some()
                    && let Some(code) = device_code(said)
                    && let Some(send) = pending.take()
                {
                    send(code);
                }
                cancelled()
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
    use super::{Account, Gh, device_code, login};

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
    fn being_offline_is_not_being_signed_out() {
        let folder = tempfile::tempdir().unwrap();
        for (code, account) in [(4, Account::SignedOut), (1, Account::Unavailable)] {
            let program = folder.path().join(format!("gh-{code}"));
            globe_testing::script(&program, &format!("#!/bin/sh\nexit {code}\n"));
            assert_eq!(Gh(program).account(), account);
        }
    }

    #[test]
    fn a_name_is_shown_only_if_it_can_be_one() {
        let name = |name: &str| login(format!(r#"{{"login":"{name}"}}"#).as_bytes());
        for fits in ["octocat", "mona-lisa", "mona_acme"] {
            assert_eq!(name(fits).as_deref(), Some(fits));
        }
        for not in ["", "a/b", "a b", &"a".repeat(40)] {
            assert_eq!(name(not), None);
        }
        assert_eq!(login(b"not JSON"), None);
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
