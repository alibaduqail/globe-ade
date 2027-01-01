//! Pi RPC over real pipes. The CLI fixture only exchanges JSON with Globe.
use async_channel::Receiver;
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::{
    git::Workspace,
    runtime::{Runtime, Settings, Update, start_acp},
    session::{Command, Diagnostics, Event, ItemContent, Outcome, Session, SessionId, TurnState},
};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
use tempfile::tempdir;

fn args() -> Vec<String> {
    ["--mode", "rpc", "--no-approve"].map(String::from).into()
}

const CLI: &str = r#"#!/bin/sh
set -eu
printf '%s\n' "$@" > args
recv() {
    IFS= read -r msg
    printf '%s\n' "$msg" >> received
    id=$(printf '%s\n' "$msg" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
}
reply() {
    printf '{"type":"response","id":"%s","command":"%s","success":true,"data":%s}\n' "$id" "$1" "$2"
}
ready() {
    recv
    echo '{"type":"extension_ui_request","method":"setStatus","id":"status","statusKey":"globe-approval","statusText":"ready"}'
    reply get_state '{"sessionId":"00000000-0000-4000-8000-000000000002","isStreaming":false,"isCompacting":false,"model":{"provider":"test","id":"chat","contextWindow":8192,"input":["text","image"]}}'
}
start() {
    ready
    recv
    reply prompt '{"disposition":"started"}'
    echo '{"type":"agent_start"}'
}
"#;

fn run(
    dir: &Path,
    session: &Session,
    resume: Option<SessionId>,
    settings: Settings,
    script: &str,
) -> (Runtime, Receiver<Update>) {
    let program = dir.join("pi");
    globe_testing::script(&program, &format!("{CLI}{script}"));
    start_acp(
        program,
        args(),
        Workspace::Project(dir.into())
            .check()
            .expect("temporary project"),
        session,
        resume,
        settings,
        Box::new(|_| Ok(())),
    )
}

fn received(dir: &Path) -> Vec<Value> {
    fs::read_to_string(dir.join("received"))
        .expect("recorded Pi requests")
        .lines()
        .map(|line| serde_json::from_str(line).expect("Pi request JSON"))
        .collect()
}

fn next(updates: &Receiver<Update>) -> Update {
    block_on(updates.recv().or(async {
        Timer::after(Duration::from_secs(10)).await;
        panic!("Pi did not send an update")
    }))
    .expect("worker stopped")
}

fn turn(updates: &Receiver<Update>, session: &mut Session, mut observe: impl FnMut(&Update)) {
    loop {
        let update = next(updates);
        observe(&update);
        match update {
            Update::Error(error) => panic!("{error}"),
            Update::Event(event) => {
                assert!(!matches!(event, Event::ProcessExited { .. }), "{event:?}");
                let done = matches!(event, Event::TurnFinished { .. });
                session.apply(event);
                if done {
                    assert!(session.requests().is_empty());
                    assert_eq!(session.diagnostics(), Diagnostics::default());
                    break;
                }
            }
            _ => {}
        }
    }
}

#[test]
fn pi_streams_until_settled_and_keeps_the_cli_for_the_next_prompt() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = run(
        dir.path(),
        &session,
        None,
        Settings::default(),
        r#"
start
cat <<'JSON'
{"type":"message_start","message":{"role":"assistant","content":[]}}
{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":"plan"}}
{"type":"message_update","assistantMessageEvent":{"type":"thinking_end","contentIndex":0,"content":"plan"}}
{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":"hel"}}
{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":"lo"}}
{"type":"message_update","assistantMessageEvent":{"type":"text_end","contentIndex":1,"content":"hello"}}
{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"thinking","thinking":"plan"},{"type":"text","text":"hello"}],"usage":{"input":2,"cacheRead":3,"cacheWrite":4,"output":5,"totalTokens":14}}}
{"type":"agent_end","willRetry":true}
{"type":"agent_start"}
{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"done"}]}}
{"type":"agent_settled","aborted":false}
JSON
recv
reply prompt '{"disposition":"handled"}'
"#,
    );
    runtime
        .send(Command::Prompt("hello\nworld".into()))
        .unwrap();
    let mut pieces = vec![];
    let mut cost = 0;
    turn(&updates, &mut session, |update| match update {
        Update::Event(Event::BlockDelta { text, .. }) => pieces.push(text.clone()),
        Update::Spent(spent) => cost += spent.tokens.total(),
        _ => {}
    });
    assert_eq!(pieces, ["plan", "hel", "lo"]);
    assert_eq!(cost, 14);
    let info = session.info().unwrap();
    assert_eq!(info.id.as_str(), "00000000-0000-4000-8000-000000000002");
    assert_eq!(info.model, "test/chat");
    let first = &session.turns()[0];
    assert_eq!(first.state, TurnState::Finished(Outcome::Completed));
    assert_eq!(first.items.len(), 3);
    assert_eq!(first.items[0].content, ItemContent::Thinking("plan".into()));
    assert_eq!(first.items[1].content, ItemContent::Text("hello".into()));
    assert_eq!(first.items[2].content, ItemContent::Text("done".into()));
    runtime.send(Command::Prompt("next".into())).unwrap();
    turn(&updates, &mut session, |_| {});
    assert_eq!(session.turns().len(), 2);
    let sent = received(dir.path());
    assert_eq!(sent[0]["type"], "get_state");
    assert_eq!(sent[1]["type"], "prompt");
    assert_eq!(sent[1]["message"], json!("hello\nworld"));
    assert_eq!(sent[2]["message"], "next");
    assert_ne!(sent[1]["id"], sent[2]["id"]);
}

