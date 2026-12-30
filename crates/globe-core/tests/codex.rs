//! Script a local app-server. Record the actual requests and replay v2 responses
//! without signing in, contacting a provider or running any tool.

// Fixtures write plain files. See `clippy.toml`.
#![allow(clippy::disallowed_methods)]

#[path = "codex/goals.rs"]
mod goals;
#[path = "codex/steer.rs"]
mod steer;

use std::fs;
use std::path::Path;
use std::time::Duration;

use async_channel::Receiver;
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::claude;
use globe_core::git::{Checked, Workspace};
use globe_core::runtime::{Order, Permissions, Runtime, Settings, Update, start_codex};
use globe_core::session::{
    Ask, BlockState, Command, Decision, Diagnostics, Event, Grant, ItemContent, Outcome, Picture,
    Session, ToolInput, TurnState,
};
use serde_json::{Value, json};
use tempfile::tempdir;

#[test]
#[ignore = "uses the signed-in Codex account and sends a prompt"]
fn real_codex_answers_in_a_temporary_project() {
    let dir = tempdir().expect("temporary project");
    let program = std::env::var_os("CODEX_TEST_BIN")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .map(|home| home.join(".local/bin/codex"))
        })
        .expect("set CODEX_TEST_BIN or HOME");
    let session = Session::new();
    let (runtime, updates) = start_codex(
        program,
        checked(dir.path()),
        &session,
        None,
        None,
        Settings::default(),
        Box::new(|_| Ok(())),
    );
    runtime
        .send(Command::Prompt(
            "Reply with exactly: Linux verification successful".into(),
        ))
        .expect("queue prompt");
    let mut text = String::new();
    loop {
        let update = block_on(updates.recv().or(async {
            Timer::after(Duration::from_secs(120)).await;
            panic!("Codex did not finish within 120 seconds")
        }))
        .expect("runtime stopped");
        match update {
            Update::Error(error) => panic!("{error}"),
            Update::Event(Event::BlockDelta { text: delta, .. }) => text.push_str(&delta),
            Update::Event(Event::TurnFinished {
                outcome: Outcome::Completed,
            }) => break,
            Update::Event(Event::TurnFinished { outcome }) => panic!("Codex turn: {outcome:?}"),
            Update::Event(Event::ProcessExited { code }) => panic!("Codex exited: {code:?}"),
            _ => {}
        }
    }
    assert!(
        text.contains("Linux verification successful"),
        "unexpected response: {text:?}"
    );
}

fn checked(project: &Path) -> Checked {
    Workspace::Project(project.into())
        .check()
        .expect("check project")
}

fn start(dir: &Path, session: &Session, model: &str, body: &str) -> (Runtime, Receiver<Update>) {
    let settings = Settings {
        model: Some(model.into()),
        ..Settings::default()
    };
    start_with_settings(dir, session, settings, body, Permissions::Manual)
}

/// The sandbox a thread asks for, the one Codex reports, when it asks and who answers.
fn rules(permissions: Permissions) -> (&'static str, &'static str, Value, &'static str) {
    match permissions {
        Permissions::Plan | Permissions::Manual => {
            ("read-only", "readOnly", json!("untrusted"), "user")
        }
        Permissions::Edits => ("read-only", "workspaceWrite", json!("on-request"), "user"),
        Permissions::Auto => (
            "read-only",
            "workspaceWrite",
            json!("on-request"),
            "auto_review",
        ),
        Permissions::Bypass => (
            "danger-full-access",
            "dangerFullAccess",
            json!({"granular":{"mcp_elicitations":true,"request_permissions":false,"rules":false,"sandbox_approval":false,"skill_approval":false}}),
            "user",
        ),
    }
}

/// `applied` is what the server says it runs, whatever it was asked for.
fn start_with_settings(
    dir: &Path,
    session: &Session,
    settings: Settings,
    body: &str,
    applied: Permissions,
) -> (Runtime, Receiver<Update>) {
    let (load, _, approval, reviewer) = rules(applied);
    let sandbox = if load == "read-only" {
        "readOnly"
    } else {
        "dangerFullAccess"
    };
    let program = dir.join("mock codex");
    let board = settings
        .bridge
        .as_ref()
        .is_some_and(|bridge| bridge.env.iter().any(|(key, _)| key == "GLOBE_BOARD"));
    let provider = if board { "openai" } else { "local" };
    let config = json!({
        "thread":{"id":"thread"}, "model":settings.model,"modelProvider":provider, "cwd":dir,
        "sandbox":{"type":sandbox},"approvalPolicy":approval,"approvalsReviewer":reviewer
    });
    let script = r#"#!/bin/sh
set -eu
[ "$*" = 'app-server --listen stdio://' ]
: > received
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> received; }
recv
echo '{"id":0,"result":{"userAgent":"codex"}}'
recv
recv
case "$msg" in
    *config/read*)
        echo '{"id":1,"result":{"config":{"mcp_servers":{"ambient":{"command":"do-not-forward"}},"plugins":{"some@place":{"enabled":true}}}}}'
        recv
        echo '{"id":2,"result":CONFIG}'
        recv
        echo '{"id":3,"result":{"turn":{"id":"t","status":"inProgress"}}}' ;;
    *)
        echo '{"id":1,"result":CONFIG}'
        recv
        echo '{"id":2,"result":{"turn":{"id":"t","status":"inProgress"}}}' ;;
