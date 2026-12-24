//! The sealed channel between two devices: "The channel" in
//! `docs/globe-connect.md`. No socket is here. What a method returns goes out as
//! one binary message, and what came in as one goes to the next method.
//!
//! Any error ends the channel. Nothing after it can be trusted.

use crate::{
    bytes::{decode, encode},
    keys::Keys,
    list::{Device, Entry, Kind, List, Problem, values},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use snow::{Builder, HandshakeState, TransportState};
use std::collections::VecDeque;

/// The largest message that the relay passes on, and that Noise seals.
pub const MESSAGE_BYTES: usize = 65_535;
/// What sealing adds.
const TAG_BYTES: usize = 16;
/// The text in one full message, behind its first byte.
const PIECE_BYTES: usize = MESSAGE_BYTES - TAG_BYTES - 1;
/// How much text may be on its way before the reader has taken some of it.
const WINDOW: usize = 1 << 20;
/// A reader says what it has taken before one more piece would make this much.
const REPORT: usize = 256 << 10;
/// The longest text that a computer takes from an opener.
const COMPUTER_TEXT: usize = 1 << 20;
/// The longest text that an opener takes from a computer.
const OPENER_TEXT: usize = 16 << 20;

const MORE: u8 = 0;
const LAST: u8 = 1;
const TAKEN: u8 = 2;

/// Why a channel ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Broken {
    /// The other end has another key, or somebody changed, repeated or left out
    /// a message.
    Sealed,
    /// The other end broke the rules of the channel.
    Rules,
    /// A text is longer than this end takes.
    TooLarge,
    /// The other end refused this device, or this end refuses the other one: it
    /// is not on the list, or may not open anything.
    NotListed,
    /// The other device holds another entry where this list has one.
    Differs,
    /// The other device's entries break a rule of the list.
    List(Problem),
}

impl From<snow::Error> for Broken {
    fn from(_: snow::Error) -> Self {
        Self::Sealed
    }
}

/// The last entry that a device has.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Latest {
    n: usize,
    hash: String,
}

impl Latest {
    fn of(list: &List) -> Result<Self, Broken> {
        let hash = list.hashes().last().ok_or(Broken::NotListed)?.clone();
        let n = list.hashes().len() - 1;
        Ok(Self { n, hash })
    }

    /// The entries of `list` after this one. An error if `list` has another
    /// entry here. If it has none, the other device looks.
    fn missing(&self, list: &List) -> Result<Vec<Entry>, Broken> {
        match list.hashes().get(self.n) {
            Some(known) if *known != self.hash => Err(Broken::Differs),
            Some(_) => Ok(list.entries().iter().skip(self.n + 1).cloned().collect()),
            None => Ok(Vec::new()),
        }
    }
}

/// What the opener says about itself, once nobody else can read it.
#[derive(Serialize, Deserialize)]
struct Hello {
    id: String,
    #[serde(flatten)]
    latest: Latest,
}

/// The first text each way.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum First {
    Entries(Vec<Value>),
    Refused(String),
}

const NOT_LISTED: &str = "not_listed";

fn first_text(first: &First) -> String {
    serde_json::to_string(first).unwrap_or_default()
}

fn read_first(text: &str) -> Result<First, Broken> {
    serde_json::from_str(text).map_err(|_| Broken::Rules)
}

fn prologue(list: &List, computer: &str) -> Result<String, Broken> {
    let first = list.first().ok_or(Broken::NotListed)?;
    Ok(format!("globe-connect channel v1\n{first}\n{computer}"))
}

/// Starts either end. `ephemeral` is the pair of this one connection, which only
/// a fixture fixes.
fn noise(
    keys: &Keys,
    prologue: &str,
    to: Option<[u8; 32]>,
    ephemeral: Option<[u8; 32]>,
) -> Result<HandshakeState, Broken> {
    let pattern = "Noise_XK_25519_ChaChaPoly_SHA256".parse()?;
    let mut builder = Builder::new(pattern)
        .local_private_key(keys.channel_secret())?
        .prologue(prologue.as_bytes())?;
    if let Some(ephemeral) = &ephemeral {
        builder = builder.fixed_ephemeral_key_for_testing_only(ephemeral);
    }
    Ok(match &to {
        Some(to) => builder.remote_public_key(to)?.build_initiator()?,
        None => builder.build_responder()?,
    })
}

fn write(noise: &mut HandshakeState, payload: &[u8]) -> Result<Vec<u8>, Broken> {
    let mut message = vec![0; MESSAGE_BYTES];
    let length = noise.write_message(payload, &mut message)?;
    message.truncate(length);
    Ok(message)
}

fn read(noise: &mut HandshakeState, message: &[u8]) -> Result<Vec<u8>, Broken> {
    let mut payload = vec![0; message.len()];
    let length = noise.read_message(message, &mut payload)?;
    payload.truncate(length);
    Ok(payload)
}