#[test]
fn explicit_pi_setup_lists_models_without_a_prompt_or_persistent_session() {
    use globe_core::runtime::acp::{Auth, Check, check};

    let dir = tempdir().unwrap();
    let program = dir.path().join("pi");
    let probe = |models: &str, action| {
        let script = r#"
case " $* " in *" --no-session "*) ;; *) exit 31 ;; esac
case " $* " in *" --no-tools "*) ;; *) exit 32 ;; esac
case " $* " in *" --offline "*) ;; *) exit 33 ;; esac
ready
recv
case "$msg" in *'"type":"get_available_models"'*) ;; *) exit 34 ;; esac
"#;
        globe_testing::script(
            &program,
            &format!("{CLI}{script}reply get_available_models '{models}'\n"),
        );
        block_on(check(&program, &args(), None, action)).unwrap()
    };
    let report = probe(
        r#"{"models":[{"provider":"test/work","id":"chat/model","input":["image"]},{"provider":"abc","id":"second"},{"id":"broken"},{"provider":"test","id":"bad id"},{"provider":"abc","id":"second"}]}"#,
        Check::Models,
    );
    assert_eq!(report.auth, Auth::SignedIn);
    assert!(report.images && report.resume && report.methods.is_empty());
    let found = report.models.unwrap();
    assert!(found.partial);
    assert_eq!(found.ids, ["test/work/chat/model", "abc/second"]);
    let report = probe(r#"{"models":[]}"#, Check::Status);
    assert_eq!(report.auth, Auth::SignedOut);
    assert!(report.methods.is_empty() && report.models.is_none());
}