esac
echo '{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"t","status":"inProgress"}}}'
"#.replace("CONFIG",&config.to_string());
    globe_testing::script(&program, &(script + body));
    let (runtime, updates) = start_codex(
        program,
        checked(dir),
        session,
        session.info().map(|i| i.id.clone()),
        (!board).then(|| "local".into()),
        settings,
        Box::new(|_| Ok(())),
    );
    runtime
        .send(Command::Prompt("prompt\nwith newline".into()))
        .expect("send prompt");
    (runtime, updates)
}

fn received(dir: &Path) -> Vec<Value> {
    fs::read_to_string(dir.join("received"))
        .expect("read requests")
        .lines()
        .map(|line| serde_json::from_str(line).expect("JSON line"))
        .collect()
}

fn drain(updates: &Receiver<Update>, session: &mut Session, mut on_event: impl FnMut(&Event)) {
    loop {
        let update = block_on(updates.recv().or(async {
            Timer::after(Duration::from_secs(30)).await;
            panic!("no Codex update")
        }))
        .expect("runtime closed early");
        let event = match update {
            Update::Error(error) => panic!("{error}"),
            Update::Event(event) => event,
            Update::SteerReady(_)
            | Update::Spent(_)
            | Update::Limits(_)
            | Update::Reached(_)
            | Update::Suggestion(_) => continue,
            Update::SteerRejected { reason, .. } => panic!("{reason}"),
        };
        let exited = matches!(event, Event::ProcessExited { code: Some(0) });
        on_event(&event);
        session.apply(event);
        if exited {
            break;
        }
    }
    assert_eq!(session.diagnostics(), Diagnostics::default());
}

#[test]
fn stream_and_resume_the_same_thread_with_a_new_model_and_effort() {
    let dir = tempdir().expect("worktree");
    fs::write(dir.path().join("AGENTS.md"), "Use tabs").expect("instructions");
    let mut session = Session::new();
    for (i, (model, effort)) in [("first", None), ("second", Some("high"))]
        .into_iter()
        .enumerate()
    {
        let (_runtime, updates) = start_with_settings(
            dir.path(),
            &session,
            Settings {
                model: Some(model.into()),
                effort: effort.map(str::to_owned),
                instructions: true,
                ..Settings::default()
            },
            r#"
cat <<'JSON'
{"method":"item/started","params":{"threadId":"thread","turnId":"t","item":{"type":"agentMessage","id":"a","text":""}}}
{"method":"item/agentMessage/delta","params":{"threadId":"other","turnId":"t","itemId":"a","delta":"another thread"}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"earlier","itemId":"a","delta":"another turn"}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"t","itemId":"a","delta":"Hi"}}
{"method":"item/completed","params":{"threadId":"thread","turnId":"t","item":{"type":"agentMessage","id":"a","text":"Hi"}}}
{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}
JSON
"#,
            Permissions::Manual,
        );
        let mut streamed = String::new();
        drain(&updates, &mut session, |event| {
            if let Event::BlockDelta { text, .. } = event {
                streamed.push_str(text);
            }
        });
        assert_eq!(streamed, "Hi");
        let lines = received(dir.path());
        assert_eq!(lines[0]["method"], "initialize");
        assert_eq!(lines[1]["method"], "initialized");
        assert_eq!(
            lines[2]["method"],
            if i == 0 {
                "thread/start"
            } else {
                "thread/resume"
            }
        );
        assert_eq!(lines[2]["params"]["modelProvider"], "local");
        assert_eq!(lines[2]["params"]["sandbox"], "read-only");
        // Codex reads settings, with commands in them, from the folder and from
        // each one above it, unless the user is said not to trust it.
        let real = dir.path().canonicalize().expect("real folder");
        for folder in dir.path().ancestors().chain(real.ancestors()) {
            let folder = folder.to_str().expect("folder");
            assert_eq!(
                lines[2]["params"]["config"]["projects"][folder],
                json!({"trust_level":"untrusted"})
            );
        }
        let told = lines[2]["params"]["developerInstructions"].as_str();
        // It keeps them with the thread.
        assert_eq!(told.is_some_and(|told| told.contains("Use tabs")), i == 0);
        if i == 1 {
            assert_eq!(lines[2]["params"]["threadId"], "thread");
        }
        assert_eq!(lines[3]["method"], "turn/start");
        assert!(lines[2]["params"].get("effort").is_none());
        assert_eq!(
            lines[3]["params"].get("effort"),
            effort.map(Value::from).as_ref()
        );
        assert_eq!(lines[3]["params"]["threadId"], "thread");
        assert_eq!(lines[3]["params"]["collaborationMode"]["mode"], "default");
        assert_eq!(
            lines[3]["params"]["collaborationMode"]["settings"]["model"],
            model
        );
        assert_eq!(
            lines[3]["params"]["collaborationMode"]["settings"].get("reasoning_effort"),
            effort.map(Value::from).as_ref()
        );
        assert_eq!(
            lines[3]["params"]["input"][0]["text"],
            "prompt\nwith newline"
        );
        assert_eq!(lines[3]["params"]["sandboxPolicy"]["type"], "readOnly");
        for line in &lines[2..] {
            assert_eq!(line["params"]["model"], model);
            assert_eq!(line["params"]["approvalPolicy"], "untrusted");
            assert_eq!(line["params"]["approvalsReviewer"], "user");
            assert_eq!(line["params"]["cwd"], json!(dir.path()));
        }
        assert_eq!(session.info().expect("thread").model, model);
        let turn = &session.turns()[i];
        assert_eq!(turn.state, TurnState::Finished(Outcome::Completed));
        assert_eq!(turn.items.len(), 1);
        assert_eq!(turn.items[0].content, ItemContent::Text("Hi".into()));
        assert_eq!(turn.items[0].state, BlockState::Completed);
    }
}

