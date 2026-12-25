//! What the window says of Globe Connect. The phone app says the same things in
//! `mobile/src/present-connect.ts`, so that both sides of a question read alike.
//! Nothing here has a side effect.

use globe_connect::list::Kind;
use globe_host::connect::{Ask, Device, Fix, Request, State};

/// Says what the host says in words for a person.
pub(super) fn plain(text: &str) -> String {
    const WORDS: &[(&str, &str)] = &[
        (" and its keys are deleted", ""),
        (" Its keys are deleted.", ""),
        ("keys for Globe Connect", "keys"),
        (
            "this computer’s keys",
            "what this computer keeps for Globe Connect",
        ),
        ("Globe’s relay", "Globe Connect"),
        ("its relay", "Globe Connect"),
        ("The relay", "Globe Connect"),
        ("the relay", "Globe Connect"),
    ];
    let start = text.to_owned();
    WORDS
        .iter()
        .fold(start, |text, (from, to)| text.replace(from, to))
}

/// Whether the browser may open this address to sign in. `page` is where the
/// sign-in of this build is.
pub(super) fn may_open(link: &str, page: Option<&str>) -> bool {
    if !link.chars().all(|c| c.is_ascii_graphic()) {
        return false;
    }
    let ours = page.and_then(|page| link.strip_prefix(page));
    if ours.is_some_and(|rest| rest.starts_with('?')) {
        return true;
    }
    // A practice one on this computer. After the name comes a port and nothing
    // else, since `localhost.example` and `localhost:1@example` are elsewhere.
    let local = ["http://localhost", "http://127.0.0.1"];
    let rest = local.iter().find_map(|local| link.strip_prefix(local));
    let host = rest.and_then(|rest| rest.split_once('/'));
    host.is_some_and(|(port, _)| {
        port.is_empty()
            || port
                .strip_prefix(':')
                .is_some_and(|port| port.parse::<u16>().is_ok())
    })
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Phone => "Phone",
        Kind::Computer => "Computer",
        Kind::Server => "Server",
    }
}

/// What to call a device. A name can be empty.
pub(super) fn name(name: &str, of: Kind) -> String {
    match name {
        "" => format!("{} without a name", kind(of)),
        name => name.into(),
    }
}

/// What a person lets a device do by approving it.
pub(super) fn powers(kind: Kind) -> &'static str {
    match kind {
        Kind::Phone => {
            "This phone will be able to read every thread and approve commands on every computer."
        }
        Kind::Computer => {
            "This computer will be able to read every thread and approve commands on every \
             computer."
        }
        Kind::Server => {
            "Your phones and computers will be able to open this server. It can’t open or approve \
             anything itself."
        }
    }
}

/// `123456` as a person reads it.
pub(super) fn code(code: &str) -> String {
    match (code.get(..3), code.get(3..)) {
        (Some(first), Some(last)) if code.len() == 6 => format!("{first} {last}"),
        _ => code.into(),
    }
}

/// The digits one by one, for who listens.
pub(super) fn spoken(code: &str) -> String {
    let digits = code.chars().filter(char::is_ascii_digit);
    digits.map(String::from).collect::<Vec<_>>().join(", ")
}

/// The step of joining that is under way. Below `name`, if there is one, comes
/// `text`, as in "Phone" and "has to show this code too:".
#[derive(Debug, PartialEq)]
pub(super) struct Step<'a> {
    pub title: &'static str,
    pub name: Option<&'a str>,
    pub text: &'static str,
    pub code: Option<&'a str>,
}

pub(super) fn joining(state: &State) -> Option<Step<'_>> {
    let step = |title, text| Step {
        title,
        name: None,
        text,
        code: None,
    };
    Some(match state {
        State::SigningIn { .. } => step(
            "Sign in with the browser",
            "Then come back here. This computer goes on by itself.",
        ),
        State::Waiting => step(
            "Approve this computer",
            "Open Globe on one of your other phones or computers. It asks whether to let this \
             computer in.",
        ),
        State::Compare {
            code, by, approved, ..
        } => Step {
            title: "Is it the same code?",
            name: by.as_deref(),
            text: match (by, approved) {
                (Some(_), false) => "has to show this code too:",
                (Some(_), true) => "approved this computer. It has to show this code too:",
                (None, false) => "Your other device has to show this code too:",
                (None, true) => {
                    "Your other device approved this computer. It has to show this code too:"
                }
            },
            code: Some(code),
        },
        State::Confirmed { code, .. } => Step {
            code: Some(code),
            ..step(
                "Approve it there too",
                "Now approve this computer on the other device. If its screen was closed, stop \
                 here and sign in again.",
            )
        },
        _ => return None,
    })
}

