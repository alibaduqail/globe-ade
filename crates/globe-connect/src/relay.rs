//! The relay as this computer sees it: its address, how a device or a ticket
//! proves itself there, and the messages. "The relay" in
//! `docs/globe-connect.md`.

use crate::{
    Keys,
    alert::Phone,
    bytes::{encode, hash, random},
    list::{Device, Entry},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io,
    sync::atomic::{AtomicI64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

/// Where Globe's own relay is. It has no address yet, so Globe Connect says that
/// it is not set up in this build.
const ADDRESS: &str = "";
/// Names another relay, for a test or for one's own.
const VARIABLE: &str = "GLOBE_RELAY";

/// More than this is not believed, in milliseconds. The relay could collect
/// signatures for later.
const MOST_AHEAD: u64 = 24 * 60 * 60 * 1000;

const LABEL: &str = "globe-connect relay v1\n";
const LOOPBACK: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];

/// Milliseconds since 1970.
pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

/// The address of a relay.
pub struct Relay {
    /// As a request names it and a signature covers it: in small letters, with
    /// the port if it is unusual.
    pub(crate) host: String,
    pub(crate) name: String,
    pub(crate) port: u16,
    /// Only a relay on this same computer may go without.
    pub(crate) tls: bool,
    /// How far the relay's clock is ahead of this one, in milliseconds.
    ahead: AtomicI64,
}

impl Relay {
    /// The relay of this build, if it has one.
    pub fn of_this_build() -> Option<Self> {
        match std::env::var(VARIABLE) {
            Ok(address) => Self::at(&address),
            Err(_) => Self::at(ADDRESS),
        }
    }

    /// Reads `https://name[:port]`. `http` is refused, except to this computer.
    pub fn at(address: &str) -> Option<Self> {
        let address = address.trim().to_ascii_lowercase();
        let address = address.strip_suffix('/').unwrap_or(&address);
        let (tls, rest, usual) = match address.strip_prefix("https://") {
            Some(rest) => (true, rest, 443),
            None => (false, address.strip_prefix("http://")?, 80),
        };
        let (name, port) = match rest.rsplit_once(':') {
            // The colons inside `[::1]` are part of the name.
            Some((name, port)) if !port.contains(']') => (name, port.parse().ok()?),
            _ => (rest, usual),
        };
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
        let local = LOOPBACK.contains(&name);
        if !(local || tls && !name.is_empty() && name.chars().all(plain)) {
            return None;
        }
        Some(Self {
            host: match port == usual {
                true => name.to_owned(),
                false => format!("{name}:{port}"),
            },
            name: name.trim_matches(['[', ']']).to_owned(),
            port,
            tls,
            ahead: AtomicI64::new(0),
        })
    }

    /// Takes the relay's time, after it refused this computer's. `false` if the
    /// two are too far apart, and only a person can put this clock right.
    pub(crate) fn set_time(&self, theirs: u64) -> bool {
        let ours = now();
        if theirs.abs_diff(ours) > MOST_AHEAD {
            return false;
        }
        self.ahead
            .store(theirs as i64 - ours as i64, Ordering::Relaxed);
        true
    }

    /// The `Authorization` of a device for this one request.
    pub(crate) fn device(&self, keys: &Keys, account: &str, path: &str) -> String {
        let at = now().saturating_add_signed(self.ahead.load(Ordering::Relaxed));
        authorization(keys, account, &self.host, path, at)
    }

    /// The address to give a cloud assistant.
    pub fn mcp_address(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        format!("{scheme}://{}/mcp", self.host)
    }

    /// The page where a person signs this ticket in.
    pub fn sign_in_page(&self, ticket: &Ticket, name: &str) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let (host, c) = (&self.host, ticket.challenge());
        format!("{scheme}://{host}/sign-in?c={c}&name={}", escaped(name))
    }
}

fn authorization(keys: &Keys, account: &str, host: &str, path: &str, at: u64) -> String {
    let request = format!("{host}\n{path}\n{account}\n{at}");
    let signature = keys.sign(LABEL, &request);
    format!("Globe {account}.{}.{at}.{signature}", keys.id())
}

/// Text as it may stand in a query.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The random number that a sign-in in a browser is for. It has no `Debug`:
/// whoever holds it can ask to join.
#[derive(Clone)]
pub struct Ticket([u8; 32]);

impl Ticket {
    pub fn new() -> io::Result<Self> {
        random().map(Self)
    }

    /// What the page gets in its place.
    fn challenge(&self) -> String {
        encode(&hash(&[&self.0]))
    }

    pub(crate) fn authorization(&self) -> String {
        format!("Ticket {}", encode(&self.0))
    }
}

