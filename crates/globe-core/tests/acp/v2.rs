use super::*;

fn agent(dir: &Path, body: &str) -> (Runtime, Receiver<Update>) {
    let setup = r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":2,"info":{"name":"fixture","version":"1"},"capabilities":{"session":{}}}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s"}}'
recv
"#;
    scripted(
        dir,
        &Session::new(),
        None,
        Settings::default(),
        &format!("{setup}{body}"),
    )
}

#[test]
fn only_a_fresh_matching_echo_arms_idle_even_when_the_prompt_is_repeated() {
    let dir = tempdir().unwrap();
    let (runtime, updates) = agent(
        dir.path(),
        r#"
cat <<'JSON'
{"jsonrpc":"2.0","id":2,"result":{}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"idle","stopReason":"end_turn"}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message","messageId":"old","content":[{"type":"text","text":"different"}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"idle"}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message","messageId":"u1","content":[{"type":"text","text":"hello\nworld"}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"running"}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"child","update":{"sessionUpdate":"state_update","state":"idle","stopReason":"error"}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","_meta":{"isReplay":true},"update":{"sessionUpdate":"state_update","state":"idle"}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","messageId":"a1","content":{"type":"text","text":"first"}}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"idle","stopReason":"end_turn","usage":{"totalTokens":13,"inputTokens":10,"cachedReadTokens":6,"outputTokens":3}}}}
JSON
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message","messageId":"u1","content":[{"type":"text","text":"hello\nworld"}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"idle","stopReason":"cancelled"}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message","messageId":"u2"}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message_chunk","messageId":"u2","content":{"type":"text","text":"hello"}}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"idle"}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message_chunk","messageId":"u2","content":{"type":"text","text":"\nworld"}}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message","messageId":"a2","content":[{"type":"text","text":"second"}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"idle"}}}
{"jsonrpc":"2.0","id":3,"result":{}}
JSON
"#,
    );
    let mut session = Session::new();
    let mut spent = Vec::new();
    for (index, reply) in ["first", "second"].into_iter().enumerate() {
        if index > 0 {
            runtime
                .send(Command::Prompt("hello\nworld".into()))
                .unwrap();
        }
        loop {
            match next(&updates) {
                Update::Spent(report) => spent.push(report.tokens),
                Update::Event(event) => {
                    let done = matches!(event, Event::TurnFinished { .. });
                    assert!(!matches!(event, Event::ProcessExited { .. }));
                    session.apply(event);
                    if done {
                        break;
                    }
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(session.turns().len(), index + 1);
        let current = &session.turns()[index];
        assert_eq!(current.prompt.as_deref(), Some("hello\nworld"));
        assert!(current.followups.is_empty());
        assert_eq!(current.state, TurnState::Finished(Outcome::Completed));
        assert_eq!(current.items.len(), 1);
        assert_eq!(current.items[0].content, ItemContent::Text(reply.into()));
    }
    assert_eq!(session.diagnostics(), Diagnostics::default());
    assert_eq!(spent.len(), 1);
    assert_eq!(spent[0].input, 4);
    assert_eq!(spent[0].cache_read, 6);
    assert_eq!(spent[0].output, 3);
}

#[test]
fn resume_uses_v2_config_and_ignores_replayed_prompt_ids_and_content() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let settings = Settings {
        bridge: Some(Bridge {
            command: "/usr/bin/false".into(),
            args: vec![],
            env: vec![("SESSION".into(), "private".into())],
        }),
        ..model("chosen")
    };
    let (_runtime, updates) = scripted(
        dir.path(),
        &session,
        Some(SessionId::new("s")),
        settings,
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":2,"info":{"name":"fixture","version":"1"},"capabilities":{"session":{"mcp":{"stdio":{}}}}}}'
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message","messageId":"previous","content":[{"type":"text","text":"hello\nworld"}]}}}
{"jsonrpc":"2.0","id":1,"result":{"configOptions":[{"type":"select","configId":"engine","name":"Model","category":"model","currentValue":"old","options":[{"value":"chosen","name":"Chosen"}]}]}}
JSON
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"configOptions":[{"type":"select","configId":"engine","name":"Model","category":"model","currentValue":"chosen","options":[]}]}}'
recv
cat <<'JSON'
{"jsonrpc":"2.0","id":3,"result":{}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message","messageId":"previous","content":[{"type":"text","text":"hello\nworld"}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"idle","stopReason":"end_turn"}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message","messageId":"current","content":[{"type":"text","text":"hello\nworld"}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","_meta":{"isReplay":true},"update":{"sessionUpdate":"agent_message_chunk","messageId":"a0","content":{"type":"text","text":"old"}}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","messageId":"a","content":{"type":"text","text":"part"}}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message","messageId":"a","content":[{"type":"text","text":"partial"}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"idle","stopReason":"error","error":{"code":-32001,"message":"private"}}}}
JSON
"#,
    );
    turn(&updates, &mut session, |_| {});
    let frames = received(dir.path());
    assert_eq!(frames[1]["method"], "session/resume");
    assert_eq!(frames[1]["params"]["sessionId"], "s");
    assert_eq!(frames[1]["params"]["mcpServers"][0]["type"], "stdio");
    assert_eq!(frames[2]["method"], "session/set_config_option");
    assert_eq!(
        frames[2]["params"],
        json!({"sessionId":"s","type":"id","configId":"engine","value":"chosen"})
    );
    assert_eq!(session.info().unwrap().model, "chosen");
    let current = &session.turns()[0];
    assert_eq!(current.items.len(), 1);
    assert_eq!(
        current.items[0].content,
        ItemContent::Text("partial".into())
    );
    assert_eq!(current.items[0].state, BlockState::Aborted);
    let TurnState::Finished(Outcome::Failed { errors }) = &current.state else {
        panic!("expected a failed turn")
    };
    assert!(!errors.join(" ").contains("private"));
}

