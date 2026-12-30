use super::{Message, Reply};
use globe_core::session::{ImportedItem, ToolResult};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};

// Keep the same snapshot as the messages. Read only the public fields needed
// for history. In particular, dynamic tools have arbitrary inputs and outputs.
pub(super) const ITEMS: &str = "
(SELECT json_group_array(CASE WHEN json_valid(i.payload_json) THEN
   CASE WHEN coalesce(json_extract(i.payload_json, '$.threadId'), i.thread_id) = i.thread_id
         AND coalesce(json_extract(i.payload_json, '$.runId'), i.run_id) = i.run_id
         AND coalesce(json_extract(i.payload_json, '$.type'), i.type) = i.type
   THEN json_object(
      'run', i.run_id, 'kind', i.type, 'status', coalesce($STATUS, ''),
      'message', CASE WHEN json_type(i.payload_json, '$.messageId') = 'text'
          THEN json_extract(i.payload_json, '$.messageId') END,
      'queued', json_extract(i.payload_json, '$.inputIntent') IS 'queued_turn',
      'label', substr(CASE i.type
          WHEN 'command_execution' THEN CASE WHEN json_type(i.payload_json, '$.input') = 'text'
            THEN json_extract(i.payload_json, '$.input') END
          WHEN 'file_change' THEN CASE WHEN json_type(i.payload_json, '$.fileName') = 'text'
            THEN json_extract(i.payload_json, '$.fileName') END
          WHEN 'dynamic_tool' THEN CASE WHEN json_type(i.payload_json, '$.toolName') = 'text'
            THEN json_extract(i.payload_json, '$.toolName') END
          WHEN 'file_search' THEN CASE WHEN json_type(i.payload_json, '$.pattern') = 'text'
            THEN json_extract(i.payload_json, '$.pattern') END
          WHEN 'web_search' THEN CASE WHEN json_type(i.payload_json, '$.patterns[0]') = 'text'
            THEN json_extract(i.payload_json, '$.patterns[0]') END
      END, 1, 512),
      'exit', CASE WHEN json_type(i.payload_json, '$.exitCode') = 'integer' THEN json_extract(i.payload_json, '$.exitCode') END,
      'failed', json_extract(i.payload_json, '$.outputIndicatesFailure') IS 1,
      'added', CASE WHEN json_type(i.payload_json, '$.additions') = 'integer' THEN json_extract(i.payload_json, '$.additions') END,
      'removed', CASE WHEN json_type(i.payload_json, '$.deletions') = 'integer' THEN json_extract(i.payload_json, '$.deletions') END
   ) END END ORDER BY i.ordinal)
 FROM orchestration_v2_projection_turn_items i
 JOIN orchestration_v2_projection_runs r ON r.thread_id = i.thread_id AND r.run_id = i.run_id
 WHERE i.thread_id = t.thread_id AND r.status <> 'rolled_back'
   AND ($STATUS IS NOT NULL OR i.type IN ('user_message','assistant_message'))
   AND i.type IN ('user_message','assistant_message','command_execution','file_change',
                  'dynamic_tool','file_search','web_search','subagent'))";