/// What this computer says to the relay.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Join {
        round: u64,
        device: Device,
        commit: String,
    },
    Reveal {
        round: u64,
        nonce: String,
    },
    Append {
        id: u64,
        entry: Entry,
    },
    StartAgain {
        id: u64,
    },
    Answer {
        join: u64,
        round: u64,
        nonce: String,
        first: String,
    },
    Refuse {
        join: u64,
    },
    DeleteAccount {
        id: u64,
    },
    AssistantAdd {
        id: u64,
        assistant: String,
        maker: String,
    },
    AssistantCode {
        id: u64,
        assistant: String,
    },
    AssistantRemove {
        id: u64,
        assistant: String,
    },
    AssistantWake {
        id: u64,
        assistant: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    AssistantSay {
        id: u64,
        assistant: String,
        seq: u64,
        task: String,
        what: crate::assistant::What,
    },
    AssistantHeard {
        id: u64,
        assistant: String,
        n: u64,
    },
    /// `needed` is false for a mere update.
    Alert {
        id: u64,
        needed: bool,
        to: Vec<Sealed>,
    },
}

impl Message {
    /// These messages are queued away from the connection's other requests.
    pub fn number_assistant(&mut self, number: u64) {
        match self {
            Self::AssistantAdd { id, .. }
            | Self::AssistantCode { id, .. }
            | Self::AssistantRemove { id, .. }
            | Self::AssistantWake { id, .. }
            | Self::AssistantSay { id, .. }
            | Self::AssistantHeard { id, .. } => *id = number,
            _ => {}
        }
    }
}

/// An alert that only this phone can read.
#[derive(Debug, Serialize)]
pub struct Sealed {
    pub id: String,
    pub sealed: String,
}

/// What the relay says. Nothing in it is checked yet.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Said {
    Hello {
        account: String,
        who: String,
        entries: Vec<Value>,
    },
    Answer {
        round: u64,
        nonce: String,
        first: String,
        by: String,
    },
    Refused,
    /// The whole list, once this device is on it.
    Entries {
        entries: Vec<Value>,
    },
    List {
        entries: Vec<Value>,
        online: Vec<String>,
    },
    Entry {
        entry: Value,
    },
    Online {
        online: Vec<String>,
    },
    Join {
        join: u64,
        round: u64,
        device: Value,
        commit: String,
    },
    Reveal {
        join: u64,
        round: u64,
        nonce: String,
    },
    JoinEnded {
        join: u64,
    },
    Stream {
        stream: String,
        from: String,
    },
    /// The phones that want alerts. It comes after the list.
    Alerts {
        phones: Vec<Phone>,
    },
    Assistants {
        assistants: Vec<crate::assistant::Status>,
    },
    AssistantSaid {
        assistant: String,
        n: u64,
        task: String,
        what: Value,
    },
    Done {
        id: u64,
        #[serde(default)]
        code: Option<String>,
        #[serde(default)]
        until: Option<u64>,
    },
    Error {
        #[serde(default)]
        id: Option<u64>,
        code: String,
    },
    /// The account was deleted or started again.
    Gone,
    /// Something of a newer relay.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{fixture, known};

    #[test]
    fn a_request_is_signed_as_the_relay_expects() {
        let cases: Value = fixture("relay.json");
        for case in cases["good"].as_array().expect("cases") {
            let text = |field: &str| case[field].as_str().expect("text");
            let names = ["phone", "computer"].map(known);
            let device = names.iter().find(|one| one.keys.id() == text("id"));
            let header = authorization(
                &device.expect("a known device").keys,
                text("account"),
                text("host"),
                text("path"),
                case["at"].as_u64().expect("time"),
            );
            assert_eq!(header, text("header"));
        }
    }

    #[test]
    fn only_a_relay_on_this_computer_may_go_without_tls() {
        let host = |address: &str| Relay::at(address).map(|relay| (relay.host, relay.tls));
        let some = |host: &str, tls| Some((host.to_owned(), tls));
        assert_eq!(host("https://Relay.Example/"), some("relay.example", true));
        assert_eq!(
            host("https://relay.example:443"),
            some("relay.example", true)
        );
        assert_eq!(
            host("https://relay.example:8443"),
            some("relay.example:8443", true)
        );
        assert_eq!(host("http://127.0.0.1:8787"), some("127.0.0.1:8787", false));
        assert_eq!(host("http://[::1]:8787"), some("[::1]:8787", false));
        for bad in [
            "",
            "relay.example",
            "http://relay.example",
            "http://127.0.0.1.relay.example",
            "http://127.0.0.1@relay.example",
            "https://",
            "https://relay.example/path",
            "https://me@relay.example",
            "https://relay.example:port",
            "ws://127.0.0.1",
        ] {
            assert_eq!(host(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_name_can_add_nothing_to_the_address() {
        let relay = Relay::at("https://relay.example").expect("address");
        let page = relay.sign_in_page(&Ticket([0; 32]), "Büro & c=1#x");
        assert_eq!(
            page,
            "https://relay.example/sign-in?c=Zmh6rfhivXdsj8GLjp-OIAiXFIVu4jOzkCpZHQ1fKSU\
             &name=B%C3%BCro%20%26%20c%3D1%23x"
        );
    }
}