#[test]
fn cancel_withdraws_a_v2_tool_permission_and_late_ack_cannot_end_the_retry() {
    let dir = tempdir().unwrap();
    let (runtime, updates) = agent(
        dir.path(),
        r#"
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"requires_action"}}}
{"jsonrpc":"2.0","id":"ask","method":"session/request_permission","params":{"sessionId":"s","title":"Edit","subject":{"type":"tool_call","toolCall":{"toolCallId":"write","title":"Edit","rawInput":{"path":"file"}}},"options":[{"optionId":"ok","name":"Yes","kind":"allow_once"}]}}
JSON
recv
recv
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"idle","stopReason":"cancelled"}}}'
recv
cat <<'JSON'
{"jsonrpc":"2.0","id":2,"result":{}}
{"jsonrpc":"2.0","id":3,"error":{"code":-32003,"message":"prompt rejected"}}
JSON
recv
cat <<'JSON'
{"jsonrpc":"2.0","id":4,"result":{}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message","messageId":"fresh","content":[{"type":"text","text":"retry"}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call_update","toolCallId":"t","status":"in_progress"}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"idle","stopReason":"error","error":{"code":-32001,"message":"agent offline"}}}}
JSON
"#,
    );
    let mut session = Session::new();
    turn(&updates, &mut session, |event| {
        if let Event::RequestOpened {
            ask: Ask::Permission { input, .. },
            ..
        } = event
        {
            assert_eq!(input["path"], "file");
            runtime.send(Command::Interrupt).unwrap();
        }
    });
    assert_eq!(
        session.turns()[0].state,
        TurnState::Finished(Outcome::Interrupted)
    );
    assert_eq!(session.turns()[0].items[0].state, BlockState::Aborted);
    let frames = received(dir.path());
    assert_eq!(frames[3]["method"], "session/cancel");
    assert_eq!(frames[3]["params"]["sessionId"], "s");
    assert_eq!(frames[4]["id"], "ask");
    assert_eq!(frames[4]["result"]["outcome"]["outcome"], "cancelled");
    for error in ["prompt rejected", "agent offline"] {
        runtime.send(Command::Prompt("retry".into())).unwrap();
        turn(&updates, &mut session, |_| {});
        assert_eq!(
            session.turns().last().unwrap().state,
            TurnState::Finished(Outcome::Failed {
                errors: vec![error.into()]
            })
        );
    }
    assert_eq!(session.turns()[2].items[0].state, BlockState::Aborted);
}

#[test]
#[ignore = "requires T3_NODE with TypeScript support and the offline T3_REPLAY_AGENT"]
fn t3_replay_v2_finishes_the_root_turn_after_child_idle() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = replay_with_args(dir.path(), &session, "subagents", &["--acp-v2"]);
    runtime.send(Command::Prompt("review".into())).unwrap();
    turn(&updates, &mut session, |_| {});
    assert_eq!(session.turns().len(), 1);
    let current = &session.turns()[0];
    assert_eq!(current.state, TurnState::Finished(Outcome::Completed));
    assert_eq!(current.items.len(), 2);
    assert!(
        matches!(&current.items[1].content, ItemContent::Text(text) if text.contains("Four agents reported back"))
    );
}

#[test]
fn discovery_offers_only_unambiguous_agent_login_and_v2_session_capabilities() {
    let dir = tempdir().unwrap();
    let program = dir.path().join("agent");
    globe_testing::script(
        &program,
        r#"#!/bin/sh
set -eu
log="$(dirname "$0")/received"
: > "$log"
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> "$log"; }
recv
cat <<'JSON'
{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":2,"info":{"name":"fixture","version":"1"},"capabilities":{"session":{"prompt":{"image":{}}}},"authMethods":[{"type":"agent","name":"Browser","methodId":"browser"},{"type":"agent","name":"Ambiguous","methodId":"duplicate"},{"type":"terminal","name":"Terminal","methodId":"duplicate","args":["login"]}]}}
JSON
recv
echo '{"jsonrpc":"2.0","id":1,"result":{}}'
recv
"#,
    );
    let report = block_on(acp::check(&program, &[], None, acp::Check::Status)).unwrap();
    assert!(report.resume && report.images);
    assert_eq!(report.methods.len(), 1);
    assert_eq!(report.methods[0].name(), "Browser");
    block_on(acp::check(
        &program,
        &[],
        None,
        acp::Check::SignIn(report.methods[0].clone()),
    ))
    .unwrap();
    let frames = received(dir.path());
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[1]["method"], "auth/login");
    assert_eq!(frames[1]["params"], json!({"methodId":"browser"}));
}
