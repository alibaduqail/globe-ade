use super::{fresh, next, received, scripted, turn};
use globe_core::{
    runtime::{Settings, Update, acp_form::Form},
    session::{Ask, Command, Decision, Event, ItemContent, Outcome, Session, TurnState},
};
use serde_json::{Value, json};
use tempfile::tempdir;

fn question(id: impl Into<Value>, mut scope: Value) -> Value {
    let id: Value = id.into();
    scope["message"] = json!("Which area?");
    scope["mode"] = json!("form");
    scope["requestedSchema"] = json!({
        "type":"object","properties":{"area":{"type":"string","enum":["North","South"]}},
        "required":["area"]
    });
    json!({"jsonrpc":"2.0","method":"elicitation/create","id":id,"params":scope})
}

fn cancelled(id: impl Into<Value>) -> Value {
    let id: Value = id.into();
    json!({"jsonrpc":"2.0","id":id,"result":{"action":"cancel"}})
}

#[test]
fn request_scoped_form_returns_typed_values_and_keeps_labels_with_commas_intact() {
    let dir = tempdir().expect("project");
    let request = json!({
        "jsonrpc":"2.0","id":"preferences","method":"elicitation/create","params":{
            "mode":"form","requestId":2,"message":"Set the route",
            "requestedSchema":{"type":"object","properties":{
                "count":{"type":"integer","minimum":1},
                "direct":{"type":"boolean"},
                "name":{"type":"string"},
                "route":{"type":"string","oneOf":[{"title":"Via town","const":"local"},{"title":"Main road","const":"highway"}]},
                "stops":{"type":"array","items":{"anyOf":[{"title":"Store, west","const":"west"},{"title":"Lake","const":"lake"}]}}
            },"required":["count","direct","name","route","stops"]}
        }
    });
    let (runtime, updates) = fresh(
        dir.path(),
        &format!(
            r#"
cat <<'JSON'
{request}
JSON
recv
echo '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
"#
        ),
    );
    let mut session = Session::new();
    turn(&updates, &mut session, |event| {
        if let Event::RequestOpened {
            request,
            ask: Ask::Question { input, questions },
            ..
        } = event
        {
            assert_eq!(questions.len(), 5);
            let decision = Form::from_input(input)
                .expect("typed form")
                .decision(&[
                    vec!["7".into()],
                    vec!["Yes".into()],
                    vec!["  東京 🌲  ".into()],
                    vec!["Via town".into()],
                    vec!["Store, west".into(), "Lake".into()],
                ])
                .expect("valid answer");
            runtime
                .send(Command::Answer {
                    request: request.clone(),
                    decision,
                })
                .expect("answer");
        }
    });
    assert!(session.turns()[0].items.is_empty());
    assert_eq!(
        received(dir.path())[3..],
        [
            json!({"jsonrpc":"2.0","id":"preferences","result":{"action":"accept","content":{
                "count":7,"direct":true,"name":"  東京 🌲  ","route":"local","stops":["west","lake"]
            }}})
        ]
    );
}

#[test]
fn a_decline_does_not_deny_the_tool_or_answer_its_permission_even_with_a_reused_wire_id() {
    let dir = tempdir().expect("project");
    let form = question(17, json!({"sessionId":"session","toolCallId":"tool"}));
    let script = r#"
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"tool_call","toolCallId":"tool","title":"Search","rawInput":{"term":"town"}}}}
FORM
JSON
recv
echo '{"jsonrpc":"2.0","id":17,"method":"session/request_permission","params":{"sessionId":"session","toolCall":{"toolCallId":"tool","title":"Search"},"options":[{"optionId":"go","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}]}}'
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"tool_call_update","toolCallId":"tool","status":"completed"}}}
{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}
JSON
"#;
    let (runtime, updates) = fresh(dir.path(), &script.replace("FORM", &form.to_string()));
    let mut session = Session::new();
    let mut old = None;
    turn(&updates, &mut session, |event| {
        if let Event::RequestOpened { request, ask, .. } = event {
            let decision = match ask {
                Ask::Question { .. } => {
                    old = Some(request.clone());
                    Decision::Deny {
                        message: "keep this local".into(),
                    }
                }
                Ask::Permission { input, .. } => {
                    assert_eq!(input, &json!({"term":"town"}));
                    let previous = old.take().expect("question first");
                    assert_ne!(request, &previous);
                    runtime
                        .send(Command::Answer {
                            request: previous,
                            decision: Decision::Deny {
                                message: String::new(),
                            },
                        })
                        .expect("stale answer");
                    Decision::Allow {
                        input: input.clone(),
                    }
                }
            };
            runtime
                .send(Command::Answer {
                    request: request.clone(),
                    decision,
                })
                .expect("answer");
        }
    });
    assert_eq!(
        received(dir.path())[3..],
        [
            json!({"jsonrpc":"2.0","id":17,"result":{"action":"decline"}}),
            json!({"jsonrpc":"2.0","id":17,"result":{"outcome":{"outcome":"selected","optionId":"go"}}}),
        ]
    );
    let ItemContent::ToolCall(tool) = &session.turns()[0].items[0].content else {
        panic!("missing tool");
    };
    assert!(!tool.declined && !tool.unanswered && tool.answers.is_empty());
}

