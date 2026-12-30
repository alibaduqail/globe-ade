#![allow(clippy::unwrap_used)]
use super::*;
use crate::{
    archive::Worker,
    engine::{
        Engine,
        cli::{Tool, common},
    },
    history::{Delegation, Parent, Record},
    models::Model,
    thread::Action as Desk,
};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::runtime::Permissions;
use std::{fs, time::Duration};

const ASK: &str = include_str!("../../../../../../../fixtures/claude-code/ask-question.jsonl");

struct Fixture {
    window: Engine,
    folder: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.window.shutdown();
    }
}

fn wait(thread: &ThreadHandle, state: State) {
    let watch = thread.watch(None).unwrap();
    block_on(
        async {
            while !thread.read(|t| {
                t.state() == state
                    && (state != State::Running || t.record().session.info().is_some())
            }) {
                assert_ne!(
                    thread.state(),
                    State::Error,
                    "{:?}",
                    thread.read(|t| t.error().map(str::to_owned))
                );
                watch.pushes.recv().await.unwrap();
            }
        }
        .or(async {
            Timer::after(Duration::from_secs(10)).await;
            panic!("recorded CLI stalled at {:?}", thread.state());
        }),
    );
}

impl Fixture {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("project")).unwrap();
        let worker =
            Worker::start(folder.path().join("data")).with_agent_tools("/bin/false".into());
        Self {
            window: Engine::new(Some(worker)),
            folder,
        }
    }

    fn record(&self) -> Record {
        Record::new(self.folder.path().join("project").canonicalize().unwrap())
    }

    fn launch_project(&self) -> Engine {
        let engine = self.window.test_owner();
        let root = self.record().project;
        engine.set_spaces(vec![crate::engine::Space {
            name: "Local".into(),
            symbol: "L".into(),
            colors: (0, 0),
            root: root.clone(),
            model: Model::default(),
            instructions: None,
        }]);
        engine.loaded(&root);
        engine
    }

    fn program(&self, name: &str, script: &str) {
        let program = self.folder.path().join(name);
        globe_testing::script(
            &program,
            &format!(
                r#"#!/bin/sh
set -eu
while [ "$#" -gt 1 ]; do
    if [ "$1" = --mcp-config ]; then
        cat "$2" > config
        break
    fi
    shift
done
{script}"#
            ),
        );
        self.window.test_owner().use_program(program);
    }

    fn session_key(&self) -> String {
        let config = self.record().project.join("config");
        let config: Value = serde_json::from_slice(&fs::read(config).unwrap()).unwrap();
        config["mcpServers"]["globe"]["env"]["GLOBE_SESSION"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn start(&self, record: Record, script: &str, state: State) -> (ThreadHandle, String) {
        self.program(&record.id, script);
        let thread = self.window.test_owner().adopt(record, Model::default());
        thread
            .desk(Desk::Submit("Ask about indentation".into()))
            .unwrap();
        wait(&thread, state);
        (thread, self.session_key())
    }

    fn caller(&self, permissions: Permissions) -> (ThreadHandle, String) {
        let mut r = self.record();
        r.permissions = permissions;
        r.history_off = false;
        self.live(r)
    }

    fn live(&self, record: Record) -> (ThreadHandle, String) {
        self.start(
            record,
            r#"IFS= read -r line
printf '%s\n' '{"type":"system","subtype":"init","session_id":"test","model":"fixture","cwd":"/"}'
cat >/dev/null"#,
            State::Running,
        )
    }

    fn child(&self, owner: &ThreadHandle) -> Record {
        let mut r = self.record();
        r.history_off = false;
        r.parent = Some(Parent {
            thread: owner.id().into(),
            turn: 0,
            first: owner.id().into(),
            delegation: Some(Delegation {
                run_id: "task".into(),
                shared_root: None,
            }),
            side_chat: None,
            side_context: None,
        });
        r
    }
}

fn call(
    actor: &ThreadHandle,
    key: &str,
    peer: Option<&UnixStream>,
    args: Value,
) -> Result<Value, String> {
    let tool: Tool =
        serde_json::from_value(json!({"name":"t3_pending_request","arguments":args})).unwrap();
    let Reply::Tool(reply) = tool.run(actor, key, "test", peer)? else {
        panic!("wrong result")
    };
    Ok(reply)
}

fn timeline(
    parent: &ThreadHandle,
    key: &str,
    child: &ThreadHandle,
    peer: &UnixStream,
    limit: usize,
) -> Value {
    let tool: Tool = serde_json::from_value(json!({
        "name":"t3_thread_read",
        "arguments":{"threadId":child.id(),"limit":limit,"view":"activity"}
    }))
    .unwrap();
    let Reply::Tool(page) = tool.run(parent, key, "test", Some(peer)).unwrap() else {
        panic!("missing page")
    };
    page
}

#[test]
fn only_an_opted_in_owner_can_launch_and_receive_child_answers() {
    let f = Fixture::new();
    let engine = f.launch_project();
    let (peer, _remote) = UnixStream::pair().unwrap();
    let invoke = |parent: &ThreadHandle, key: &str, name: &str, args: Value| {
        let tool: Tool = serde_json::from_value(json!({"name":name,"arguments":args})).unwrap();
        tool.run(parent, key, name, Some(&peer))
    };
    let (private, private_key) = f.live(f.record());
    assert!(
        invoke(
            &private,
            &private_key,
            "t3_thread_search",
            json!({"query":"indentation"})
        )
        .is_err()
    );
    assert!(
        invoke(
            &private,
            &private_key,
            "create_threads",
            json!({"threads":[{"prompt":"Check the style"}]})
        )
        .is_err()
    );
    let requests = [
        (
            "delegate_task",
            json!({"task":"Check the style","clientRequestId":"child"}),
        ),
        (
            "t3_thread_launch",
            json!({"title":"Review","message":"Check the style","clientRequestId":"review"}),
        ),
    ];
    let count = || engine.slots().len();
    let before = count();
    for (name, request) in &requests {
        let error = invoke(&private, &private_key, name, request.clone())
            .err()
            .unwrap();
        assert!(
            error.contains("Share history with providers and tools"),
            "{error}"
        );
    }
    assert_eq!(count(), before);
    let (owner, key) = f.caller(Permissions::Manual);
    let program = f.folder.path().join("worker");
    globe_testing::script(&program, &common::replay(ASK, &[]));
    engine.use_program(program);
    let run = |name, args| invoke(&owner, &key, name, args);
    for (name, request) in requests {
        let launch = || run(name, request.clone());
        let id = match launch().unwrap() {
            Reply::Changed(change) => change.thread_id,
            Reply::Tool(row) => row["threadId"].as_str().unwrap().to_owned(),
            _ => panic!("Expected a launch receipt"),
        };
        let child = engine.thread(&id).unwrap();
        wait(&child, State::Waiting);
        assert!(child.read(Thread::shares_history));
        let listed = || match name {
            "delegate_task" => {
                let Reply::Threads(rows) = run("task_list", json!({})).unwrap() else {
                    panic!("Missing task list");
                };
                rows.iter().any(|row| row.thread_id == id)
            }
            _ => {
                let Reply::Tool(page) = run("t3_thread_list", json!({})).unwrap() else {
                    panic!("Missing independent thread list");
                };
                page["threads"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| row["threadId"] == id)
            }
        };
        assert!(listed());
        let relay = |args| call(&owner, &key, Some(&peer), args);
        let list = json!({"action":"list","threadId":id});
        let questions = relay(list.clone()).unwrap();
        assert_eq!(questions["requestIds"].as_array().unwrap().len(), 1);
        relay(json!({"action":"respond","threadId":id,"requestId":questions["requestIds"][0],"answers":{"0":"Tabs"}})).unwrap();
        wait(&child, State::Done);
        let page = timeline(&owner, &key, &child, &peer, 10);
        assert_eq!(page["messages"][0]["text"], "Check the style");
        assert_eq!(
            page["messages"].as_array().unwrap().last().unwrap()["text"],
            "Tabs"
        );
        let read = |actor, key, limit| {
            invoke(
                actor,
                key,
                "t3_thread_read",
                json!({"threadId":id,"limit":limit}),
            )
        };
        assert!(read(&private, &private_key, 10).is_err());
        if name == "delegate_task" {
            let Reply::Show(detail) = run("task_status", json!({"taskId":id})).unwrap() else {
                panic!("Missing task result");
            };
            assert_eq!(detail.messages.last().unwrap().text, "Tabs");
        }
        child
            .desk(Desk::SetHistory {
                index: 0,
                enabled: false,
            })
            .unwrap();
        assert!(!listed());
        for limit in [0, 10] {
            assert!(read(&owner, &key, limit).is_err());
        }
        assert!(relay(list).is_err());
        assert!(run("t3_thread_wait", json!({"threadId":id,"timeoutMs":0})).is_err());
        assert!(run("t3_thread_send", json!({"threadId":id,"message":"More"})).is_err());
        assert!(launch().is_err());
        assert_eq!(child.read(|t| t.record().turn_count()), 1);
        child
            .desk(Desk::SetHistory {
                index: 0,
                enabled: true,
            })
            .unwrap();
        assert!(listed());
        assert!(read(&owner, &key, 10).is_ok());
    }
    let wire = fs::read_to_string(f.record().project.join("received")).unwrap();
    assert!(wire.contains("Check the style"));
    assert!(!wire.contains("Ask about indentation"));
}

#[test]
fn an_outside_output_grant_returns_one_result_without_opening_history() {
    use crate::{
        engine::{Accepted, LaunchGrants, SupervisedId, SupervisedLaunch},
        history::{LaunchOutput, WorkspaceChoice},
    };
    let f = Fixture::new();
    let engine = f.launch_project();
    f.program(
        "worker",
        r#"while IFS= read -r line; do
    printf '%s\n' "$line" >> received
    case "$line" in *'"type":"user"'*) break ;; esac
done
printf '%s\n' '{"type":"system","subtype":"init","session_id":"test","model":"fixture","cwd":"/"}'
cat >/dev/null"#,
    );
    let grant = uuid::Uuid::new_v4();
    let output = LaunchOutput::for_outside_grant(json!({"type":"boolean"}), grant).unwrap();
    let id = SupervisedId {
        project: engine.spaces()[0].id(),
        command: "review".into(),
        message: Some("first".into()),
        fingerprint: [0; 32],
        launch: true,
        launched_by: None,
        images: vec![],
    };
    let accepted = engine
        .launch_supervised_at(
            &id,
            SupervisedLaunch {
                title: "Review",
                group: None,
                text: "Report the verdict",
                model: Model::default(),
                interaction: Default::default(),
                workspace: WorkspaceChoice::Project,
            },
            vec![],
            None,
            None,
            LaunchGrants {
                history_owner: None,
                output: Some(output),
            },
        )
        .recv_blocking()
        .unwrap()
        .unwrap();
    let Accepted::ThreadStarted(thread) = accepted else {
        panic!("No worker launched")
    };
    let child = engine.thread(&thread).unwrap();
    wait(&child, State::Running);
    let key = f.session_key();
    assert!(!child.read(Thread::shares_history));
    let wire = fs::read_to_string(f.record().project.join("received")).unwrap();
    assert!(wire.contains("t3_submit_output"));
    let submit =
        |json: &str| Tool::T3SubmitOutput { json: json.into() }.run(&child, &key, "result", None);
    assert!(submit("1").is_err());
    assert!(submit("true").is_ok());
    assert!(submit("false").is_err());
    child.read(|thread| {
        let record = thread.record();
        assert_eq!(
            record.outside_output(0, grant).unwrap().json(),
            Some("true")
        );
        assert!(record.outside_output(1, grant).is_none());
        assert!(record.outside_output(0, uuid::Uuid::new_v4()).is_none());
    });
    let read: Tool =
        serde_json::from_value(json!({"name":"t3_thread_read","arguments":{"threadId":thread}}))
            .unwrap();
    assert!(read.run(&child, &key, "read", None).is_err());
}

