use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::{self, Error};

#[derive(Default)]
pub(super) struct Session {
    user_messages: HashSet<String>,
}

pub(super) fn negotiate(hello: &mut Value) -> io::Result<Option<Session>> {
    // Some v1 agents advertise version 2 with the original response shape.
    match hello["protocolVersion"].as_u64() {
        Some(1) => return Ok(None),
        Some(2) if hello["info"].is_object() => {}
        Some(2)
            if hello.get("info").is_none()
                && (hello["agentInfo"].is_object() || hello["agentCapabilities"].is_object()) =>
        {
            return Ok(None);
        }
        _ => {
            return Err(Error::other(
                "This agent did not negotiate ACP version 1 or 2.",
            ));
        }
    }
    let session = &hello["capabilities"]["session"];
    if !session.is_object() {
        return Err(Error::other("The ACP agent does not offer sessions."));
    }
    hello["agentCapabilities"] = json!({
        "sessionCapabilities":{"resume":{}},
        "promptCapabilities":{"image":session["prompt"]["image"].is_object()},
        "mcpCapabilities":{
            "http":session["mcp"]["http"].is_object(),
            "stdio":session["mcp"]["stdio"].is_object()
        }
    });
    Ok(Some(Session::default()))
}

pub(super) fn config(payload: &mut Value) {
    if let Some(options) = payload
        .get_mut("configOptions")
        .and_then(Value::as_array_mut)
    {
        for option in options.iter_mut().filter_map(Value::as_object_mut) {
            let id = option.remove("configId").unwrap_or_default();
            option.insert("id".into(), id);
        }
    }
}

// A v2 prompt response has no message ID. Match the actual wire blocks,
// including attachments, and never let a previous message arm a new turn.
pub(super) struct Echo {
    prompt: Value,
    partial: Option<String>,
    block: usize,
    offset: usize,
}

impl Echo {
    pub(super) fn new(prompt: Value) -> Self {
        Self {
            prompt,
            partial: None,
            block: 0,
            offset: 0,
        }
    }

    fn matches(&mut self, id: &str, update: &Value) -> bool {
        let content = &update["content"];
        if self.partial.as_deref() != Some(id) {
            self.partial = Some(id.to_owned());
            self.block = 0;
            self.offset = 0;
        }
        if update["sessionUpdate"] == "user_message" {
            // An agent may open the message with only its ID, then stream blocks.
            if update.get("content").is_some() {
                self.block = 0;
                self.offset = 0;
                if !content.is_null() && !content.as_array().is_some_and(Vec::is_empty) {
                    self.partial = None;
                }
            }
            return content == &self.prompt;
        }
        let expected = &self.prompt[self.block];
        if expected["type"] == "text" && content["type"] == "text" {
            let Some(chunk) = content["text"].as_str() else {
                return false;
            };
            let text = expected["text"].as_str().expect("outgoing text");
            if !text[self.offset..].starts_with(chunk) {
                self.partial = None;
                return false;
            }
            self.offset += chunk.len();
            if self.offset < text.len() {
                return false;
            }
        } else if expected != content {
            self.partial = None;
            return false;
        }
        self.block += 1;
        self.offset = 0;
        self.prompt.get(self.block).is_none()
    }
}

impl Session {
    pub(super) fn user_message(&mut self, update: &Value, turn: Option<&mut super::Turn>) {
        if !matches!(
            update["sessionUpdate"].as_str(),
            Some("user_message" | "user_message_chunk")
        ) {
            return;
        }
        let Some(id) = update["messageId"].as_str().filter(|id| !id.is_empty()) else {
            return;
        };
        let fresh = self.user_messages.insert(id.to_owned());
        if let Some(turn) = turn
            && let Some(echo) = &mut turn.echo
            && (fresh || echo.partial.as_deref() == Some(id))
            && echo.matches(id, update)
        {
            turn.echo = None;
        }
    }
}
