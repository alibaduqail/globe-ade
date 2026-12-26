//! Starts a sign-in through the official Claude Code and Codex CLIs.

use globe_core::{
    login_shell,
    process::{Leftovers, Limit, capture},
};
pub(crate) use globe_engine::accounts::{Account, Provider};
use std::{
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
pub(crate) fn arrived(provider: Provider) -> bool {
    provider.program().is_some()
}

pub(crate) fn account(provider: Provider) -> Account {
    login_shell::wait();
    if !arrived(provider) {
        login_shell::learn();
        login_shell::wait();
    }
    globe_engine::accounts::account(provider)
}

/// Opens the browser sign-in and blocks until it ends, 10 minutes pass, or `cancelled` is set.
///
/// Only offered for a signed-out tool. Cancelling never signs out an existing account.
pub(crate) fn login(provider: Provider, cancelled: &AtomicBool) -> Account {
    let Some(program) = provider.program() else {
        return Account::Missing;
    };
    let mut command = globe_engine::accounts::command(program);
    match provider {
        Provider::Claude => command.args(["auth", "login", "--claudeai"]),
        Provider::Codex => command.arg("login"),
    };
    // Claude Code can also read a pasted code. An open pipe never signals end of input to it.
    command.stdin(Stdio::piped());
    let cancelled = || cancelled.load(Ordering::Relaxed);
    // However it ended, the CLI's own word on the account counts.
    let _ = capture(
        &mut command,
        LOGIN_TIMEOUT,
        Limit::Prefix(0),
        Leftovers::Stop,
        |_| cancelled(),
    );
    if cancelled() {
        Account::SignedOut
    } else {
        account(provider)
    }
}
