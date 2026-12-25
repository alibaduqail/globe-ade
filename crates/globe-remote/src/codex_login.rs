//! One CLI login at a time, owned by the initiating device across socket reconnects.
//! Only an account state and a short-lived user code can leave the worker.
use globe_core::process::{Leftovers, Limit, capture};
use globe_engine::accounts::{Provider, command};
use globe_protocol::{AccountAction, AccountState, LoginCode, Response};
use std::{
    io::{self, BufRead, BufReader, Read},
    process::Stdio,
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Login(Mutex<Option<Job>>);

struct Job {
    owner: String,
    updates: async_channel::Receiver<(AccountState, Option<LoginCode>)>,
    state: AccountState,
    code: Option<LoginCode>,
    started: Instant,
}

impl Login {
    pub(super) fn cancel(&self, device: Option<&str>) {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if slot
            .as_ref()
            .is_some_and(|job| device.is_none_or(|id| id == job.owner))
        {
            *slot = None;
        }
    }

    pub(super) fn request(&self, device: &str, action: AccountAction) -> Response {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(job) = slot.as_mut() {
            while let Ok((state, code)) = job.updates.try_recv() {
                job.state = state;
                job.code = code;
            }
            if job.started.elapsed() >= Duration::from_secs(900) {
                *slot = None;
            } else if job.owner == device {
                if action == AccountAction::Cancel {
                    *slot = None;
                    return reply(AccountState::SignedOut);
                }
                let response = Response::CodexAccount {
                    state: job.state,
                    code: job.code.clone(),
                };
                if !matches!(job.state, AccountState::Checking | AccountState::Waiting) {
                    *slot = None;
                }
                return response;
            } else if matches!(job.state, AccountState::Checking | AccountState::Waiting) {
                return reply(AccountState::Busy);
            } else {
                *slot = None;
            }
        }
        if matches!(action, AccountAction::Cancel | AccountAction::Poll) {
            return reply(AccountState::Failed);
        }
        let (tx, updates) = async_channel::bounded(2);
        if thread::Builder::new()
            .name("codex-account".into())
            .spawn(move || {
                let state = run(action, &tx).unwrap_or(AccountState::Failed);
                let _ = tx.try_send((state, None));
            })
            .is_err()
        {
            return reply(AccountState::Failed);
        }
        *slot = Some(Job {
            owner: device.into(),
            updates,
            state: AccountState::Checking,
            code: None,
            started: Instant::now(),
        });
        reply(AccountState::Checking)
    }
}

fn reply(state: AccountState) -> Response {
    Response::CodexAccount { state, code: None }
}

type Updates = async_channel::Sender<(AccountState, Option<LoginCode>)>;

fn run(action: AccountAction, tx: &Updates) -> Option<AccountState> {
    let Some(program) = Provider::Codex.program() else {
        return Some(AccountState::Missing);
    };
    run_cli(program, action, tx)
}

fn run_cli(
    program: std::path::PathBuf,
    action: AccountAction,
    tx: &Updates,
) -> Option<AccountState> {
    let status = || {
        let mut check = command(program.clone());
        check
            .args(["login", "status"])
            .stderr(Stdio::piped())
            .stdout(Stdio::piped());
        let out = capture(
            &mut check,
            Duration::from_secs(10),
            Limit::Complete(16384),
            Leftovers::Stop,
            || tx.is_closed(),
        )
        .ok()?;
        status_of(&String::from_utf8_lossy(&out.stderr))
            .or_else(|| status_of(&String::from_utf8_lossy(&out.stdout)))
    };
    let state = status()?;
    if action != AccountAction::Login || state != AccountState::SignedOut {
        return Some(state);
    }
    let (reader, writer) = io::pipe().ok()?;
    let mut login = command(program.clone());
    login.args(["login", "--device-auth"]).stdout(writer);
    let sending = tx.clone();
    let (ready, prompt_ready) = async_channel::bounded(1);
    // Read only the bounded prompt; capture handles timeout and process group cleanup.
    let reader = thread::Builder::new()
        .name("codex-code".into())
        .spawn(move || {
            if let Some(code) = prompt(BufReader::new(reader.take(8192))) {
                let _ = sending.try_send((AccountState::Waiting, Some(code)));
                let _ = ready.try_send(());
            }
        })
        .ok()?;
    let first_prompt = Instant::now();
    let result = capture(
        &mut login,
        Duration::from_secs(900),
        Limit::Prefix(0),
        Leftovers::Stop,
        || {
            tx.is_closed()
                || (prompt_ready.is_empty()
                    && (prompt_ready.is_closed()
                        || first_prompt.elapsed() > Duration::from_secs(30)))
        },
    );
    drop(login);
    let _ = reader.join();
    if result.ok()?.status.success() && !prompt_ready.is_empty() {
        status()
    } else {
        None
    }
}

fn status_of(output: &str) -> Option<AccountState> {
    output.lines().find_map(|line| match line.trim() {
        "Logged in using ChatGPT" => Some(AccountState::Chatgpt),
        "Not logged in" => Some(AccountState::SignedOut),
        s if s.starts_with("Logged in using an API key") || s.starts_with("API key configured") => {
            Some(AccountState::ApiKey)
        }
        _ => None,
    })
}

fn prompt(reader: impl BufRead) -> Option<LoginCode> {
    let mut verified = false;
    let mut next = false;
    for line in reader.lines().map_while(Result::ok) {
        let mut plain = String::new();
        let mut escape = false;
        for c in line.chars() {
            if c == '\x1b' {
                escape = true;
            } else if !escape {
                plain.push(c);
            } else if c == 'm' {
                escape = false;
            }
        }
        let text = plain.trim();
        if next && !text.is_empty() {
            return LoginCode::try_from(text.to_owned()).ok();
        }
        verified |= text == "https://auth.openai.com/codex/device";
        next |= verified && text.starts_with("2. Enter this one-time code");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_rechecks_status_after_the_provider_approves() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("codex");
        globe_testing::script(
            &program,
            r#"#!/bin/sh
set -eu
case "$*" in
  "login status")
    if [ -f "$0.session" ]; then
      echo "Logged in using ChatGPT" >&2
    else
      echo "Not logged in" >&2
      exit 1
    fi ;;
  "login --device-auth")
    printf 'https://auth.openai.com/codex/device\n2. Enter this one-time code\nABCD-1234\n'
    touch "$0.session" ;;
  *) exit 2 ;;
esac
"#,
        );
        let (tx, updates) = async_channel::bounded(2);
        assert_eq!(
            run_cli(program.clone(), AccountAction::Status, &tx),
            Some(AccountState::SignedOut)
        );
        assert!(updates.is_empty());
        assert_eq!(
            run_cli(program.clone(), AccountAction::Login, &tx),
            Some(AccountState::Chatgpt)
        );
        let (state, code) = updates.try_recv().unwrap();
        assert_eq!(state, AccountState::Waiting);
        assert_eq!(code.unwrap().expose(), "ABCD-1234");
        assert_eq!(
            run_cli(program, AccountAction::Login, &tx),
            Some(AccountState::Chatgpt)
        );
        assert!(updates.is_empty());
    }

    #[test]
    fn only_the_owner_can_read_or_cancel_a_pending_login() {
        let (tx, updates) = async_channel::bounded(2);
        let login = Login(Mutex::new(Some(Job {
            owner: "alice".into(),
            updates,
            state: AccountState::Waiting,
            code: Some(LoginCode::try_from("ABCD-1234".to_string()).unwrap()),
            started: Instant::now(),
        })));
        login.cancel(Some("bob"));
        for action in [
            AccountAction::Poll,
            AccountAction::Cancel,
            AccountAction::Login,
        ] {
            assert!(matches!(
                login.request("bob", action),
                Response::CodexAccount {
                    state: AccountState::Busy,
                    code: None
                }
            ));
        }
        assert!(matches!(
            login.request("alice", AccountAction::Poll),
            Response::CodexAccount {
                state: AccountState::Waiting,
                code: Some(_)
            }
        ));
        login.cancel(Some("alice"));
        assert!(tx.is_closed());
    }

    #[test]
    fn only_the_device_prompt_can_supply_a_code() {
        let url = "https://auth.openai.com/codex/device";
        let input = format!(
            "warning\n \x1b[94m{url}\x1b[0m\n2. Enter this one-time code (expires in 15 minutes)\n   \x1b[94mABCD-1234\x1b[0m\n"
        );
        let code = prompt(input.as_bytes()).unwrap();
        assert_eq!(code.expose(), "ABCD-1234");
        assert!(!format!("{code:?}").contains("ABCD"));
        assert!(prompt(input.replace(url, "https://example.org").as_bytes()).is_none());
        assert!(prompt(input.replace("ABCD-1234", "private key here").as_bytes()).is_none());
    }
}
