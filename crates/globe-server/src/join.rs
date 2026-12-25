//! Joining Globe Connect in a terminal, and leaving it.

use crate::{Outcome, ask, runs};
use globe_host::{
    connect::{self, Fix, State, Status},
    phone::computer_name,
    server::{self, Answer, Ask},
};
use qrcode::{QrCode, render::unicode::Dense1x2};
use std::{
    io::{self, BufRead, IsTerminal, Write},
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub const NO_RELAY: &str = "This build has no Globe Connect yet.";
const STOPPED: &str = "Globe stopped meanwhile. Run `globe-server up` again.";
/// An answer this soon after a new code came was meant for the one before.
const TOO_SOON: Duration = Duration::from_secs(1);

enum Event {
    Status(Status),
    /// What the person typed. Nothing once nobody can type.
    Typed(Option<String>),
    /// The host is gone.
    Lost,
}

/// The code that the person is asked about.
struct Question {
    round: u64,
    since: Instant,
    /// It took the place of one that wasn't answered.
    replaced: bool,
}

/// ` as octocat`, when the name is known.
pub fn who(status: &Status) -> String {
    let who = status.who.as_ref();
    who.map_or(String::new(), |who| format!(" as {who}"))
}

fn tell(data: &Path, asked: connect::Ask) -> Outcome {
    match ask(data, &Ask::Connect(asked))? {
        Some(_) => Ok(()),
        None => Err(STOPPED.into()),
    }
}

/// Every status from now on, and what the person types.
fn events(data: &Path) -> Outcome<mpsc::Receiver<Event>> {
    let statuses = server::ask(data, &Ask::Follow).map_err(|_| STOPPED)?;
    let (sender, events) = mpsc::channel();
    let typed = sender.clone();
    thread::spawn(move || {
        for answer in statuses {
            if let Answer::Connect(status) = answer {
                let _ = sender.send(Event::Status(status));
            }
        }
        let _ = sender.send(Event::Lost);
    });
    // It ends with the process.
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            let _ = typed.send(Event::Typed(Some(line.trim().to_ascii_lowercase())));
        }
        let _ = typed.send(Event::Typed(None));
    });
    Ok(events)
}

/// A code that a camera can read, whatever colors the terminal has.
fn show_qr(link: &str) {
    if !io::stdout().is_terminal() {
        return;
    }
    if let Ok(code) = QrCode::new(link) {
        let picture = code
            .render::<Dense1x2>()
            .dark_color(Dense1x2::Dark)
            .light_color(Dense1x2::Light)
            .build();
        for line in picture.lines() {
            println!("\x1b[30;107m{line}\x1b[0m");
        }
    }
}

/// `482913` as `482 913`.
fn spaced(code: &str) -> String {
    let digits: String = code.chars().filter(char::is_ascii_digit).collect();
    match digits.split_at_checked(3) {
        Some((first, last)) => format!("{first} {last}"),
        None => digits,
    }
}

fn prompt() {
    print!("Does it show the same numbers? [y/n] ");
    let _ = io::stdout().flush();
}

