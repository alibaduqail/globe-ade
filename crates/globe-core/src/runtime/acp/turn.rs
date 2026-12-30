use super::{LINE_LIMIT, cancel_form, permission};
use crate::runtime::acp_form::Form;
use crate::session::{
    Ask, BlockContent, BlockId, BlockKind, Command, Decision, Event, RequestId, SessionId,
    ToolCallId,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{self, Error};

pub(super) struct Turn {
    pub id: u64,
    pub echo: Option<super::v2::Echo>,
    pub cancelling: bool,
    text: Option<Text>,
    tools: HashMap<ToolCallId, Tool>,
    finished: HashSet<ToolCallId>,
    pending: Vec<Pending>,
}

struct Text {
    block: BlockId,
    thinking: bool,
    message: Option<String>,
    text: String,
}

struct Tool {
    block: BlockId,
    name: String,
    input: Value,
    output: Option<String>,
    content: Option<String>,
    revision: u64,
}

struct Pending {
    request: RequestId,
    id: Value,
    kind: Kind,
}

enum Kind {
    Permission {
        call: ToolCallId,
        allow: String,
        reject: Option<String>,
        revision: u64,
    },
    Question {
        source: Option<ToolCallId>,
        form: Form,
    },
}

pub(super) enum Close<'a> {
    Request(&'a Value),
    Tool(&'a ToolCallId),
    Interrupt,
    Finish,
}

impl Close<'_> {
    pub fn ended(&self) -> bool {
        matches!(self, Self::Tool(_) | Self::Finish)
    }
}

impl Pending {
    fn cancel(self) -> (Value, Event) {
        let reply = match self.kind {
            Kind::Permission { .. } => permission(self.id, None),
            Kind::Question { .. } => cancel_form(self.id),
        };
        (
            reply,
            Event::RequestWithdrawn {
                request: self.request,
            },
        )
    }
}

fn block(next: &mut u64) -> BlockId {
    let id = BlockId::new(*next);
    *next += 1;
    id
}

impl Turn {
    pub fn new(id: u64, echo: Option<super::v2::Echo>) -> Self {
        Self {
            id,
            echo,
            cancelling: false,
            text: None,
            tools: HashMap::new(),
            finished: HashSet::new(),
            pending: Vec::new(),
        }
    }

    fn close_text(&mut self, events: &mut Vec<Event>, aborted: bool) {
        if let Some(text) = self.text.take() {
            let content = if text.thinking {
                BlockContent::Thinking(text.text)
            } else {
                BlockContent::Text(text.text)
            };
            events.push(Event::BlockCompleted {
                block: text.block,
                content,
                aborted,
            });
        }
    }

    pub fn update(
        &mut self,
        update: &Value,
        next: &mut u64,
        model: &str,
    ) -> io::Result<Vec<Event>> {
        let mut events = Vec::new();
        match update["sessionUpdate"].as_str() {
            Some(
                kind @ ("agent_message_chunk"
                | "agent_thought_chunk"
                | "agent_message"
                | "agent_thought"),
            ) => {
                let thinking = matches!(kind, "agent_thought" | "agent_thought_chunk");
                let message = update["messageId"].as_str();
                let full;
                let text = if kind.ends_with("_chunk") {
                    if update["content"]["type"] != "text" {
                        return Ok(events);
                    }
                    update["content"]["text"]
                        .as_str()
                        .ok_or_else(|| Error::other("Malformed ACP message chunk."))?
                } else {
                    let Some(content) = update.get("content") else {
                        return Ok(events);
                    };
                    full = content
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|block| block["type"] == "text")
                        .filter_map(|block| block["text"].as_str())
                        .collect::<String>();
                    // A full message can repeat content that already streamed.
                    if let Some(active) = self.text.as_mut()
                        && active.thinking == thinking
                        && active.message.as_deref() == message
                    {
                        let Some(suffix) = full.strip_prefix(active.text.as_str()) else {
                            // Deltas can only append. A correction takes effect
                            // when BlockCompleted supplies the final text.
                            active.text = full;
                            return Ok(events);
                        };
                        suffix
                    } else {
                        &full
                    }
                };
                if text.is_empty() {
                    return Ok(events);
                }
                if self.text.as_ref().is_some_and(|t| {
                    t.thinking != thinking
                        || t.message.as_deref() != message
                        || t.text.len() + text.len() >= LINE_LIMIT as usize
                }) {
                    self.close_text(&mut events, false);
                }
                let active = self.text.get_or_insert_with(|| {
                    let block = block(next);
                    let kind = if thinking {
                        BlockKind::Thinking
                    } else {
                        BlockKind::Text
                    };
                    events.push(Event::BlockStarted { block, kind });
                    Text {
                        block,
                        thinking,
                        message: message.map(str::to_owned),
                        text: String::new(),
                    }
                });
                active.text.push_str(text);
                events.push(Event::BlockDelta {
                    block: active.block,
                    text: text.to_owned(),
                });
            }
            Some("tool_call" | "tool_call_update") => {
                let call = call_id(update)?;
                if !self.finished.contains(&call) {
                    self.tool(&call, update, next, &mut events);
                    if let Some(status @ ("failed" | "completed")) = update["status"].as_str()
                        && let Some(tool) = self.tools.remove(&call)
                    {
                        self.finished.insert(call.clone());
                        let output = tool.output.or(tool.content).unwrap_or_default();
                        events.push(Event::BlockCompleted {
                            block: tool.block,
                            content: BlockContent::ToolCall {
                                call: call.clone(),
                                name: tool.name,
                                input: tool.input,
                            },
                            aborted: false,
                        });
                        events.push(Event::ToolFinished {
                            call,
                            output,
                            is_error: status == "failed",
                        });
                    }
                }
            }
            Some("usage_update") => {
                if let (Some(used), Some(size)) = (update["used"].as_u64(), update["size"].as_u64())
                {
                    events.push(Event::ContextUsed {
                        model: model.to_owned(),
                        used,
                        window: Some(size),
                    });
                }
            }
            _ => {}
        }
        Ok(events)
    }

    fn tool(
        &mut self,
        call: &ToolCallId,
        update: &Value,
        next: &mut u64,
        events: &mut Vec<Event>,
    ) -> &Tool {
        if !self.tools.contains_key(call) {
            self.close_text(events, false);
        }
        let tool = self.tools.entry(call.clone()).or_insert_with(|| {
            let name = ["title", "name", "kind"]
                .into_iter()
                .find_map(|key| update[key].as_str().filter(|s| !s.is_empty()))
                .unwrap_or("ACP tool")
                .to_owned();
            let block = block(next);
            events.push(Event::BlockStarted {
                block,
                kind: BlockKind::ToolCall {
                    call: call.clone(),
                    name: name.clone(),
                },
            });
            Tool {
                block,
                name,
                input: json!({}),
                output: None,
                content: None,
                revision: 0,
            }
        });
        if !update["rawInput"].is_null() && update["rawInput"] != tool.input {
            tool.input = update["rawInput"].clone();
            tool.revision += 1;
        }
        if !update["rawOutput"].is_null() {
            let raw = &update["rawOutput"];
            tool.output = Some(
                raw.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| raw.to_string()),
            );
        }
        // The diff can arrive before request_permission, which may repeat
        // only the path. A later edit to that same path needs fresh consent.
        if update.get("sessionUpdate").is_some() && update["content"].is_array() {
            let content = content(update);
            if tool.content != content {
                tool.content = content;
                tool.revision += 1;
            }
        }
        tool
    }

    pub fn open(
        &mut self,
        id: &Value,
        method: &str,
        params: &Value,
        session: &SessionId,
        next: &mut u64,
        serial: &mut u64,
    ) -> io::Result<Option<Vec<Event>>> {
        if self.pending.iter().any(|p| p.id == *id) {
            return Err(Error::other("The ACP agent reused an open request ID."));
        }
        if self.cancelling {
            return Ok(None);
        }
        let mut events = Vec::new();
        let opened = match method {
            "elicitation/create" => self.question(id, params, session),
            "session/request_permission" if params["sessionId"] == session.as_str() => {
                self.permission(params, next, &mut events)?
            }
            _ => None,
        };
        let Some((kind, ask)) = opened else {
            return Ok(None);
        };
        let call = match &kind {
            Kind::Permission { call, .. } => call.clone(),
            // Session applies an answer to the named tool. Empty IDs cannot be
            // ACP calls, so only the pending question knows its source tool.
            Kind::Question { .. } => ToolCallId::new(""),
        };
        let request = RequestId::new(format!("acp-{serial}"));
        *serial += 1;
        self.pending.push(Pending {
            request: request.clone(),
            id: id.clone(),
            kind,
        });
        events.push(Event::RequestOpened { request, call, ask });
        Ok(Some(events))
    }

    fn permission(
        &mut self,
        params: &Value,
        next: &mut u64,
        events: &mut Vec<Event>,
    ) -> io::Result<Option<(Kind, Ask)>> {
        let data = &params["toolCall"];
        let call = call_id(data)?;
        if self.finished.contains(&call)
            || matches!(data["status"].as_str(), Some("completed" | "failed"))
        {
            return Ok(None);
        }
        let Some(options) = params["options"].as_array() else {
            return Ok(None);
        };
        let mut ids = HashSet::new();
        let mut allow = None;
        let mut reject = None;
        for option in options {
            let Some(id) = option["optionId"].as_str().filter(|s| !s.is_empty()) else {
                return Ok(None);
            };
            if !ids.insert(id) {
                return Ok(None);
            }
            match option["kind"].as_str() {
                Some("allow_once") if allow.is_none() => allow = Some(id.to_owned()),
                Some("reject_once") if reject.is_none() => reject = Some(id.to_owned()),
                _ => {}
            }
        }
        let Some(allow) = allow else { return Ok(None) };
        let tool = self.tool(&call, data, next, events);
        let revision = tool.revision;
        let description = match (content(data), &tool.content) {
            (Some(text), Some(details)) if &text != details => Some(format!("{text}\n\n{details}")),
            (text, _) => text.or_else(|| tool.content.clone()),
        };
        let ask = Ask::Permission {
            tool: format!("ACP {}", data["title"].as_str().unwrap_or(&tool.name)),
            input: tool.input.clone(),
            description,
            grants: Vec::new(),
            why: Default::default(),
        };
        let kind = Kind::Permission {
            call,
            allow,
            reject,
            revision,
        };
        Ok(Some((kind, ask)))
    }

    fn question(&self, id: &Value, params: &Value, session: &SessionId) -> Option<(Kind, Ask)> {
        if params["mode"] != "form"
            || params.get("url").is_some()
            || params.get("elicitationId").is_some()
            || params.get("codex_approval_kind").is_some()
            || params["_meta"].get("codex_approval_kind").is_some()
            || id
                .as_str()
                .is_some_and(|id| id.starts_with("mcp_tool_call_approval_"))
        {
            return None;
        }
        let source = match (params.get("sessionId"), params.get("requestId")) {
            (Some(active), None) if active == session.as_str() => match &params["toolCallId"] {
                Value::Null => None,
                Value::String(id) if !id.trim().is_empty() => Some(ToolCallId::new(id)),
                _ => return None,
            },
            (None, Some(active))
                if active.as_u64() == Some(self.id) && params.get("toolCallId").is_none() =>
            {
                None
            }
            _ => return None,
        };
        if source
            .as_ref()
            .is_some_and(|call| self.finished.contains(call))
        {
            return None;
        }
        let form = Form::parse(params)?;
        let ask = form.ask();
        Some((Kind::Question { source, form }, ask))
    }

    pub fn answer(&mut self, request: &RequestId, decision: &Decision) -> Option<(Value, Event)> {
        let position = self.pending.iter().position(|p| &p.request == request)?;
        let pending = self.pending.remove(position);
        let reply = match &pending.kind {
            Kind::Question { form, .. } => {
                let Some(result) = form.response(decision) else {
                    return Some(pending.cancel());
                };
                json!({"id":pending.id,"result":result})
            }
            Kind::Permission {
                call,
                allow,
                reject,
                revision,
            } => {
                let choice = match decision {
                    Decision::Allow { input }
                        if self.tools.get(call).is_some_and(|tool| {
                            tool.revision == *revision && &tool.input == input
                        }) =>
                    {
                        Some(allow.as_str())
                    }
                    Decision::Deny { .. } => reject.as_deref(),
                    Decision::Allow { .. } | Decision::AllowForSession { .. } => {
                        return Some(pending.cancel());
                    }
                };
                permission(pending.id, choice)
            }
        };
        Some((
            reply,
            Event::Sent(Command::Answer {
                request: pending.request,
                decision: decision.clone(),
            }),
        ))
    }

    pub fn withdraw(&mut self, reason: Close<'_>) -> impl Iterator<Item = (Option<Value>, Event)> {
        if matches!(reason, Close::Interrupt) {
            self.cancelling = true;
        }
        let ended = reason.ended();
        self.pending
            .extract_if(.., move |pending| match reason {
                Close::Request(id) => pending.id == *id,
                Close::Tool(id) => match &pending.kind {
                    Kind::Permission { call, .. } => call == id,
                    Kind::Question { source, .. } => source.as_ref() == Some(id),
                },
                Close::Finish | Close::Interrupt => true,
            })
            .map(move |pending| {
                // Once a tool or turn has ended its permission is already moot.
                let respond = !ended || matches!(pending.kind, Kind::Question { .. });
                let (reply, event) = pending.cancel();
                (respond.then_some(reply), event)
            })
    }

    pub fn finish(mut self, aborted: bool) -> Vec<Event> {
        let mut events = Vec::new();
        self.close_text(&mut events, aborted);
        for (call, tool) in self.tools {
            events.push(Event::BlockCompleted {
                block: tool.block,
                content: BlockContent::ToolCall {
                    call,
                    name: tool.name,
                    input: tool.input,
                },
                aborted: true,
            });
        }
        events
    }
}

fn call_id(data: &Value) -> io::Result<ToolCallId> {
    data["toolCallId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(ToolCallId::new)
        .ok_or_else(|| Error::other("The ACP tool call has no ID."))
}

fn content(data: &Value) -> Option<String> {
    let parts = data["content"]
        .as_array()?
        .iter()
        .map(|part| {
            if part["type"] == "diff"
                && let Some(path) = part["path"].as_str()
                && let Some(new) = part["newText"].as_str()
            {
                return match part["oldText"].as_str() {
                    Some(old) => format!("{path}\nBefore\n{old}\nAfter\n{new}"),
                    None => format!("{path}\nNew file\n{new}"),
                };
            }
            part["content"]["text"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| part.to_string())
        })
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join("\n"))
}
