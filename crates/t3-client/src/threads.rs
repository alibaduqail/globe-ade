use crate::{Error, ThreadSummary};
use globe_core::thread_group::ThreadGroup;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct ThreadFeatures {
    pub rename: bool,
    pub archive: bool,
    pub visits: bool,
    pub pinning: bool,
    /// The server can hide topics without removing saved memberships.
    pub show_groups: bool,
    pub grouping: bool,
    pub settlement: bool,
    pub snooze: bool,
    pub topic_snooze: bool,
    pub portable_copy: bool,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Placement {
    pub pinned_at: Option<String>,
    pub group: Option<ThreadGroup>,
    pub archived_at: Option<String>,
    pub latest_run_id: Option<String>,
    pub settled_override: Option<String>,
    pub snoozed_until: Option<String>,
    pub last_visited_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadChange {
    Rename(String),
    Pin,
    Unpin,
    SetGroup(Option<ThreadGroup>),
    Settle,
    Unsettle,
    Snooze(String),
    Unsnooze,
    SnoozeTopic {
        members: Vec<String>,
        until: Option<String>,
    },
    Visit(String),
    Archive,
    Unarchive,
}

impl crate::Shell {
    pub fn topic_snooze_members(&self, row: &ThreadSummary) -> Option<Vec<String>> {
        let group = &row.placement.group.as_ref()?.id;
        let mut members: Vec<_> = self
            .threads
            .iter()
            .filter(|other| {
                other.project_id == row.project_id
                    && other.placement.archived_at.is_none()
                    && other
                        .placement
                        .group
                        .as_ref()
                        .is_some_and(|g| g.id == *group)
                    && other.placement.snoozed_until.is_some()
                        == row.placement.snoozed_until.is_some()
            })
            .map(|t| t.id.clone())
            .take(257)
            .collect();
        if members.len() > 256 || !members.contains(&row.id) {
            return None;
        }
        members.sort_unstable();
        Some(members)
    }
}

impl ThreadChange {
    pub(super) fn payload(
        &self,
        features: ThreadFeatures,
        thread: &ThreadSummary,
        command_id: &str,
    ) -> Result<Value, Error> {
        let mut payload = json!({"commandId":command_id,"threadId":thread.id});
        let kind = match self {
            Self::Rename(title) if features.rename => {
                let title = title.trim();
                if title.is_empty() || title.chars().any(char::is_control) {
                    return Err(Error::InvalidCommand);
                }
                payload["title"] = json!(title);
                "thread.metadata.update"
            }
            Self::Pin | Self::Unpin if features.pinning => {
                let pin = matches!(self, Self::Pin);
                if thread.placement.pinned_at.is_some() == pin {
                    return Err(Error::StaleSelection);
                }
                if pin { "thread.pin" } else { "thread.unpin" }
            }
            Self::SetGroup(group) if features.grouping => {
                if let Some(group) = group {
                    group.validate().map_err(|_| Error::InvalidCommand)?;
                }
                payload["group"] = json!(group);
                payload["expectedGroup"] = json!(thread.placement.group);
                "thread.group.set"
            }
            Self::Settle if features.settlement => {
                if thread.active_run_id.is_some()
                    || thread.placement.settled_override.as_deref() == Some("settled")
                {
                    return Err(Error::StaleSelection);
                }
                if let Some(id) = &thread.placement.latest_run_id {
                    payload["expectedLatestRunId"] = json!(id);
                }
                "thread.settle"
            }
            Self::Unsettle if features.settlement => {
                if thread.placement.settled_override.as_deref() != Some("settled") {
                    return Err(Error::StaleSelection);
                }
                payload["reason"] = json!("user");
                "thread.unsettle"
            }
            Self::Snooze(until) if features.snooze => {
                if until.trim().is_empty() {
                    return Err(Error::InvalidCommand);
                }
                payload["snoozedUntil"] = json!(until);
                "thread.snooze"
            }
            Self::Unsnooze if features.snooze => {
                if thread.placement.snoozed_until.is_none() {
                    return Err(Error::StaleSelection);
                }
                payload["reason"] = json!("user");
                "thread.unsnooze"
            }
            Self::SnoozeTopic { members, until }
                if features.snooze && features.grouping && features.topic_snooze =>
            {
                let group = thread
                    .placement
                    .group
                    .as_ref()
                    .ok_or(Error::StaleSelection)?;
                if until.is_none() != thread.placement.snoozed_until.is_some() {
                    return Err(Error::StaleSelection);
                }
                payload["groupId"] = json!(group.id);
                payload["members"] = json!(members);
                if let Some(at) = until {
                    payload["snoozedUntil"] = json!(at);
                }
                "thread.group.snooze"
            }
            Self::Visit(at) if features.visits => {
                if at.trim().is_empty() {
                    return Err(Error::InvalidCommand);
                }
                payload["visitedAt"] = json!(at);
                "thread.visit"
            }
            Self::Archive if features.archive => {
                if thread.active_run_id.is_some() {
                    return Err(Error::StaleSelection);
                }
                "thread.archive"
            }
            Self::Unarchive if features.archive => "thread.unarchive",
            _ => return Err(Error::Unsupported),
        };
        payload["type"] = json!(kind);
        Ok(payload)
    }
}
