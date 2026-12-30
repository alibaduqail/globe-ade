//! Public work records from protocol 2. Ignore unrecognized item types. A path,
//! command, or URL on a remote environment is just text on this machine.
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

use crate::{Error, Message, Thread, projection::decode};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MessagePhase {
    #[default]
    Unspecified,
    Unfinished,
    Interim,
    Async,
    Final,
}

/// The public turn item carries ordering and delivery information omitted
/// from the conversation message. Older hosts can omit that item entirely.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct MessageItem {
    pub ordinal: Option<u64>,
    pub phase: MessagePhase,
    pub steer: bool,
}

impl MessageItem {
    pub(super) fn read(value: &Value) -> Option<(&str, Self)> {
        if !matches!(
            value["type"].as_str(),
            Some("user_message" | "assistant_message")
        ) {
            return None;
        }
        let phase = match value["phase"].as_str() {
            _ if value["status"].as_str().is_some_and(|s| s != "completed") => {
                MessagePhase::Unfinished
            }
            _ if value["delivery"] == "async" => MessagePhase::Async,
            Some("commentary" | "partial_answer") => MessagePhase::Interim,
            Some("final_answer") => MessagePhase::Final,
            _ => MessagePhase::Unspecified,
        };
        Some((
            value["messageId"].as_str()?,
            Self {
                ordinal: value["ordinal"].as_u64(),
                phase,
                steer: matches!(
                    value["inputIntent"].as_str(),
                    Some("steer" | "promoted_queued_to_steer")
                ),
            },
        ))
    }
}

