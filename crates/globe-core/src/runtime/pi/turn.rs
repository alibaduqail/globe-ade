use super::{dialogs::Dialogs, steer::Steering};
use crate::{
    runtime::LINE_LIMIT,
    session::{BlockContent, BlockId, BlockKind, Event, Outcome, Retry, ToolCallId},
    usage::Tokens,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Error},
};

pub(super) struct Turn {
    id: String,
    phase: Phase,
    pub tokens: Tokens,
    outcome: Outcome,
    streams: BTreeMap<u64, Stream>,
    pub tools: HashMap<String, Tool>,
    pub dialogs: Dialogs,
    pub steering: Steering,
}

enum Phase {
    Starting,
    Running,
    StopRequested,
    Stopping,
}

pub(super) struct Tool {
    block: BlockId,
    pub call: ToolCallId,
    pub name: String,
    pub input: Value,
    partial: String,
}

impl Tool {
    fn complete(self, aborted: bool) -> Event {
        Event::BlockCompleted {
            block: self.block,
            content: BlockContent::ToolCall {
                call: self.call,
                name: self.name,
                input: self.input,
            },
            aborted,
        }
    }
}

fn tool_output(result: &Value) -> Option<String> {
    let mut text = result["content"]
        .as_array()?
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str());
    let mut output = text.next()?.to_owned();
    for part in text {
        output.push('\n');
        output.push_str(part);
    }
    Some(output)
}

struct Stream {
    block: BlockId,
    thinking: bool,
    text: String,
}

impl Stream {
    fn append(&mut self, text: &str, snapshot: bool, events: &mut Vec<Event>) -> io::Result<()> {
        let more = if snapshot {
            text.strip_prefix(&self.text).unwrap_or_default()
        } else {
            text
        };
        if self.text.len() + more.len() >= LINE_LIMIT as usize {
            return Err(Error::other("Pi exceeded the 16 MiB message limit."));
        }
        if !more.is_empty() {
            self.text.push_str(more);
            events.push(Event::BlockDelta {
                block: self.block,
                text: more.to_owned(),
            });
        }
        Ok(())
    }
}

fn block(next: &mut u64) -> BlockId {
    let block = BlockId::new(*next);
    *next += 1;
    block
}

fn failed(error: &Value) -> Outcome {
    // Provider errors can echo credentials or the prompt. Only show a known explanation.
    let detail = error
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(2048)
        .collect::<String>()
        .to_ascii_lowercase();
    let contains = |keys: &[&str]| keys.iter().any(|key| detail.contains(key));
    let reason = if contains(&["rate limit", "rate_limit", "429", "quota"]) {
        "Pi reached the provider’s rate limit or quota. Try again later."
    } else if contains(&[
        "api key",
        "api_key",
        "unauthorized",
        "authentication",
        "credential",
        "/login",
        "401",
        "403",
    ]) {
        "Pi could not authenticate. Run pi and sign in with /login."
    } else {
        "Pi could not complete the request. Check your model and try again."
    };
    Outcome::Failed {
        errors: vec![reason.into()],
    }
}

impl Turn {
    pub fn new(id: String) -> Self {
        Self {
            id,
            phase: Phase::Starting,
            tokens: Tokens::default(),
            outcome: Outcome::Completed,
            streams: BTreeMap::new(),
            tools: HashMap::new(),
            dialogs: Dialogs::default(),
            steering: Steering::new(),
        }
    }

    pub fn stopping(&self) -> bool {
        matches!(self.phase, Phase::StopRequested | Phase::Stopping)
    }

    pub fn running(&self) -> bool {
        matches!(self.phase, Phase::Running | Phase::Stopping)
    }

    pub fn stop(&mut self) -> bool {
        match self.phase {
            Phase::Starting => {
                self.phase = Phase::StopRequested;
                false
            }
            Phase::Running => {
                self.phase = Phase::Stopping;
                true
            }
            _ => false,
        }
    }

    // A stop before Pi registers the run can be lost.
    pub fn started(&mut self) -> bool {
        match self.phase {
            Phase::Starting => {
                self.phase = Phase::Running;
                false
            }
            Phase::StopRequested => {
                self.phase = Phase::Stopping;
                true
            }
            _ => false,
        }
    }

    pub fn receive(
        &mut self,
        frame: &Value,
        next: &mut u64,
        events: &mut Vec<Event>,
    ) -> io::Result<Option<Outcome>> {
        match frame["type"].as_str() {
            Some("response") if frame["id"] == self.id => {
                if frame["command"] != "prompt" || frame["success"] != true {
                    return Ok(Some(if self.stopping() {
                        Outcome::Interrupted
                    } else {
                        failed(&frame["error"])
                    }));
                }
                if frame["data"]["disposition"] == "handled" {
                    return Ok(Some(if self.stopping() {
                        Outcome::Interrupted
                    } else {
                        Outcome::Completed
                    }));
                }
            }
            Some("message_update") => {
                self.append_delta(&frame["assistantMessageEvent"], next, events)?;
            }
            Some("message_end") if frame["message"]["role"] == "assistant" => {
                self.finish_message(&frame["message"], next, events)?;
            }
            Some("tool_execution_start") => {
                self.start_tool(frame, next, events)?;
            }
            Some("tool_execution_update") => {
                if let Some(id) = frame["toolCallId"].as_str()
                    && let Some(tool) = self.tools.get_mut(id)
                    && let Some(output) = tool_output(&frame["partialResult"])
                {
                    tool.partial = output;
                }
            }
            Some("tool_execution_end") => {
                if let Some(id) = frame["toolCallId"].as_str()
                    && let Some(mut tool) = self.tools.remove(id)
                {
                    let call = tool.call.clone();
                    events.extend(self.dialogs.withdraw(Some(&call)).map(|(_, event)| event));
                    let output = tool_output(&frame["result"])
                        .unwrap_or_else(|| std::mem::take(&mut tool.partial));
                    events.push(tool.complete(false));
                    events.push(Event::ToolFinished {
                        call,
                        output,
                        is_error: frame["isError"] == true,
                    });
                }
            }
            Some("auto_retry_start") => {
                let number = |key: &str| frame[key].as_u64().and_then(|n| u32::try_from(n).ok());
                let attempt = number("attempt")
                    .zip(number("maxAttempts"))
                    .filter(|(current, max)| *current > 0 && current <= max);
                events.push(Event::Retrying(Retry {
                    reason: "Pi is retrying the request.".into(),
                    attempt,
                }));
            }
            Some("auto_retry_end") if frame["success"] == false => {
                self.outcome = failed(&frame["finalError"]);
            }
            // agent_end can still be followed by retries or another model run.
            Some("agent_settled") => {
                return Ok(Some(if self.stopping() || frame["aborted"] == true {
                    Outcome::Interrupted
                } else {
                    self.outcome.clone()
                }));
            }
            _ => {}
        }
        Ok(None)
    }

