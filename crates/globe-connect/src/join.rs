//! Joining: "Joining" in `docs/globe-connect.md`. N is the new device and A the
//! one that approves. Neither has a socket here: what a method returns goes to
//! the relay. Every rule that keeps the relay from guessing a code is in this
//! file and not in a screen.

use crate::{
    bytes::{decode, encode, hash, random},
    list::{Change, Device, Kind, List, Problem, read_device},
    relay::Message,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

/// How many codes a new device shows before it gives up.
const ROUNDS: u64 = 20;
/// The relay lets 3 join at once. More than this is the relay's own doing.
const REQUESTS: usize = 8;

/// `text(x)`: the UTF-8 length in 2 bytes, big end first, then the bytes.
fn lengthed(text: &str) -> Vec<u8> {
    let length = (text.len() as u16).to_be_bytes();
    [&length, text.as_bytes()].concat()
}

/// `who(N)`: what both sides saw of the new device. Nothing if a key is no key.
fn who(device: &Device) -> Option<Vec<u8>> {
    let kind = match device.kind {
        Kind::Phone => "phone",
        Kind::Computer => "computer",
        Kind::Server => "server",
    };
    let (id, channel) = (decode::<32>(&device.id)?, decode::<32>(&device.channel)?);
    Some([&id, &channel, &*lengthed(kind), &lengthed(&device.name)].concat())
}

fn commit(nonce: &[u8; 32], device: &Device) -> Option<String> {
    let parts: [&[u8]; 3] = [b"globe-connect commit v1\n", nonce, &who(device)?];
    Some(encode(&hash(&parts)))
}

/// The six digits, for the nonces of N and A, the `id` of A and the name of its
/// list.
fn code(n: &[u8; 32], a: &[u8; 32], device: &Device, by: &str, first: &str) -> Option<String> {
    let (by, first) = (decode::<32>(by)?, decode::<32>(first)?);
    let who = who(device)?;
    let digest = hash(&[b"globe-connect code v1\n", n, a, &who, &by, &first]);
    let number = u64::from_be_bytes(*digest.first_chunk()?);
    Some(format!("{:06}", number % 1_000_000))
}

/// Why joining ended. The keys are of no use after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    CodesDiffer,
    Refused,
    /// The relay sent a list that no device of a code we showed has signed.
    NotApproved,
    List(Problem),
}

/// Where the new device is.
#[derive(Clone)]
pub enum Joining {
    /// No device has opened the request yet.
    Waiting,
    /// Show the code, and say that the device `by` shows it. When it is
    /// `approved`, only the person's word is missing.
    Compare {
        round: u64,
        code: String,
        by: String,
        approved: bool,
    },
    /// The person said that this code matches. The other device approves next.
    Confirmed { code: String, by: String },
    /// Save the keys and the list now.
    Joined(List),
    /// Delete the keys.
    Failed(Failed),
}

#[derive(Clone)]
struct Round {
    number: u64,
    by: String,
    first: String,
    code: String,
}

/// The new device, N.
pub struct Joiner {
    device: Device,
    round: u64,
    nonce: [u8; 32],
    rounds: Vec<Round>,
    confirmed: Option<u64>,
    failed: Option<Failed>,
    /// A list with this device on it, and the rounds of the device that signed.
    approval: Option<(List, Vec<Round>)>,
}

impl Joiner {
    pub fn new(device: Device) -> Self {
        Self {
            device,
            round: 0,
            nonce: [0; 32],
            rounds: Vec::new(),
            confirmed: None,
            failed: None,
            approval: None,
        }
    }

    /// What to send at the start of a connection. A connection that was lost in
    /// the middle takes its request with it, so the next one asks for a new
    /// code. The rounds go on counting.
    pub fn start(&mut self) -> io::Result<Vec<Message>> {
        if self.approval.is_none() {
            self.confirmed = None;
        }
        self.next()
    }

