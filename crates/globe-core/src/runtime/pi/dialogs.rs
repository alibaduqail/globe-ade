use super::turn::Tool;
use crate::{
    readable::visible,
    runtime::acp_form::Form,
    session::{Ask, Command, Decision, Event, RequestId, ToolCallId},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, Error},
};

#[derive(Default)]
pub(super) struct Dialogs(Vec<Pending>);

struct Pending {
    id: String,
    request: RequestId,
    call: Option<ToolCallId>,
    reply: Reply,
}

enum Reply {
    Confirm(Value),
    Question(Form),
}

fn text(value: &Value, limit: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|s| s.len() <= limit && visible(s) == *s)
}

fn question(frame: &Value, title: &str) -> Option<Form> {
    let mut field = json!({"type":"string","title":"Answer"});
    match frame["method"].as_str()? {
        "select" => {
            let options = frame["options"].as_array()?;
            if !(1..=64).contains(&options.len()) {
                return None;
            }
            field["enum"] = frame["options"].clone();
        }
        "input" | "editor" => {
            let help = if frame["method"] == "input" {
                &frame["placeholder"]
            } else {
                &frame["prefill"]
            };
            let help = if help.is_null() {
                ""
            } else {
                text(help, 4096)?
            };
            let label = format!("{title} {help}")
                .to_ascii_lowercase()
                .replace([' ', '-', '_'], "");
            if [
                "password",
                "passphrase",
                "secret",
                "token",
                "credential",
                "apikey",
                "privatekey",
            ]
            .iter()
            .any(|key| label.contains(key))
            {
                return None;
            }
            field["description"] = json!(help);
        }
        _ => return None,
    }
    Form::parse(&json!({
        "mode":"form", "message":title,
        "requestedSchema":{"type":"object","properties":{"answer":field},"required":["answer"]}
    }))
}

fn dialog(
    frame: &Value,
    tools: &HashMap<String, Tool>,
) -> Option<(Option<ToolCallId>, Ask, Reply)> {
    // Timed dialogs expire inside Pi without a withdrawal event.
    if !frame["timeout"].is_null() {
        return None;
    }
    let title = text(&frame["title"], 512)?.trim();
    if title.is_empty() {
        return None;
    }
    if frame["method"] != "confirm" {
        let form = question(frame, title)?;
        return Some((None, form.ask(), Reply::Question(form)));
    }
    let (call, name, input) = if title == "Globe tool request" {
        let message = frame["message"]
            .as_str()
            .filter(|s| s.len() <= 1024 * 1024)?;
        let data: Value = serde_json::from_str(message).ok()?;
        let tool = tools.get(data["toolCallId"].as_str()?)?;
        if tool.name != data["toolName"] || tool.input != data["input"] {
            return None;
        }
        (
            Some(tool.call.clone()),
            format!("Pi {}", tool.name),
            tool.input.clone(),
        )
    } else {
        let message = if frame["message"].is_null() {
            ""
        } else {
            text(&frame["message"], 4096)?
        };
        (
            None,
            "Pi confirmation".into(),
            json!({"title":title, "message":message}),
        )
    };
    let ask = Ask::Permission {
        tool: name,
        input: input.clone(),
        description: None,
        grants: vec![],
        why: Default::default(),
    };
    Some((call, ask, Reply::Confirm(input)))
}

impl Dialogs {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn open(
        &mut self,
        frame: &Value,
        tools: &HashMap<String, Tool>,
        serial: &mut u64,
    ) -> io::Result<Option<Event>> {
        let Some(id) = text(&frame["id"], 256).filter(|id| !id.trim().is_empty()) else {
            return Ok(None);
        };
        if self.0.iter().any(|p| p.id == id) {
            return Err(Error::other("Pi reused an open dialog ID."));
        }
        let Some((call, ask, reply)) = dialog(frame, tools) else {
            return Ok(None);
        };
        if self.0.len() >= 32 || call.is_some() && self.0.iter().any(|p| p.call == call) {
            return Ok(None);
        }
        let request = RequestId::new(format!("pi-{serial}"));
        *serial += 1;
        self.0.push(Pending {
            id: id.to_owned(),
            request: request.clone(),
            call: call.clone(),
            reply,
        });
        Ok(Some(Event::RequestOpened {
            request,
            call: call.unwrap_or_else(|| ToolCallId::new("")),
            ask,
        }))
    }

    pub fn answer(&mut self, request: &RequestId, decision: &Decision) -> Option<(Value, Event)> {
        let index = self.0.iter().position(|p| p.request == *request)?;
        let pending = self.0.remove(index);
        let mut reply = json!({"type":"extension_ui_response","id":pending.id});
        match (&pending.reply, decision) {
            (Reply::Confirm(expected), Decision::Allow { input }) if expected == input => {
                reply["confirmed"] = json!(true)
            }
            (Reply::Confirm(_), Decision::Deny { .. }) => reply["confirmed"] = json!(false),
            (Reply::Question(_), Decision::Deny { .. }) => reply["cancelled"] = json!(true),
            (Reply::Question(form), _) if let Some(response) = form.response(decision) => {
                reply["value"] = response["content"]["answer"].clone();
            }
            _ => {
                reply["cancelled"] = json!(true);
                return Some((
                    reply,
                    Event::RequestWithdrawn {
                        request: pending.request,
                    },
                ));
            }
        }
        Some((
            reply,
            Event::Sent(Command::Answer {
                request: pending.request,
                decision: decision.clone(),
            }),
        ))
    }

    pub fn withdraw(&mut self, call: Option<&ToolCallId>) -> impl Iterator<Item = (Value, Event)> {
        self.0
            .extract_if(.., move |p| call.is_none() || p.call.as_ref() == call)
            .map(|p| {
                (
                    json!({"type":"extension_ui_response","id":p.id,"cancelled":true}),
                    Event::RequestWithdrawn { request: p.request },
                )
            })
    }
}