#[test]
fn unsupported_forms_and_foreign_or_ambiguous_targets_are_cancelled_without_asking() {
    let dir = tempdir().expect("project");
    let mut requests = [
        json!({}),
        json!({"sessionId":"another"}),
        json!({"sessionId":"session","requestId":2}),
        json!({"sessionId":"session","requestId":null}),
        json!({"requestId":1}),
        json!({"requestId":"2"}),
        json!({"requestId":2,"toolCallId":"tool"}),
        json!({"sessionId":"session","toolCallId":""}),
        json!({"sessionId":"session","toolCallId":123}),
        json!({"sessionId":"session","_meta":{"codex_approval_kind":"mcp_tool_call"}}),
        json!({"sessionId":"session","url":"https://example.invalid/"}),
    ]
    .into_iter()
    .enumerate()
    .map(|(id, scope)| question(id, scope))
    .collect::<Vec<_>>();
    let session = json!({"sessionId":"session"});
    requests.push(question("mcp_tool_call_approval_hidden", session.clone()));
    let mut url = question("url", session.clone());
    url["params"]["mode"] = json!("url");
    url["params"]["elicitationId"] = json!("external");
    requests.push(url);
    let mut malformed = question("malformed", session);
    malformed["params"]["requestedSchema"]["properties"]["area"] = json!({"type":"object"});
    requests.push(malformed);
    let mut script = String::from("cat <<'JSON'\n");
    for frame in &requests {
        script.push_str(&frame.to_string());
        script.push('\n');
    }
    script.push_str("JSON\n");
    script.push_str(&"recv\n".repeat(requests.len()));
    script.push_str(r#"echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'"#);
    let (_runtime, updates) = fresh(dir.path(), &script);
    turn(&updates, &mut Session::new(), |event| {
        assert!(!matches!(event, Event::RequestOpened { .. }));
    });
    let expected = requests
        .into_iter()
        .map(|frame| cancelled(frame["id"].clone()))
        .collect::<Vec<_>>();
    assert_eq!(&received(dir.path())[3..], expected);
}

#[test]
fn withdrawal_tool_completion_and_turn_end_cancel_only_their_live_questions() {
    let dir = tempdir().expect("project");
    let tool = json!({"sessionId":"session","toolCallId":"a"});
    let script = r#"
cat <<'JSON'
FIRST
SECOND
THIRD
{"jsonrpc":"2.0","method":"$/cancel_request","params":{"requestId":17}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"tool_call_update","toolCallId":"a","status":"failed"}}}
STALE
{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}
JSON
recv
recv
recv
recv
recv
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#
    .replace("FIRST", &question(17, json!({"requestId":2})).to_string())
    .replace("SECOND", &question("17", tool.clone()).to_string())
    .replace("THIRD", &question(18, json!({"sessionId":"session"})).to_string())
    .replace("STALE", &question(19, tool).to_string());
    let (runtime, updates) = fresh(dir.path(), &script);
    let mut session = Session::new();
    let mut opened = Vec::new();
    let mut withdrawn = Vec::new();
    turn(&updates, &mut session, |event| match event {
        Event::RequestOpened { request, .. } => opened.push(request.clone()),
        Event::RequestWithdrawn { request } => withdrawn.push(request.clone()),
        Event::Sent(Command::Answer { .. }) => panic!("reported a withdrawn answer"),
        _ => {}
    });
    assert_eq!(opened.len(), 3);
    assert_eq!(withdrawn, opened);
    let ItemContent::ToolCall(tool) = &session.turns()[0].items[0].content else {
        panic!("missing tool");
    };
    assert!(!tool.unanswered && !tool.declined);
    runtime
        .send(Command::Answer {
            request: opened[2].clone(),
            decision: Decision::Deny {
                message: String::new(),
            },
        })
        .expect("late reply");
    runtime
        .send(Command::Prompt("again".into()))
        .expect("next prompt");
    turn(&updates, &mut session, |_| {});
    let frames = received(dir.path());
    assert_eq!(
        frames[3..7],
        [cancelled(17), cancelled("17"), cancelled(19), cancelled(18)]
    );
    assert_eq!(frames[7]["method"], "session/prompt");
}