/// How a computer stands that has joined.
#[derive(Debug, PartialEq)]
pub(super) struct Standing {
    pub on: bool,
    pub text: String,
    pub warning: bool,
    /// The one next step, if a button can do it.
    pub next: Option<(&'static str, Ask)>,
}

pub(super) fn standing(state: &State) -> Option<Standing> {
    let calm = |on, text: &str| Standing {
        on,
        text: text.into(),
        warning: false,
        next: None,
    };
    Some(match state {
        State::Off => calm(
            false,
            "Off. No device reaches this computer over Globe Connect.",
        ),
        State::Connecting => calm(true, "Connecting…"),
        State::On => calm(
            true,
            "On. Your phones and computers can reach this computer.",
        ),
        State::Trouble { why, fix } => Standing {
            on: true,
            text: plain(why),
            warning: true,
            next: match fix {
                Fix::Wait => Some(("Try now", Ask::Retry)),
                // `why` says to update, and nothing here can do it.
                Fix::Update => None,
                Fix::JoinAgain => Some(("Join again", Ask::SignIn)),
            },
        },
        _ => return None,
    })
}

/// What a device is, and how it stands. The name of another device comes last,
/// where it is cut if there is no room.
pub(super) fn device_status(device: &Device, state: &State) -> String {
    if device.removing {
        return "Removed here. Your other devices don’t know it yet.".into();
    }
    let on = match (device.this, device.connected || device.online, state) {
        (true, ..) => "",
        (_, true, _) => "on",
        // Nobody says it of a phone, nor of any device while this one is away.
        (_, false, State::On) if device.kind != Kind::Phone => "off",
        _ => "",
    };
    let what = if device.this {
        "This computer"
    } else {
        kind(device.kind)
    };
    let by = device.added_by.as_ref();
    let by = by.map(|by| format!("approved by {by}")).unwrap_or_default();
    let parts = [what, on, &by].into_iter().filter(|part| !part.is_empty());
    parts.collect::<Vec<_>>().join(", ")
}

/// The question before a device goes.
#[derive(Debug, PartialEq)]
pub(super) struct Removal {
    pub name: String,
    pub text: &'static str,
    /// Stands above the names of `also`.
    pub had: &'static str,
    /// The devices that it let in, by id and name.
    pub also: Vec<(String, String)>,
}

impl Removal {
    /// The device itself and those that it let in.
    pub fn all(&self, id: &str) -> Vec<String> {
        let also = self.also.iter().map(|(id, _)| id.clone());
        [id.to_owned()].into_iter().chain(also).collect()
    }

    /// What removing all of them is called, if there is more than one.
    pub fn all_label(&self) -> Option<String> {
        match self.also.len() {
            0 => None,
            1 => Some("Remove both".into()),
            also => Some(format!("Remove all {}", also + 1)),
        }
    }
}

pub(super) fn removal(id: &str, devices: &[Device]) -> Option<Removal> {
    let device = devices.iter().find(|one| one.id == id && !one.this)?;
    let let_in = |one: &&Device| {
        let by = one.added_by.as_deref() == Some(&device.name);
        by && !one.this && !one.removing && one.id != id
    };
    let also = devices.iter().filter(let_in);
    // Only the name says who let a device in, and two can have the same.
    let namesakes = devices.iter().filter(|one| one.name == device.name).count();
    Some(Removal {
        name: name(&device.name, device.kind),
        text: match device.kind {
            Kind::Server => "Your phones and computers can’t open it any more.",
            Kind::Phone | Kind::Computer => "It can’t open your computers any more.",
        },
        had: match namesakes {
            1 => "It had let these in. If you don’t trust it, remove those too:",
            _ => "A device of this name had let these in. If you don’t trust it, remove those too:",
        },
        also: also
            .map(|one| (one.id.clone(), name(&one.name, one.kind)))
            .collect(),
    })
}

/// The question before this computer leaves.
pub(super) fn leaving(devices: &[Device]) -> String {
    let mut others = devices.iter().filter(|one| !one.this).peekable();
    let alone = others.peek().is_some() && others.all(|one| one.kind == Kind::Server);
    let mut text = String::from(
        "Its threads stay here. Your phones and computers can’t open them over Globe Connect any \
         more.",
    );
    if alone {
        text.push_str(
            " No other device can approve new ones, so the account has to be started again.",
        );
    }
    text
}

/// Whether the account can be deleted now, which takes a connection.
pub(super) fn can_delete(state: &State) -> bool {
    let newer = matches!(
        state,
        State::Trouble {
            fix: Fix::Update,
            ..
        }
    );
    newer || *state == State::On
}

/// The title of a request goes around the name of the device.
#[derive(Debug, PartialEq)]
pub(super) struct Asked {
    pub before: &'static str,
    pub after: &'static str,
    pub text: &'static str,
}

pub(super) fn request(request: &Request) -> Asked {
    if request.approved {
        return Asked {
            before: "",
            after: " is in",
            text: "Say there that the codes match, if it still asks. Was it another code?",
        };
    }
    Asked {
        before: "Let ",
        after: " in?",
        text: match (&request.code, request.open) {
            (Some(_), _) => "It has to show this code too:",
            (None, true) => "Waiting for its code… If none comes, stop there and sign in again.",
            (None, false) => "The connection was lost, and that code with it.",
        },
    }
}

#[cfg(test)]
mod tests;
