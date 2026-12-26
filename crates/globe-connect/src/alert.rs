//! Alerts for phones that are asleep. The relay and Apple pass them on and see
//! only bytes: "Alerts" in `docs/globe-connect.md`.

use crate::{
    Keys,
    bytes::{decode, encode},
    keys::is_signed,
};
use hpke::{
    Deserializable, Kem, OpModeS, Serializable, aead::ChaCha20Poly1305, kdf::HkdfSha256,
    kem::X25519HkdfSha256, single_shot_seal,
};
use serde::{Deserialize, Serialize};

/// What a phone signs its alert key with.
const KEY: &str = "globe-connect alerts v1\n";
/// What a computer signs an alert with.
const ALERT: &str = "globe alert v1\n";
const INFO: &[u8] = b"globe alert v1";

/// Apple takes 4096 bytes, and the relay adds its own words.
pub const SEALED_CHARS: usize = 3600;
const TITLE_BYTES: usize = 120;
const TEXT_BYTES: usize = 300;

/// Which alerts a phone wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    All,
    /// Only when an agent needs the user.
    Needed,
    /// Off, or something from a newer Globe.
    #[serde(other)]
    Off,
}

/// A phone that wants alerts, as the relay tells it. Nothing in it is checked yet.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Phone {
    pub id: String,
    /// The public key that alerts are sealed for.
    pub key: String,
    pub sig: String,
    pub level: Level,
}

impl Phone {
    /// Whether the device `id` itself chose this key, for the list that starts
    /// with `first`. Without this check the relay could give its own key.
    pub fn is_true(&self, first: &str) -> bool {
        is_signed(&self.id, KEY, &format!("{first}\n{}", self.key), &self.sig)
    }
}

/// What a phone shows and where a tap leads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    /// Milliseconds since 1970 by the computer's clock.
    pub at: u64,
    pub space: String,
    /// The post it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<u64>,
    /// The task that the post is in. Without one, it is in `#main-chat`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<u64>,
    /// The thread that waits for a permission or an answer, in place of a post.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    pub title: String,
    pub text: String,
}

#[derive(Serialize)]
#[cfg_attr(any(test, feature = "test-support"), derive(Deserialize))]
struct Body {
    by: String,
    to: String,
    #[serde(flatten)]
    alert: Alert,
}

#[derive(Serialize)]
#[cfg_attr(any(test, feature = "test-support"), derive(Deserialize))]
struct Signed {
    body: String,
    sig: String,
}

impl Alert {
    /// Signs it and seals it for one phone. Nothing if its key is no key.
    pub fn seal(&self, by: &Keys, to: &Phone) -> Option<String> {
        let mut alert = self.clone();
        // Escaping can make a hidden character six times as long.
        for (text, most) in [
            (&mut alert.title, TITLE_BYTES),
            (&mut alert.text, TEXT_BYTES),
        ] {
            text.retain(|c| c == '\n' || !c.is_control());
            text.truncate(text.floor_char_boundary(most));
        }
        let body = Body {
            by: by.id().into(),
            to: to.id.clone(),
            alert,
        };
        let body = serde_json::to_string(&body).ok()?;
        let sig = by.sign(ALERT, &body);
        let signed = serde_json::to_vec(&Signed { body, sig }).ok()?;
        let key = decode::<32>(&to.key)?;
        let key = <X25519HkdfSha256 as Kem>::PublicKey::from_bytes(&key).ok()?;
        let (start, rest) = single_shot_seal::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
            &OpModeS::Base,
            &key,
            INFO,
            &signed,
            b"",
        )
        .ok()?;
        let sealed = encode(&[&start.to_bytes()[..], &rest].concat());
        (sealed.len() <= SEALED_CHARS).then_some(sealed)
    }
}

/// What a phone does with its keys and with a sealed alert.
#[cfg(any(test, feature = "test-support"))]
pub mod phone {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::{ALERT, Alert, Body, INFO, KEY, Level, Phone, Signed};
    use crate::{
        Keys,
        bytes::{decode_any, encode, hash},
        keys::is_signed,
    };
    use hpke::{
        Deserializable, Kem, OpModeR, Serializable, aead::ChaCha20Poly1305, kdf::HkdfSha256,
        kem::X25519HkdfSha256, single_shot_open,
    };

    /// The made-up private key that the tests open alerts with.
    pub fn secret() -> [u8; 32] {
        hash(&[b"made-up alert key"])
    }

    pub fn wants(keys: &Keys, first: &str, level: Level) -> Phone {
        let secret = <X25519HkdfSha256 as Kem>::PrivateKey::from_bytes(&secret()).unwrap();
        let key = encode(&X25519HkdfSha256::sk_to_pk(&secret).to_bytes());
        Phone {
            id: keys.id().into(),
            sig: keys.sign(KEY, &format!("{first}\n{key}")),
            key,
            level,
        }
    }

