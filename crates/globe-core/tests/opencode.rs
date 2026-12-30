//! A local OpenCode 2 protocol fixture. No installed executable or account is used.
use async_channel::Receiver;
use async_io::{Timer, block_on};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use futures_lite::future::FutureExt;
use globe_core::{
    git::Workspace,
    goals::Status,
    runtime::{Runtime, Settings, Update, start_acp},
    session::{Command, Decision, Event, ItemContent, Outcome, Session, SessionId},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    time::Duration,
};

fn fixture(dir: &Path, version: &str, prompt: &str) -> (Runtime, Receiver<Update>) {
    fixture_session(dir, version, prompt, None)
}

fn fixture_session(
    dir: &Path,
    version: &str,
    prompt: &str,
    resume: Option<SessionId>,
) -> (Runtime, Receiver<Update>) {
    let binary = std::env::current_exe().expect("fixture location");
    let program = dir.join("opencode");
    globe_testing::script(
        &program,
        &format!(
            "#!/bin/sh\nset -eu\n[ \"$*\" = 'serve --hostname=127.0.0.1 --port=0' ]\nexport TEST_OPENCODE_VERSION='{version}'\nexec '{}' --exact serve --ignored --nocapture\n",
            binary.to_string_lossy().replace('\'', "'\\''")
        ),
    );
    let pair = start_acp(
        program,
        vec![
            "serve".into(),
            "--hostname=127.0.0.1".into(),
            "--port=0".into(),
        ],
        Workspace::Project(dir.into())
            .check()
            .expect("fixture project"),
        &Session::new(),
        resume,
        Settings::default(),
        Box::new(|_| Ok(())),
    );
    pair.0
        .send(Command::Prompt(prompt.into()))
        .expect("queue command");
    pair
}

fn next(updates: &Receiver<Update>) -> Update {
    block_on(updates.recv().or(async {
        Timer::after(Duration::from_secs(8)).await;
        panic!("OpenCode fixture timed out")
    }))
    .expect("worker closed before the turn ended")
}

#[test]
fn a_foreign_workspace_rejects_resume_without_sending_the_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let (_agent, updates) = fixture_session(
        dir.path(),
        "2.2.5",
        "next",
        Some(SessionId::new("ses_foreign")),
    );
    let mut rejected = false;
    loop {
        match next(&updates) {
            Update::Event(Event::ProcessStarted) => {}
            Update::Event(Event::ResumeFailed) => rejected = true,
            Update::Error(e) => {
                assert!(rejected && e.contains("different workspace"), "{e}");
                break;
            }
            other => panic!("unexpected activity for a foreign workspace: {other:?}"),
        }
    }
}

#[test]
fn a_resumed_session_rechecks_the_workspace_permissions_and_current_goal_before_work() {
    let dir = tempfile::tempdir().unwrap();
    let (_agent, updates) = fixture_session(
        dir.path(),
        "2.2.5",
        "next",
        Some(SessionId::new("ses_root")),
    );
    let mut observed = false;
    loop {
        match next(&updates) {
            Update::Event(Event::GoalChanged(Some(g))) => {
                assert_eq!(g.status, Status::Paused);
                assert_eq!(g.objective, "fix tests");
                observed = true;
            }
            Update::Event(Event::TurnFinished { outcome }) => {
                assert_eq!(outcome, Outcome::Completed);
                assert!(observed, "resuming never refreshed the stored goal");
                break;
            }
            Update::Error(e) => panic!("{e}"),
            Update::Event(Event::ProcessExited { .. }) => panic!("fixture closed"),
            _ => {}
        }
    }
}