#[test]
fn resume_checks_native_session_and_exact_model_before_delivering_the_prompt() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let id = SessionId::new("00000000-0000-4000-8000-000000000002");
    let settings = Settings {
        model: Some("test/work/chat/model".into()),
        ..Settings::default()
    };
    let (runtime, updates) = run(
        dir.path(),
        &session,
        Some(id.clone()),
        settings,
        r#"
ready
recv
reply get_available_models '{"models":[{"provider":"test/work","id":"chat/model"}]}'
recv
reply set_model '{"provider":"test/work","id":"chat/model","input":["text"]}'
recv
reply prompt '{"disposition":"started"}'
echo '{"type":"agent_start"}'
echo '{"type":"agent_settled"}'
"#,
    );
    runtime.send(Command::Prompt("hello".into())).unwrap();
    turn(&updates, &mut session, |_| {});
    let args = fs::read_to_string(dir.path().join("args")).unwrap();
    assert!(args.contains(&format!("--session\n{}\n", id.as_str())));
    let sent = received(dir.path());
    assert_eq!(sent[2]["type"], "set_model");
    assert_eq!(sent[2]["provider"], "test/work");
    assert_eq!(sent[2]["modelId"], "chat/model");
    assert_eq!(sent[3]["message"], "hello");
    assert_eq!(session.info().unwrap().id, id);
    assert_eq!(session.info().unwrap().model, "test/work/chat/model");
}

#[test]
fn pi_allows_only_a_live_tool_request_and_validates_extension_answers() {
    use globe_core::{
        runtime::acp_form::Form,
        session::{Ask, Decision},
    };
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = run(
        dir.path(),
        &session,
        None,
        Settings::default(),
        r#"
start
cat <<'JSON'
{"type":"tool_execution_start","toolCallId":"a","toolName":"bash","args":{"command":"pwd"}}
{"type":"extension_ui_request","id":"auth","method":"input","title":"API key"}
{"type":"extension_ui_request","id":"wrong","method":"confirm","title":"Globe tool request","message":"{\"toolName\":\"bash\",\"toolCallId\":\"not-active\",\"input\":{\"command\":\"pwd\"}}"}
{"type":"extension_ui_request","id":"changed","method":"confirm","title":"Globe tool request","message":"{\"toolName\":\"bash\",\"toolCallId\":\"a\",\"input\":{\"command\":\"other\"}}"}
{"type":"extension_ui_request","id":"ok","method":"confirm","title":"Globe tool request","message":"{\"toolName\":\"bash\",\"toolCallId\":\"a\",\"input\":{\"command\":\"pwd\"}}"}
JSON
recv
recv
recv
recv
cat <<'JSON'
{"type":"tool_execution_update","toolCallId":"a","toolName":"bash","partialResult":{"content":[{"type":"text","text":"partial"}]}}
{"type":"tool_execution_end","toolCallId":"a","toolName":"bash","result":{"content":[{"type":"text","text":"working directory"}]},"isError":false}
{"type":"extension_ui_request","id":"select","method":"select","title":"Which project?","options":["A","B, C"]}
JSON
recv
echo '{"type":"extension_ui_request","id":"skip","method":"confirm","title":"Run optional action?","message":"Confirm once"}'
recv
echo '{"type":"agent_settled","aborted":false}'
"#,
    );
    runtime.send(Command::Prompt("work".into())).unwrap();
    let mut asked = 0;
    turn(&updates, &mut session, |update| {
        if let Update::Event(Event::RequestOpened { request, ask, .. }) = update {
            let decision = match (asked, ask) {
                (
                    0,
                    Ask::Permission {
                        tool,
                        input,
                        grants,
                        ..
                    },
                ) => {
                    assert_eq!(tool, "Pi bash");
                    assert!(grants.is_empty());
                    assert_eq!(*input, json!({"command":"pwd"}));
                    Decision::Allow {
                        input: input.clone(),
                    }
                }
                (1, Ask::Question { input, .. }) => {
                    let form = Form::from_input(input).unwrap();
                    assert!(form.decision(&[vec!["B".into()]]).is_none());
                    form.decision(&[vec!["B, C".into()]]).unwrap()
                }
                (2, Ask::Permission { .. }) => Decision::Deny {
                    message: "no".into(),
                },
                _ => panic!("unexpected request: {ask:?}"),
            };
            runtime
                .send(Command::Answer {
                    request: request.clone(),
                    decision,
                })
                .unwrap();
            asked += 1;
        }
    });
    assert_eq!(asked, 3);
    let ItemContent::ToolCall(call) = &session.turns()[0].items[0].content else {
        panic!("missing tool call")
    };
    assert_eq!(call.result.as_ref().unwrap().output, "working directory");
    let sent = received(dir.path());
    assert_eq!(
        sent[2],
        json!({"type":"extension_ui_response","id":"auth","cancelled":true})
    );
    assert_eq!(
        sent[3],
        json!({"type":"extension_ui_response","id":"wrong","cancelled":true})
    );
    assert_eq!(
        sent[4],
        json!({"type":"extension_ui_response","id":"changed","cancelled":true})
    );
    assert_eq!(
        sent[5],
        json!({"type":"extension_ui_response","id":"ok","confirmed":true})
    );
    assert_eq!(
        sent[6],
        json!({"type":"extension_ui_response","id":"select","value":"B, C"})
    );
    assert_eq!(
        sent[7],
        json!({"type":"extension_ui_response","id":"skip","confirmed":false})
    );
}