#[test]
fn allowing_for_the_session_is_sent_only_where_codex_offers_it() {
    let dir = tempdir().expect("worktree");
    let mut session = Session::new();
    let (runtime, updates) = start(
        dir.path(),
        &session,
        "test",
        r#"
cat <<'JSON'
{"method":"item/commandExecution/requestApproval","id":1,"params":{"threadId":"thread","turnId":"t","itemId":"offered","command":"make","cwd":"/work","availableDecisions":["accept","acceptForSession","cancel"]}}
JSON
recv
cat <<'JSON'
{"method":"item/commandExecution/requestApproval","id":2,"params":{"threadId":"thread","turnId":"t","itemId":"usual","command":"make","cwd":"/work","proposedExecpolicyAmendment":["make"],"availableDecisions":["accept",{"acceptWithExecpolicyAmendment":{"execpolicy_amendment":["make"]}},"cancel"]}}
JSON
recv
cat <<'JSON'
{"method":"item/commandExecution/requestApproval","id":3,"params":{"threadId":"thread","turnId":"t","itemId":"host","command":"curl example.com","cwd":"/work","networkApprovalContext":{"host":"example.com","protocol":"https"},"availableDecisions":["accept","acceptForSession","cancel"]}}
JSON
recv
cat <<'JSON'
{"method":"item/started","params":{"threadId":"thread","turnId":"t","item":{"type":"fileChange","id":"file","changes":[{"path":"old","diff":"+a","kind":{"type":"update","move_path":"new"}}]}}}
{"method":"item/fileChange/requestApproval","id":4,"params":{"threadId":"thread","turnId":"t","itemId":"file"}}
JSON
recv
echo '{"id":5,"method":"item/permissions/requestApproval","params":{"threadId":"thread","turnId":"t","itemId":"p","permissions":{"network":{"enabled":true}}}}'
recv
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'
"#,
    );
    let mut offered = Vec::new();
    drain(&updates, &mut session, |event| {
        if let Event::RequestOpened {
            request,
            ask: Ask::Permission { input, grants, .. },
            ..
        } = event
        {
            offered.push(grants.clone());
            // Ask for the session every time, offered or not.
            let decision = Decision::AllowForSession {
                input: input.clone(),
                grants: grants.clone(),
            };
            let request = request.clone();
            runtime
                .send(Command::Answer { request, decision })
                .expect("answer");
        }
    });
    let command = Grant::Command {
        command: "make".into(),
        folder: "/work".into(),
    };
    let host = Grant::Host {
        host: "example.com".into(),
        protocol: "https".into(),
    };
    let files = Grant::Files(vec!["old".into(), "new".into()]);
    assert_eq!(
        offered,
        [vec![command], vec![], vec![host], vec![files], vec![]]
    );
    let lines = received(dir.path());
    let decisions: Vec<_> = lines[4..8]
        .iter()
        .map(|line| line["result"]["decision"].as_str())
        .collect();
    assert_eq!(
        decisions,
        [
            Some("acceptForSession"),
            Some("accept"),
            Some("acceptForSession"),
            Some("acceptForSession"),
        ]
    );
    assert_eq!(lines[8]["result"]["scope"], "turn");
}