    fn next(&mut self) -> io::Result<Vec<Message>> {
        if self.round >= ROUNDS {
            return Ok(Vec::new());
        }
        self.nonce = random()?;
        let Some(commit) = commit(&self.nonce, &self.device) else {
            return Ok(Vec::new());
        };
        self.round += 1;
        Ok(vec![Message::Join {
            round: self.round,
            device: self.device.clone(),
            commit,
        }])
    }

    pub fn status(&self) -> Joining {
        if let Some(failed) = self.failed {
            return Joining::Failed(failed);
        }
        if let Some((list, rounds)) = &self.approval {
            if rounds.iter().any(|one| Some(one.number) == self.confirmed) {
                return Joining::Joined(list.clone());
            }
            return Self::compare(rounds.last(), true);
        }
        let confirmed = |one: &&Round| Some(one.number) == self.confirmed;
        if let Some(round) = self.rounds.iter().find(confirmed) {
            return Joining::Confirmed {
                code: round.code.clone(),
                by: round.by.clone(),
            };
        }
        Self::compare(self.rounds.last(), false)
    }

    fn compare(round: Option<&Round>, approved: bool) -> Joining {
        round.map_or(Joining::Waiting, |round| Joining::Compare {
            round: round.number,
            code: round.code.clone(),
            by: round.by.clone(),
            approved,
        })
    }

    /// A device opened the request. Returns this round's nonce, and the next
    /// round, so that another device can answer too.
    pub fn answered(
        &mut self,
        round: u64,
        nonce: &str,
        first: &str,
        by: &str,
    ) -> io::Result<Vec<Message>> {
        let over = self.confirmed.is_some() || self.approval.is_some() || self.failed.is_some();
        // A round is used once.
        let used = self.rounds.iter().any(|one| one.number == round);
        if over || round != self.round || used || by == self.device.id {
            return Ok(Vec::new());
        }
        let nonce = decode::<32>(nonce);
        let Some(code) = nonce.and_then(|a| code(&self.nonce, &a, &self.device, by, first)) else {
            return Ok(Vec::new());
        };
        self.rounds.push(Round {
            number: round,
            by: by.to_owned(),
            first: first.to_owned(),
            code,
        });
        let reveal = Message::Reveal {
            round,
            nonce: encode(&self.nonce),
        };
        let mut messages = vec![reveal];
        messages.extend(self.next()?);
        Ok(messages)
    }

    pub fn refused(&mut self) {
        if self.approval.is_none() {
            self.failed.get_or_insert(Failed::Refused);
        }
    }

    /// The list that the relay says this device is on now.
    pub fn listed(&mut self, entries: &[Value]) {
        if self.failed.is_some() || self.approval.is_some() {
            return;
        }
        let list = match List::check(entries) {
            Ok(list) => list,
            Err(problem) => return self.failed = Some(Failed::List(problem)),
        };
        let device = &self.device;
        let added = (list.device(&device.id) == Some(device)).then(|| list.added_by(&device.id));
        let mut rounds = self.rounds.clone();
        rounds.retain(|one| {
            added.flatten() == Some(one.by.as_str()) && list.first() == Some(one.first.as_str())
        });
        if rounds.is_empty() {
            self.failed = Some(Failed::NotApproved);
        } else {
            self.approval = Some((list, rounds));
        }
    }

    /// The person says that the code of `round`, which they saw, matches.
    pub fn confirm(&mut self, round: u64) {
        if self.rounds.iter().any(|one| one.number == round) {
            self.confirmed = Some(round);
        }
    }

    /// The person says that the codes differ.
    pub fn differ(&mut self) {
        self.failed = Some(Failed::CodesDiffer);
    }
}

#[derive(Clone)]
struct Asked {
    round: u64,
    device: Device,
    commit: String,
}

struct Opened {
    asked: Asked,
    nonce: [u8; 32],
    code: Option<String>,
}

struct Request {
    latest: Asked,
    open: Option<Opened>,
}

