//! Reads and starts sign-ins through the official Claude Code and Codex CLIs.
//!
//! Their output can hold an email address or part of a key. None of it leaves this file.

use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

const STATUS_TIMEOUT: Duration = Duration::from_secs(10);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_millis(50);
const OUTPUT_LIMIT: u64 = 64 * 1024;
const CHILD_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Provider {
    #[default]
    Claude,
    Codex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// The CLI is not in a trusted install location.
    Missing,
    SignedOut,
    /// Signed in with a subscription account. Holds the plan name when the CLI reports a known one.
    SignedIn(Option<&'static str>),
    /// Requests are billed to an API key, even if a subscription is also signed in.
    ApiKey,
    /// The CLI failed, timed out, or reported a sign-in this file does not know.
    Unavailable,
}

impl Provider {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    /// Blocks for up to 10 seconds. Call it off the main thread.
    pub(crate) fn status(self) -> Status {
        let Some(program) = self.program() else {
            return Status::Missing;
        };
        let mut command = command(program);
        let parse: fn(&str) -> Status = match self {
            Self::Claude => {
                command
                    .args(["auth", "status", "--json"])
                    .stdout(Stdio::piped());
                claude_status
            }
            Self::Codex => {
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
    pub(crate) fn login(self, cancelled: &AtomicBool) -> Status {
        let Some(program) = self.program() else {
            return Status::Missing;
        };
        let mut command = command(program);
        match self {
            Self::Claude => command.args(["auth", "login", "--claudeai"]),
            Self::Codex => command.arg("login"),
        };
        // Claude Code can also read a pasted code. An open pipe never signals end of input to it.
        command.stdin(Stdio::piped());
        run(&mut command, LOGIN_TIMEOUT, cancelled);
        if cancelled.load(Ordering::Relaxed) {
            Status::SignedOut
        } else {
            self.status()
        }
    }

    pub(crate) fn program(self) -> Option<PathBuf> {
        let name = match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        };
        ["/opt/homebrew/bin", "/usr/local/bin"]
            .into_iter()
            .map(PathBuf::from)
            .chain(dirs::home_dir().map(|home| home.join(".local/bin")))
            .map(|folder| folder.join(name))
            .find(|path| path.is_absolute() && path.is_file())
    }
}

/// Runs from `/` so the CLI cannot pick up a project's settings.
pub(crate) fn command(program: PathBuf) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir("/")
        .env("PWD", "/")
        .env("PATH", CHILD_PATH)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Returns what the command wrote to its piped stream, whatever its exit code.
///
/// Returns `None` if it did not start, was cancelled, or ran out of time.
fn run(command: &mut Command, timeout: Duration, cancelled: &AtomicBool) -> Option<String> {
    if cancelled.load(Ordering::Relaxed) {
        return None;
    }
    let deadline = Instant::now() + timeout;
    let mut child = command.process_group(0).spawn().ok()?;
    let output = match (child.stdout.take(), child.stderr.take()) {
        (Some(stdout), _) => Some(drain(stdout)),
        (None, Some(stderr)) => Some(drain(stderr)),
        (None, None) => None,
    };
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if !cancelled.load(Ordering::Relaxed) && Instant::now() < deadline => {
                thread::sleep(POLL);
            }
            _ => {
                stop(&mut child);
                return None;
            }
        }
    }
    match output {
        Some(text) => text
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok(),
        None => Some(String::new()),
    }
}

/// Reads on its own thread, so a process that keeps the pipe open cannot block the caller.
fn drain(stream: impl Read + Send + 'static) -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut text = String::new();
        if stream.take(OUTPUT_LIMIT).read_to_string(&mut text).is_ok() {
            let _ = sender.send(text);
        }
    });
    receiver
}

/// Kills the whole process group. An npm install runs the real CLI as a child of a wrapper, and
/// that child would keep the sign-in port open.
pub(crate) fn stop(child: &mut Child) {
    let _ = Command::new("/bin/kill")
        .args(["-KILL", &format!("-{}", child.id())])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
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
