//! What `globe-server status` says.

use crate::{Outcome, agents, ask, join, service, service::Boot, update};
use globe_engine::accounts::Provider;
use globe_host::{
    Spaces,
    connect::{self, Fix, State},
    phone::computer_name,
    server::{self, Account, Answer, Ask},
};
use std::path::Path;

pub fn show(data: &Path) -> Outcome {
    let answer = ask(data, &Ask::Status)?;
    let boot = service::boot();
    if let Some(Answer::Status(status)) = &answer {
        println!("Globe {} runs. {}", status.version, agents(status.working));
        if !update::is_installed(status) {
            println!(
                "Version {} is installed. To finish changing versions: globe-server up",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }
        println!(
            "{}",
            match boot {
                Boot::Always => "It starts by itself when the machine does.",
                Boot::LoggedIn => service::LINGER,
                Boot::Never =>
                    "It doesn't start by itself when the machine does. `globe-server up` sets \
                     that up.",
            }
        );
        println!("{}", connection(data, &status.connect));
    } else {
        println!("Globe doesn't run. To start it: globe-server up");
    }
    match Spaces::open(data) {
        Ok(spaces) if spaces.folders().is_empty() => {
            println!("No spaces yet. To add one: globe-server add <folder>");
        }
        Ok(spaces) => {
            println!("Spaces:");
            for folder in spaces.folders() {
                let gone = if folder.is_dir() {
                    ""
                } else {
                    " (the folder is not there)"
                };
                println!("  {}{gone}", folder.display());
            }
        }
        Err(why) => println!("{why}"),
    }
    show_accounts(data)
}

fn connection(data: &Path, status: &connect::Status) -> String {
    let name = computer_name(data);
    let who = join::who(status);
    let text = match &status.state {
        State::NotSetUp => join::NO_RELAY.into(),
        State::On => {
            format!("Globe Connect is on{who}. Your other devices show this server as \"{name}\".")
        }
        State::Off => "Globe Connect is switched off. To turn it on: globe-server up".into(),
        State::Connecting => format!("Globe Connect is connecting{who}."),
        State::Leaving => "This server is leaving Globe Connect.".into(),
        State::Trouble { why, fix } => {
            let fix = match fix {
                Fix::Wait => "",
                Fix::Update => " To update: globe-server update",
                Fix::JoinAgain => " To join again: globe-server up",
            };
            format!("Globe Connect{who} has a problem. {why}{fix}")
        }
        State::SignedOut => {
            "This server is not on Globe Connect. To join it: globe-server up".into()
        }
        State::SigningIn { .. }
        | State::Waiting
        | State::Compare { .. }
        | State::Confirmed { .. } => {
            "This server is joining Globe Connect. To go on: globe-server up".into()
        }
    };
    match &status.notice {
        Some(notice) => format!("{text}\n{notice}"),
        None => text,
    }
}

pub fn show_accounts(data: &Path) -> Outcome {
    let accounts = match ask(data, &Ask::Accounts)? {
        Some(Answer::Accounts(accounts)) => accounts,
        _ => server::accounts(),
    };
    for (provider, account) in accounts {
        let (install, sign_in) = match provider {
            Provider::Claude => (
                "curl -fsSL https://claude.ai/install.sh | bash",
                "claude auth login",
            ),
            Provider::Codex => (
                "curl -fsSL https://chatgpt.com/codex/install.sh | sh",
                "codex login --device-auth",
            ),
            Provider::Acp => continue,
        };
        let says = match account {
            Account::SignedIn(_) => "signed in.".into(),
            Account::ApiKey => "uses an API key, which is billed for what agents do.".into(),
            Account::SignedOut => format!("not signed in. To sign in: {sign_in}"),
            Account::Missing => {
                format!("not in /usr/local/bin, /usr/bin or ~/.local/bin. To install it: {install}")
            }
            Account::Unknown => {
                format!("installed, but doesn't say whether it is signed in. Try: {sign_in}")
            }
        };
        println!("{}: {says}", provider.name());
    }
    Ok(())
}