fn json<T: for<'a> Deserialize<'a>>(payload: &[u8]) -> Result<T, Broken> {
    serde_json::from_slice(payload).map_err(|_| Broken::Rules)
}

/// The end that opens a channel to a computer or a server.
pub struct Opener(HandshakeState);

impl Opener {
    /// Returns the first message. The key of `to` comes from this device's own
    /// list, never from the relay.
    pub fn new(list: &List, keys: &Keys, to: &str) -> Result<(Self, Vec<u8>), Broken> {
        Self::with(list, keys, to, None)
    }

    fn with(
        list: &List,
        keys: &Keys,
        to: &str,
        ephemeral: Option<[u8; 32]>,
    ) -> Result<(Self, Vec<u8>), Broken> {
        let device = list.device(to).ok_or(Broken::NotListed)?;
        let key = decode(&device.channel).ok_or(Broken::NotListed)?;
        let mut noise = noise(keys, &prologue(list, to)?, Some(key), ephemeral)?;
        let message = write(&mut noise, &[])?;
        Ok((Self(noise), message))
    }

    /// Reads the computer's answer. Returns the last message of the handshake,
    /// and the text that comes first in the channel.
    pub fn finish(
        mut self,
        answer: &[u8],
        list: &List,
        keys: &Keys,
    ) -> Result<(Channel, Vec<u8>, String), Broken> {
        let theirs: Latest = json(&read(&mut self.0, answer)?)?;
        let missing = theirs.missing(list)?;
        let hello = Hello {
            id: keys.id().to_owned(),
            latest: Latest::of(list)?,
        };
        let hello = serde_json::to_vec(&hello).map_err(|_| Broken::Rules)?;
        let message = write(&mut self.0, &hello)?;
        let channel = Channel::new(self.0, OPENER_TEXT)?;
        Ok((
            channel,
            message,
            first_text(&First::Entries(values(&missing))),
        ))
    }
}

/// Takes the computer's first text into the opener's list. Returns how many
/// entries were new. The caller saves the list, and closes the channel if the
/// computer is no longer on it.
pub fn take_first(text: &str, list: &mut List) -> Result<usize, Broken> {
    match read_first(text)? {
        First::Entries(entries) => list.merge(&entries).map_err(Broken::List),
        First::Refused(_) => Err(Broken::NotListed),
    }
}

/// The computer's end, while the opener has not proved who it is.
pub struct Computer(HandshakeState);

impl Computer {
    /// Reads the opener's first message, and returns the answer to it.
    pub fn new(list: &List, keys: &Keys, opening: &[u8]) -> Result<(Self, Vec<u8>), Broken> {
        Self::with(list, keys, opening, None)
    }

    fn with(
        list: &List,
        keys: &Keys,
        opening: &[u8],
        ephemeral: Option<[u8; 32]>,
    ) -> Result<(Self, Vec<u8>), Broken> {
        let mut noise = noise(keys, &prologue(list, keys.id())?, None, ephemeral)?;
        read(&mut noise, opening)?;
        let latest = serde_json::to_vec(&Latest::of(list)?).map_err(|_| Broken::Rules)?;
        let answer = write(&mut noise, &latest)?;
        Ok((Self(noise), answer))
    }

    /// Reads the last message of the handshake. The opener has proved a key now,
    /// and [`Claim::settle`] says whose it is.
    pub fn finish(mut self, message: &[u8]) -> Result<(Channel, Claim), Broken> {
        let hello: Hello = json(&read(&mut self.0, message)?)?;
        let key = self.0.get_remote_static().ok_or(Broken::Sealed)?;
        let claim = Claim {
            channel: encode(key),
            hello,
        };
        Ok((Channel::new(self.0, COMPUTER_TEXT)?, claim))
    }
}

/// Who the opener says it is, and the key that it proved.
pub struct Claim {
    channel: String,
    hello: Hello,
}

impl Claim {
    /// The device on the list whose key this is, if it may open channels.
    fn device<'a>(&self, list: &'a List) -> Option<&'a Device> {
        list.device(&self.hello.id)
            .filter(|device| device.channel == self.channel && device.kind != Kind::Server)
    }

    /// Whether what this opener says about the list counts: only then does a
    /// second list, or a newer Globe, concern this computer.
    pub fn is_listed(&self, list: &List) -> bool {
        self.device(list).is_some()
    }

    /// Takes the opener's first text into the list. `save` runs if that brought
    /// something new, and has to succeed. Returns the opener and the text to send
    /// back, which both hold for the list as it is now.
    pub fn settle(
        &self,
        text: &str,
        list: &mut List,
        save: impl FnOnce(&List) -> Result<(), Broken>,
    ) -> Result<(Device, String), Broken> {
        let First::Entries(entries) = read_first(text)? else {
            return Err(Broken::Rules);
        };
        let mut next = list.clone();
        if next.merge(&entries).map_err(Broken::List)? > 0 {
            save(&next)?;
            *list = next;
        }
        let device = self.device(list).ok_or(Broken::NotListed)?.clone();
        let missing = self.hello.latest.missing(list)?;
        Ok((device, first_text(&First::Entries(values(&missing)))))
    }
}

