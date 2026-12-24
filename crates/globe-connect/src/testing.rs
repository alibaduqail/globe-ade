//! What the tests share: the made-up devices of the fixtures and their lists.

use crate::{
    Keys,
    bytes::decode,
    list::{Change, Device, Kind, List, values},
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{fs, path::PathBuf};

pub fn folder() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/globe-connect"
    ))
}

pub fn fixture<T: DeserializeOwned>(name: &str) -> T {
    let text = fs::read_to_string(folder().join(name)).expect("fixture");
    serde_json::from_str(&text).expect("fixture JSON")
}

pub struct Known {
    pub device: Device,
    pub keys: Keys,
}

/// A device of `devices.json`.
pub fn known(name: &str) -> Known {
    let all: Value = fixture("devices.json");
    let found = &all["devices"][name];
    let secret = |field: &str| {
        decode(found[field].as_str().expect("secret")).expect("a secret has 32 bytes")
    };
    let keys = Keys::from_secrets(secret("signSecret"), secret("channelSecret"));
    let device: Device = serde_json::from_value(found.clone()).expect("device");
    assert_eq!(keys.id(), device.id);
    assert_eq!(keys.channel(), device.channel);
    Known { device, keys }
}

pub fn extend(list: &mut List, change: &Change, by: &Known) {
    let at = 1_800_000_000_000 + list.entries().len() as u64;
    let entry = list.sign(change, &by.keys, at);
    assert_eq!(list.merge(&values(&[entry])), Ok(1));
}

/// A phone, a computer and a server, all added by the phone.
pub fn household() -> List {
    let phone = known("phone");
    let mut list = List::default();
    for name in ["phone", "computer", "server"] {
        extend(&mut list, &Change::Add(known(name).device), &phone);
    }
    assert_eq!(list.devices()[2].kind, Kind::Server);
    list
}