impl Message {
    pub fn complete(&self) -> bool {
        !self.streaming && self.item.phase != MessagePhase::Unfinished
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ActivityKind {
    Tool,
    FileChange,
    Notice,
    Error,
}

#[derive(Clone)]
pub struct Activity {
    pub id: String,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub ordinal: Option<u64>,
    pub kind: ActivityKind,
    pub status: String,
    pub label: String,
    pub detail: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Work {
    id: String,
    thread_id: String,
    run_id: Option<String>,
    ordinal: Option<u64>,
    status: String,
    title: Option<String>,
    #[serde(flatten)]
    item: Item,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum Item {
    CommandExecution {
        input: String,
        description: Option<String>,
        output: Option<String>,
        output_omitted: Option<bool>,
        output_indicates_failure: Option<bool>,
        exit_code: Option<i32>,
    },
    FileChange {
        file_name: String,
        additions: Option<u64>,
        deletions: Option<u64>,
        diff_str: Option<String>,
    },
    ProposedPlan {
        markdown: String,
    },
    TodoList {
        steps: Vec<Step>,
    },
    Subagent {
        progress: Option<String>,
        result: Option<String>,
    },
    DynamicTool {
        tool_name: Option<String>,
        input: Option<Value>,
        output: Option<Value>,
        output_omitted: Option<bool>,
        output_expired: Option<bool>,
    },
    FileSearch {
        pattern: Option<String>,
    },
    WebSearch {
        patterns: Option<Vec<String>>,
    },
    SystemNotice {
        message: String,
        level: Option<String>,
    },
    Error {
        failure: Failure,
    },
    RunInterruptRequest {
        message: String,
    },
    RunInterruptResult {
        message: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Step {
    text: String,
    status: String,
}

#[derive(Deserialize)]
struct Failure {
    message: String,
}

// Bound command output on the long-lived projection as well as the rendered row.
fn preview(mut text: String, max_bytes: usize) -> String {
    if text.len() > max_bytes {
        text.truncate(text.floor_char_boundary(max_bytes));
        text.push('…');
    }
    text
}

fn output_tail(text: String) -> String {
    const LIMIT: usize = 16_384;
    if text.len() <= LIMIT {
        text
    } else {
        format!(
            "…\n{}",
            &text[text.ceil_char_boundary(text.len() - LIMIT)..]
        )
    }
}

fn tool_value(value: Value) -> String {
    match value {
        Value::String(text) => text,
        value => value.to_string(),
    }
}

impl Activity {
    /// Forks can display items from two threads with identical item IDs.
    pub fn key(&self) -> (String, String) {
        (self.thread_id.clone(), self.id.clone())
    }

    pub fn details(&self) -> &str {
        if self.detail.is_empty() {
            &self.label
        } else {
            &self.detail
        }
    }

    pub fn is_tool(&self) -> bool {
        matches!(self.kind, ActivityKind::Tool | ActivityKind::FileChange)
    }

    pub fn failed(&self) -> bool {
        self.status == "failed" || self.kind == ActivityKind::Error
    }

    pub(super) fn from_item(value: Value, thread: &str) -> Result<Option<Self>, Error> {
        // Unknown items may have no common fields on a newer server. In
        // particular, never project hidden reasoning as a generic activity.
        let Some(kind) = value["type"].as_str() else {
            return Ok(None);
        };
        if matches!(
            kind,
            "reasoning" | "user_message" | "assistant_message" | "checkpoint"
        ) {
            return Ok(None);
        }
        let Ok(work) = serde_json::from_value::<Work>(value) else {
            return Ok(None);
        };
        if work.thread_id != thread {
            return Err(Error::Protocol);
        }
        let mut status = work.status;
        let kind = match &work.item {
            Item::Error { .. } => ActivityKind::Error,
            Item::SystemNotice { level, .. } if level.as_deref() == Some("error") => {
                ActivityKind::Error
            }
            Item::SystemNotice { .. }
            | Item::RunInterruptRequest { .. }
            | Item::RunInterruptResult { .. }
            | Item::ProposedPlan { .. }
            | Item::TodoList { .. } => ActivityKind::Notice,
            Item::FileChange { .. } => ActivityKind::FileChange,
            _ => ActivityKind::Tool,
        };
        let (label, detail) = match work.item {
            Item::CommandExecution {
                input,
                description,
                output,
                output_omitted,
                output_indicates_failure,
                exit_code,
            } => {
                if status == "completed"
                    && (exit_code.is_some_and(|code| code != 0)
                        || output_indicates_failure == Some(true))
                {
                    status = "failed".into();
                }
                let label = description
                    .or(work.title)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| input.lines().next().unwrap_or("Command").to_owned());
                let mut text = preview(input, 4096);
                if let Some(output) = output.filter(|s| !s.is_empty()) {
                    text.push_str("\n\n");
                    text.push_str(&output_tail(output));
                }
                if output_omitted == Some(true) {
                    text.push_str("\nOutput shortened by the server.");
                }
                if let Some(code) = exit_code {
                    text.push_str(&format!("\nExit code {code}"));
                }
                (label, text)
            }
            Item::FileChange {
                file_name,
                additions,
                deletions,
                diff_str,
            } => {
                let mut label = file_name;
                if let (Some(added), Some(deleted)) = (additions, deletions) {
                    label.push_str(&format!("   +{added}  −{deleted}"));
                }
                (label, diff_str.unwrap_or_default())
            }
            Item::ProposedPlan { markdown } => ("Proposed plan".into(), markdown),
            Item::TodoList { steps } => {
                let done = steps.iter().filter(|s| s.status == "completed").count();
                let label = format!("Plan · {done} of {} complete", steps.len());
                let mut text = String::new();
                for step in steps {
                    let bullet = match &*step.status {
                        "completed" => "✓",
                        "running" => "→",
                        _ => "○",
                    };
                    text.push_str(&format!("{bullet} {}\n", step.text));
                    if text.len() > 16_384 {
                        break;
                    }
                }
                (label, text)
            }
            Item::Subagent { progress, result } => (
                work.title.unwrap_or_else(|| "Subagent".into()),
                result.or(progress).unwrap_or_default(),
            ),
            Item::DynamicTool {
                tool_name,
                input,
                output,
                output_omitted,
                output_expired,
            } => {
                let name = tool_name.or(work.title).unwrap_or_else(|| "Tool".into());
                let mut text = input
                    .map(|value| preview(tool_value(value), 4096))
                    .unwrap_or_default();
                if let Some(output) = output {
                    if !text.is_empty() {
                        text.push_str("\n\n");
                    }
                    text.push_str(&output_tail(tool_value(output)));
                }
                if output_expired == Some(true) {
                    text.push_str("\nOutput expired.");
                } else if output_omitted == Some(true) {
                    text.push_str("\nOutput shortened by the server.");
                }
                (name, text)
            }
            Item::FileSearch { pattern } => ("File search".into(), pattern.unwrap_or_default()),
            Item::WebSearch { patterns } => {
                ("Web search".into(), patterns.unwrap_or_default().join("\n"))
            }
            Item::Error { failure } => (
                work.title.unwrap_or_else(|| "Error".into()),
                failure.message,
            ),
            Item::SystemNotice { message, .. } => {
                (work.title.unwrap_or_else(|| "Notice".into()), message)
            }
            Item::RunInterruptRequest { message } | Item::RunInterruptResult { message } => {
                ("Run interruption".into(), message)
            }
            Item::Other => return Ok(None),
        };
        Ok(Some(Self {
            id: work.id,
            thread_id: work.thread_id,
            run_id: work.run_id,
            ordinal: work.ordinal,
            kind,
            status,
            label: preview(label, 600),
            detail: preview(detail, 22_528),
        }))
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkpoint {
    pub id: String,
    pub thread_id: String,
    pub app_run_ordinal: Option<u64>,
    pub status: String,
    #[serde(default)]
    pub conversation_only: bool,
}

impl Thread {
    /// One turn can have checkpoints in multiple repositories. The server
    /// resolves those scopes and the baseline independently for each Git diff.
    pub fn reviewable_turns(&self) -> BTreeSet<u64> {
        let mut ready = BTreeSet::new();
        let mut missing = BTreeSet::new();
        for cp in &self.checkpoints {
            if let Some(turn) = cp.app_run_ordinal.filter(|&n| n > 0)
                && !cp.conversation_only
            {
                if cp.status == "ready" {
                    ready.insert(turn);
                } else {
                    missing.insert(turn);
                }
            }
        }
        ready.retain(|turn| !missing.contains(turn));
        ready
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffRequest {
    /// Identifies this read locally, even after a rewind reuses the turn number.
    #[serde(skip)]
    pub request_id: uuid::Uuid,
    pub thread_id: String,
    pub from_turn_count: u64,
    pub to_turn_count: u64,
    pub ignore_whitespace: bool,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnDiff {
    pub thread_id: String,
    pub from_turn_count: u64,
    pub to_turn_count: u64,
    pub diff: String,
    #[serde(default)]
    pub repositories: Vec<RepositoryDiff>,
}

#[derive(Clone, Deserialize)]
pub struct RepositoryDiff {
    pub name: String,
    pub diff: String,
}

impl DiffRequest {
    pub(super) fn spans_full_thread(&self) -> bool {
        self.from_turn_count == 0 && self.to_turn_count > 1
    }

    pub(super) fn validate(&self, view: &Thread) -> Result<(), Error> {
        if view.id != self.thread_id || !view.reviewable_turns().contains(&self.to_turn_count) {
            return Err(Error::StaleSelection);
        }
        if self.from_turn_count >= self.to_turn_count {
            return Err(Error::InvalidCommand);
        }
        Ok(())
    }

    pub(super) fn result(&self, value: Value) -> Result<TurnDiff, Error> {
        let diff: TurnDiff = decode(value)?;
        if diff.thread_id != self.thread_id
            || diff.from_turn_count != self.from_turn_count
            || diff.to_turn_count != self.to_turn_count
        {
            return Err(Error::Protocol);
        }
        Ok(diff)
    }
}
