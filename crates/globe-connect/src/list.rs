//! The signed list of the devices that belong together: "The device list" in
//! `docs/globe-connect.md`. The phone app and the relay check the same rules, in
//! `mobile/src/connect/list.ts`. An entry is checked against what the entries
//! before it left, so each one is checked once.

use crate::{
    bytes::{decode, encode, hash},
    keys::{Keys, is_proper_point, is_signed},
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value};
use std::{collections::HashSet, fmt};

const LABEL: &str = "globe-connect list v1\n";
const BODY_BYTES: usize = 2048;
/// Entries and devices together, so that there is always room to remove everybody.
const ENTRIES: usize = 200;
const DEVICES: usize = 32;
const NAME_CHARS: usize = 64;
/// The largest whole number that every reader of JSON agrees about.
const LARGEST: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Phone,
    Computer,
    Server,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub channel: String,
    pub kind: Kind,
    /// Its own to choose, so it is untrusted text on one line.
    pub name: String,
}

/// The exact text that was signed, and the signature.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub(crate) body: String,
    pub(crate) sig: String,
}

/// Why an entry or a list is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    Malformed,
    RepeatedField,
    UnknownField,
    Encoding,
    /// It comes from a newer Globe.
    Newer,
    TooLong,
    TooManyEntries,
    WrongNumber,
    WrongPrev,
    NotOneChange,
    /// An `id` that is no key.
    BadKey,
    BadName,
    FirstEntry,
    SignerNotListed,
    ServerSigner,
    UsedKey,
    RemoveNotListed,
    TooManyDevices,
    BadSignature,
    /// A key of this list signed two lists.
    Forked,
    /// Another first entry, as after a start again.
    OtherList,
}

/// What one entry does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Add(Device),
    /// All in one entry, so that none can act before the next goes.
    Remove(Vec<String>),
}

#[derive(Serialize)]
struct Body<'a> {
    v: u8,
    n: usize,
    prev: Option<&'a str>,
    at: u64,
    by: &'a str,
    #[serde(flatten)]
    change: &'a Change,
}

/// The entries that passed every rule, and what they leave behind.
#[derive(Clone, Default)]
pub struct List {
    entries: Vec<Entry>,
    /// The hash of each entry, at its place. The first names the list.
    hashes: Vec<String>,
    devices: Vec<Device>,
    /// Every `id` that was ever added, with the `id` of the device that signed
    /// and the place of the entry.
    added: Vec<(String, String, usize)>,
    /// Every `channel` that was ever added.
    channels: Vec<String>,
}

/// Whether `name` may be on the list: no control characters, nothing that
/// changes the direction of text or breaks a line.
pub fn is_name(name: &str) -> bool {
    let unseemly = |c| {
        matches!(c, '\0'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{61c}' | '\u{200e}' | '\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    !name.is_empty() && !name.contains(unseemly) && name.chars().count() <= NAME_CHARS
}

/// JSON in which a field that comes twice is an error. Other readers take the
/// first or the last one, and so could disagree about what was signed.
struct Strict(Value);

const REPEATED: &str = "a field comes twice";

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Read;
        impl<'de> Visitor<'de> for Read {
            type Value = Strict;

            fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
                out.write_str("JSON")
            }
            fn visit_unit<E>(self) -> Result<Strict, E> {
                Ok(Strict(Value::Null))
            }
            fn visit_bool<E>(self, value: bool) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_u64<E>(self, value: u64) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_i64<E>(self, value: i64) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_f64<E>(self, value: f64) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_str<E>(self, value: &str) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut from: A) -> Result<Strict, A::Error> {
                let mut items = Vec::new();
                while let Some(Strict(item)) = from.next_element()? {
                    items.push(item);
                }
                Ok(Strict(items.into()))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut from: A) -> Result<Strict, A::Error> {
                let mut fields = Map::new();
                while let Some((name, Strict(value))) = from.next_entry::<String, _>()? {
                    if fields.insert(name, value).is_some() {
                        return Err(A::Error::custom(REPEATED));
                    }
                }
                Ok(Strict(fields.into()))
            }
        }
        from.deserialize_any(Read)
    }
}

/// `value` as an object with no field but `names`.
fn fields<'a>(value: &'a Value, names: &[&str]) -> Result<&'a Map<String, Value>, Problem> {
    let fields = value.as_object().ok_or(Problem::Malformed)?;
    if fields.keys().any(|key| !names.contains(&key.as_str())) {
        return Err(Problem::UnknownField);
    }
    Ok(fields)
}

fn text(value: Option<&Value>) -> Result<&str, Problem> {
    value.and_then(Value::as_str).ok_or(Problem::Malformed)
}

/// A binary value of `N` bytes in its one spelling, as text.
fn binary<const N: usize>(value: Option<&Value>) -> Result<String, Problem> {
    let text = text(value)?;
    decode::<N>(text).ok_or(Problem::Encoding)?;
    Ok(text.to_owned())
}

