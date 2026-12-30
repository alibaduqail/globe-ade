use std::collections::HashMap;
use std::io;

use serde_json::{Map, Value, json};

use super::field;
use crate::session::{BlockContent, BlockId, BlockKind, Event, Retry, ToolCallId};

pub(super) struct Items {
    next_block: u64,
    messages: HashMap<String, BlockId>,
    tools: HashMap<String, Value>,
}

impl Items {
    pub fn new(next_block: u64) -> Self {
        Self {
            next_block,
            messages: HashMap::new(),
            tools: HashMap::new(),
        }
    }

    pub fn clear(&mut self) {
        self.messages.clear();
        self.tools.clear();
    }

    pub fn input(&self, id: &str) -> Option<&Value> {
        self.tools.get(id)
    }

    pub(super) fn next(&mut self) -> BlockId {
        let block = BlockId::new(self.next_block);
        self.next_block += 1;
        block
    }

    pub fn decode(&mut self, method: &str, params: &Value) -> io::Result<Vec<Event>> {
        let mut events = Vec::new();
        match method {
            "item/agentMessage/delta" | "item/plan/delta" => {
                let id = field(params, "itemId")?;
                let block = match self.messages.get(id) {
                    Some(block) => *block,
                    None => {
                        let block = self.next();
                        self.messages.insert(id.to_owned(), block);
                        events.push(Event::BlockStarted {
                            block,
                            kind: BlockKind::Text,
                        });
                        block
                    }
                };
                let text = params["delta"].as_str().unwrap_or_default().to_owned();
                events.push(Event::BlockDelta { block, text });
            }
            "item/started" | "item/completed" => {
                let item = &params["item"];
                let id = field(item, "id")?;
                let complete = method == "item/completed";
                match field(item, "type")? {
                    "agentMessage" | "plan" if complete => {
                        let block = self.messages.remove(id).unwrap_or_else(|| self.next());
                        events.push(Event::BlockCompleted {
                            block,
                            aborted: false,
                            content: BlockContent::Text(
                                item["text"].as_str().unwrap_or_default().to_owned(),
                            ),
                        });
                    }
                    kind => {
                        let Some((name, input)) = tool(kind, item) else {
                            return Ok(events);
                        };
                        let call = ToolCallId::new(id);
                        if !self.tools.contains_key(id) {
                            events.push(Event::BlockCompleted {
                                block: self.next(),
                                aborted: false,
                                content: BlockContent::ToolCall {
                                    call: call.clone(),
                                    name,
                                    input: input.clone(),
                                },
                            });
                        }
                        if complete {
                            self.tools.remove(id);
                            events.push(tool_result(call, item));
                        } else {
                            self.tools.insert(id.to_owned(), input);
                        }
                    }
                }
            }
            // Any other error is the reason that the turn completes with.
            "error" if params["willRetry"] == true => {
                let info = &params["error"]["codexErrorInfo"];
                let reason = match info.as_str() {
                    Some("serverOverloaded") => "Codex is overloaded.",
                    Some("unauthorized") => {
                        "Codex did not accept your sign-in. Check it under Settings → AI \
                         subscriptions."
                    }
                    // The kinds that name a connection are objects.
                    None if info.is_object() => "The connection to Codex was lost.",
                    _ => "Codex had a problem.",
                };
                events.push(Event::Retrying(Retry {
                    reason: reason.to_owned(),
                    attempt: None,
                }));
            }
            "item/fileChange/patchUpdated" => {
                if let Some(input) = self.tools.get_mut(field(params, "itemId")?)
                    && input["changes"].is_array()
                {
                    input["changes"] = params["changes"].clone();
                }
            }
            _ => {}
        }
        Ok(events)
    }
}

/// The files that a call's input names.
pub(crate) fn files(input: &Value) -> impl Iterator<Item = &str> {
    let changes = input["changes"].as_array().into_iter().flatten();
    changes.filter_map(|change| change["path"].as_str())
}

/// One file of a file change, as Codex describes it.
pub(crate) struct Change {
    pub path: String,
    pub how: How,
    pub moved_to: Option<String>,
    /// The content of a new or deleted file, or a unified diff.
    pub diff: String,
    /// The fields globe doesn't know.
    pub rest: Map<String, Value>,
}

#[derive(Clone, Copy)]
pub(crate) enum How {
    Added,
    Deleted,
    Updated,
    Unsaid,
}

/// The files of a `changes` field, if every one of them has the expected shape.
pub(crate) fn changes(changes: &Value) -> Option<Vec<Change>> {
    let changes = changes.as_array().filter(|list| !list.is_empty())?;
    changes.iter().map(change).collect()
}

fn change(value: &Value) -> Option<Change> {
    let mut rest = value.as_object()?.clone();
    let path = value["path"].as_str()?.to_owned();
    let diff = value["diff"].as_str()?.to_owned();
    let kind = value["kind"].as_object();
    let moved = &value["kind"]["move_path"];
    let how = match value["kind"]["type"].as_str() {
        Some("add") => How::Added,
        Some("delete") => How::Deleted,
        Some("update") => How::Updated,
        _ => How::Unsaid,
    };
    let understood = !matches!(how, How::Unsaid)
        && (moved.is_null() || moved.is_string())
        && kind.is_some_and(|kind| kind.keys().all(|k| k == "type" || k == "move_path"));
    rest.remove("path");
    rest.remove("diff");
    if understood {
        rest.remove("kind");
    }
    Some(Change {
        path,
        how: if understood { how } else { How::Unsaid },
        moved_to: moved.as_str().filter(|_| understood).map(str::to_owned),
        diff,
        rest,
    })
}

fn tool(kind: &str, item: &Value) -> Option<(String, Value)> {
    Some(match kind {
        "commandExecution" => (
            "Shell".into(),
            json!({"command":item["command"],"cwd":item["cwd"]}),
        ),
        "fileChange" => ("Edit files".into(), json!({"changes":item["changes"]})),
        "mcpToolCall" => (
            format!("{}.{}", item["server"].as_str()?, item["tool"].as_str()?),
            item["arguments"].clone(),
        ),
        "dynamicToolCall" => (item["tool"].as_str()?.into(), item["arguments"].clone()),
        "webSearch" => ("Web search".into(), json!({"query":item["query"]})),
        _ => return None,
    })
}

fn tool_result(call: ToolCallId, item: &Value) -> Event {
    let is_error = matches!(
        item["status"].as_str(),
        Some("failed" | "declined" | "cancelled")
    ) || item["exitCode"].as_i64().is_some_and(|code| code != 0)
        || item["success"] == false
        || !item["error"].is_null();
    let output = [
        "aggregatedOutput",
        "error",
        "result",
        "contentItems",
        "results",
        "status",
    ]
    .into_iter()
    .map(|key| &item[key])
    .find(|value| !value.is_null())
    .map(|value| {
        value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string())
    })
    .unwrap_or_default();
    Event::ToolFinished {
        call,
        output,
        is_error,
    }
}