#[test]
fn goals_keep_permission_requests_live_and_follow_only_owned_executions() {
    let dir = tempfile::tempdir().unwrap();
    let (agent, updates) = fixture(dir.path(), "2.2.5", "/goal fix tests");
    let mut session = Session::new();
    let mut turns = 0;
    let mut asked = 0;
    loop {
        let e = match next(&updates) {
            Update::Event(e) => e,
            Update::Error(e) => panic!("{e}"),
            _ => continue,
        };
        session.apply(e.clone());
        match e {
            Event::RequestOpened {
                request,
                ask: globe_core::session::Ask::Question { input, .. },
                ..
            } => {
                asked += 1;
                let form = globe_core::runtime::acp_form::Form::from_input(&input).unwrap();
                let decision = form.decision(&[vec!["Local tests".into()]]).unwrap();
                agent.send(Command::Answer { request, decision }).unwrap();
            }
            Event::RequestOpened { request, .. } => {
                asked += 1;
                assert_eq!(session.goal().unwrap().objective, "fix tests");
                agent
                    .send(Command::Answer {
                        request,
                        decision: Decision::Deny {
                            message: "no".into(),
                        },
                    })
                    .unwrap();
            }
            Event::TurnFinished { outcome } => {
                turns += 1;
                assert_eq!(outcome, Outcome::Completed);
                match turns {
                    1 => {
                        assert_eq!(session.goal().unwrap().status, Status::Complete);
                        assert_eq!(session.goal().unwrap().checks, Some(2));
                        assert_eq!(
                            session.goal().unwrap().last_check.as_deref(),
                            Some("passed")
                        );
                        assert!(
                            session.turns()[0].items.iter().any(
                                |i| matches!(&i.content, ItemContent::Text(t) if t == "Checked")
                            )
                        );
                        agent.send(Command::Prompt("/goal".into())).unwrap();
                    }
                    2 => agent.send(Command::Prompt("/goal clear".into())).unwrap(),
                    3 => {
                        assert!(session.goal().is_none());
                        agent.send(Command::Prompt("/goal pause".into())).unwrap();
                    }
                    _ => break,
                }
            }
            Event::ProcessExited { .. } => panic!("fixture exited"),
            _ => {}
        }
    }
    assert_eq!(asked, 2);
    assert!(session.requests().is_empty());
    assert_eq!(session.diagnostics(), Default::default());
}

#[test]
fn resume_can_be_interrupted_while_a_goal_command_is_still_pending() {
    let dir = tempfile::tempdir().unwrap();
    let (agent, updates) = fixture(dir.path(), "2.3.1", "/goal resume");
    let mut session = Session::new();
    loop {
        match next(&updates) {
            Update::Event(event) => {
                session.apply(event.clone());
                match event {
                    Event::GoalChanged(Some(g)) if g.active() => {
                        agent.send(Command::Interrupt).unwrap()
                    }
                    Event::TurnFinished { outcome } => {
                        assert_eq!(outcome, Outcome::Interrupted);
                        assert_eq!(session.goal().unwrap().status, Status::Paused);
                        break;
                    }
                    Event::ProcessExited { .. } => panic!("fixture closed"),
                    _ => {}
                }
            }
            Update::Error(e) => panic!("{e}"),
            _ => {}
        }
    }
}