#[derive(Deserialize)]
struct Row {
    run: String,
    status: String,
    #[serde(flatten)]
    kind: Kind,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Kind {
    UserMessage {
        message: String,
        queued: i32,
    },
    AssistantMessage {
        message: String,
    },
    CommandExecution {
        label: String,
        exit: Option<i32>,
        failed: i32,
    },
    FileChange {
        label: String,
        added: Option<u64>,
        removed: Option<u64>,
    },
    DynamicTool {
        label: Option<String>,
    },
    FileSearch {
        label: Option<String>,
    },
    WebSearch {
        label: Option<String>,
    },
    Subagent,
}

// A command line can contain environment assignments, headers and credentials.
// Keep its program and a known subcommand, never copy arguments or output.
fn command(input: &str) -> String {
    let mut words = input.split_whitespace();
    let first = words.next().unwrap_or_default();
    let program = first.rsplit('/').next().unwrap_or_default();
    if program.is_empty()
        || !first
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
    {
        return "[Command omitted]".into();
    }
    let mut summary = program.to_owned();
    if let Some(
        action @ ("build" | "test" | "check" | "status" | "diff" | "log" | "run" | "fmt" | "clippy"
        | "lint"),
    ) = words.next()
    {
        summary.push(' ');
        summary.push_str(action);
    }
    if summary != input.trim() {
        summary.push_str(" …");
    }
    summary
}

fn label(text: Option<String>) -> String {
    text.filter(|s| !s.contains(['=', '\n', '\r', '$', ':']))
        .unwrap_or_default()
}

impl Kind {
    fn work(self, status: &str) -> Option<ImportedItem> {
        let mut is_error = status == "failed";
        let mut output = String::new();
        let (name, input) = match self {
            // T3 records its workspace setup step as a command, even for local folders.
            Kind::CommandExecution { label, .. } if label == "Preparing workspace" => {
                ("Workspace preparation", json!({}))
            }
            Kind::CommandExecution {
                label,
                exit,
                failed,
            } => {
                is_error |= failed == 1 || exit.is_some_and(|code| code != 0);
                if let Some(code) = exit {
                    output = format!("Exit code {code}");
                }
                ("Shell", json!({ "command": command(&label) }))
            }
            Kind::FileChange {
                label,
                added,
                removed,
            } => {
                if let (Some(a), Some(d)) = (added, removed) {
                    output = format!("+{a} −{d}");
                }
                ("Edit", json!({ "file_path": label }))
            }
            Kind::DynamicTool { label: name } => ("Tool", json!({ "name": label(name) })),
            Kind::FileSearch { label: pattern } => ("Grep", json!({ "pattern": label(pattern) })),
            Kind::WebSearch { label: query } => ("Web search", json!({ "query": label(query) })),
            Kind::Subagent => ("Agent", json!({})),
            Kind::UserMessage { .. } | Kind::AssistantMessage { .. } => return None,
        };
        let result = match status {
            "completed" | "failed" => Some(ToolResult { output, is_error }),
            "cancelled" | "interrupted" | "running" | "waiting" | "pending" | "idle" => None,
            _ => return None,
        };
        Some(ImportedItem::Tool {
            name: name.into(),
            input,
            result,
        })
    }
}

#[derive(Default)]
pub(super) struct Timeline {
    work: HashMap<String, VecDeque<(usize, ImportedItem)>>,
}

impl Timeline {
    pub(super) fn read(items: Value, messages: &mut Vec<Message>) -> Self {
        let mut timeline = Self::default();
        let Value::Array(items) = items else {
            return timeline;
        };
        let mut anchors = HashMap::new();
        for (position, value) in items.into_iter().enumerate() {
            let Ok(row) = serde_json::from_value::<Row>(value) else {
                continue;
            };
            match row.kind {
                Kind::UserMessage { message, queued } => {
                    anchors
                        .entry((message, row.run, "user"))
                        .or_insert((position, queued == 1));
                }
                Kind::AssistantMessage { message } => {
                    anchors
                        .entry((message, row.run, "assistant"))
                        .or_insert((position, false));
                }
                kind => {
                    if let Some(item) = kind.work(&row.status) {
                        timeline
                            .work
                            .entry(row.run)
                            .or_default()
                            .push_back((position, item));
                    }
                }
            }
        }
        messages.retain_mut(|message| {
            let Some(run) = &message.run else {
                return true;
            };
            let key = (message.id.clone(), run.clone(), message.role.as_str());
            let Some(&(position, queued)) = anchors.get(&key) else {
                return true;
            };
            if queued
                && (message.status.as_deref() == Some("queued")
                    || (message.status.as_deref() == Some("cancelled") && message.started == 0))
            {
                return false;
            }
            message.position = Some(position);
            true
        });
        // Older imports may have no items. Their creation order is all we have.
        if messages.iter().all(|message| message.position.is_some()) {
            messages.sort_by_key(|message| message.position);
        }
        timeline
    }

    pub(super) fn append(&mut self, run: Option<&str>, before: Option<usize>, reply: &mut Reply) {
        let Some(work) = run.and_then(|run| self.work.get_mut(run)) else {
            return;
        };
        let Reply::Timeline { items, .. } = reply else {
            return;
        };
        let stop = before.unwrap_or(usize::MAX);
        while let Some((_, item)) = work.pop_front_if(|(position, _)| *position < stop) {
            items.push(item);
        }
    }
}