#[test]
fn stopping_pi_cancels_dialogs_and_late_answers_cannot_approve_another_request() {
    use globe_core::session::Decision;
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = run(
        dir.path(),
        &session,
        None,
        Settings::default(),
        r#"
start
echo '{"type":"extension_ui_request","id":"first","method":"confirm","title":"Proceed?","message":"Run command"}'
recv
case "$msg" in *'"type":"abort"'*) ;; *) exit 42 ;; esac
recv
echo '{"type":"extension_ui_request","id":"late","method":"editor","title":"Too late"}'
recv
echo '{"type":"agent_settled","aborted":true}'
recv
reply prompt '{"disposition":"handled"}'
"#,
    );
    runtime.send(Command::Prompt("stop".into())).unwrap();
    let mut old = None;
    turn(&updates, &mut session, |update| {
        if let Update::Event(Event::RequestOpened { request, .. }) = update {
            old = Some(request.clone());
            runtime.send(Command::Interrupt).unwrap();
        }
    });
    assert_eq!(
        session.turns()[0].state,
        TurnState::Finished(Outcome::Interrupted)
    );
    runtime
        .send(Command::Answer {
            request: old.unwrap(),
            decision: Decision::Allow { input: json!({}) },
        })
        .unwrap();
    runtime.send(Command::Prompt("next".into())).unwrap();
    turn(&updates, &mut session, |_| {});
    let sent = received(dir.path());
    assert_eq!(sent[2]["type"], "abort");
    assert_eq!(
        sent[3],
        json!({"type":"extension_ui_response","id":"first","cancelled":true})
    );
    assert_eq!(
        sent[4],
        json!({"type":"extension_ui_response","id":"late","cancelled":true})
    );
    assert_eq!(sent[5]["message"], "next");
}

#[test]
fn pi_refuses_an_unverified_session_or_unsupervised_launch_before_sharing_the_prompt() {
    use globe_core::runtime::Permissions;
    let wrong_session = Some(SessionId::new("00000000-0000-4000-8000-000000000003"));
    let unsafe_session = Some(SessionId::new("../../elsewhere.jsonl"));
    let missing_hook = r#"
recv
reply get_state '{"sessionId":"00000000-0000-4000-8000-000000000002","model":{"provider":"test","id":"chat"}}'
recv
"#;
    let bypass = Settings {
        permissions: Permissions::Bypass,
        ..Settings::default()
    };
    for (resume, settings, script, should_start, problem) in [
        (
            None,
            Settings::default(),
            missing_hook,
            true,
            "approval hook",
        ),
        (
            wrong_session,
            Settings::default(),
            "ready\nrecv\n",
            true,
            "different session",
        ),
        (
            unsafe_session,
            Settings::default(),
            "ready\nrecv\n",
            false,
            "Invalid saved Pi session",
        ),
        (None, bypass, "ready\nrecv\n", false, "permissions"),
    ] {
        let dir = tempdir().unwrap();
        let expect_resume_failure = resume.is_some();
        let (runtime, updates) = run(dir.path(), &Session::new(), resume, settings, script);
        let _ = runtime.send(Command::Prompt("private message".into()));
        let mut resume_failed = false;
        let mut error = String::new();
        loop {
            match next(&updates) {
                Update::Error(message) => error.push_str(&message),
                Update::Event(Event::ResumeFailed) => resume_failed = true,
                Update::Event(Event::Sent(_)) => panic!("sent before setup"),
                Update::Event(Event::ProcessExited { .. }) => break,
                _ => {}
            }
        }
        assert!(error.contains(problem), "{problem} expected, got {error}");
        assert_eq!(dir.path().join("args").exists(), should_start);
        if should_start {
            let sent = received(dir.path());
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0]["type"], "get_state");
        }
        assert_eq!(resume_failed, expect_resume_failure, "{error}");
    }
}