#[test]
fn missing_native_goal_support_never_turns_the_command_into_an_ordinary_prompt() {
    for (version, reason) in [("2.2.4", "2.2.5"), ("2.2.6", "does not offer /goal")] {
        let dir = tempfile::tempdir().unwrap();
        let (_agent, updates) = fixture(dir.path(), version, "/goal run tests");
        loop {
            match next(&updates) {
                Update::Event(Event::ProcessStarted) => {}
                Update::Error(e) => {
                    assert!(e.contains(reason), "{e}");
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
    }
}

fn response(mut stream: TcpStream, status: u16, data: Value) {
    let body = if data.is_null() {
        String::new()
    } else {
        data.to_string()
    };
    write!(stream,"HTTP/1.1 {status} Result\r\nContent-type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).expect("reply");
}

fn send(stream: &mut TcpStream, kind: &str, data: Value) {
    let event = json!({"type":kind,"data":data});
    let body = format!("data: {event}\n\n");
    for chunk in body.as_bytes().chunks(31) {
        write!(stream, "{:x}\r\n", chunk.len()).expect("chunk");
        stream.write_all(chunk).expect("data");
        stream.write_all(b"\r\n").expect("end");
    }
}

fn request(stream: &TcpStream) -> (String, String, Value) {
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .expect("timeout");
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).expect("request");
    let mut words = line.split_whitespace();
    let method = words.next().expect("method").to_owned();
    let location = words.next().expect("path");
    let path = location.split('?').next().expect("url").to_owned();
    if path == "/api/command" || path == "/api/rpc/opencode.goal/get" {
        assert!(location.contains("?location%5Bdirectory%5D=%2F"));
    }
    let password = std::env::var("OPENCODE_PASSWORD").expect("server password");
    assert!(password.len() >= 32);
    let auth = format!(
        "Basic {}",
        BASE64_STANDARD.encode(format!("opencode:{password}"))
    );
    let mut bytes = 0;
    let mut verified = false;
    for _ in 0..32 {
        line.clear();
        reader.read_line(&mut line).expect("header");
        if line == "\r\n" {
            break;
        }
        let (key, value) = line.split_once(':').expect("header");
        if key.eq_ignore_ascii_case("Content-Length") {
            bytes = value.trim().parse().expect("length");
        }
        if key.eq_ignore_ascii_case("Authorization") {
            verified = value.trim() == auth;
        }
    }
    assert!(verified && bytes <= 4096);
    let mut body = vec![0; bytes];
    reader.read_exact(&mut body).expect("body");
    (
        method,
        path,
        if bytes == 0 {
            Value::Null
        } else {
            serde_json::from_slice(&body).expect("json")
        },
    )
}

#[test]
#[ignore = "spawned as the fake CLI by this test binary"]
fn serve() {
    let version = std::env::var("TEST_OPENCODE_VERSION").unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    println!(
        "\nOpenCode Server listening on http://{}",
        listener.local_addr().unwrap()
    );
    let mut events = None;
    let mut command = None;
    let mut goal = Value::Null;
    for socket in listener.incoming().take(28) {
        let socket = socket.unwrap();
        let (method, path, body) = request(&socket);
        match (method.as_str(), path.as_str()) {
            ("GET", "/api/info") => response(
                socket,
                200,
                json!({"version":version,"pid":std::process::id()}),
            ),
            ("GET", "/api/command") if version == "2.2.6" => {
                response(socket, 200, json!({"data":[]}))
            }
            ("GET", "/api/command") => response(socket, 200, json!({"data":[{"name":"goal"}]})),
            ("GET", "/api/session/ses_foreign") => response(
                socket,
                200,
                json!({"data":{
                    "id":"ses_foreign","location":{"directory":"/elsewhere"}
                }}),
            ),
            ("GET", "/api/session/ses_root") => {
                let cwd = std::env::current_dir().unwrap();
                response(
                    socket,
                    200,
                    json!({"data":{
                        "id":"ses_root","model":{"providerID":"stub","id":"fake"},"location":{"directory":cwd}
                    }}),
                );
            }
            ("PATCH", "/api/session/ses_root") => {
                assert!(
                    body["permissions"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|p| p["effect"] == "ask")
                );
                goal = json!({"status":"paused","objective":"fix tests","rounds":2});
                response(socket, 200, json!({"data":{}}));
            }
            ("POST", "/api/session/ses_root/prompt") => {
                assert_eq!(body, json!({"text":"next","files":[]}));
                assert_eq!(goal["status"], "paused");
                let feed = events.as_mut().unwrap();
                send(
                    feed,
                    "session.execution.started",
                    json!({"sessionID":"ses_root"}),
                );
                response(socket, 204, Value::Null);
                send(
                    feed,
                    "session.execution.succeeded",
                    json!({"sessionID":"ses_root"}),
                );
            }
            ("POST", "/api/session") => {
                assert!(
                    body["permissions"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|p| p["effect"] == "ask")
                );
                assert!(
                    body["location"]["directory"]
                        .as_str()
                        .unwrap()
                        .starts_with('/')
                );
                response(
                    socket,
                    200,
                    json!({"data":{"id":"ses_root","model":{"providerID":"stub","id":"fake"}}}),
                );
            }
            ("GET", "/api/event") => {
                let mut socket = socket;
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
                send(&mut socket, "server.connected", json!({}));
                events = Some(socket);
            }
            ("POST", "/api/rpc/opencode.goal/get") => {
                assert_eq!(body, json!({"input":{"sessionID":"ses_root"}}));
                response(socket, 200, json!({"output":goal}));
            }
            ("POST", "/api/session/ses_root/command") => {
                assert_eq!(body["name"], "goal");
                match body["text"].as_str().unwrap() {
                    "fix tests" => {
                        let feed = events.as_mut().unwrap();
                        goal = json!({"status":"active","objective":"fix tests","rounds":0});
                        send(
                            feed,
                            "rpc.opencode.goal.changed",
                            json!({"sessionID":"ses_root","goal":goal}),
                        );
                        send(
                            feed,
                            "session.execution.started",
                            json!({"sessionID":"ses_root"}),
                        );
                        send(
                            feed,
                            "rpc.opencode.goal.changed",
                            json!({"sessionID":"ses_child","goal":null}),
                        );
                        send(
                            feed,
                            "permission.asked",
                            json!({"sessionID":"ses_root","id":"per_one","action":"shell","resources":["run tests"]}),
                        );
                        command = Some(socket);
                    }
                    "clear" => {
                        goal = Value::Null;
                        response(socket, 204, Value::Null);
                    }
                    "pause" if goal.is_null() => response(
                        socket,
                        400,
                        json!({"_tag":"CommandExecutionError","message":"No goal is set."}),
                    ),
                    "resume" => {
                        let feed = events.as_mut().unwrap();
                        goal = json!({"status":"active","objective":"fix tests","rounds":1});
                        send(
                            feed,
                            "session.execution.started",
                            json!({"sessionID":"ses_root"}),
                        );
                        send(
                            feed,
                            "rpc.opencode.goal.changed",
                            json!({"sessionID":"ses_root","goal":goal}),
                        );
                        command = Some(socket);
                    }
                    "pause" => {
                        assert!(command.is_none());
                        goal["status"] = json!("paused");
                        response(socket, 204, Value::Null);
                    }
                    other => panic!("{other}"),
                }
            }
            ("POST", "/api/session/ses_root/interrupt") => {
                response(command.take().unwrap(), 204, Value::Null);
                response(socket, 200, json!({"interrupted":true}));
            }
            ("POST", "/api/session/ses_root/permission/per_one/reply") => {
                assert_eq!(body["decision"], "reject");
                response(socket, 204, Value::Null);
                send(
                    events.as_mut().unwrap(),
                    "form.created",
                    json!({"form":{
                        "id":"frm_q","sessionID":"ses_root","title":"Which checks?",
                        "fields":[{"key":"checks","type":"string","title":"Checks","required":true,
                        "options":[{"label":"Local tests","value":"local"},{"label":"All tests","value":"all"}]}]
                    }}),
                );
            }
            ("POST", "/api/session/ses_root/form/frm_q/reply") => {
                assert_eq!(body, json!({"answer":{"checks":"local"}}));
                response(socket, 204, Value::Null);
                let feed = events.as_mut().unwrap();
                send(
                    feed,
                    "session.execution.succeeded",
                    json!({"sessionID":"ses_root"}),
                );
                send(
                    feed,
                    "session.execution.started",
                    json!({"sessionID":"ses_root"}),
                );
                send(
                    feed,
                    "session.text.ended",
                    json!({"sessionID":"ses_root","text":"Checked","assistantMessageID":"msg_one","ordinal":0}),
                );
                goal = json!({"status":"complete","objective":"fix tests","rounds":2,"reason":"passed"});
                send(
                    feed,
                    "rpc.opencode.goal.changed",
                    json!({"sessionID":"ses_root","goal":goal}),
                );
                response(command.take().unwrap(), 204, Value::Null);
                send(
                    feed,
                    "session.execution.succeeded",
                    json!({"sessionID":"ses_root"}),
                );
            }
            other => panic!("{other:?}"),
        }
    }
}