/// The text that tells an opener that it is not on the list.
pub fn refusal() -> String {
    first_text(&First::Refused(NOT_LISTED.into()))
}

/// An open channel. Text goes in pieces, and never more of it is on the way than
/// the reader has room for.
pub struct Channel {
    noise: TransportState,
    /// How much text may still go out.
    room: usize,
    /// The longest text to take.
    most: usize,
    /// The text whose last piece has not come.
    partial: Vec<u8>,
    /// Whole texts, and how much of each is not taken yet.
    texts: VecDeque<(String, usize)>,
    /// How much of `partial` is not taken yet.
    untaken: usize,
    /// What is taken and not reported yet.
    taken: usize,
    /// All that came in and is not reported yet.
    held: usize,
}

impl Channel {
    fn new(noise: HandshakeState, most: usize) -> Result<Self, Broken> {
        Ok(Self {
            noise: noise.into_transport_mode()?,
            room: WINDOW,
            most,
            partial: Vec::new(),
            texts: VecDeque::new(),
            untaken: 0,
            taken: 0,
            held: 0,
        })
    }

    fn seal(&mut self, first: u8, rest: &[u8]) -> Result<Vec<u8>, Broken> {
        let plain = [&[first], rest].concat();
        let mut message = vec![0; plain.len() + TAG_BYTES];
        self.noise.write_message(&plain, &mut message)?;
        Ok(message)
    }

    /// Seals the start of `rest`, and takes it off. `None` while the reader has
    /// no room for it, which only [`Channel::receive`] changes. Call it until
    /// `rest` is empty.
    pub fn piece(&mut self, rest: &mut &[u8]) -> Result<Option<Vec<u8>>, Broken> {
        let length = rest.len().min(PIECE_BYTES);
        if length > self.room {
            return Ok(None);
        }
        let (piece, later) = rest.split_at(length);
        let first = if later.is_empty() { LAST } else { MORE };
        let message = self.seal(first, piece)?;
        self.room -= length;
        *rest = later;
        Ok(Some(message))
    }

    /// Opens one message.
    pub fn receive(&mut self, message: &[u8]) -> Result<(), Broken> {
        let mut plain = vec![0; message.len()];
        let length = self.noise.read_message(message, &mut plain)?;
        plain.truncate(length);
        let (first, rest) = plain.split_first().ok_or(Broken::Rules)?;
        match *first {
            // An empty piece would cost the sender none of its room.
            MORE | LAST if rest.is_empty() => Err(Broken::Rules),
            MORE | LAST => {
                self.held += rest.len();
                if self.held > WINDOW {
                    return Err(Broken::Rules);
                }
                if self.partial.len() + rest.len() > self.most {
                    return Err(Broken::TooLarge);
                }
                self.partial.extend_from_slice(rest);
                self.untaken += rest.len();
                if *first == LAST {
                    let text = String::from_utf8(std::mem::take(&mut self.partial));
                    let untaken = std::mem::take(&mut self.untaken);
                    self.texts
                        .push_back((text.map_err(|_| Broken::Rules)?, untaken));
                }
                Ok(())
            }
            TAKEN => {
                let taken = rest.try_into().map_err(|_| Broken::Rules)?;
                let taken = u32::from_be_bytes(taken) as usize;
                // Nobody can take more than was sent.
                if taken > WINDOW - self.room {
                    return Err(Broken::Rules);
                }
                self.room += taken;
                Ok(())
            }
            _ => Err(Broken::Rules),
        }
    }

    /// The next whole text. Asking for it is what makes room for more, so an end
    /// that is busy does not ask. Send [`Channel::report`] after it.
    pub fn text(&mut self) -> Option<String> {
        let Some((text, untaken)) = self.texts.pop_front() else {
            self.taken += std::mem::take(&mut self.untaken);
            return None;
        };
        self.taken += untaken;
        Some(text)
    }

    /// Tells the other end what was taken, once that is enough to be worth it.
    pub fn report(&mut self) -> Result<Option<Vec<u8>>, Broken> {
        if self.taken + PIECE_BYTES <= REPORT {
            return Ok(None);
        }
        let taken = std::mem::take(&mut self.taken);
        self.held -= taken;
        self.seal(TAKEN, &(taken as u32).to_be_bytes()).map(Some)
    }
}

#[cfg(test)]
mod tests;