#[test]
fn mixed_questions_return_choices_and_text_under_their_codex_ids() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = start(
        dir.path(),
        &session,
        "test",
        r#"
echo '{"id":9,"method":"item/tool/requestUserInput","params":{"threadId":"thread","turnId":"t","isBlocking":true,"itemId":"q","questions":[{"id":"q1","header":"Color","question":"Color?","isOther":false,"options":[{"label":"Blue","description":"Pick blue"}]},{"id":"q2","header":"Notes","question":"Anything else?","isOther":true,"isSecret":false,"options":null}]}}'
recv
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'
"#,
    );
    let notes = "Two lines,\nwith a comma";
    drain(&updates, &mut session, |event| {
        if let Event::RequestOpened {
            request,
            ask: Ask::Question { questions, input },
            ..
        } = event
        {
            assert_eq!(questions[0].options[0].label, "Blue");
            assert!(!questions[0].allow_custom_answer);
            assert!(questions[1].options.is_empty());
            assert!(questions[1].allow_custom_answer);
            let decision =
                claude::answer_questions(input, &[("Anything else?", notes), ("Color?", "Blue")]);
            runtime
                .send(Command::Answer {
                    request: request.clone(),
                    decision,
                })
                .unwrap();
        }
    });
    assert_eq!(
        received(dir.path())[4],
        json!({"id":9,"result":{"answers":{"q1":{"answers":["Blue"]},"q2":{"answers":[notes]}}}})
    );
    assert!(session.requests().is_empty());
}

#[test]
fn approval_is_one_time_by_request_and_denial_is_honored() {
    let dir = tempdir().expect("worktree");
    let mut session = Session::new();
    let (runtime, updates) = start(
        dir.path(),
        &session,
        "test",
        r#"
cat <<'JSON'
{"method":"item/started","params":{"threadId":"thread","turnId":"t","item":{"type":"commandExecution","id":"cmd","command":"pwd","cwd":"/tmp"}}}
{"id":7,"method":"item/commandExecution/requestApproval","params":{"threadId":"thread","turnId":"t","itemId":"cmd"}}
JSON
recv
cat <<'JSON'
{"method":"serverRequest/resolved","params":{"threadId":"thread","requestId":7}}
{"method":"item/completed","params":{"threadId":"thread","turnId":"t","item":{"type":"commandExecution","id":"cmd","command":"pwd","cwd":"/tmp","status":"completed","aggregatedOutput":"/tmp"}}}
{"method":"item/started","params":{"threadId":"thread","turnId":"t","item":{"type":"fileChange","id":"file","changes":[{"path":"x","diff":"+foo"}]}}}
{"id":"7","method":"item/fileChange/requestApproval","params":{"threadId":"thread","turnId":"t","itemId":"file"}}
JSON
recv
echo '{"id":9,"method":"item/tool/requestUserInput","params":{"threadId":"thread","turnId":"t","itemId":"q","questions":[{"id":"q1","question":"Color?","options":[{"label":"Blue"}]}]}}'
recv
echo '{"id":10,"method":"item/permissions/requestApproval","params":{"threadId":"thread","turnId":"t","itemId":"p","permissions":{"network":{"enabled":true}}}}'
recv
echo '{"id":11,"method":"item/tool/requestUserInput","params":{"threadId":"thread","turnId":"t","itemId":"s","questions":[{"question":"Password?","isSecret":true,"id":"q2"}]}}'
recv
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'
"#,
    );
    drain(&updates, &mut session, |event| {
        if let Event::RequestOpened { request, call, ask } = event {
            let decision = match (call.as_str(), ask) {
                ("cmd", Ask::Permission { input, .. }) => {
                    assert_eq!(input["command"], "pwd");
                    Decision::Allow {
                        input: input.clone(),
                    }
                }
                ("file", Ask::Permission { input, .. }) => {
                    assert_eq!(input["changes"][0]["path"], "x");
                    Decision::Deny {
                        message: "no".into(),
                    }
                }
                ("q", Ask::Question { input, .. }) => {
                    claude::answer_questions(input, &[("Color?", "Blue")])
                }
                ("p", Ask::Permission { input, .. }) => Decision::Allow {
                    input: input.clone(),
                },
                _ => panic!("unexpected request"),
            };
            let command = Command::Answer {
                request: request.clone(),
                decision,
            };
            runtime.send(command.clone()).expect("answer");
            // After the last answer the CLI ends, so this one can find it gone. What
            // counts is that it hears each answer once.
            let _ = runtime.send(command);
        }
    });
    let lines = received(dir.path());
    assert_eq!(lines[4], json!({"id":7,"result":{"decision":"accept"}}));
    assert_eq!(lines[5], json!({"id":"7","result":{"decision":"decline"}}));
    assert_eq!(
        lines[6],
        json!({"id":9,"result":{"answers":{"q1":{"answers":["Blue"]}}}})
    );
    assert_eq!(
        lines[7],
        json!({"id":10,"result":{"permissions":{"network":{"enabled":true}},"scope":"turn"}})
    );
    assert_eq!(lines[8], json!({"id":11,"result":{"answers":{}}}));
    let ItemContent::ToolCall(tool) = &session.turns()[0].items[0].content else {
        panic!("missing shell command")
    };
    assert!(matches!(&tool.input,ToolInput::Complete(input) if input["command"]=="pwd"));
    assert_eq!(tool.result.as_ref().expect("output").output, "/tmp");
    assert!(tool.files().is_empty());
    let ItemContent::ToolCall(edit) = &session.turns()[0].items[1].content else {
        panic!("missing file change")
    };
    assert_eq!(edit.files(), ["x"]);
    assert!(session.requests().is_empty());
}