/// The devices that go: at least one, and nobody twice.
fn read_ids(value: &Value) -> Result<Vec<String>, Problem> {
    let items = value.as_array().ok_or(Problem::Malformed)?;
    if items.is_empty() || items.len() > DEVICES {
        return Err(Problem::Malformed);
    }
    let read = items.iter().map(|item| binary::<32>(Some(item)));
    let ids = read.collect::<Result<Vec<_>, _>>()?;
    let once = ids.iter().collect::<HashSet<_>>().len() == ids.len();
    once.then_some(ids).ok_or(Problem::Malformed)
}

/// A whole number, written as one.
fn number(value: Option<&Value>) -> Result<u64, Problem> {
    value
        .and_then(Value::as_u64)
        .filter(|number| *number <= LARGEST)
        .ok_or(Problem::Malformed)
}

/// A device as a stranger describes it.
pub(crate) fn read_device(value: &Value) -> Result<Device, Problem> {
    let found = fields(value, &["id", "channel", "kind", "name"])?;
    let id = binary::<32>(found.get("id"))?;
    if !decode(&id).is_some_and(is_proper_point) {
        return Err(Problem::BadKey);
    }
    let channel = binary::<32>(found.get("channel"))?;
    let kind = match text(found.get("kind"))? {
        "phone" => Kind::Phone,
        "computer" => Kind::Computer,
        "server" => Kind::Server,
        _ => return Err(Problem::Malformed),
    };
    let name = text(found.get("name"))?;
    if !is_name(name) {
        return Err(Problem::BadName);
    }
    Ok(Device {
        id,
        channel,
        kind,
        name: name.to_owned(),
    })
}

/// An entry on its own: everything but its place in a list and its signature.
struct Read {
    entry: Entry,
    n: usize,
    prev: Option<String>,
    by: String,
    change: Change,
    hash: String,
}

/// What this entry does.
pub(crate) fn change_of(entry: &Entry) -> Result<Change, Problem> {
    let value = serde_json::json!({ "body": entry.body, "sig": entry.sig });
    Ok(Read::new(&value)?.change)
}

impl Read {
    fn new(value: &Value) -> Result<Self, Problem> {
        let pair = fields(value, &["body", "sig"])?;
        let body = text(pair.get("body"))?;
        let sig = binary::<64>(pair.get("sig"))?;
        let Strict(parsed) =
            serde_json::from_str(body).map_err(|error| match error.to_string() {
                text if text.starts_with(REPEATED) => Problem::RepeatedField,
                _ => Problem::Malformed,
            })?;
        if parsed
            .get("v")
            .and_then(Value::as_f64)
            .is_some_and(|v| v > 1.0)
        {
            return Err(Problem::Newer);
        }
        if body.len() > BODY_BYTES {
            return Err(Problem::TooLong);
        }
        let found = fields(&parsed, &["v", "n", "prev", "at", "by", "add", "remove"])?;
        if number(found.get("v"))? != 1 {
            return Err(Problem::Malformed);
        }
        let n = number(found.get("n"))? as usize;
        number(found.get("at"))?;
        let prev = match found.get("prev") {
            Some(Value::Null) => None,
            prev => Some(binary::<32>(prev)?),
        };
        let by = binary::<32>(found.get("by"))?;
        let change = match (found.get("add"), found.get("remove")) {
            (Some(device), None) => Change::Add(read_device(device)?),
            (None, Some(remove)) => Change::Remove(read_ids(remove)?),
            _ => return Err(Problem::NotOneChange),
        };
        Ok(Self {
            hash: encode(&hash(&[body.as_bytes()])),
            entry: Entry {
                body: body.to_owned(),
                sig,
            },
            n,
            prev,
            by,
            change,
        })
    }

    fn is_signed(&self) -> bool {
        is_signed(&self.by, LABEL, &self.entry.body, &self.entry.sig)
    }
}

impl List {
    /// A whole list, from its first entry.
    pub fn check(entries: &[Value]) -> Result<Self, Problem> {
        if entries.is_empty() {
            return Err(Problem::Malformed);
        }
        let mut list = Self::default();
        for entry in entries {
            list.add(Read::new(entry)?)?;
        }
        Ok(list)
    }

    /// What the relay or another device sent, on top of what this device holds:
    /// the whole list, or the entries from some place on. It returns how many
    /// were new. A shorter list adds nothing, and one that is refused changes
    /// nothing.
    pub fn merge(&mut self, theirs: &[Value]) -> Result<usize, Problem> {
        let mut next = self.clone();
        for entry in theirs {
            let read = Read::new(entry)?;
            match next.hashes.get(read.n) {
                Some(known) if *known == read.hash => {}
                // Junk must not end Globe Connect. Only an entry that somebody
                // really signed shows that there is a second list.
                Some(_) if !read.is_signed() => return Err(Problem::BadSignature),
                Some(_) if read.n == 0 => return Err(Problem::OtherList),
                Some(_) if next.added_by(&read.by).is_none() => {
                    return Err(Problem::SignerNotListed);
                }
                Some(_) => return Err(Problem::Forked),
                None => next.add(read)?,
            }
        }
        let added = next.entries.len() - self.entries.len();
        *self = next;
        Ok(added)
    }

