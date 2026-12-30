//! The host supplies the owner. Device selection and every photo stay on the
//! desktop until the user answers the matching request.
use super::{DesktopAction, Reply, Thread, ThreadHandle, desktop};
use crate::{engine::space_id, thread::State};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::{Value, json};
use std::{os::unix::net::UnixStream, time::Duration};

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(try_from = "String")]
enum Host {
    #[default]
    #[serde(rename = "local")]
    Local,
}

impl TryFrom<String> for Host {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value == "local" || value.eq_ignore_ascii_case("This machine") {
            Ok(Self::Local)
        } else {
            Err("Choose the local Globe desktop.")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Ios,
    Android,
}

fn device_id<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let id = String::deserialize(d)?;
    if id.is_empty()
        || id.trim() != id
        || id.encode_utf16().count() > 256
        || id.chars().any(char::is_control)
    {
        return Err(D::Error::custom("Use a deviceId from device_list."));
    }
    Ok(Some(id))
}

fn platform<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Platform>, D::Error> {
    match String::deserialize(d)?.as_str() {
        "ios" => Ok(Some(Platform::Ios)),
        "android" => Ok(Some(Platform::Android)),
        _ => Err(D::Error::custom("Choose ios or android.")),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct List {
    #[serde(default)]
    host_id: Host,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Open {
    #[serde(default)]
    host_id: Host,
    #[serde(
        default,
        deserialize_with = "device_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub device_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "platform",
        skip_serializing_if = "Option::is_none"
    )]
    pub platform: Option<Platform>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Screenshot {
    #[serde(default)]
    host_id: Host,
    #[serde(
        default,
        deserialize_with = "device_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub device_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Close {
    #[serde(default)]
    host_id: Host,
    #[serde(
        default,
        deserialize_with = "device_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub device_id: Option<String>,
    #[serde(default)]
    pub shutdown: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    pub project: String,
    pub thread: String,
    pub agent: u64,
    pub turn: usize,
}

impl Owner {
    pub fn current(thread: &Thread) -> Option<Self> {
        let record = thread.record();
        if !thread.open()
            || thread.state() != State::Running
            || thread.session_lost()
            || !record.session.turn_open()
        {
            return None;
        }
        Some(Self {
            project: space_id(&record.project),
            thread: thread.id().to_owned(),
            agent: thread.agent()?,
            turn: record.turn_count(),
        })
    }
}

#[derive(Serialize, Deserialize)]
pub enum Action {
    List,
    Open(Open),
    Screenshot(Screenshot),
    Close(Close),
}

#[derive(Serialize, Deserialize)]
pub struct Request {
    pub owner: Owner,
    pub action: Action,
}

pub fn screenshot(device: Value, png: &[u8], (width, height): (u32, u32)) -> Value {
    json!({
        "device":device,
        "screenshot":{"mimeType":"image/png","width":width,"height":height,"data":BASE64_STANDARD.encode(png)}
    })
}

impl Action {
    fn send(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let owner = parent
            .read(|t| {
                if !t.permits_tools(key) {
                    return None;
                }
                Owner::current(t)
            })
            .ok_or("This device request needs a live agent turn.")?;
        desktop::private(
            parent,
            key,
            peer,
            DesktopAction::Devices(Box::new(Request {
                owner,
                action: self,
            })),
            Duration::from_secs(300),
        )
    }
}

impl List {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        Action::List.send(parent, key, peer)
    }
}

impl Open {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        Action::Open(self).send(parent, key, peer)
    }
}

impl Screenshot {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        Action::Screenshot(self).send(parent, key, peer)
    }
}

impl Close {
    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        Action::Close(self).send(parent, key, peer)
    }
}