    fn append_delta(
        &mut self,
        delta: &Value,
        next: &mut u64,
        events: &mut Vec<Event>,
    ) -> io::Result<()> {
        let (thinking, end) = match delta["type"].as_str() {
            Some("text_delta") => (false, false),
            Some("text_end") => (false, true),
            Some("thinking_delta") => (true, false),
            Some("thinking_end") => (true, true),
            _ => return Ok(()),
        };
        let index = delta["contentIndex"]
            .as_u64()
            .ok_or_else(|| Error::other("Missing Pi content index."))?;
        let text = delta[if end { "content" } else { "delta" }]
            .as_str()
            .ok_or_else(|| Error::other("Malformed Pi message update."))?;
        if text.is_empty() {
            return Ok(());
        }
        let stream = self.streams.entry(index).or_insert_with(|| {
            let block = block(next);
            events.push(Event::BlockStarted {
                block,
                kind: if thinking {
                    BlockKind::Thinking
                } else {
                    BlockKind::Text
                },
            });
            Stream {
                block,
                thinking,
                text: String::new(),
            }
        });
        if stream.thinking != thinking {
            return Err(Error::other("Pi changed the content type while streaming."));
        }
        stream.append(text, end, events)?;
        Ok(())
    }

    fn finish_message(
        &mut self,
        message: &Value,
        next: &mut u64,
        events: &mut Vec<Event>,
    ) -> io::Result<()> {
        self.outcome = match message["stopReason"].as_str() {
            Some("error") => failed(&message["errorMessage"]),
            Some("aborted") => Outcome::Interrupted,
            Some("length") => Outcome::Failed {
                errors: vec!["Pi reached its output limit.".into()],
            },
            _ => Outcome::Completed,
        };
        let usage = &message["usage"];
        self.tokens += Tokens {
            input: usage["input"].as_u64().unwrap_or_default(),
            output: usage["output"].as_u64().unwrap_or_default(),
            cache_read: usage["cacheRead"].as_u64().unwrap_or_default(),
            cache_write: usage["cacheWrite"].as_u64().unwrap_or_default(),
        };
        if let Some(content) = message["content"].as_array() {
            for (index, part) in content.iter().enumerate() {
                let (thinking, value) = match part["type"].as_str() {
                    Some("text") => (false, &part["text"]),
                    Some("thinking") => (true, &part["thinking"]),
                    _ => continue,
                };
                if let Some(text) = value.as_str().filter(|text| !text.is_empty()) {
                    let stream = self.streams.entry(index as u64).or_insert_with(|| Stream {
                        block: block(next),
                        thinking,
                        text: text.to_owned(),
                    });
                    if stream.thinking == thinking {
                        stream.append(text, true, events)?;
                    }
                }
            }
        }
        events.extend(self.close_streams(self.outcome == Outcome::Interrupted));
        Ok(())
    }

    fn start_tool(
        &mut self,
        frame: &Value,
        next: &mut u64,
        events: &mut Vec<Event>,
    ) -> io::Result<()> {
        let id = frame["toolCallId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 1024)
            .ok_or_else(|| Error::other("Invalid Pi tool call ID."))?;
        let name = frame["toolName"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
            .ok_or_else(|| Error::other("Invalid Pi tool name."))?
            .to_owned();
        if self.tools.contains_key(id) {
            return Err(Error::other("Pi reused an open tool call ID."));
        }
        let call = ToolCallId::new(format!("pi-tool-{next}"));
        let block = block(next);
        events.push(Event::BlockStarted {
            block,
            kind: BlockKind::ToolCall {
                call: call.clone(),
                name: name.clone(),
            },
        });
        self.tools.insert(
            id.to_owned(),
            Tool {
                block,
                call,
                name,
                input: frame["args"].clone(),
                partial: String::new(),
            },
        );
        Ok(())
    }

    pub fn finish(&mut self, aborted: bool) -> Vec<Event> {
        let mut events = self.close_streams(aborted);
        events.extend(self.tools.drain().map(|(_, tool)| tool.complete(true)));
        events
    }

    fn close_streams(&mut self, aborted: bool) -> Vec<Event> {
        std::mem::take(&mut self.streams)
            .into_values()
            .map(|stream| Event::BlockCompleted {
                block: stream.block,
                content: if stream.thinking {
                    BlockContent::Thinking(stream.text)
                } else {
                    BlockContent::Text(stream.text)
                },
                aborted,
            })
            .collect()
    }
}
