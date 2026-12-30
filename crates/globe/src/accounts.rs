//! Reads and starts sign-ins through the official Claude Code and Codex CLIs.
//!
//! Their output can hold an email address or part of a key. None of it leaves this file.
pub(crate) mod maintenance;

use globe_core::{
    login_shell,
    process::{Leftovers, Limit, capture},
};
pub(crate) use globe_engine::accounts::Provider;
#[cfg(test)]
use globe_engine::accounts::command;
use serde::Deserialize;
use std::{
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const STATUS_TIMEOUT: Duration = Duration::from_secs(10);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const OUTPUT_LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// The CLI is in no folder that the user's shell or Globe looks in.
    Missing,
    SignedOut,
    /// Signed in with a subscription account. Holds the plan name when the CLI reports a known one.
    SignedIn(Option<&'static str>),
    /// Requests are billed to an API key, even if a subscription is also signed in.
    ApiKey,
    /// The CLI failed, timed out, or reported a sign-in this file does not know.
    Unavailable,
}

fn installed(provider: Provider) -> Option<PathBuf> {
    login_shell::wait();
    provider.program().or_else(|| {
        // An installer can have added its folder to the user's PATH since.
        login_shell::learn();
        login_shell::wait();
        provider.program()
    })
}

/// Whether a CLI that was missing has been installed since. It starts nothing, so
/// it can be asked every few seconds.
pub(crate) fn arrived(provider: Provider) -> bool {
    provider.program().is_some()
}

/// Blocks for up to half a minute. Call it off the main thread.
pub(crate) fn status(provider: Provider) -> Status {
    let Some(program) = installed(provider) else {
        return Status::Missing;
    };
    let Ok(mut command) = provider.command(program) else {
        return Status::Unavailable;
    };
    let parse: fn(&str) -> Status = match provider {
        Provider::Acp => return Status::Unavailable,
        Provider::Claude => {
            command
                .args(["auth", "status", "--json"])
                .stdout(Stdio::piped());
            claude_status
        }
        Provider::Codex => {
            command.args(["login", "status"]).stderr(Stdio::piped());
            codex_status
        }
    };
    run(&mut command, STATUS_TIMEOUT, &AtomicBool::new(false))
        .map_or(Status::Unavailable, |text| parse(&text))
}

/// Opens the browser sign-in and blocks until it ends, 10 minutes pass, or `cancelled` is set.
///
/// Only offered for a signed-out tool. Cancelling never signs out an existing account.
pub(crate) fn login(provider: Provider, cancelled: &AtomicBool) -> Status {
    let Some(program) = provider.program() else {
        return Status::Missing;
    };
    let Ok(mut command) = provider.command(program) else {
        return Status::Unavailable;
    };
    match provider {
        Provider::Claude => command.args(["auth", "login", "--claudeai"]),
        Provider::Codex => command.arg("login"),
        Provider::Acp => return Status::Unavailable,
    };
    // Claude Code can also read a pasted code. An open pipe never signals end of input to it.
    command.stdin(Stdio::piped());
    run(&mut command, LOGIN_TIMEOUT, cancelled);
    if cancelled.load(Ordering::Relaxed) {
        Status::SignedOut
    } else {
        status(provider)
    }
}

/// Returns what the command wrote to its piped stream, whatever its exit code.
///
/// Returns `None` if it did not start, was cancelled, or ran out of time.
fn run(command: &mut Command, timeout: Duration, cancelled: &AtomicBool) -> Option<String> {
    let output = capture(
        command,
        timeout,
        Limit::Prefix(OUTPUT_LIMIT),
        Leftovers::Stop,
        |_| cancelled.load(Ordering::Relaxed),
    )
    .ok()?;
    let bytes = if output.stdout.is_empty() {
        output.stderr
    } else {
        output.stdout
    };
    String::from_utf8(bytes).ok()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeAuth {
    logged_in: bool,
    auth_method: Option<String>,
    api_key_source: Option<String>,
    subscription_type: Option<String>,
}

fn claude_status(text: &str) -> Status {
    let Ok(auth) = serde_json::from_str::<ClaudeAuth>(text) else {
        return Status::Unavailable;
    };
    if !auth.logged_in {
        return Status::SignedOut;
    }
    // A key in use decides the billing, even next to a claude.ai sign-in.
    if auth.api_key_source.is_some_and(|source| source != "none") {
        return Status::ApiKey;
    }
    match auth.auth_method.as_deref() {
        Some("claude.ai") => Status::SignedIn(match auth.subscription_type.as_deref() {
            Some("pro") => Some("Pro"),
            Some("max") => Some("Max"),
            Some("team") => Some("Team"),
            Some("enterprise") => Some("Enterprise"),
            _ => None,
        }),
        Some("api_key" | "api_key_helper") => Status::ApiKey,
        _ => Status::Unavailable,
    }
}

/// Codex does not report a plan. Warnings can come before the status line.
fn codex_status(text: &str) -> Status {
    text.lines()
        .find_map(|line| match line.trim() {
            "Logged in using ChatGPT" => Some(Status::SignedIn(None)),
            "Not logged in" => Some(Status::SignedOut),
            line if line.starts_with("API key configured")
                || line.starts_with("Logged in using an API key") =>
            {
                Some(Status::ApiKey)
            }
            _ => None,
        })
        .unwrap_or(Status::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::{Status, claude_status, codex_status, command, run};
    use std::{
        io::{Read, pipe},
        process::Stdio,
        sync::atomic::{AtomicBool, Ordering},
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn claude_reports_a_subscription_only_for_a_claude_account() {
        let signed_in = |plan: &str| {
            claude_status(&format!(
                r#"{{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty",
                    "email":"someone@example.com","subscriptionType":{plan}}}"#
            ))
        };
        assert_eq!(signed_in(r#""pro""#), Status::SignedIn(Some("Pro")));
        assert_eq!(signed_in(r#""max""#), Status::SignedIn(Some("Max")));
        assert_eq!(signed_in(r#""team""#), Status::SignedIn(Some("Team")));
        assert_eq!(
            signed_in(r#""enterprise""#),
            Status::SignedIn(Some("Enterprise"))
        );
        assert_eq!(
            signed_in(r#""someone@example.com""#),
            Status::SignedIn(None)
        );
        assert_eq!(signed_in("null"), Status::SignedIn(None));

        for (text, expected) in [
            (
                r#"{"loggedIn":false,"authMethod":"none"}"#,
                Status::SignedOut,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"api_key","apiKeySource":"ANTHROPIC_API_KEY"}"#,
                Status::ApiKey,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"claude.ai","apiKeySource":"/login managed key"}"#,
                Status::ApiKey,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"claude.ai","apiKeySource":"none","subscriptionType":"max"}"#,
                Status::SignedIn(Some("Max")),
            ),
            (
                r#"{"loggedIn":true,"authMethod":"third_party"}"#,
                Status::Unavailable,
            ),
            (r#"{"loggedIn":true}"#, Status::Unavailable),
            (r#"{"authMethod":"claude.ai"}"#, Status::Unavailable),
            ("error: unknown command 'auth'", Status::Unavailable),
            ("", Status::Unavailable),
        ] {
            assert_eq!(claude_status(text), expected, "{text}");
        }
    }

    #[test]
    fn codex_reports_a_sign_in_without_a_plan() {
        for (text, expected) in [
            ("Logged in using ChatGPT\n", Status::SignedIn(None)),
            (
                "WARNING: something else\nLogged in using ChatGPT\n",
                Status::SignedIn(None),
            ),
            ("Not logged in\n", Status::SignedOut),
            ("API key configured - sk-fake***00000\n", Status::ApiKey),
            (
                "Logged in using an API key - sk-fake***00000\n",
                Status::ApiKey,
            ),
            ("Logged in using access token\n", Status::Unavailable),
            ("Error checking login status: denied\n", Status::Unavailable),
            ("", Status::Unavailable),
        ] {
            assert_eq!(codex_status(text), expected, "{text}");
        }
    }

    #[test]
    fn a_command_returns_its_output_unless_it_was_already_cancelled() {
        let echo = |cancelled| {
            run(
                command("/bin/echo".into())
                    .arg("hello")
                    .stdout(Stdio::piped()),
                Duration::from_secs(10),
                &AtomicBool::new(cancelled),
            )
        };
        assert_eq!(echo(false).as_deref(), Some("hello\n"));
        assert_eq!(echo(true), None);
    }

    #[test]
    fn output_stops_at_the_limit_even_if_the_command_keeps_writing() {
        let result = run(
            command("/usr/bin/yes".into())
                .arg("x")
                .stdout(Stdio::piped()),
            Duration::from_secs(30),
            &AtomicBool::new(false),
        );
        assert_eq!(result.unwrap().len(), 64 * 1024);
    }

    #[test]
    fn status_survives_a_child_holding_the_output_pipe_open() {
        let (mut witness, writer) = pipe().expect("a pipe");
        let mut cli = command("/bin/sh".into());
        cli.args(["-c", "sleep 60 & echo 'Logged in using ChatGPT' >&2"])
            .stdout(writer)
            .stderr(Stdio::piped());
        let start = Instant::now();
        let result = run(&mut cli, Duration::from_secs(30), &AtomicBool::new(false));
        drop(cli);
        // The sleeper inherits both pipes. Its stdout closes when the group is gone.
        witness.read_to_end(&mut Vec::new()).expect("a closed pipe");
        assert_eq!(result.as_deref(), Some("Logged in using ChatGPT\n"));
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    /// `time` starts `sleep` as its own child, like the npm wrapper does with the real CLI.
    /// Both hold the pipe, so it closes only when both are gone.
    fn assert_stops_everything(timeout: Duration, cancel_after: Option<Duration>) {
        let (mut reader, writer) = pipe().expect("a pipe");
        let cancelled = AtomicBool::new(false);
        let start = Instant::now();
        thread::scope(|scope| {
            if let Some(delay) = cancel_after {
                let cancelled = &cancelled;
                scope.spawn(move || {
                    thread::sleep(delay);
                    cancelled.store(true, Ordering::Relaxed);
                });
            }
            let mut sleeper = command("/usr/bin/time".into());
            sleeper.args(["/bin/sleep", "30"]).stdout(writer);
            assert_eq!(run(&mut sleeper, timeout, &cancelled), None);
        });
        reader.read_to_end(&mut Vec::new()).expect("a closed pipe");
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_timeout_stops_the_command_and_its_children() {
        assert_stops_everything(Duration::from_millis(300), None);
    }

    #[test]
    fn cancelling_stops_the_command_and_its_children() {
        assert_stops_everything(Duration::from_secs(60), Some(Duration::from_millis(300)));
    }
}