/// Brings this server onto Globe Connect, or says that it is there already.
/// Goes on where an earlier try stopped.
pub fn join(data: &Path) -> Outcome<String> {
    let events = events(data)?;
    // This run, or an earlier one, asked to join.
    let mut joining = false;
    let mut shown = State::Leaving;
    // What went wrong before this run is not news.
    let mut notice: Option<Option<String>> = None;
    let mut question: Option<Question> = None;
    let mut nobody = false;
    loop {
        let status = match events.recv() {
            Ok(Event::Status(status)) => status,
            Ok(Event::Typed(None)) => {
                nobody = true;
                if question.is_some() {
                    return Err(cancel(data));
                }
                continue;
            }
            Ok(Event::Typed(Some(typed))) => {
                if let Some(asked) = &question {
                    let late = asked.replaced && asked.since.elapsed() < TOO_SOON;
                    match typed.as_str() {
                        _ if late => prompt(),
                        "y" | "yes" => {
                            tell(data, connect::Ask::CodesMatch(asked.round))?;
                            question = None;
                        }
                        "n" | "no" => {
                            tell(data, connect::Ask::CodesDiffer)?;
                            question = None;
                        }
                        _ => prompt(),
                    }
                }
                continue;
            }
            Ok(Event::Lost) | Err(_) => return Err(STOPPED.into()),
        };
        let before = notice.replace(status.notice.clone());
        let news = status.notice.clone();
        let news = news.filter(|_| before.is_some_and(|before| before != status.notice));
        // Such as a refusal on the other device, in the middle of the question.
        if question.is_some() && !matches!(status.state, State::Compare { .. }) {
            println!();
            question = None;
        }
        let failed = joining && matches!(status.state, State::SignedOut);
        if let Some(news) = &news
            && !failed
        {
            println!("{news}");
        }
        if status.state == shown {
            continue;
        }
        match &status.state {
            State::NotSetUp => {
                return Ok(format!(
                    "{NO_RELAY} Everything else is set up, and `globe-server up` joins it once \
                     there is."
                ));
            }
            State::SignedOut if joining => {
                return Err(status
                    .notice
                    .unwrap_or_else(|| "Joining was given up.".into()));
            }
            State::SignedOut => {
                joining = true;
                tell(data, connect::Ask::SignIn)?;
            }
            State::SigningIn { link } => {
                joining = true;
                println!("Open this on your phone or computer to sign in:\n  {link}");
                show_qr(link);
            }
            State::Waiting => {
                joining = true;
                if !matches!(shown, State::Compare { .. } | State::Confirmed { .. }) {
                    println!("Signed in{}.", who(&status));
                    println!("Approve \"{}\" on your phone or computer.", computer_name());
                }
            }
            State::Compare {
                round, code, by, ..
            } => {
                joining = true;
                if question.as_ref().is_none_or(|asked| asked.round != *round) {
                    if question.is_some() {
                        println!();
                    }
                    let by = by.as_ref().map(|by| format!("\"{by}\""));
                    let by = by.as_deref().unwrap_or("Your other device");
                    println!("{by} should show: {}", spaced(code));
                    if nobody {
                        return Err(cancel(data));
                    }
                    question = Some(Question {
                        round: *round,
                        since: Instant::now(),
                        replaced: question.is_some(),
                    });
                    prompt();
                }
            }
            State::Confirmed { .. } => println!("Now approve it there."),
            State::Off => tell(data, connect::Ask::Switch(true))?,
            State::Connecting | State::Leaving => {}
            State::On => {
                return Ok(format!("This server is on Globe Connect{}.", who(&status)));
            }
            State::Trouble { why, fix } => {
                println!("{why}");
                match fix {
                    Fix::Wait => return Ok(format!("This server has joined{}.", who(&status))),
                    Fix::Update => return Err("To update: globe-server update".into()),
                    Fix::JoinAgain => {
                        joining = true;
                        tell(data, connect::Ask::SignIn)?;
                    }
                }
            }
        }
        shown = status.state;
    }
}

fn cancel(data: &Path) -> String {
    let _ = tell(data, connect::Ask::Cancel);
    "\nGlobe has to ask you about the numbers. Run `globe-server up` in a terminal.".into()
}

/// Off Globe Connect, with the keys deleted.
pub fn leave(data: &Path) -> Outcome {
    if !runs(data) {
        return Err(
            "Globe doesn't run, so it can't tell your other devices. Start it first: \
             globe-server up"
                .into(),
        );
    }
    let statuses = server::ask(data, &Ask::Follow).map_err(|_| STOPPED)?;
    let mut asked = false;
    for answer in statuses {
        let Answer::Connect(status) = answer else {
            continue;
        };
        match status.state {
            State::NotSetUp => {
                println!("{NO_RELAY}");
                return Ok(());
            }
            State::SignedOut => {
                if let Some(notice) = status.notice.filter(|_| asked) {
                    println!("{notice}");
                }
                println!(
                    "This server is not on Globe Connect{}.",
                    if asked {
                        " any more. Its keys are deleted"
                    } else {
                        ""
                    }
                );
                return Ok(());
            }
            State::Leaving => asked = true,
            // Not joined yet, so there is only a request to take back.
            State::SigningIn { .. }
            | State::Waiting
            | State::Compare { .. }
            | State::Confirmed { .. } => tell(data, connect::Ask::Cancel)?,
            _ if !asked => {
                asked = true;
                tell(data, connect::Ask::Leave)?;
            }
            _ => {}
        }
    }
    Err(STOPPED.into())
}