/// Somebody who wants to join.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asking {
    pub join: u64,
    pub device: Device,
    /// The person has opened the request.
    pub open: bool,
    /// Comes soon after that.
    pub code: Option<String>,
}

/// What A keeps for one connection to the relay.
pub struct Approver {
    id: String,
    /// The name of A's own list.
    first: String,
    requests: BTreeMap<u64, Request>,
    /// The person said no. A round that was on its way brings nothing back.
    refused: BTreeSet<u64>,
}

impl Approver {
    pub fn new(id: &str, first: &str) -> Self {
        Self {
            id: id.to_owned(),
            first: first.to_owned(),
            requests: BTreeMap::new(),
            refused: BTreeSet::new(),
        }
    }

    pub fn requests(&self) -> Vec<Asking> {
        let asking = |(join, request): (&u64, &Request)| Asking {
            join: *join,
            device: match &request.open {
                Some(open) => open.asked.device.clone(),
                None => request.latest.device.clone(),
            },
            open: request.open.is_some(),
            code: request.open.as_ref().and_then(|open| open.code.clone()),
        };
        self.requests.iter().map(asking).collect()
    }

    /// Somebody wants to join, or starts another round.
    pub fn asked(&mut self, join: u64, round: u64, device: &Value, commit: &str) {
        let Ok(device) = read_device(device) else {
            return;
        };
        let refused = self.refused.contains(&join);
        if refused || decode::<32>(commit).is_none() || !(1..=ROUNDS).contains(&round) {
            return;
        }
        let latest = Asked {
            round,
            device,
            commit: commit.to_owned(),
        };
        // A later round changes nothing on screen while the request is open.
        if let Some(request) = self.requests.get_mut(&join) {
            request.latest = latest;
        } else if self.requests.len() < REQUESTS {
            self.requests.insert(join, Request { latest, open: None });
        }
    }

    /// The new device shows its nonce, which has to be the one it was bound to.
    pub fn revealed(&mut self, join: u64, round: u64, nonce: &str) {
        let Some(open) = self.requests.get_mut(&join).and_then(|r| r.open.as_mut()) else {
            return;
        };
        if open.asked.round != round || open.code.is_some() {
            return;
        }
        let device = &open.asked.device;
        let nonce = decode::<32>(nonce)
            .filter(|nonce| commit(nonce, device).as_ref() == Some(&open.asked.commit));
        open.code = nonce.and_then(|n| code(&n, &open.nonce, device, &self.id, &self.first));
        if open.code.is_none() {
            self.requests.remove(&join);
        }
    }

    pub fn ended(&mut self, join: u64) {
        self.requests.remove(&join);
    }

    /// The person opens a request: one answer each time, never on the relay's
    /// say.
    pub fn open(&mut self, join: u64) -> io::Result<Option<Message>> {
        let Some(request) = self.requests.get_mut(&join).filter(|r| r.open.is_none()) else {
            return Ok(None);
        };
        let nonce = random()?;
        let asked = request.latest.clone();
        let round = asked.round;
        request.open = Some(Opened {
            asked,
            nonce,
            code: None,
        });
        Ok(Some(Message::Answer {
            join,
            round,
            nonce: encode(&nonce),
            first: self.first.clone(),
        }))
    }

    /// The person leaves the request without deciding.
    pub fn close(&mut self, join: u64) {
        if let Some(request) = self.requests.get_mut(&join) {
            request.open = None;
        }
    }

    /// What to sign: the device exactly as it was seen. Nothing before there is
    /// a code.
    pub fn approve(&self, join: u64) -> Option<Change> {
        let open = self.requests.get(&join)?.open.as_ref()?;
        open.code.as_ref()?;
        Some(Change::Add(open.asked.device.clone()))
    }

    pub fn refuse(&mut self, join: u64) -> Message {
        self.requests.remove(&join);
        self.refused.insert(join);
        Message::Refuse { join }
    }
}

#[cfg(test)]
mod tests;