#[test]
fn withdrawn_request_stop_then_failed_turn() {
    let dir = tempdir().expect("worktree");
    let mut session = Session::new();
    let (runtime, updates) = start(
        dir.path(),
        &session,
        "test",
        r#"
cat <<'JSON'
(node:7) Warning: old
{"method":"error","params":{"threadId":"thread","turnId":"t","willRetry":true,"error":{"message":"busy","codexErrorInfo":"serverOverloaded"}}}
{"id":5,"method":"item/commandExecution/requestApproval","params":{"threadId":"thread","turnId":"t","itemId":"cmd","command":"pwd"}}
{"method":"serverRequest/resolved","params":{"threadId":"thread","requestId":5}}
{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"t","itemId":"a","delta":"partial"}}
JSON
recv
echo '{"id":3,"result":{}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"interrupted"}}}'
recv
echo '{"id":4,"result":{"turn":{"id":"next"}}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"next","status":"failed","error":{"message":"local failure"}}}}'
"#,
    );
    let mut retries = Vec::new();
    drain(&updates, &mut session, |event| match event {
        Event::Retrying(retry) => retries.push(retry.reason.clone()),
        Event::RequestWithdrawn { request } => runtime
            .send(Command::Answer {
                request: request.clone(),
                decision: Decision::Allow { input: json!({}) },
            })
            .expect("stale answer"),
        Event::BlockDelta { .. } => runtime.send(Command::Interrupt).expect("stop"),
        Event::TurnFinished {
            outcome: Outcome::Interrupted,
        } => runtime
            .send(Command::Prompt("next".into()))
            .expect("continue"),
        _ => {}
    });
    assert_eq!(retries, ["Codex is overloaded."]);
    let lines = received(dir.path());
    assert_eq!(lines[4]["method"], "turn/interrupt");
    assert_eq!(
        lines[4]["params"],
        json!({"threadId":"thread","turnId":"t"})
    );
    assert_eq!(lines[5]["method"], "turn/start");
    assert_eq!(session.turns()[0].items[0].state, BlockState::Aborted);
    assert_eq!(
        session.turns()[1].state,
        TurnState::Finished(Outcome::Failed {
            errors: vec!["local failure".into()]
        })
    );
}

#[test]
fn portable_history_uses_native_roles_and_only_falls_back_on_unknown_method() {
    use globe_core::runtime::{HistoricalMessage, Preamble};
    for response in [
        json!({"id":2,"result":{}}),
        json!({"id":2,"error":{"code":-32601}}),
        json!({"id":2,"error":{"code":-32602}}),
    ] {
        let dir = tempdir().expect("worktree");
        let program = dir.path().join("mock");
        let config = json!({"thread":{"id":"thread"},"model":"m","cwd":dir.path(),"sandbox":{"type":"readOnly"},"approvalPolicy":"untrusted","approvalsReviewer":"user"});
        let script = r#"#!/bin/sh
set -eu
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> received; }
recv
echo '{"id":0,"result":{"userAgent":"codex"}}'
recv
recv
echo '{"id":1,"result":CONFIG}'
recv
echo 'RESPONSE'
recv
echo '{"id":3,"result":{"turn":{"id":"t","status":"inProgress"}}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'
"#.replace("CONFIG", &config.to_string()).replace("RESPONSE",&response.to_string());
        globe_testing::script(&program, &script);
        let (runtime, updates) = start_codex(
            program,
            checked(dir.path()),
            &Session::new(),
            None,
            None,
            Settings::default(),
            Box::new(|_| Ok(())),
        );
        let mut order = Order::from(Command::Prompt("Continue".into()));
        order.preamble = Some(Preamble::History(vec![
            HistoricalMessage::User("First request\n".into()),
            HistoricalMessage::Assistant("Earlier work".into()),
        ]));
        runtime.send(order).expect("queue prompt");
        let mut sent = Vec::new();
        let mut error = None;
        while let Ok(update) = updates.recv_blocking() {
            match update {
                Update::Error(why) => error = Some(why),
                Update::Event(Event::Sent(Command::Prompt(prompt))) => sent.push(prompt),
                Update::Event(Event::ProcessExited { .. }) => break,
                _ => {}
            }
        }
        let wire = received(dir.path());
        assert_eq!(wire[3]["method"], "thread/inject_items");
        assert_eq!(
            wire[3]["params"]["items"],
            json!([
                {"type":"message","role":"user","content":[{"type":"input_text","text":"First request\n"}]},
                {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Earlier work"}]}
            ])
        );
        if response["error"]["code"] == -32602 {
            assert!(sent.is_empty() && error.is_some());
            assert_eq!(wire.len(), 4);
            continue;
        }
        assert_eq!(sent, ["Continue"]);
        assert_eq!(wire[4]["method"], "turn/start");
        let text = if response["error"]["code"] == -32601 {
            "First request\nEarlier work\n\nContinue"
        } else {
            "Continue"
        };
        assert_eq!(
            wire[4]["params"]["input"],
            json!([{"type":"text","text":text}])
        );
    }
}