    /// The alert and the text that its signature covers, if `by` sealed it for `to`.
    pub fn open(sealed: &str, by: &str, to: &str) -> Option<(Alert, String)> {
        let sealed = decode_any(sealed)?;
        let (start, rest) = sealed.split_at_checked(32)?;
        let secret = <X25519HkdfSha256 as Kem>::PrivateKey::from_bytes(&secret()).ok()?;
        let start = <X25519HkdfSha256 as Kem>::EncappedKey::from_bytes(start).ok()?;
        let opened = single_shot_open::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
            &OpModeR::Base,
            &secret,
            &start,
            INFO,
            rest,
            b"",
        );
        let signed: Signed = serde_json::from_slice(&opened.ok()?).ok()?;
        let body: Body = serde_json::from_str(&signed.body).ok()?;
        let right =
            body.by == by && body.to == to && is_signed(by, ALERT, &signed.body, &signed.sig);
        right.then_some((body.alert, signed.body))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::disallowed_methods)]

    use super::{Alert, Level, Phone, SEALED_CHARS, phone};
    use crate::{
        bytes::{decode_any, encode},
        testing::{fixture, folder, household, known},
    };
    use serde_json::{Value, json};

    fn alert() -> Alert {
        Alert {
            at: 1_800_000_000_000,
            space: "space-1".into(),
            entry: Some(11),
            task: Some(5),
            thread: None,
            title: "Codex PR tester mentioned you".into(),
            text: "@sam Should the test cover the setting of the system too?".into(),
        }
    }

    fn wanting() -> Phone {
        phone::wants(
            &known("phone").keys,
            household().first().unwrap(),
            Level::Needed,
        )
    }

    #[test]
    fn the_example_opens_and_says_what_it_should() {
        let example: Value = fixture("alerts.json");
        let text = |field: &str| example[field].as_str().unwrap();
        let (computer, phone) = (known("computer").device.id, known("phone").device.id);
        assert_eq!(example["alertSecret"], encode(&phone::secret()));
        assert_eq!(example["first"], household().first().unwrap());
        let told = &example["alerts"];
        let wanted = wanting();
        assert_eq!(told["key"], wanted.key);
        assert_eq!(told["sig"], wanted.sig);
        assert_eq!((text("by"), text("to")), (&*computer, &*phone));
        let (opened, body) = phone::open(text("sealed"), &computer, &phone).unwrap();
        assert_eq!(opened, alert());
        assert_eq!(text("body"), body);
    }

    /// Run it by hand after a change to the format. Each run seals anew.
    #[test]
    #[ignore = "writes fixtures/globe-connect/alerts.json"]
    fn write_the_example() {
        let (computer, wanted) = (known("computer"), wanting());
        let sealed = alert().seal(&computer.keys, &wanted).unwrap();
        let (by, to) = (computer.device.id, wanted.id);
        let example = json!({
            "about": "Written by the test write_the_example in crates/globe-connect/src/alert.rs. Every key here is made up. `by` and `to` are the computer and the phone of devices.json.",
            "alertSecret": encode(&phone::secret()),
            "first": household().first().unwrap(),
            "alerts": {"type": "alerts", "id": 1, "level": "needed", "token": "00".repeat(32), "sandbox": true, "key": wanted.key, "sig": wanted.sig},
            "by": by,
            "to": to,
            "body": phone::open(&sealed, &by, &to).unwrap().1,
            "sealed": sealed,
        });
        let text = serde_json::to_string_pretty(&example).unwrap();
        std::fs::write(folder().join("alerts.json"), text + "\n").unwrap();
    }

    #[test]
    fn a_key_counts_only_if_the_phone_signed_it_for_this_list() {
        let list = household();
        let first = list.first().unwrap();
        let wanted = wanting();
        assert!(wanted.is_true(first));
        assert!(!wanted.is_true("another list"));
        let mut swapped = wanted.clone();
        swapped.key = known("stranger").device.channel;
        assert!(!swapped.is_true(first));
        let mut stranger = phone::wants(&known("stranger").keys, first, Level::All);
        stranger.id = wanted.id;
        assert!(!stranger.is_true(first));
    }

    #[test]
    fn a_changed_alert_doesnt_open_and_a_wrong_signer_is_refused() {
        let (computer, server) = (known("computer"), known("server"));
        let wanted = wanting();
        let sealed = alert().seal(&computer.keys, &wanted).unwrap();
        assert_eq!(phone::open(&sealed, server.keys.id(), &wanted.id), None);
        assert_eq!(
            phone::open(&sealed, computer.keys.id(), server.keys.id()),
            None
        );
        let mut bytes = decode_any(&sealed).unwrap();
        for at in [0, 40, bytes.len() - 1] {
            bytes[at] ^= 1;
            assert_eq!(
                phone::open(&encode(&bytes), computer.keys.id(), &wanted.id),
                None
            );
            bytes[at] ^= 1;
        }
        let mut no_key = wanted;
        no_key.key = encode(&[0; 32]);
        assert_eq!(alert().seal(&computer.keys, &no_key), None);
    }

    #[test]
    fn the_longest_alert_fits() {
        let computer = known("computer");
        let long = Alert {
            space: "s".repeat(36),
            title: "\"".repeat(9000),
            text: "\u{1}\"\\\n".repeat(9000),
            thread: Some("t".repeat(36)),
            entry: Some(u64::MAX),
            task: Some(u64::MAX),
            ..alert()
        };
        let sealed = long.seal(&computer.keys, &wanting()).unwrap();
        assert!(sealed.len() <= SEALED_CHARS);
    }
}
