//! The CLIs Globe drives, how to start one outside a project, and whether it is
//! signed in. Signing in is the window's job, or that of the person at a server.

use globe_core::{
    login_shell,
    process::{Leftovers, Limit, capture},
};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Provider {
    #[default]
    Claude,
    Codex,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    /// What its agents go by.
    pub fn brand(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
        }
    }

    /// Its CLI, and its name in the remote protocol.
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub(crate) fn of_word(word: &str) -> Option<Self> {
        let known = [Self::Claude, Self::Codex];
        known.into_iter().find(|provider| provider.word() == word)
    }

    /// The CLI that the user's own terminal finds, or one in a usual install
    /// folder. A project can't supply it.
    pub fn program(self) -> Option<PathBuf> {
        // A test of a whole process never finds the real one.
        #[cfg(feature = "test-support")]
        if let Some(folder) = std::env::var_os("GLOBE_TEST_CLIS") {
            return Some(PathBuf::from(folder).join(self.word())).filter(|path| path.is_file());
        }
        login_shell::find(self.word())
    }
}

/// Runs from `/` so the CLI cannot pick up a project's settings.
pub fn command(program: PathBuf) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir("/")
        .env("PWD", "/")
        .env("PATH", login_shell::agent_path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

const STATUS_TIMEOUT: Duration = Duration::from_secs(10);

/// What a CLI says about its account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Account {
    /// The CLI is not in a trusted install location.
    Missing,
    SignedOut,
    /// With a subscription, and its name if the CLI says one that this file knows.
    /// Only the window shows the name, so it isn't sent anywhere.
    SignedIn(#[serde(skip)] Option<&'static str>),
    /// Requests are billed to an API key, even if a subscription is also signed in.
    ApiKey,
    /// The CLI failed, timed out, or reported a sign-in this file does not know.
    Unknown,
}

/// Asks the CLI, for up to 10 seconds. What it says can hold an email address or
/// part of a key, and none of it leaves this file.
pub fn account(provider: Provider) -> Account {
    let Some(program) = provider.program() else {
        return Account::Missing;
    };
    let mut command = command(program);
    match provider {
        Provider::Claude => command.args(["auth", "status", "--json"]),
        Provider::Codex => command.args(["login", "status"]),
    };
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    read_account(provider, &mut command)
}

fn read_account(provider: Provider, command: &mut Command) -> Account {
    let limit = Limit::Prefix(64 * 1024);
    let said = capture(command, STATUS_TIMEOUT, limit, Leftovers::Stop, |_| false);
    let Ok(said) = said else {
        return Account::Unknown;
    };
    match provider {
        Provider::Claude => claude_account(&said.stdout),
        Provider::Codex => codex_account(&said.stderr, &said.stdout),
    }
}

fn claude_account(said: &[u8]) -> Account {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Auth {
        logged_in: bool,
        auth_method: Option<String>,
        api_key_source: Option<String>,
        subscription_type: Option<String>,
    }
    let Ok(auth) = serde_json::from_slice::<Auth>(said) else {
        return Account::Unknown;
    };
    // A key in use decides the billing, even next to a claude.ai sign-in.
    let key = auth.api_key_source.is_some_and(|source| source != "none");
    match auth.auth_method.as_deref() {
        _ if !auth.logged_in => Account::SignedOut,
        _ if key => Account::ApiKey,
        Some("claude.ai") => Account::SignedIn(match auth.subscription_type.as_deref() {
            Some("pro") => Some("Pro"),
            Some("max") => Some("Max"),
            Some("team") => Some("Team"),
            Some("enterprise") => Some("Enterprise"),
            _ => None,
        }),
        Some("api_key" | "api_key_helper") => Account::ApiKey,
        _ => Account::Unknown,
    }
}

/// Codex names no subscription. Warnings and the status can use either stream.
fn codex_account(stderr: &[u8], stdout: &[u8]) -> Account {
    let stderr = String::from_utf8_lossy(stderr);
    let stdout = String::from_utf8_lossy(stdout);
    let mut lines = stderr.lines().chain(stdout.lines()).map(str::trim);
    let account = lines.find_map(|line| match line {
        "Logged in using ChatGPT" => Some(Account::SignedIn(None)),
        "Not logged in" => Some(Account::SignedOut),
        line if line.starts_with("API key configured")
            || line.starts_with("Logged in using an API key") =>
        {
            Some(Account::ApiKey)
        }
        _ => None,
    });
    account.unwrap_or(Account::Unknown)
}

#[cfg(test)]
mod tests {
    use super::{Account, Provider, claude_account, codex_account, command, read_account};
    use std::{
        io::{Read, pipe},
        process::Stdio,
        time::{Duration, Instant},
    };

    #[test]
    fn status_survives_a_child_holding_the_output_pipe_open() {
        let (mut witness, writer) = pipe().expect("a pipe");
        let mut cli = command("/bin/sh".into());
        cli.args(["-c", "sleep 60 & echo 'Logged in using ChatGPT' >&2"])
            .stdout(writer)
            .stderr(Stdio::piped());
        let start = Instant::now();
        let result = read_account(Provider::Codex, &mut cli);
        drop(cli);
        // The sleeper inherits both pipes. Its stdout closes when the group is gone.
        witness.read_to_end(&mut Vec::new()).expect("a closed pipe");
        assert_eq!(result, Account::SignedIn(None));
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn claude_reports_a_subscription_only_for_a_claude_account() {
        let signed_in = |plan: &str| {
            let said = format!(
                r#"{{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty",
                    "email":"someone@example.com","subscriptionType":{plan}}}"#
            );
            claude_account(said.as_bytes())
        };
        for (said, name) in [
            (r#""pro""#, Some("Pro")),
            (r#""max""#, Some("Max")),
            (r#""team""#, Some("Team")),
            (r#""enterprise""#, Some("Enterprise")),
            (r#""someone@example.com""#, None),
            ("null", None),
        ] {
            assert_eq!(signed_in(said), Account::SignedIn(name), "{said}");
        }

        for (said, account) in [
            (
                r#"{"loggedIn":false,"authMethod":"none"}"#,
                Account::SignedOut,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"api_key","apiKeySource":"ANTHROPIC_API_KEY"}"#,
                Account::ApiKey,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"api_key"}"#,
                Account::ApiKey,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"claude.ai","apiKeySource":"/login managed key"}"#,
                Account::ApiKey,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"claude.ai","apiKeySource":"none","subscriptionType":"max"}"#,
                Account::SignedIn(Some("Max")),
            ),
            (
                r#"{"loggedIn":true,"authMethod":"third_party"}"#,
                Account::Unknown,
            ),
            (r#"{"loggedIn":true}"#, Account::Unknown),
            (r#"{"authMethod":"claude.ai"}"#, Account::Unknown),
            ("error: unknown command 'auth'", Account::Unknown),
            ("", Account::Unknown),
        ] {
            assert_eq!(claude_account(said.as_bytes()), account, "{said}");
        }
    }

    #[test]
    fn the_host_socket_keeps_the_account_state_without_the_plan() {
        let signed_in = r#""SignedIn""#;
        assert_eq!(
            serde_json::to_string(&Account::SignedIn(Some("Max"))).unwrap(),
            signed_in
        );
        assert_eq!(
            serde_json::from_str::<Account>(signed_in).unwrap(),
            Account::SignedIn(None)
        );
    }

    #[test]
    fn codex_reports_a_sign_in_without_a_plan() {
        for (said, account) in [
            ("Logged in using ChatGPT\n", Account::SignedIn(None)),
            (
                "WARNING: something else\nLogged in using ChatGPT\n",
                Account::SignedIn(None),
            ),
            ("Not logged in\n", Account::SignedOut),
            ("API key configured - sk-fake***00000\n", Account::ApiKey),
            (
                "Logged in using an API key - sk-fake***00000\n",
                Account::ApiKey,
            ),
            ("Logged in using access token\n", Account::Unknown),
            ("Error checking login status: denied\n", Account::Unknown),
            ("", Account::Unknown),
        ] {
            assert_eq!(
                codex_account(said.as_bytes(), b"warning"),
                account,
                "{said}"
            );
            assert_eq!(
                codex_account(b"warning", said.as_bytes()),
                account,
                "{said}"
            );
        }
    }
}