#[test]
fn pictures_go_to_codex_as_files_before_the_words() {
    let dir = tempdir().expect("worktree");
    fs::write(dir.path().join("a.png"), "a").expect("picture");
    let document = Picture::document(
        "214804ad-d344-4f39-904d-4691ba0f6905",
        "report.pdf".into(),
        4,
    )
    .unwrap();
    let path = document.path(dir.path()).unwrap();
    fs::create_dir(path.parent().unwrap()).unwrap();
    let copy = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    fs::write(copy.path(), b"%PDF").unwrap();
    copy.persist(&path).unwrap();
    let mut session = Session::new();
    let (runtime, updates) = start(
        dir.path(),
        &session,
        "test",
        r#"
done='{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'
echo "$done"
recv
echo '{"id":3,"result":{"turn":{"id":"t","status":"inProgress"}}}'
echo "$done"
"#,
    );
    let picture = Picture {
        document: None,
        file: "a.png".into(),
        width: 1,
        height: 1,
    };
    let mut order = Some(Order {
        suggestions: None,
        command: Command::Prompt("Look".into()),
        preamble: None,
        pictures: vec![picture.clone(), document.clone()],
        folder: dir.path().into(),
    });
    drain(&updates, &mut session, |event| {
        if matches!(event, Event::TurnFinished { .. })
            && let Some(order) = order.take()
        {
            runtime.send(order).expect("queue prompt");
        }
    });
    assert_eq!(
        received(dir.path())[4]["params"]["input"],
        json!([
            {"type":"localImage","path":dir.path().join("a.png")},
            {"type":"text","text":format!("Look\n\nAttached file \"report.pdf\": {}", serde_json::to_string(&path).unwrap())},
        ])
    );
    assert_eq!(session.turns()[1].prompt.as_deref(), Some("Look"));
    assert_eq!(session.turns()[1].pictures, [picture, document]);
}

#[test]
fn planning_preserves_the_chosen_permission_mode_and_clears_on_resume() {
    use globe_core::runtime::InteractionMode;
    let dir = tempdir().expect("project");
    let mut session = Session::new();
    for (mode, expected) in [
        (InteractionMode::Plan, "plan"),
        (InteractionMode::Default, "default"),
    ] {
        let settings = Settings {
            model: Some("selected".into()),
            permissions: Permissions::Edits,
            interaction: mode,
            ..Settings::default()
        };
        let done = r#"echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'"#;
        let (_cli, updates) =
            start_with_settings(dir.path(), &session, settings, done, Permissions::Edits);
        drain(&updates, &mut session, |_| {});
        let requests = received(dir.path());
        assert_eq!(requests[2]["params"]["sandbox"], "read-only");
        let turn = &requests[3]["params"];
        assert_eq!(turn["collaborationMode"]["mode"], expected);
        assert_eq!(turn["collaborationMode"]["settings"]["model"], "selected");
        assert_eq!(turn["sandboxPolicy"]["type"], "workspaceWrite");
        assert_eq!(turn["approvalPolicy"], "on-request");
    }
}

#[test]
fn a_prompt_runs_only_under_the_permissions_chosen_for_it() {
    let all = [
        Permissions::Manual,
        Permissions::Edits,
        Permissions::Auto,
        Permissions::Bypass,
    ];
    for (chosen, applied) in all.iter().flat_map(|a| all.iter().map(move |b| (*a, *b))) {
        let dir = tempdir().expect("worktree");
        let settings = Settings {
            model: Some("test".into()),
            permissions: chosen,
            ..Settings::default()
        };
        let done = r#"echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'"#;
        let (_runtime, updates) =
            start_with_settings(dir.path(), &Session::new(), settings, done, applied);
        let (mut errors, mut finished) = (Vec::new(), false);
        while let Ok(update) = updates.recv_blocking() {
            match update {
                Update::Error(message) => errors.push(message),
                Update::Event(Event::TurnFinished { outcome }) => {
                    finished = outcome == Outcome::Completed
                }
                _ => {}
            }
        }
        let lines = received(dir.path());
        let (sandbox, policy, approval, reviewer) = rules(chosen);
        assert_eq!(lines[2]["params"]["sandbox"], sandbox);
        for line in &lines[2..] {
            assert_eq!(line["params"]["approvalPolicy"], approval);
            assert_eq!(line["params"]["approvalsReviewer"], reviewer);
        }
        if chosen == applied {
            assert_eq!(errors, Vec::<String>::new());
            assert!(finished);
            assert_eq!(lines[3]["method"], "turn/start");
            assert_eq!(lines[3]["params"]["sandboxPolicy"]["type"], policy);
        } else {
            assert!(errors[0].contains("permissions"), "{errors:?}");
            assert_eq!(lines.len(), 3, "{chosen:?} ran as {applied:?}");
        }
    }
}