#[test]
fn pi_reports_auth_and_quota_failures_without_disclosing_provider_errors() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = run(
        dir.path(),
        &session,
        None,
        Settings::default(),
        r#"
ready
recv
printf '{"id":"%s","type":"response","command":"prompt","success":false,"error":"No API key found: DO_NOT_LEAK"}\n' "$id"
recv
reply prompt '{"disposition":"started"}'
echo '{"type":"agent_start"}'
echo '{"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":"429 rate limit DO_NOT_LEAK"}}'
echo '{"type":"agent_end","willRetry":false}'
echo '{"type":"agent_settled","aborted":false}'
"#,
    );
    for expected in ["/login", "rate limit"] {
        runtime.send(Command::Prompt("go".into())).unwrap();
        turn(&updates, &mut session, |_| {});
        let TurnState::Finished(Outcome::Failed { errors }) =
            &session.turns().last().unwrap().state
        else {
            panic!("expected Pi to fail")
        };
        assert!(!errors.join(" ").contains("DO_NOT_LEAK"));
        assert!(errors.join(" ").contains(expected), "{errors:?}");
    }
}

#[test]
fn pi_retries_until_settled_and_keeps_the_end_of_an_incomplete_stream() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = run(
        dir.path(),
        &session,
        None,
        Settings::default(),
        r#"
start
cat <<'JSON'
{"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":"429 rate limit"}}
{"type":"agent_end","willRetry":true}
{"type":"auto_retry_start","attempt":1,"maxAttempts":3,"errorMessage":"DO_NOT_LEAK"}
{"type":"agent_start"}
{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"par"}}
{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"partial"}]}}
{"type":"agent_end","willRetry":false}
{"type":"auto_retry_end","success":true}
{"type":"agent_settled"}
JSON
"#,
    );
    runtime.send(Command::Prompt("go".into())).unwrap();
    let mut attempt = None;
    turn(&updates, &mut session, |update| {
        if let Update::Event(Event::Retrying(retry)) = update {
            assert!(!retry.reason.contains("DO_NOT_LEAK"));
            attempt = retry.attempt;
        }
    });
    assert_eq!(attempt, Some((1, 3)));
    let result = &session.turns()[0];
    assert_eq!(result.state, TurnState::Finished(Outcome::Completed));
    assert_eq!(result.items[0].content, ItemContent::Text("partial".into()));
}

#[test]
fn a_late_dialog_or_settlement_cannot_take_over_the_next_prompt() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = run(
        dir.path(),
        &session,
        None,
        Settings::default(),
        r#"
start
echo '{"type":"agent_settled"}'
recv
prompt_id="$id"
echo '{"type":"extension_ui_request","id":"stale","method":"confirm","title":"Confirm stale action?"}'
recv
echo '{"type":"agent_settled"}'
id="$prompt_id"
reply prompt '{"disposition":"started"}'
echo '{"type":"agent_start"}'
echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"new reply"}]}}'
echo '{"type":"agent_settled"}'
"#,
    );
    for message in ["first", "second"] {
        runtime.send(Command::Prompt(message.into())).unwrap();
        turn(&updates, &mut session, |update| {
            assert!(!matches!(
                update,
                Update::Event(Event::RequestOpened { .. })
            ));
        });
    }
    assert_eq!(
        received(dir.path())[3],
        json!({"type":"extension_ui_response","id":"stale","cancelled":true})
    );
    assert_eq!(
        session.turns()[1].items[0].content,
        ItemContent::Text("new reply".into())
    );
}

