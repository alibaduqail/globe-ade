//! Messages on a computer's relay connection for its cloud assistants.

use crate::bytes::{decode, encode, random};
use serde::{Deserialize, Serialize};

/// The relay assigns its own internal name. This id is local to our device.
pub fn new_id() -> std::io::Result<String> {
    let bytes = random()?;
    let (id, _) = bytes.split_at(16);
    Ok(encode(id))
}

pub fn valid_id(id: &str) -> bool {
    decode::<16>(id).is_some()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub assistant: String,
    pub linked: bool,
    pub looked: Option<u64>,
    pub wakes: bool,
    pub seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum What {
    Assigned {
        project: String,
        title: String,
        text: String,
    },
    Posted {
        by: String,
        from: Writer,
        text: String,
    },
    State {
        state: State,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Removed {
        #[serde(flatten)]
        post: Removed,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Removed {
    Sent { seq: u64 },
    Received { n: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Writer {
    User,
    Main,
    Globe,
    Task,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    SentBack,
    Done,
    Dropped,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Said {
    Posted {
        text: String,
    },
    Report {
        state: Report,
        text: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Report {
    Ready,
    Blocked,
    #[serde(other)]
    Unknown,
}