#[test]
fn a_thread_codex_will_not_resume_is_reported_as_lost() {
    let dir = tempdir().expect("worktree");
    let program = dir.path().join("mock codex");
    globe_testing::script(
        &program,
        r#"#!/bin/sh
read -r line
echo '{"id":0,"result":{"userAgent":"codex"}}'
read -r line
read -r line
echo '{"id":1,"error":{"code":-32600,"message":"no rollout found"}}'
"#,
    );
    let (_runtime, updates) = start_codex(
        program,
        checked(dir.path()),
        &Session::new(),
        Some(globe_core::session::SessionId::new("gone")),
        None,
        Settings::default(),
        Box::new(|_| Ok(())),
    );
    let mut lost = false;
    while let Ok(update) = block_on(updates.recv()) {
        lost |= matches!(update, Update::Event(Event::ResumeFailed));
    }
    assert!(lost);
}

#[test]
fn a_turn_says_what_it_used_and_a_plan_says_what_is_left() {
    let count = |input: u64, output: u64| json!({"inputTokens":input,"cachedInputTokens":0,"outputTokens":output,"reasoningOutputTokens":0,"totalTokens":input+output});
    let used = |thread: &str, turn: &str| {
        let used = json!({"total":count(90, 10),"last":count(90, 10),"modelContextWindow":400});
        json!({"method":"thread/tokenUsage/updated","params":{"threadId":thread,"turnId":turn,"tokenUsage":used}})
    };
    let limits = json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
        "limitId":"codex","primary":{"usedPercent":9,"windowDurationMins":10080,"resetsAt":5}
    }}});
    let done = json!({"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}});
    // A subagent has a thread of its own, and works on the same prompt.
    let helper =
        json!({"method":"thread/started","params":{"thread":{"id":"helper","model":"small"}}});
    let lines = [
        &helper,
        &used("helper", "x"),
        &used("thread", "t"),
        &limits,
        &done,
    ];
    let body: String = lines.map(|line| format!("echo '{line}'\n")).concat();

    let dir = tempdir().expect("project");
    let (_runtime, updates) = start(dir.path(), &Session::new(), "test", &body);
    let (mut session, mut told) = (Session::new(), Vec::new());
    while let Ok(update) = updates.recv_blocking() {
        match update {
            Update::Error(error) => panic!("{error}"),
            Update::Event(event) => {
                if matches!(event, Event::TurnFinished { .. }) {
                    told.push("finished".to_owned());
                }
                session.apply(event);
            }
            Update::Spent(spent) => {
                let tokens = spent.tokens;
                told.push(format!(
                    "{} {} {}",
                    spent.model, tokens.input, tokens.output
                ));
            }
            // This test's backend is one of the user's own.
            Update::Limits(limits) => panic!("{limits:?}"),
            Update::Reached(place) => panic!("{place}"),
            Update::SteerReady(_) => {}
            Update::SteerRejected { reason, .. } => panic!("{reason}"),
            Update::Suggestion(_) => panic!("unexpected suggestion"),
        }
    }
    // Before the end of the turn, so that quitting right after it loses nothing.
    assert_eq!(told, ["small 90 10", "test 90 10", "finished"]);
    assert_eq!(session.context().and_then(|c| c.percent()), Some(25));
}

#[test]
fn codex_turn_errors_keep_the_reason_without_echoing_mcp_credentials() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    fs::write(dir.path().join(globe_core::runtime::servers::FILE),
        r#"{"mcpServers":{"svc":{"url":"https://example.org/mcp","headers":{"Authorization":"Bearer ${HOME}"}}}}"#).unwrap();
    let settings = Settings {
        model: Some("selected".to_owned()),
        permissions: Permissions::Edits,
        bridge: Some(globe_core::runtime::Bridge {
            command: "/bin/echo".into(),
            args: vec![],
            env: vec![("GLOBE_SESSION".into(), "private-session-number".into())],
        }),
        tools: Some(std::sync::Arc::new(
            globe_core::runtime::servers::Config::read(dir.path())
                .unwrap()
                .effective(None),
        )),
        ..Settings::default()
    };
    let body = r#"printf '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"failed","error":{"message":"server rejected private-session-number and Bearer %s"}}}}\n' "$HOME""#;
    let (_cli, updates) =
        start_with_settings(dir.path(), &session, settings, body, Permissions::Edits);
    drain(&updates, &mut session, |_| {});
    let TurnState::Finished(Outcome::Failed { errors }) = &session.turns()[0].state else {
        panic!("missing failure");
    };
    assert!(errors[0].contains("server rejected"));
    assert!(!errors[0].contains("private-session-number"));
    assert!(!errors[0].contains(&std::env::var("HOME").unwrap()));
}

#[test]
fn globe_tools_are_scoped_to_a_codex_thread_on_start_and_resume() {
    use globe_core::runtime::{Bridge, InteractionMode};
    let dir = tempdir().expect("project");
    fs::write(dir.path().join(globe_core::runtime::servers::FILE), r#"{
        "mcpServers":{
            "local":{"command":"/bin/echo","args":["literal *"],"env":{"EXAMPLE":"${HOME}"}},
            "remote":{"url":"https://example.com/mcp","headers":{"Authorization":"Bearer ${env:HOME}"}}
        },
        "disabledSkills":["review"]
    }"#).unwrap();
    let mut session = Session::new();
    for (method, permissions, interaction, allowed) in [
        (
            "thread/start",
            Permissions::Edits,
            InteractionMode::Default,
            true,
        ),
        (
            "thread/resume",
            Permissions::Edits,
            InteractionMode::Default,
            true,
        ),
        (
            "thread/resume",
            Permissions::Manual,
            InteractionMode::Default,
            false,
        ),
        (
            "thread/resume",
            Permissions::Edits,
            InteractionMode::Plan,
            false,
        ),
    ] {
        let settings = Settings {
            permissions,
            interaction,
            model: Some("selected".into()),
            tools: Some(std::sync::Arc::new(
                globe_core::runtime::servers::Config::read(dir.path())
                    .unwrap()
                    .effective(None),
            )),
            bridge: Some(Bridge {
                command: "/Applications/Globe ADE.app/Contents/MacOS/globe".into(),
                args: vec!["mcp".into()],
                env: vec![("GLOBE_SESSION".into(), method.into())],
            }),
            ..Settings::default()
        };
        let done = r#"echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'"#;
        let (_cli, updates) =
            start_with_settings(dir.path(), &session, settings, done, permissions);
        drain(&updates, &mut session, |_| {});
        let requests = received(dir.path());
        let connect = &requests[2];
        assert_eq!(connect["method"], method);
        let config = &connect["params"]["config"];
        assert!(config["projects"].is_object());
        let server = &config["mcp_servers"]["globe"];
        assert_eq!(server["args"], serde_json::json!(["mcp"]));
        assert_eq!(server["env"]["GLOBE_SESSION"], method);
        if allowed {
            assert_eq!(config["mcp_servers"]["local"]["args"][0], "literal *");
            assert_eq!(
                config["mcp_servers"]["local"]["env"]["EXAMPLE"],
                std::env::var("HOME").unwrap()
            );
            assert_eq!(
                config["mcp_servers"]["remote"]["http_headers"]["Authorization"],
                format!("Bearer {}", std::env::var("HOME").unwrap())
            );
        } else {
            assert_eq!(config["mcp_servers"].as_object().unwrap().len(), 1);
        }
        assert_eq!(
            config["skills"]["config"],
            serde_json::json!([{"name":"review","enabled":false}])
        );
        assert!(requests[3]["params"].get("config").is_none());
    }
}

#[test]
fn board_tools_use_the_globe_bridge_without_automatic_shell_approvals() {
    use globe_core::runtime::Bridge;
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    for method in ["thread/start", "thread/resume"] {
        let settings = Settings {
            model: Some("selected".into()),
            permissions: Permissions::Manual,
            bridge: Some(Bridge {
                command: "/bin/globe".into(),
                args: vec!["mcp".into()],
                env: vec![("GLOBE_BOARD".into(), "main".into())],
            }),
            ..Settings::default()
        };
        let done = r#"echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'"#;
        let (_cli, updates) =
            start_with_settings(dir.path(), &session, settings, done, Permissions::Manual);
        drain(&updates, &mut session, |_| {});
        let requests = received(dir.path());
        assert_eq!(requests[2]["method"], "config/read");
        assert_eq!(requests[3]["method"], method);
        let params = &requests[3]["params"];
        assert_eq!(params["modelProvider"], "openai");
        assert!(!params.to_string().contains("do-not-forward"));
        let config = &params["config"];
        assert_eq!(config["agents"]["enabled"], false);
        assert_eq!(config["mcp_servers"]["ambient"], json!({"enabled":false}));
        assert_eq!(config["plugins"]["some@place"]["enabled"], false);
        assert_eq!(config["features"]["hooks"], false);
        assert_eq!(config["features"]["memories"], false);
        let globe = &config["mcp_servers"]["globe"];
        assert_eq!(globe["default_tools_approval_mode"], "approve");
        assert_eq!(globe["env"]["GLOBE_BOARD"], "main");
        assert_eq!(params["sandbox"], "read-only");
        assert_eq!(requests[4]["params"]["sandboxPolicy"]["type"], "readOnly");
        assert_eq!(
            requests[4]["params"]["approvalPolicy"],
            rules(Permissions::Manual).2
        );
    }
}