#[test]
fn pi_steers_only_the_active_run_and_acknowledges_the_original_order_once() {
    use globe_core::runtime::{Order, Preamble};
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = run(
        dir.path(),
        &session,
        None,
        Settings::default(),
        r#"
start
recv
echo '{"type":"response","command":"steer","id":"unknown","success":true,"data":{"disposition":"queued"}}'
printf '{"id":"%s","type":"response","command":"steer","success":false,"error":"DO_NOT_LEAK"}\n' "$id"
recv
printf '%s\n' '{"type":"queue_update","steering":["brief\n\nchange course"],"followUp":[]}'
reply steer '{"disposition":"queued"}'
echo '{"type":"queue_update","steering":[],"followUp":[]}'
printf '%s\n' '{"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"brief\n\nchange course"}]}}'
echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"changed"}]}}'
echo '{"type":"agent_settled","aborted":false}'
"#,
    );
    runtime.send(Command::Prompt("begin".into())).unwrap();
    let mut active = None;
    let mut rejected = 0;
    let mut accepted = 0;
    turn(&updates, &mut session, |update| match update {
        Update::SteerReady(id) => {
            assert!(active.replace(id.clone()).is_none());
            runtime
                .send(Command::Steer {
                    turn: "stale".into(),
                    text: "wrong run".into(),
                })
                .unwrap();
        }
        Update::SteerRejected {
            turn,
            reason,
            uncertain,
        } => {
            assert!(!uncertain, "stale turns and explicit refusals are definite");
            assert!(!reason.contains("DO_NOT_LEAK"));
            let id = active.as_ref().unwrap().clone();
            if rejected == 0 {
                assert_eq!(turn, "stale");
                runtime
                    .send(Command::Steer {
                        turn: id,
                        text: "unsupported".into(),
                    })
                    .unwrap();
            } else {
                assert_eq!(turn, &id);
                let mut order = Order::from(Command::Steer {
                    turn: id,
                    text: "change course".into(),
                });
                order.preamble = Some(Preamble::Brief("brief".into()));
                runtime.send(order).unwrap();
            }
            rejected += 1;
        }
        Update::Event(Event::Sent(Command::Steer { turn, text })) => {
            assert_eq!(Some(turn), active.as_ref());
            assert_eq!(text, "change course");
            accepted += 1;
        }
        _ => {}
    });
    assert_eq!((accepted, rejected), (1, 2));
    assert_eq!(session.turns().len(), 1);
    assert_eq!(session.turns()[0].followups.len(), 1);
    assert_eq!(session.turns()[0].followups[0].text, "change course");
    assert_eq!(
        session.turns()[0].state,
        TurnState::Finished(Outcome::Completed)
    );
    let sent = received(dir.path());
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[2]["type"], "steer");
    assert_eq!(sent[2]["message"], "unsupported");
    assert_eq!(sent[3]["type"], "steer");
    assert_eq!(sent[3]["message"], "brief\n\nchange course");
}