#[test]
fn a_waiting_session_can_relay_only_its_exact_displayed_question_once() {
    let f = Fixture::new();
    // A provider can ask again with the same ID before finishing the turn.
    let request = ASK
        .lines()
        .find(|line| line.contains("\"control_request\""))
        .unwrap();
    let response = ASK
        .lines()
        .find(|line| line.contains("\"control_response\""))
        .unwrap();
    let twice = ASK.replace(response, &format!("{response}\n{request}\n{response}"));
    let (t, key) = f.start(f.record(), &common::replay(&twice, &[]), State::Waiting);
    let (socket, _provider) = UnixStream::pair().unwrap();
    let send = |args| call(&t, &key, Some(&socket), args);
    let list = json!({"action":"list"});
    assert!(call(&t, &key, None, list.clone()).is_err());
    assert!(call(&t, "wrong", Some(&socket), list.clone()).is_err());
    assert!(send(json!({"action":"list","environmentId":"other"})).is_err());
    assert!(
        Tool::TaskList {}
            .run(&t, &key, "test", Some(&socket))
            .is_err()
    );
    let id = t.read(|thread| {
        let opened = &thread.record().session.requests()[0];
        let run = questions::run(thread.id(), 0);
        questions::question(&run, &opened.id, opened.opened_at)
    });
    assert_eq!(send(list).unwrap(), json!({"requestIds":[id]}));
    let read = send(json!({"action":"read","requestId":id})).unwrap();
    assert_eq!(read["questions"][0]["options"][0]["value"], "Tabs");
    assert_eq!(read["questions"][0]["id"], "0");
    assert!(!read.to_string().contains("00000000-0000"));
    let answer =
        |id: &str, answers: Value| json!({"action":"respond","requestId":id,"answers":answers});
    for denied in [
        json!({}),
        json!({"0":"  "}),
        json!({"0":"ghp_fake"}),
        json!({"0":["Tabs","Spaces"]}),
        json!({"0":"Tabs","\"0\"":"Spaces"}),
    ] {
        assert!(send(answer(&id, denied)).is_err());
    }
    let valid = answer(&id, json!({"\"0\"":"Tabs"}));
    let (closed, remote) = UnixStream::pair().unwrap();
    drop(remote);
    assert!(call(&t, &key, Some(&closed), valid.clone()).is_err());
    assert_eq!(t.state(), State::Waiting);
    assert!(send(valid.clone()).unwrap()["sequence"].is_u64());
    wait(&t, State::Waiting);
    let next = send(json!({"action":"list"})).unwrap();
    let reopened = next["requestIds"][0].as_str().unwrap();
    assert_ne!(reopened, id);
    assert!(send(json!({"action":"read","requestId":id})).is_err());
    assert!(send(valid).is_err());
    send(answer(reopened, json!({"0":"Spaces"}))).unwrap();
    wait(&t, State::Done);
    let received = fs::read_to_string(f.record().project.join("received")).unwrap();
    assert_eq!(received.matches("control_response").count(), 2);
    assert!(received.contains(r#""Do you prefer tabs or spaces?":"Tabs""#));
    assert!(received.contains(r#""Do you prefer tabs or spaces?":"Spaces""#));
}

#[test]
fn the_running_owner_can_answer_its_own_tasks_and_launches_only() {
    use crate::{
        engine::SupervisedId,
        history::{Delivered, Delivery},
    };
    let f = Fixture::new();
    let (parent, key) = f.caller(Permissions::Manual);
    let (other, second) = f.caller(Permissions::Manual);
    let (peer, _remote) = UnixStream::pair().unwrap();
    let relay = |args| call(&parent, &key, Some(&peer), args);
    let mut launched = f.record();
    launched.history_off = false;
    let receipt = SupervisedId {
        project: parent.slot.space.clone(),
        command: "launch".into(),
        message: None,
        fingerprint: [0; 32],
        launch: true,
        launched_by: Some(parent.id().into()),
        images: vec![],
    };
    launched.deliveries.push(Delivery {
        id: receipt.encode().unwrap(),
        turn: Some(0),
        followup: None,
        cancelled: false,
        asked: Delivered::Thread,
    });
    for record in [f.child(&parent), launched] {
        let (child, child_key) = f.start(record, &common::replay(ASK, &[]), State::Waiting);
        let list = json!({"action":"list","threadId":child.id()});
        let ids = relay(list.clone()).unwrap();
        let id = ids["requestIds"][0].as_str().unwrap();
        for limit in [0, 10] {
            let page = timeline(&parent, &key, &child, &peer, limit);
            assert_eq!(
                page["thread"]["pendingQuestionRequestIds"],
                ids["requestIds"]
            );
            assert_eq!(page["thread"]["pendingRequestCount"], 1);
            assert_eq!(page["thread"]["waitingForInput"], true);
            if limit > 0 {
                assert_eq!(page["recentRuns"][0]["status"], "waiting");
            }
        }
        let read = json!({"action":"read","threadId":child.id(),"requestId":id});
        let answer =
            json!({"action":"respond","threadId":child.id(),"requestId":id,"answers":{"0":"Tabs"}});
        for args in [list, read.clone(), answer.clone()] {
            assert!(call(&other, &second, Some(&peer), args).is_err());
        }
        assert!(
            call(
                &child,
                &child_key,
                Some(&peer),
                json!({"action":"list","threadId":parent.id()})
            )
            .is_err()
        );
        assert_eq!(
            relay(read).unwrap()["questions"][0]["header"],
            "Indentation"
        );
        assert!(relay(answer).unwrap()["sequence"].is_u64());
        wait(&child, State::Done);
    }
    let mut private = f.child(&parent);
    private.history_off = true;
    let mut outside = f.child(&parent);
    outside.project = f.folder.path().canonicalize().unwrap();
    let mut sibling = f.child(&parent);
    sibling.parent.as_mut().unwrap().delegation = None;
    for record in [outside, sibling, private] {
        let hidden = parent.engine.adopt(record, Model::default());
        assert!(relay(json!({"action":"list","threadId":hidden.id()})).is_err());
    }
}

#[test]
fn no_approval_or_private_question_is_visible_and_plan_mode_cannot_reply() {
    let f = Fixture::new();
    let (parent, key) = f.caller(Permissions::Manual);
    let (peer, _provider) = UnixStream::pair().unwrap();
    for script in [
        common::offering(),
        common::replay(
            &ASK.replace("\"multiSelect\": false", "\"isSecret\": true"),
            &[],
        ),
        common::replay(&ASK.replace("Indentation", "Password"), &[]),
        common::replay(&ASK.replace("Indentation", "Passphrase"), &[]),
    ] {
        let (child, _) = f.start(f.child(&parent), &script, State::Waiting);
        let relay = |args| call(&parent, &key, Some(&peer), args);
        assert_eq!(
            relay(json!({"threadId":child.id(),"action":"list"})).unwrap(),
            json!({"requestIds":[]})
        );
        for limit in [0, 10] {
            let page = timeline(&parent, &key, &child, &peer, limit);
            assert!(page["thread"].get("pendingQuestionRequestIds").is_none());
            assert_eq!(page["thread"]["pendingRequestCount"], 0);
            assert_eq!(page["thread"]["waitingForInput"], false);
            assert_eq!(page["status"], "running");
            assert_eq!(page["thread"]["status"], "running");
            if limit > 0 {
                assert_eq!(page["recentRuns"][0]["status"], "running");
                assert!(!page.to_string().contains("AskUserQuestion"));
            }
        }
        let id = child.read(|t| {
            let r = &t.record().session.requests()[0];
            questions::question(&questions::run(t.id(), 0), &r.id, r.opened_at)
        });
        assert!(relay(json!({"threadId":child.id(),"action":"read","requestId":id})).is_err());
        assert!(relay(json!({"threadId":child.id(),"action":"respond","requestId":id,"answers":{"0":"Tabs"}})).is_err());
        assert_eq!(child.state(), State::Waiting);
    }
    let (plan, key) = f.caller(Permissions::Plan);
    let (child, _) = f.start(f.child(&plan), &common::replay(ASK, &[]), State::Waiting);
    let relay = |args| call(&plan, &key, Some(&peer), args);
    let ids = relay(json!({"threadId":child.id(),"action":"list"})).unwrap();
    let id = ids["requestIds"][0].as_str().unwrap();
    let result = relay(
        json!({"threadId":child.id(),"action":"respond","requestId":id,"answers":{"0":"Tabs"}}),
    );
    assert!(result.unwrap_err().contains("plan mode"));
    assert_eq!(child.state(), State::Waiting);
}

#[test]
fn a_multi_select_answer_needs_only_distinct_offered_values() {
    let q = Question {
        text: "Choose formats".into(),
        header: None,
        multi_select: true,
        allow_custom_answer: false,
        options: ["YAML", "TOML"]
            .into_iter()
            .map(|label| session::Choice {
                label: label.into(),
                description: None,
            })
            .collect(),
    };
    let choose = |args| {
        selections(
            std::slice::from_ref(&q),
            serde_json::from_value(args).unwrap(),
        )
    };
    assert_eq!(
        choose(json!({"0":["TOML","YAML"]})).unwrap(),
        [["TOML", "YAML"]]
    );
    for value in [
        json!("YAML"),
        json!([]),
        json!(["YAML", "YAML"]),
        json!(["unknown"]),
    ] {
        assert!(choose(json!({"0":value})).is_none());
    }
}