#[test]
fn a_closed_input_does_not_lose_a_final_result_with_an_outstanding_form() {
    let dir = tempdir().expect("project");
    let script = r#"
echo 'FORM'
echo '{"jsonrpc":"2.0","id":88,"method":"unsupported","params":{}}'
recv
exec 0<&-
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
"#
    .replace("FORM", &question(17, json!({"requestId":2})).to_string());
    let (_runtime, updates) = fresh(dir.path(), &script);
    let mut session = Session::new();
    let mut opened = None;
    let mut withdrawn = None;
    turn(&updates, &mut session, |event| match event {
        Event::RequestOpened { request, .. } => opened = Some(request.clone()),
        Event::RequestWithdrawn { request } => withdrawn = Some(request.clone()),
        _ => {}
    });
    assert!(opened.is_some());
    assert_eq!(opened, withdrawn);
    assert_eq!(
        session.turns()[0].state,
        TurnState::Finished(Outcome::Completed)
    );
}

#[test]
fn setup_interrupt_and_late_requests_do_not_admit_answers() {
    let dir = tempdir().expect("project");
    let script = r#"
echo 'SETUP'
recv
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"session"}}'
recv
echo 'LIVE'
recv
recv
echo 'LATE'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"cancelled"}}'
"#
    .replace(
        "SETUP",
        &question("setup", json!({"requestId":0})).to_string(),
    )
    .replace(
        "LIVE",
        &question("live", json!({"sessionId":"session","toolCallId":null})).to_string(),
    )
    .replace(
        "LATE",
        &question("late", json!({"requestId":2})).to_string(),
    );
    let mut session = Session::new();
    let (runtime, updates) = scripted(dir.path(), &session, None, Settings::default(), &script);
    let mut opened = None;
    turn(&updates, &mut session, |event| match event {
        Event::RequestOpened { request, .. } => {
            assert!(opened.replace(request.clone()).is_none());
            runtime.send(Command::Interrupt).expect("stop");
        }
        Event::RequestWithdrawn { request } => assert_eq!(opened.as_ref(), Some(request)),
        _ => {}
    });
    assert_eq!(
        session.turns()[0].state,
        TurnState::Finished(Outcome::Interrupted)
    );
    let frames = received(dir.path());
    assert_eq!(frames[1], cancelled("setup"));
    assert_eq!(frames[4]["method"], "session/cancel");
    assert_eq!(frames[5..], [cancelled("live"), cancelled("late")]);
}

#[test]
fn invalid_decisions_cannot_answer_a_form_or_become_tool_approvals() {
    let dir = tempdir().expect("project");
    let script = r#"
echo 'FIRST'
recv
echo 'SECOND'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
"#
    .replace(
        "FIRST",
        &question(1, json!({"sessionId":"session"})).to_string(),
    )
    .replace("SECOND", &question(2, json!({"requestId":2})).to_string());
    let (runtime, updates) = fresh(dir.path(), &script);
    let mut decisions = [
        Decision::Allow { input: json!({}) },
        Decision::AllowForSession {
            input: json!({}),
            grants: vec![],
        },
    ]
    .into_iter();
    turn(&updates, &mut Session::new(), |event| match event {
        Event::RequestOpened { request, .. } => runtime
            .send(Command::Answer {
                request: request.clone(),
                decision: decisions.next().expect("two requests"),
            })
            .expect("send"),
        Event::Sent(Command::Answer { .. }) => panic!("accepted an invalid answer"),
        _ => {}
    });
    assert!(decisions.next().is_none());
    assert_eq!(received(dir.path())[3..], [cancelled(1), cancelled(2)]);
}

#[test]
fn reusing_a_live_id_across_a_form_and_permission_closes_the_connection() {
    let dir = tempdir().expect("project");
    let script = r#"
cat <<'JSON'
FORM
{"jsonrpc":"2.0","id":17,"method":"session/request_permission","params":{"sessionId":"session","toolCall":{"toolCallId":"run","title":"Run"},"options":[{"optionId":"go","kind":"allow_once"}]}}
JSON
recv
"#
    .replace("FORM", &question(17, json!({"sessionId":"session"})).to_string());
    let (_runtime, updates) = fresh(dir.path(), &script);
    let mut session = Session::new();
    let mut opened = 0;
    let mut error = None;
    loop {
        match next(&updates) {
            Update::Error(message) => error = Some(message),
            Update::Event(event) => {
                if let Event::RequestOpened { ask, .. } = &event {
                    assert!(matches!(ask, Ask::Question { .. }));
                    opened += 1;
                }
                let exited = matches!(event, Event::ProcessExited { .. });
                session.apply(event);
                if exited {
                    break;
                }
            }
            _ => {}
        }
    }
    assert_eq!(opened, 1);
    assert!(error.expect("protocol error").contains("reused"));
    assert!(session.requests().is_empty());
    assert_eq!(received(dir.path()).len(), 3);
}
