use std::io::{self, Error};

use serde_json::{Value, json};

use super::{Items, field};
use crate::session::{Ask, Choice, Decision, Event, Grant, Question, RequestId, ToolCallId};

#[derive(Default)]
pub(super) struct Requests {
    next: u64,
    open: Vec<Pending>,
}

struct Pending {
    request: RequestId,
    wire_id: Value,
    reply: Reply,
}

enum Reply {
    /// Whether the request offered to remember the answer for the session.
    Approval {
        for_session: bool,
    },
    Permissions(Value),
    Questions(Vec<(String, String)>),
}

impl Requests {
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    pub fn open(
        &mut self,
        wire_id: &Value,
        method: &str,
        params: &Value,
        items: &Items,
    ) -> io::Result<Option<Event>> {
        let Some(id) = params["itemId"].as_str() else {
            return Ok(None);
        };
        if !(wire_id.is_i64() || wire_id.is_string())
            || self.open.iter().any(|r| r.wire_id == *wire_id)
        {
            return Err(Error::other(
                "Codex sent an invalid or duplicate request ID.",
            ));
        }
        let reason = params["reason"].as_str().map(str::to_owned);
        let permission = |tool: &str, input: Value, grants: Vec<Grant>| Ask::Permission {
            tool: tool.to_owned(),
            input,
            description: reason.clone(),
            grants,
            why: Default::default(),
        };
        let (ask, reply) = match method {
            "item/commandExecution/requestApproval" => {
                let mut input = items
                    .input(id)
                    .filter(|input| input.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                for k in [
                    "command",
                    "cwd",
                    "kind",
                    "networkApprovalContext",
                    "additionalPermissions",
                    "environmentId",
                ] {
                    if !params[k].is_null() {
                        input[k] = params[k].clone();
                    }
                }
                if !input["command"].is_string() && !input["networkApprovalContext"].is_object() {
                    return Ok(None);
                }
                let grants = command_grants(params, &input);
                let for_session = !grants.is_empty();
                (
                    permission("Shell", input, grants),
                    Reply::Approval { for_session },
                )
            }
            "item/fileChange/requestApproval" => {
                // The panel promises one operation. A grantRoot may grant access for the session.
                let Some(input) = items.input(id).filter(|v| {
                    v["changes"]
                        .as_array()
                        .is_some_and(|changes| !changes.is_empty())
                }) else {
                    return Ok(None);
                };
                if !params["grantRoot"].is_null() {
                    return Ok(None);
                }
                let grants = file_grants(input);
                let for_session = !grants.is_empty();
                (
                    permission("Edit files", input.clone(), grants),
                    Reply::Approval { for_session },
                )
            }
            "item/permissions/requestApproval" if params["permissions"].is_object() => {
                let input = json!({"cwd":params["cwd"], "permissions":params["permissions"], "environmentId":params["environmentId"]});
                (
                    permission("extra permissions for this turn", input, Vec::new()),
                    Reply::Permissions(params["permissions"].clone()),
                )
            }
            "item/tool/requestUserInput" => {
                let Some(pair) = questions(params) else {
                    return Ok(None);
                };
                pair
            }
            _ => return Ok(None),
        };
        let request = RequestId::new(format!("codex-{}-{}", field(params, "turnId")?, self.next));
        self.next += 1;
        self.open.push(Pending {
            request: request.clone(),
            wire_id: wire_id.clone(),
            reply,
        });
        Ok(Some(Event::RequestOpened {
            request,
            call: ToolCallId::new(id),
            ask,
        }))
    }

    pub fn withdraw_all(&mut self) -> impl Iterator<Item = Event> {
        self.open.drain(..).map(|pending| Event::RequestWithdrawn {
            request: pending.request,
        })
    }

    pub fn withdraw(&mut self, wire_id: &Value) -> Option<Event> {
        let i = self
            .open
            .iter()
            .position(|pending| pending.wire_id == *wire_id)?;
        Some(Event::RequestWithdrawn {
            request: self.open.remove(i).request,
        })
    }

    pub fn answer(&mut self, request: &RequestId, decision: &Decision) -> Option<Value> {
        let i = self
            .open
            .iter()
            .position(|pending| pending.request == *request)?;
        let pending = self.open.remove(i);
        let result = match (pending.reply, decision) {
            (Reply::Approval { for_session: true }, Decision::AllowForSession { .. }) => {
                json!({"decision":"acceptForSession"})
            }
            (Reply::Approval { .. }, Decision::Allow { .. } | Decision::AllowForSession { .. }) => {
                json!({"decision":"accept"})
            }
            (Reply::Approval { .. }, Decision::Deny { .. }) => json!({"decision":"decline"}),
            (
                Reply::Permissions(permissions),
                Decision::Allow { .. } | Decision::AllowForSession { .. },
            ) => {
                json!({"permissions":permissions,"scope":"turn"})
            }
            (Reply::Permissions(_), Decision::Deny { .. }) => {
                json!({"permissions":{},"scope":"turn"})
            }
            (Reply::Questions(questions), decision) => {
                let mut answers = json!({});
                if let Decision::Allow { input } = decision {
                    for (id, text) in questions {
                        if let Some(label) = input["answers"][&text].as_str() {
                            answers[&id] = json!({"answers":[label]});
                        }
                    }
                }
                json!({"answers":answers})
            }
        };
        Some(json!({"id":pending.wire_id,"result":result}))
    }
}

/// What `acceptForSession` would cover for a command. Codex lists the answers
/// a request takes, and leaves it out for most commands.
fn command_grants(params: &Value, input: &Value) -> Vec<Grant> {
    let offered = params["availableDecisions"]
        .as_array()
        .is_some_and(|all| all.iter().any(|d| d == "acceptForSession"));
    if !offered || params["kind"] == "humanCommand" || !params["additionalPermissions"].is_null() {
        return Vec::new();
    }
    let text = |value: &Value| value.as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    let network = &params["networkApprovalContext"];
    let grant = if network.is_object() {
        let host = text(&network["host"]);
        let protocol = text(&network["protocol"]);
        host.zip(protocol)
            .map(|(host, protocol)| Grant::Host { host, protocol })
    } else {
        let command = text(&input["command"]);
        let folder = text(&input["cwd"]);
        command
            .zip(folder)
            .map(|(command, folder)| Grant::Command { command, folder })
    };
    grant.into_iter().collect()
}

/// For a file change, `acceptForSession` covers every later change to the same
/// files, deleting them included. Each of them has to be named.
fn file_grants(input: &Value) -> Vec<Grant> {
    let named = input["changes"].as_array().and_then(|changes| {
        let mut files = Vec::new();
        for change in changes {
            files.push(
                change["path"]
                    .as_str()
                    .filter(|p| !p.is_empty())?
                    .to_owned(),
            );
            let moved = &change["kind"]["move_path"];
            if !moved.is_null() {
                files.push(moved.as_str()?.to_owned());
            }
        }
        Some(files)
    });
    match named {
        Some(files) if !files.is_empty() => vec![Grant::Files(files)],
        _ => Vec::new(),
    }
}

// Globe's choice panel keys answers by question text. Codex uses question IDs.
fn questions(params: &Value) -> Option<(Ask, Reply)> {
    let mut keys = Vec::new();
    let mut questions = Vec::new();
    for q in params["questions"].as_array()? {
        let id = q["id"].as_str()?;
        let text = q["question"].as_str()?;
        if !matches!(q.get("isSecret"), None | Some(Value::Bool(false)))
            || keys.iter().any(|(i, t)| i == id || t == text)
        {
            return None;
        }
        // Codex defaults isOther to false. An absent options list alone
        // never asks the user to write an answer.
        let allow_custom_answer = q["isOther"] == true
            && matches!(q.get("allowCustomAnswer"), None | Some(Value::Bool(true)));
        let options = match &q["options"] {
            Value::Null if allow_custom_answer => &[][..],
            value => value.as_array()?.as_slice(),
        }
        .iter()
        .map(|option| {
            Some(Choice {
                label: option["label"].as_str()?.to_owned(),
                description: option["description"].as_str().map(str::to_owned),
            })
        })
        .collect::<Option<Vec<_>>>()?;
        if options.is_empty() && !allow_custom_answer {
            return None;
        }
        keys.push((id.to_owned(), text.to_owned()));
        questions.push(Question {
            text: text.to_owned(),
            header: q["header"].as_str().map(str::to_owned),
            options,
            multi_select: false,
            allow_custom_answer,
        });
    }
    (!questions.is_empty()).then(|| {
        (
            Ask::Question {
                questions,
                input: json!({}),
            },
            Reply::Questions(keys),
        )
    })
}

pub(super) fn reject(id: &Value, method: &str) -> Value {
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({"id":id,"result":{"decision":"decline"}})
        }
        "item/permissions/requestApproval" => {
            json!({"id":id,"result":{"permissions":{},"scope":"turn"}})
        }
        "item/tool/requestUserInput" => json!({"id":id,"result":{"answers":{}}}),
        "mcpServer/elicitation/request" => {
            json!({"id":id,"result":{"action":"decline","content":null}})
        }
        _ => json!({"id":id,"error":{"code":-32601,"message":"Unsupported Codex request."}}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_nonsecret_questions_offer_text() {
        let choice = json!({"id":"choice","question":"Which?","options":[{"label":"One"}]});
        let mut other = json!({"id":"other","question":"Why?","isOther":true,"options":[]});
        let form = |q: &Value| questions(&json!({"questions":[choice, q]}));
        for options in [json!([]), Value::Null, json!([{"label":"Today"}])] {
            other["options"] = options;
            let Some((Ask::Question { questions, .. }, _)) = form(&other) else {
                panic!("expected a mixed form");
            };
            assert!(!questions[0].allow_custom_answer);
            assert!(questions[1].allow_custom_answer);
        }
        for secret in [json!(true), json!("false"), Value::Null] {
            other["isSecret"] = secret;
            assert!(form(&other).is_none());
        }
        for invalid in [
            json!({}),
            json!({"isOther":false}),
            json!({"allowCustomAnswer":true}),
            json!({"isOther":true,"allowCustomAnswer":null}),
            json!({"isOther":"true"}),
            json!({"isOther":true,"allowCustomAnswer":false}),
            json!({"isOther":true,"options":{}}),
            json!({"isOther":true,"id":"choice"}),
            json!({"isOther":true,"question":"Which?"}),
        ] {
            let mut q = json!({"id":"other","question":"Why?"});
            q.as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            assert!(form(&q).is_none(), "{q}");
        }
    }

    #[test]
    fn question_answers_reach_only_their_codex_ids_and_secrets_stay_closed() {
        let mut requests = Requests::default();
        let mut params = json!({
            "itemId":"call", "turnId":"turn",
            "questions":[
                {"id":"choice", "question":"Which?", "isOther":false, "options":[{"label":"One"}]},
                {"id":"evidence", "question":"Example?", "isOther":true, "isSecret":false}
            ]
        });
        let open = |requests: &mut Requests, params: &Value| {
            requests
                .open(
                    &json!(1),
                    "item/tool/requestUserInput",
                    params,
                    &Items::new(0),
                )
                .unwrap()
        };
        let Some(Event::RequestOpened {
            request,
            ask: Ask::Question { questions, .. },
            ..
        }) = open(&mut requests, &params)
        else {
            panic!("expected live questions")
        };
        assert!(!questions[0].allow_custom_answer);
        assert!(questions[1].allow_custom_answer);
        let answer = "See the file\n\nAttached file \"log.txt\": \"/fixture/sample.txt\"";
        let decision = Decision::Allow {
            input: json!({"answers":{"Which?":"One", "Example?":answer}}),
        };
        assert_eq!(
            requests.answer(&request, &decision).unwrap()["result"]["answers"],
            json!({"choice":{"answers":["One"]}, "evidence":{"answers":[answer]}})
        );
        assert!(requests.answer(&request, &decision).is_none());
        params["questions"][1]["isSecret"] = json!(true);
        assert!(open(&mut requests, &params).is_none());
    }
}