#[test]
fn stopping_clears_pi_steers_before_abort_and_cannot_replay_them_in_the_next_prompt() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = run(
        dir.path(),
        &session,
        None,
        Settings::default(),
        r#"
start
recv
reply steer '{"disposition":"queued"}'
recv
case "$msg" in *'"type":"clear_queue"'*) ;; *) exit 11 ;; esac
reply clear_queue '{"steering":["change course"],"followUp":[]}'
recv
case "$msg" in *'"type":"abort"'*) ;; *) exit 12 ;; esac
echo '{"type":"agent_settled","aborted":true}'
recv
reply prompt '{"disposition":"handled"}'
"#,
    );
    runtime.send(Command::Prompt("begin".into())).unwrap();
    turn(&updates, &mut session, |update| match update {
        Update::SteerReady(turn) => runtime
            .send(Command::Steer {
                turn: turn.clone(),
                text: "change course".into(),
            })
            .unwrap(),
        Update::Event(Event::Sent(Command::Steer { .. })) => {
            runtime.send(Command::Interrupt).unwrap()
        }
        Update::SteerRejected { reason, .. } => panic!("{reason}"),
        _ => {}
    });
    assert_eq!(
        session.turns()[0].state,
        TurnState::Finished(Outcome::Interrupted)
    );
    runtime.send(Command::Prompt("next".into())).unwrap();
    turn(&updates, &mut session, |_| {});
    let sent = received(dir.path());
    assert_eq!(sent[5]["type"], "prompt");
    assert_eq!(sent[5]["message"], "next");
}

#[test]
fn a_turn_that_ends_before_the_steer_receipt_does_not_commit_or_reuse_that_queue() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = run(
        dir.path(),
        &session,
        None,
        Settings::default(),
        r#"
start
recv
printf '{"type":"agent_settled","aborted":false}\n{"id":"%s","type":"response","command":"steer","success":true,"data":{"disposition":"queued"}}\n' "$id"
if IFS= read -r extra; then printf '%s\n' "$extra" >> received; fi
"#,
    );
    runtime.send(Command::Prompt("first".into())).unwrap();
    let mut rejected = false;
    turn(&updates, &mut session, |update| match update {
        Update::SteerReady(turn) => runtime
            .send(Command::Steer {
                turn: turn.clone(),
                text: "too late".into(),
            })
            .unwrap(),
        Update::Event(Event::Sent(Command::Steer { .. })) => panic!("steer landed after the turn"),
        Update::SteerRejected { uncertain, .. } => {
            assert!(
                *uncertain,
                "a missing receipt must prevent automatic resend"
            );
            rejected = true;
        }
        _ => {}
    });
    assert!(rejected);
    assert!(session.turns()[0].followups.is_empty());
    assert!(matches!(
        next(&updates),
        Update::Event(Event::ProcessExited { code: Some(0) })
    ));
    assert_eq!(received(dir.path()).len(), 3);
}

#[test]
fn uncertain_steer_delivery_cannot_authorize_a_resend() {
    let stopped_before_receipt = r#"
steer_id="$id"
echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"running"}}'
recv
case "$msg" in *'"type":"clear_queue"'*) ;; *) exit 13 ;; esac
recv
case "$msg" in *'"type":"abort"'*) ;; *) exit 14 ;; esac
id="$steer_id"
reply steer '{"disposition":"queued"}'
"#;
    for reply in [
        "reply steer '{}'",
        "reply prompt '{}'",
        "exit 0",
        stopped_before_receipt,
    ] {
        let dir = tempdir().unwrap();
        let (runtime, updates) = run(
            dir.path(),
            &Session::new(),
            None,
            Settings::default(),
            &format!("start\nrecv\n{reply}\nrecv\n"),
        );
        runtime.send(Command::Prompt("first".into())).unwrap();
        loop {
            match next(&updates) {
                Update::SteerReady(turn) => runtime
                    .send(Command::Steer {
                        turn,
                        text: "once".into(),
                    })
                    .unwrap(),
                Update::SteerRejected { uncertain, .. } => {
                    assert!(uncertain, "{reply}");
                    break;
                }
                Update::Event(Event::BlockDelta { .. }) => {
                    runtime.send(Command::Interrupt).unwrap()
                }
                Update::Event(Event::Sent(Command::Steer { .. }) | Event::ProcessExited { .. })
                | Update::Error(_) => panic!("Pi did not flag the missing receipt for {reply}"),
                _ => {}
            }
        }
    }
}
