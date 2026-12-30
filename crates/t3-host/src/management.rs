//! The outer dispatch reservation owns command IDs and uncertain outcomes.
#[cfg(test)]
mod tests;

use crate::{Fault, Shared, projection};
use globe_core::thread_group::ThreadGroup;
use globe_engine::engine::{Rejection, Space};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

// A missing expectedGroup skips the check. An explicit null requires an ungrouped thread.
fn expected_group<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Option<Option<ThreadGroup>>, D::Error> {
    Option::deserialize(input).map(Some)
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Update {
    #[serde(rename = "thread.metadata.update")]
    Rename { title: String },
    #[serde(rename = "thread.pin")]
    Pin {},
    #[serde(rename = "thread.unpin")]
    Unpin {},
    #[serde(rename = "thread.snooze")]
    Snooze {
        #[serde(rename = "snoozedUntil")]
        until: String,
    },
    #[serde(rename = "thread.unsnooze")]
    Wake { reason: String },
    #[serde(rename = "thread.group.snooze")]
    Topic {
        #[serde(rename = "groupId")]
        group: String,
        members: Vec<String>,
        #[serde(rename = "snoozedUntil")]
        until: Option<String>,
    },
    #[serde(rename = "thread.group.set")]
    SetGroup {
        #[serde(deserialize_with = "Option::deserialize")]
        group: Option<ThreadGroup>,
        #[serde(rename = "expectedGroup", default, deserialize_with = "expected_group")]
        expected: Option<Option<ThreadGroup>>,
    },
    #[serde(rename = "thread.visit")]
    Visit {
        #[serde(rename = "visitedAt")]
        at: String,
        #[serde(rename = "opened")]
        _opened: Option<bool>,
        #[serde(rename = "searchQuery")]
        search: Option<String>,
    },
}

pub(crate) fn supports(payload: &Value) -> bool {
    matches!(
        payload["type"].as_str(),
        Some(
            "thread.metadata.update"
                | "thread.pin"
                | "thread.unpin"
                | "thread.snooze"
                | "thread.unsnooze"
                | "thread.group.snooze"
                | "thread.group.set"
                | "thread.visit"
        )
    )
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && id.trim() == id && !id.chars().any(char::is_control)
}

fn deadline(value: &str) -> Result<u64, Fault> {
    let at = value
        .parse::<jiff::Timestamp>()
        .map_err(|_| Fault::Invalid)?
        .as_millisecond();
    if at <= jiff::Timestamp::now().as_millisecond() {
        return Err(Fault::Invalid);
    }
    u64::try_from(at).map_err(|_| Fault::Invalid)
}

pub(crate) fn dispatch(shared: &Shared, space: &Space, mut payload: Value) -> Result<(), Fault> {
    if !shared.access.operate || shared.project != space.id() {
        return Err(Fault::Denied);
    }
    let fields = payload.as_object_mut().ok_or(Fault::Invalid)?;
    let mut id = |key: &str| match fields.remove(key) {
        Some(Value::String(id)) if valid_id(&id) => Ok(id),
        _ => Err(Fault::Invalid),
    };
    id("commandId")?;
    let thread_id = id("threadId")?;
    let update: Update = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
    let handle = shared.engine.thread(&thread_id).ok_or(Fault::Missing)?;
    let wake = matches!(
        &update,
        Update::Wake { .. } | Update::Topic { until: None, .. }
    );
    if handle.read_open(|thread| {
        if wake {
            thread.paired_wake_time(space).is_some()
        } else {
            projection::visible(thread, space)
        }
    }) != Some(true)
    {
        return Err(Fault::Missing);
    }
    match update {
        Update::Rename { title } => handle.set_remote_title(space, &title),
        Update::Pin {} => handle.set_remote_pin(space, true),
        Update::Unpin {} => handle.set_remote_pin(space, false),
        Update::Snooze { until } => handle.set_remote_snooze(space, Some(deadline(&until)?), None),
        Update::Wake { reason } => {
            if reason != "user" {
                return Err(Fault::Invalid);
            }
            handle.set_remote_snooze(space, None, None)
        }
        Update::Topic {
            group,
            members,
            until,
        } => {
            if !shared.engine.thread_groups_enabled() {
                return Err(Fault::Unsupported);
            }
            if !valid_id(&group)
                || members.is_empty()
                || members.len() > 256
                || !members.iter().all(|id| valid_id(id))
            {
                return Err(Fault::Invalid);
            }
            handle.set_remote_snooze(
                space,
                until.as_deref().map(deadline).transpose()?,
                Some((&group, &members)),
            )
        }
        Update::SetGroup { group, expected } => {
            if !shared.engine.thread_groups_enabled() {
                return Err(Fault::Unsupported);
            }
            for value in group.iter().chain(expected.iter().flatten()) {
                value.validate().map_err(|_| Fault::Invalid)?;
            }
            handle.set_remote_group(space, group, expected)
        }
        Update::Visit { at, search, .. } => {
            if search.is_some_and(|s| s.encode_utf16().count() > 200) {
                return Err(Fault::Invalid);
            }
            let stamp = at.parse::<jiff::Timestamp>().map_err(|_| Fault::Invalid)?;
            let ms = u64::try_from(stamp.as_millisecond()).map_err(|_| Fault::Invalid)?;
            handle.record_remote_visit(space, ms)
        }
    }
    .map_err(|error| match error {
        Rejection::NotFound => Fault::Missing,
        Rejection::Busy => Fault::Busy,
        Rejection::Invalid(_) => Fault::Invalid,
        Rejection::CouldNotSave => Fault::Unavailable,
        Rejection::OutcomeUnknown => Fault::Unknown,
        _ => Fault::Stale,
    })
}