    /// Checks one entry and takes it as the next one.
    fn add(&mut self, read: Read) -> Result<(), Problem> {
        if read.n != self.entries.len() {
            return Err(Problem::WrongNumber);
        }
        if read.prev.as_ref() != self.hashes.last() {
            return Err(Problem::WrongPrev);
        }
        if read.n == 0 {
            match &read.change {
                Change::Add(first) if first.id == read.by && first.kind != Kind::Server => {}
                _ => return Err(Problem::FirstEntry),
            }
        } else {
            let signer = self.device(&read.by).ok_or(Problem::SignerNotListed)?;
            let leaves =
                matches!(&read.change, Change::Remove(ids) if *ids == [signer.id.as_str()]);
            if signer.kind == Kind::Server && !leaves {
                return Err(Problem::ServerSigner);
            }
        }
        match &read.change {
            Change::Add(device) => {
                if self.was_listed(device) {
                    return Err(Problem::UsedKey);
                }
                if self.devices.len() >= DEVICES {
                    return Err(Problem::TooManyDevices);
                }
                if self.entries.len() + 1 + self.devices.len() + 1 > ENTRIES {
                    return Err(Problem::TooManyEntries);
                }
            }
            Change::Remove(ids) if ids.iter().any(|id| self.device(id).is_none()) => {
                return Err(Problem::RemoveNotListed);
            }
            Change::Remove(_) => {}
        }
        if !read.is_signed() {
            return Err(Problem::BadSignature);
        }
        match read.change {
            Change::Add(device) => {
                self.added.push((device.id.clone(), read.by, read.n));
                self.channels.push(device.channel.clone());
                self.devices.push(device);
            }
            Change::Remove(ids) => self.devices.retain(|device| !ids.contains(&device.id)),
        }
        self.entries.push(read.entry);
        self.hashes.push(read.hash);
        Ok(())
    }

    fn was_listed(&self, device: &Device) -> bool {
        self.added_by(&device.id).is_some() || self.channels.contains(&device.channel)
    }

    /// Signs the entry that makes `change` after this list. It is not on the
    /// list yet: that takes a [`List::merge`].
    pub fn sign(&self, change: &Change, keys: &Keys, at: u64) -> Entry {
        let body = Body {
            v: 1,
            n: self.entries.len(),
            prev: self.hashes.last().map(String::as_str),
            at,
            by: keys.id(),
            change,
        };
        // Plain text and numbers always have a JSON form.
        let body = serde_json::to_string(&body).unwrap_or_default();
        Entry {
            sig: keys.sign(LABEL, &body),
            body,
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub(crate) fn hashes(&self) -> &[String] {
        &self.hashes
    }

    /// The name of the whole list, if there is one: the hash of its first entry.
    pub fn first(&self) -> Option<&str> {
        self.hashes.first().map(String::as_str)
    }

    /// The devices on it now, oldest first.
    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|device| device.id == id)
    }

    /// The device that approved this one, which may be gone by now. The first
    /// device approved itself.
    pub fn added_by(&self, id: &str) -> Option<&str> {
        let (_, by, _) = self.added.iter().find(|(added, ..)| added == id)?;
        Some(by)
    }

    /// `ids` as far as they are listed, and whoever they brought in from entry
    /// `since` on. So nobody stays by letting in another device at the last
    /// moment.
    pub fn going_with(&self, ids: &[String], since: usize) -> Vec<String> {
        let mut going = ids.to_vec();
        for (id, by, n) in &self.added {
            if *n >= since && going.contains(by) && !going.contains(id) {
                going.push(id.clone());
            }
        }
        going.retain(|id| self.device(id).is_some());
        going
    }

    /// The devices still listed that `id` let in, and those that they did, and
    /// so on. What the device `mine` let in was somebody else's decision.
    pub fn let_in_by(&self, id: &str, mine: &str) -> Vec<String> {
        let mut found = vec![id.to_owned()];
        for (added, by, _) in &self.added {
            if found.contains(by) && added != mine && !found.contains(added) {
                found.push(added.clone());
            }
        }
        found.retain(|one| one != id && self.device(one).is_some());
        found
    }
}

/// Entries as they go out, read the way that they come in.
pub fn values(entries: &[Entry]) -> Vec<Value> {
    let value = |entry: &Entry| serde_json::json!({ "body": entry.body, "sig": entry.sig });
    entries.iter().map(value).collect()
}

#[cfg(test)]
mod tests;
