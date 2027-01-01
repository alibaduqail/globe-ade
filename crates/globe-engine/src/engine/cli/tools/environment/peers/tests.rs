use super::super::tests::with_servers;
use crate::{
    engine::{
        Feed,
        cli::{DesktopAction, Reply, Tool},
    },
    mcp_gateway::tests::{mock, signed_peer},
};
use globe_core::runtime::{InteractionMode, servers::Config};
use serde_json::{Value, json};
use std::{os::unix::net::UnixStream, thread};

const ID: &str = "orbit-12cd4567-4567-4567-8567-123456789abc";

mod balance;

#[test]
fn peer_transfer_reads_status_and_requires_approval_for_each_pinned_fork() {
    use super::super::tests::with_history;
    use std::sync::mpsc;

    const PROJECT: &str = "2a325cff-858d-445f-8980-2b47e7c35761";
    const THREAD: &str = "83bd83b8-6bcb-4f59-861e-82a56ce12f59";
    const TARGET: &str = "d8b20a09-73bd-4da0-a5ee-f1bf45143ba6";
    let run = format!("orbit:{THREAD}:run:0");
    let status = json!({"action":"status","environmentId":ID,"threadId":THREAD});
    let fork = json!({"action":"fork","environmentId":ID,"threadId":THREAD,
        "sourcePoint":{"type":"run","runId":run},"clientRequestId":"peer-test-1"});
    let expected_status = status.clone();
    let expected_fork = fork.clone();
    let child_run = format!("orbit:{TARGET}:run:1");
    let merge = json!({"action":"merge_back","environmentId":ID,"threadId":TARGET,"targetThreadId":THREAD,
       "sourcePoint":{"type":"run","runId":child_run},"clientRequestId":"peer-test-2"});
    let expected_merge = merge.clone();
    let (reviewed, events) = mpsc::channel();
    let contacted = reviewed.clone();
    // Link, status, declined and approved fork, then declined and approved merge.
    let (origin, worker) = mock(3 + 5 + 2 + 5 + 2 + 5, move |_, path, _, body| {
        if path == "/.well-known/t3/environment" {
            contacted.send("identify").unwrap();
            return (
                200,
                String::new(),
                json!({"environmentId":ID,"orchestrationProtocolVersion":2}).to_string(),
            );
        }
        assert_eq!(path, "/mcp");
        let rpc: Value = serde_json::from_str(body).unwrap();
        assert_eq!(rpc["method"], "tools/call");
        let args = &rpc["params"]["arguments"];
        let result = match rpc["params"]["name"].as_str().unwrap() {
            "t3_environment_read" => {
                assert_eq!(args, &json!({"environmentId":ID}));
                contacted.send("read").unwrap();
                json!({"environmentId":ID,"label":"Office","contextTransfers":{"projectId":PROJECT},"contextMerge":{"projectId":PROJECT}})
            }
            "t3_thread_transfer" if args == &expected_status => {
                contacted.send("status").unwrap();
                json!({"transfers":[]})
            }
            "t3_thread_transfer" if args == &expected_merge => {
                contacted.send("merge").unwrap();
                json!({"sequence":13,"targetThreadId":THREAD})
            }
            "t3_thread_transfer" => {
                assert_eq!(args, &expected_fork);
                contacted.send("fork").unwrap();
                json!({"sequence":12,"targetThreadId":TARGET})
            }
            name => panic!("Unexpected peer operation {name}"),
        };
        (
            200,
            String::new(),
            json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"structuredContent":result,"content":[]}})
                .to_string(),
        )
    });
    with_history(
        InteractionMode::Default,
        true,
        |root, project| signed_peer(root, project, "office", &origin),
        |window, caller, key, _| {
            let (peer, _provider) = UnixStream::pair().unwrap();
            let feed = window.feed();
            let desktop = window.clone();
            let reviews = thread::spawn(move || {
                let mut details = Vec::new();
                while let Ok(event) = feed.recv_blocking() {
                    let Feed::DesktopTool { id, action, .. } = event else {
                        continue;
                    };
                    let DesktopAction::PeerLink(review) = action else {
                        reviewed.send("unexpected review").unwrap();
                        desktop.answer_desktop_tool(id, Err("Unexpected review".into()));
                        continue;
                    };
                    details.push(review.details);
                    let allow = matches!(details.len(), 1 | 3 | 5);
                    reviewed
                        .send(if allow { "allow" } else { "decline" })
                        .unwrap();
                    desktop.answer_desktop_tool(id, Ok(Value::Bool(allow)));
                }
                details
            });
            let call = |name: &str, args: Value| -> Result<Value, String> {
                let tool: Tool = serde_json::from_value(json!({"name":name,"arguments":args}))
                    .map_err(|err| err.to_string())?;
                let tool: Tool =
                    serde_json::from_value(serde_json::to_value(tool).unwrap()).unwrap();
                let Reply::Tool(result) = tool.run(caller, key, "test", Some(&peer))? else {
                    panic!("Unexpected reply")
                };
                Ok(result)
            };
            let transfer = |args| call("t3_thread_transfer", args);
            let observed = || events.try_iter().collect::<Vec<_>>();
            let link = call("t3_environment_link", json!({"hint":"office"})).unwrap();
            assert_eq!(link["environmentId"], ID);
            assert_eq!(observed(), ["identify", "allow", "identify", "read"]);

            let mut invalid = fork.clone();
            invalid["sourcePoint"]["runId"] = json!(THREAD);
            assert!(transfer(invalid).is_err());
            let mut extra = fork.clone();
            extra["messages"] = json!([{"role":"user","text":"Unreviewed text"}]);
            assert!(transfer(extra).is_err());
            assert!(observed().is_empty());

            assert_eq!(transfer(status).unwrap()["transfers"], json!([]));
            assert_eq!(
                observed(),
                ["identify", "read", "identify", "read", "status"]
            );
            assert_eq!(transfer(fork.clone()).unwrap()["status"], "declined");
            assert_eq!(observed(), ["identify", "read", "decline"]);
            let receipt = transfer(fork).unwrap();
            assert_eq!(receipt["sequence"], 12);
            assert_eq!(receipt["targetThreadId"], TARGET);
            assert_eq!(
                observed(),
                ["identify", "read", "allow", "identify", "read", "fork"]
            );

            assert_eq!(transfer(merge.clone()).unwrap()["status"], "declined");
            assert_eq!(observed(), ["identify", "read", "decline"]);
            assert_eq!(transfer(merge).unwrap()["targetThreadId"], THREAD);
            assert_eq!(
                observed(),
                ["identify", "read", "allow", "identify", "read", "merge"]
            );
            drop(window.feed());
            let details = reviews.join().unwrap();
            assert_eq!(details.len(), 5);
            for review in &details[3..] {
                assert!(review.contains(&child_run));
                assert!(review.contains(THREAD));
                assert!(review.contains("peer-test-2"));
            }
            for review in &details[1..3] {
                assert!(review.contains(&run));
                assert!(review.replace(&run, "").contains(THREAD));
            }
        },
    );
    worker.join().unwrap();
}

#[test]
fn peer_reads_need_the_reviewed_gateway_and_never_fall_back() {
    // Only the public descriptor may be requested before approval.
    let (origin, worker) = mock(16, |_, path, headers, body| {
        let headers = headers.to_ascii_lowercase();
        if path == "/.well-known/t3/environment" {
            assert!(!headers.contains("authorization:"));
            return (
                200,
                String::new(),
                json!({"environmentId":ID,"orchestrationProtocolVersion":2}).to_string(),
            );
        }
        assert_eq!(path, "/mcp");
        assert!(headers.contains("authorization: bearer private-test-bearer"));
        let rpc: Value = serde_json::from_str(body).unwrap();
        let args = &rpc["params"]["arguments"];
        assert_eq!(rpc["method"], "tools/call");
        assert_eq!(args["environmentId"], ID);
        let result = match rpc["params"]["name"].as_str().unwrap() {
            "t3_environment_read" => {
                json!({"environmentId":ID,"label":"Office","platform":{"os":"linux","arch":"x64"}})
            }
            "t3_project_list" => json!({"projects":[{"id":"p","title":"Away"}],"nextCursor":null}),
            "t3_project_read" => {
                assert_eq!(args["projectId"], "p");
                json!({"id":"p","title":"Away"})
            }
            "t3_thread_list" => {
                assert_eq!(
                    args,
                    &json!({"environmentId":ID,"allProjects":true,"cursor":2})
                );
                json!({"threads":[{"threadId":"t"}]})
            }
            "t3_thread_read" => {
                assert_eq!(args["threadId"], "t");
                assert_eq!(args["afterPosition"], -1);
                json!({"thread":{"threadId":"t"},"items":[{"text":"From Office"}]})
            }
            name => panic!("Unexpected peer operation {name}"),
        };
        (200,String::new(),json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"structuredContent":result,"content":[]}}).to_string())
    });
    with_servers(
        InteractionMode::Default,
        |root, project| signed_peer(root, project, "office", &origin),
        |window, caller, key, profile| {
            let (peer, _provider) = UnixStream::pair().unwrap();
            let feed = window.feed();
            let desktop = window.clone();
            let reviews = thread::spawn(move || {
                let mut count = 0;
                while let Ok(event) = feed.recv_blocking() {
                    let Feed::DesktopTool {
                        id,
                        action: DesktopAction::PeerLink(review),
                        ..
                    } = event
                    else {
                        continue;
                    };
                    count += 1;
                    assert!(review.details.contains(ID) && review.details.contains("office"));
                    assert!(!review.details.contains("private-test-bearer"));
                    desktop.answer_desktop_tool(id, Ok(Value::Bool(count != 1)));
                }
                count
            });
            let call = |name: &str, args: Value, session: &str| -> Result<Value, String> {
                let tool: Tool =
                    serde_json::from_value(json!({"name":name,"arguments":args})).unwrap();
                let tool: Tool =
                    serde_json::from_value(serde_json::to_value(tool).unwrap()).unwrap();
                let Reply::Tool(value) = tool.run(caller, session, "test", Some(&peer))? else {
                    panic!("Unexpected reply")
                };
                assert!(!value.to_string().contains("private-test-bearer"));
                assert!(!value.to_string().contains(&origin));
                Ok(value)
            };
            let read = || call("t3_environment_read", json!({"environmentId":ID}), key);
            let link = || {
                call(
                    "t3_environment_link",
                    json!({"hint":"office","requestedAccess":"read-only"}),
                    key,
                )
            };
            let unlink = || call("t3_environment_unlink", json!({"environmentId":ID}), key);
            assert!(read().is_err());
            assert!(call("t3_environment_link", json!({"hint":"unknown"}), key).is_err());
            assert_eq!(link().unwrap()["status"], "declined");
            assert!(read().is_err());
            assert_eq!(link().unwrap()["environmentId"], ID);
            assert!(
                call(
                    "t3_environment_read",
                    json!({"environmentId":ID}),
                    "other-agent"
                )
                .is_err()
            );
            assert_eq!(
                call("t3_environment_read", json!({}), key).unwrap()["capabilities"]["peerForwarding"],
                true
            );
            let list = call("t3_environment_links", json!({}), key).unwrap();
            assert_eq!(list["links"][0]["status"], "reachable");
            assert_eq!(list["links"][0]["access"], "read-only");
            assert_eq!(read().unwrap()["label"], "Office");
            assert_eq!(
                call("t3_project_list", json!({"environmentId":ID}), key).unwrap()["projects"][0]["id"],
                "p"
            );
            assert_eq!(
                call(
                    "t3_project_read",
                    json!({"environmentId":ID,"projectId":"p"}),
                    key
                )
                .unwrap()["title"],
                "Away"
            );
            assert_eq!(
                call(
                    "t3_thread_list",
                    json!({"environmentId":ID,"allProjects":true,"cursor":2}),
                    key
                )
                .unwrap()["threads"][0]["threadId"],
                "t"
            );
            assert_eq!(
                call(
                    "t3_thread_read",
                    json!({"environmentId":ID,"threadId":"t","afterPosition":-1}),
                    key
                )
                .unwrap()["items"][0]["text"],
                "From Office"
            );
            assert!(
                call(
                    "t3_thread_read",
                    json!({"environmentId":ID,"threadId":caller.id(),"turn":1}),
                    key
                )
                .is_err()
            );
            assert_eq!(
                unlink().unwrap(),
                json!({"environmentId":ID,"removed":true,"endedThere":false})
            );
            assert_eq!(unlink().unwrap()["removed"], false);
            assert!(read().is_err());
            assert!(
                call("t3_environment_links", json!({}), key).unwrap()["links"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
            assert!(
                Config::read(profile)
                    .unwrap()
                    .effective(Some(&caller.slot.space))
                    .servers["office"]
                    .enabled
            );
            drop(window.feed());
            assert_eq!(reviews.join().unwrap(), 3);
        },
    );
    worker.join().unwrap();
}

#[test]
fn peer_handoff_reviews_only_the_selected_child_and_binds_retries_to_its_id() {
    use crate::{
        engine::cli::tools::independent,
        history::{ContextTransfer, Delegation, Parent, Record, TransferState, Visibility},
        thread::Action,
    };
    use globe_core::{
        runtime::Permissions,
        session::{ImportedItem, Outcome},
    };
    use std::sync::{Arc, OnceLock, mpsc};

    const PROJECT: &str = "2a325cff-858d-445f-8980-2b47e7c35761";
    let source = Arc::new(OnceLock::<String>::new());
    let identity = source.clone();
    let (sent, imports) = mpsc::channel();
    let recipient = uuid::Uuid::new_v4();
    let first = OnceLock::new();
    // Link, one invalidated review, then three complete handoffs.
    let (origin, worker) = mock(20, move |_, path, _, body| {
        if path == "/.well-known/t3/environment" {
            return (
                200,
                String::new(),
                json!({"environmentId":ID,"orchestrationProtocolVersion":2}).to_string(),
            );
        }
        let rpc: Value = serde_json::from_str(body).unwrap();
        let args = &rpc["params"]["arguments"];
        let result = match rpc["params"]["name"].as_str().unwrap() {
            "t3_environment_read" => json!({"environmentId":ID,"label":"Office",
                "handoff":{"sourceEnvironmentId":identity.get().unwrap(),"projectId":PROJECT}}),
            "t3_thread_import" => {
                sent.send(args.clone()).unwrap();
                let created = first.set(args["source"].clone()).is_ok()
                    || first.get().unwrap() != &args["source"];
                json!({"projectId":PROJECT,"threadId":recipient,"runId":null,"created":created})
            }
            _ => panic!("unexpected peer operation"),
        };
        (
            200,
            String::new(),
            json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"structuredContent":result}})
                .to_string(),
        )
    });
    super::super::tests::with_history(
        InteractionMode::Default,
        true,
        |root, project| {
            signed_peer(root, project, "office", &origin);
            source
                .set(format!(
                    "orbit-{}",
                    crate::identity::project(root, project).unwrap()
                ))
                .unwrap();
        },
        |window, caller, key, _| {
            let (socket, _provider) = UnixStream::pair().unwrap();
            let call = |name: &str, args: Value| -> Result<Value, String> {
                let tool: Tool = serde_json::from_value(json!({"name":name,"arguments":args}))
                    .map_err(|err| err.to_string())?;
                let tool: Tool =
                    serde_json::from_value(serde_json::to_value(tool).unwrap()).unwrap();
                let Reply::Tool(result) = tool.run(caller, key, "test", Some(&socket))? else {
                    panic!()
                };
                Ok(result)
            };
            let handoff = |id: &str| {
                call(
                    "t3_thread_handoff",
                    json!({"threadId":id,"environmentId":ID}),
                )
            };
            let project = caller.read(|t| t.record().project.clone());
            let child = |owner: &str| {
                let mut record = Record::new(project.clone());
                record.history_off = false;
                record.parent = Some(Parent {
                    thread: owner.into(),
                    turn: 0,
                    first: record.id.clone(),
                    delegation: Some(Delegation {
                        run_id: "private-task".into(),
                        shared_root: None,
                    }),
                    side_chat: None,
                    side_context: None,
                });
                record.title = "Copied conversation".into();
                record.draft = "private-draft".into();
                record
                    .session
                    .import_exchange("Review it".into(), "Looks good.".into());
                record
            };
            let adopt = |record| caller.engine.adopt(record, Default::default());
            let mut selected = child(caller.id());
            selected.session.import_turn(
                "private-partial".into(),
                [ImportedItem::Text("Not done".into())],
                Outcome::Interrupted,
            );
            selected
                .session
                .import_exchange("private-input".into(), "Bearer private-value".into());
            selected
                .session
                .import_exchange("private-hidden".into(), "Zero\u{2060}width".into());
            let selected = adopt(selected);
            let mut fork = child(caller.id());
            fork.title = "private-inherited-title".into();
            fork.parent.as_mut().unwrap().delegation = None;
            fork.parent.as_mut().unwrap().turn = 1;
            fork.session = Default::default();
            fork.session
                .import_exchange("private-parent".into(), "private-reply".into());
            let mut ordinary = fork.clone();
            ordinary
                .session
                .import_exchange("Another conversation".into(), "private-ordinary".into());
            let ordinary = adopt(ordinary);
            fork.id = uuid::Uuid::new_v4().to_string();
            let receipt = independent::receipt(caller, "fork", true, &"fixture").unwrap();
            fork.transfers.insert(
                receipt.encode().unwrap(),
                ContextTransfer {
                    source: caller.id().into(),
                    source_run: "private-run".into(),
                    turn: 0,
                    sequence: fork.session.event_count(),
                    checkout: None,
                    state: TransferState::Fork { native: false },
                },
            );
            let inherited_only = adopt(fork.clone());
            fork.id = uuid::Uuid::new_v4().to_string();
            fork.session
                .import_exchange("Review it".into(), "Looks good.".into());
            let fork = adopt(fork);

            let feed = window.feed();
            let desktop = window.clone();
            let requester = caller.id().to_owned();
            let reviewed = selected.clone();
            let fork_id = fork.id().to_owned();
            let reviews = thread::spawn(move || {
                let mut count = 0;
                while let Ok(event) = feed.recv_blocking() {
                    let Feed::DesktopTool { id, thread, action } = event else {
                        continue;
                    };
                    assert_eq!(thread, requester);
                    match action {
                        DesktopAction::PeerLink(_) => (),
                        DesktopAction::PeerHandoff {
                            source_thread,
                            title,
                            copy,
                            ..
                        } => {
                            count += 1;
                            assert_eq!(
                                source_thread,
                                if count == 4 {
                                    fork_id.as_str()
                                } else {
                                    reviewed.id()
                                }
                            );
                            assert_eq!(title, "Copied conversation");
                            assert_eq!(copy.turns.len(), 1);
                            assert_eq!(copy.turns[0].user, "Review it");
                            assert_eq!(copy.turns[0].assistant, "Looks good.");
                            if count == 1 {
                                reviewed
                                    .desk(Action::Rename("Changed during review".into()))
                                    .unwrap();
                            }
                        }
                        _ => panic!("unexpected review"),
                    }
                    desktop.answer_desktop_tool(id, Ok(Value::Bool(true)));
                }
                count
            });
            call("t3_environment_link", json!({"hint":"office"})).unwrap();
            assert!(call("t3_thread_handoff", json!({"threadId":null})).is_err());
            for inaccessible in [ordinary, inherited_only, adopt(child(selected.id()))] {
                assert!(handoff(inaccessible.id()).is_err());
            }
            let mut blocked = child(caller.id());
            blocked.history_off = true;
            assert!(handoff(adopt(blocked).id()).is_err());
            let mut unrelated = child(caller.id());
            unrelated.project = project.join("other");
            assert!(handoff(adopt(unrelated).id()).is_err());
            let mut archived = child(caller.id());
            archived.visibility = Visibility::Archived;
            assert!(handoff(adopt(archived).id()).is_err());
            let mut elevated = child(caller.id());
            elevated.permissions = Permissions::Bypass;
            assert!(handoff(adopt(elevated).id()).is_err());
            let mut busy = child(caller.id());
            busy.session.apply(globe_core::session::Event::Sent(
                globe_core::session::Command::Prompt("private-running".into()),
            ));
            assert!(handoff(adopt(busy).id()).is_err());
            assert!(handoff(selected.id()).is_err());
            assert!(imports.try_recv().is_err());
            selected
                .desk(Action::Rename("Copied conversation".into()))
                .unwrap();
            handoff(selected.id()).unwrap();
            let retry = handoff(selected.id()).unwrap();
            assert!(retry["message"].as_str().unwrap().contains("already"));
            handoff(fork.id()).unwrap();
            drop(window.feed());
            assert_eq!(reviews.join().unwrap(), 4);
            let copies: Vec<_> = imports.try_iter().collect();
            assert_eq!(copies.len(), 3);
            assert_eq!(copies[0]["source"]["threadId"], selected.id());
            assert_eq!(copies[0]["source"], copies[1]["source"]);
            assert_eq!(copies[2]["source"]["threadId"], fork.id());
            assert_ne!(
                copies[0]["source"]["handoffId"],
                copies[2]["source"]["handoffId"]
            );
            for copy in copies {
                assert_eq!(copy["source"]["environmentId"], *source.get().unwrap());
                assert_eq!(copy["projectId"], PROJECT);
                assert_eq!(copy["title"], "Copied conversation");
                assert_eq!(copy["messages"].as_array().unwrap().len(), 2);
                assert_eq!(copy["messages"][0]["text"], "Review it");
                assert_eq!(copy["messages"][1]["text"], "Looks good.");
                let wire = copy.to_string();
                assert!(
                    !wire.contains("private-")
                        && !wire.contains(caller.id())
                        && !wire.contains("Inspect the host")
                );
            }
        },
    );
    worker.join().unwrap();
}

#[test]
fn peer_reads_stop_at_a_replaced_server_or_revoked_project_grant() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let phase = Arc::new(AtomicUsize::new(0));
    let server = phase.clone();
    let (origin, worker) = mock(8, move |_, path, headers, _| {
        let phase = server.load(Ordering::SeqCst);
        let body = if path == "/.well-known/t3/environment" {
            assert!(!headers.to_ascii_lowercase().contains("authorization:"));
            let id = if phase == 1 {
                "orbit-9d17ccf1-b57c-480d-9bbc-6bf9d0aab7dd"
            } else {
                ID
            };
            json!({"environmentId":id,"orchestrationProtocolVersion":2})
        } else {
            assert_ne!(
                phase, 1,
                "a changed server received an authenticated request"
            );
            let label = if phase == 2 {
                "private-test-bearer"
            } else {
                "Office"
            };
            let id = if phase == 3 { "local" } else { ID };
            json!({"jsonrpc":"2.0","id":1,"result":{"structuredContent":{"environmentId":id,"label":label}}})
        };
        (200, String::new(), body.to_string())
    });
    with_servers(
        InteractionMode::Default,
        |root, project| signed_peer(root, project, "office", &origin),
        |window, caller, key, profile| {
            let (socket, _provider) = UnixStream::pair().unwrap();
            let feed = window.feed();
            let desktop = window.clone();
            let review = thread::spawn(move || {
                while let Ok(event) = feed.recv_blocking() {
                    if let Feed::DesktopTool {
                        id,
                        action: DesktopAction::PeerLink(_),
                        ..
                    } = event
                    {
                        desktop.answer_desktop_tool(id, Ok(Value::Bool(true)));
                        break;
                    }
                }
            });
            let call = |name: &str, args: Value| {
                let tool: Tool =
                    serde_json::from_value(json!({"name":name,"arguments":args})).unwrap();
                tool.run(caller, key, "test", Some(&socket))
            };
            call(
                "t3_environment_link",
                json!({"hint":"office","environmentId":ID}),
            )
            .unwrap();
            review.join().unwrap();
            let read = || call("t3_environment_read", json!({"environmentId":ID}));
            for step in 1..=3 {
                phase.store(step, Ordering::SeqCst);
                let Err(message) = read() else {
                    panic!("disclosed an unverified peer response")
                };
                assert!(!message.contains("private-test-bearer"));
            }
            let before = Config::read(profile).unwrap();
            let mut next = before.clone();
            next.remove(Some(&caller.slot.space), "office");
            crate::mcp_gateway::save(profile, &before, &next).unwrap();
            assert!(read().is_err());
        },
    );
    worker.join().unwrap();
}

#[test]
fn peer_link_cannot_outlive_its_requesting_agent_permission() {
    use crate::thread::Action;
    use globe_core::runtime::Permissions;
    let (origin, worker) = mock(1, |_, path, headers, _| {
        assert_eq!(path, "/.well-known/t3/environment");
        assert!(!headers.to_ascii_lowercase().contains("authorization:"));
        (
            200,
            String::new(),
            json!({"environmentId":ID,"orchestrationProtocolVersion":2}).to_string(),
        )
    });
    with_servers(
        InteractionMode::Default,
        |root, project| signed_peer(root, project, "office", &origin),
        |window, caller, key, _| {
            let (socket, _provider) = UnixStream::pair().unwrap();
            let feed = window.feed();
            let desktop = window.clone();
            let requester = caller.clone();
            let review = thread::spawn(move || {
                while let Ok(event) = feed.recv_blocking() {
                    if let Feed::DesktopTool {
                        id,
                        action: DesktopAction::PeerLink(_),
                        ..
                    } = event
                    {
                        requester
                            .desk(Action::ChangePermissionsAtTheComputer(Permissions::Manual))
                            .unwrap();
                        requester
                            .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
                            .unwrap();
                        desktop.answer_desktop_tool(id, Ok(Value::Bool(true)));
                        return;
                    }
                }
                panic!("no peer review");
            });
            let tool: Tool = serde_json::from_value(
                json!({"name":"t3_environment_link","arguments":{"hint":"office"}}),
            )
            .unwrap();
            assert!(tool.run(caller, key, "test", Some(&socket)).is_err());
            drop(window.feed());
            review.join().unwrap();
            use globe_core::{
                runtime::Update,
                session::{Event, Outcome},
            };
            let agent = caller.read(|t| t.agent().unwrap());
            assert!(caller.receive(
                agent,
                std::iter::once(Update::Event(Event::TurnFinished {
                    outcome: Outcome::Completed,
                }))
            ));
            assert!(caller.read(|t| t.agent().is_none()));
            caller.desk(Action::Submit("Start fresh".into())).unwrap();
            assert!(
                caller
                    .read(|t| t.agent().is_some_and(|id| id != agent) && t.peer_access().is_some())
            );
        },
    );
    worker.join().unwrap();
}

#[test]
fn peer_handoff_reviews_each_exact_copy_and_only_sends_completed_exchanges() {
    use super::super::tests::with_history;
    use globe_core::{
        runtime::Update,
        session::{Command, Event, Outcome, SessionId},
    };
    use std::sync::{Arc, OnceLock};
    const PROJECT: &str = "2a325cff-858d-445f-8980-2b47e7c35761";
    const DRAFT: &str = "Check the desktop build.\n  Report any warnings.";
    const REVISED: &str = "Check the desktop build.\n Report any warnings.";
    let source = Arc::new(OnceLock::<String>::new());
    let identity = source.clone();
    let imported = OnceLock::<Value>::new();
    let recipient = uuid::Uuid::new_v4();
    let (origin, worker) = mock(42, move |_, path, headers, body| {
        if path == "/.well-known/t3/environment" {
            assert!(!headers.to_ascii_lowercase().contains("authorization:"));
            return (
                200,
                String::new(),
                json!({"environmentId":ID,"orchestrationProtocolVersion":2}).to_string(),
            );
        }
        assert_eq!(path, "/mcp");
        let source = identity.get().unwrap();
        let rpc: Value = serde_json::from_str(body).unwrap();
        let args = &rpc["params"]["arguments"];
        assert_eq!(args["environmentId"], ID);
        let result = match rpc["params"]["name"].as_str().unwrap() {
            "t3_environment_read" => {
                assert!(!body.contains("desktop build"));
                json!({"environmentId":ID,"label":"Office","handoff":{"sourceEnvironmentId":source,"projectId":PROJECT},"handoffContinuation":"draft","handoffPatch":"draft","handoffRepositories":"draft"})
            }
            "t3_thread_import" => {
                assert_eq!(args["source"]["environmentId"], *source);
                assert_eq!(args["projectId"], PROJECT);
                assert_eq!(args["title"], "Release notes");
                assert_eq!(args["messages"].as_array().unwrap().len(), 2);
                assert_eq!(args["messages"][0]["text"], "Check the build");
                assert_eq!(args["messages"][1]["text"], "It passed.");
                assert!(!body.contains("Inspect the host"));
                assert!(!body.contains("private-value"));
                if let Some(patch) = args.get("gitPatch") {
                    let diff = if let Some(parts) = patch["repositories"].as_array() {
                        assert_eq!(parts.len(), 2);
                        assert_eq!(parts[0]["repository"], "primary");
                        assert_eq!(parts[1]["repository"], "companion");
                        assert!(
                            parts[1]["diff"]
                                .as_str()
                                .unwrap()
                                .contains("+checked again")
                        );
                        assert!(!body.contains("/companion"));
                        &parts[0]["diff"]
                    } else {
                        &patch["diff"]
                    }
                    .as_str()
                    .unwrap();
                    assert!(diff.contains("+approved"));
                    assert!(diff.contains("+new content"));
                    assert!(!body.contains("not selected"));
                    assert_eq!(args["continuationPrompt"], DRAFT);
                    assert_ne!(
                        imported.get().unwrap()["handoffId"],
                        args["source"]["handoffId"]
                    );
                    json!({"projectId":PROJECT,"threadId":uuid::Uuid::new_v4(),"runId":null,"created":true})
                } else if args.get("continuationPrompt").is_none()
                    || args["continuationPrompt"] == REVISED
                {
                    assert_ne!(
                        imported.get().unwrap()["handoffId"],
                        args["source"]["handoffId"]
                    );
                    json!({"projectId":PROJECT,"threadId":uuid::Uuid::new_v4(),"runId":null,"created":true})
                } else {
                    assert_eq!(args["continuationPrompt"], DRAFT);
                    if imported.set(args["source"].clone()).is_ok() {
                        // The import committed, but the proxy lost its reply.
                        return (502, String::new(), String::new());
                    }
                    assert_eq!(imported.get().unwrap(), &args["source"]);
                    json!({"projectId":PROJECT,"threadId":recipient,"runId":null,"created":false})
                }
            }
            _ => panic!("unexpected peer request"),
        };
        (200,String::new(),json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"structuredContent":result,"content":[]}}).to_string())
    });
    with_history(
        InteractionMode::Default,
        true,
        |root, project| {
            signed_peer(root, project, "office", &origin);
            let cwd = root.with_file_name("project");
            let git = |args: &[&str]| {
                let result = std::process::Command::new("git")
                    .args([
                        "-c",
                        "user.name=Globe",
                        "-c",
                        "user.email=test@example.invalid",
                    ])
                    .args(args)
                    .current_dir(&cwd)
                    .output()
                    .unwrap();
                assert!(result.status.success());
            };
            git(&["init", "-b", "main"]);
            for name in ["selected", "other"] {
                std::fs::write(cwd.join(name), "before\n").unwrap();
            }
            git(&["add", "selected", "other"]);
            git(&["commit", "-m", "original"]);
            std::fs::write(cwd.join("new.txt"), "new content\n").unwrap();
            globe_testing::make_shareable(cwd.join("new.txt"));
            git(&["add", "new.txt"]);
            std::fs::write(cwd.join("selected"), "first\n").unwrap();
            std::fs::write(cwd.join("other"), "not selected\n").unwrap();
            source
                .set(format!(
                    "orbit-{}",
                    crate::identity::project(root, project).unwrap()
                ))
                .unwrap();
        },
        |window, caller, key, profile| {
            use globe_core::{git::Workspace, runtime::repositories::Approval};
            let project = profile.with_file_name("project");
            let selected = project.join("selected");
            let repo = profile.with_file_name("companion");
            let status = std::process::Command::new("git")
                .args(["clone", "--local", "--no-hardlinks"])
                .arg(&project)
                .arg(&repo)
                .output()
                .unwrap();
            assert!(status.status.success());
            let grant = Approval::new(&project, &Workspace::repository(&repo).unwrap()).unwrap();
            let config = profile.join("spaces.json");
            let mut settings: Value =
                serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
            settings["projects"][0]["profile"] =
                json!({"trackedRepositories":[repo],"agentRepositories":[grant]});
            std::fs::write(config, settings.to_string()).unwrap();
            let companion = repo.join("selected");
            std::fs::write(
                &companion,
                "other checkout
",
            )
            .unwrap();
            let (peer, _provider) = UnixStream::pair().unwrap();
            let feed = window.feed();
            let desktop = window.clone();
            let reviews = thread::spawn(move || {
                let mut count = 0;
                let mut picks = 0;
                while let Ok(event) = feed.recv_blocking() {
                    let Feed::DesktopTool { id, action, .. } = event else {
                        continue;
                    };
                    let wire = serde_json::to_value(&action).unwrap();
                    if let Some(picker) = wire.get("PeerDestination") {
                        assert_eq!(picker["choices"].as_array().unwrap().len(), 1);
                        assert!(picker["choices"][0].as_str().unwrap().contains("office"));
                        assert!(!wire.to_string().contains("private-test-bearer"));
                        assert!(!wire.to_string().contains("Check the build"));
                        picks += 1;
                        let answer = match picks {
                            1 => Value::Bool(false),
                            2 => json!(1),
                            3 => json!(0),
                            _ => panic!("unexpected picker"),
                        };
                        desktop.answer_desktop_tool(id, Ok(answer));
                        continue;
                    }
                    let allow = match action {
                        DesktopAction::PeerLink(_) => true,
                        DesktopAction::PeerHandoff {
                            destination,
                            title,
                            copy,
                            continuation_prompt,
                            has_patch,
                            ..
                        } => {
                            assert!(destination.contains(ID) && destination.contains(PROJECT));
                            assert_eq!(title, "Release notes");
                            assert_eq!(copy.turns.len(), 1);
                            assert_eq!(copy.turns[0].user, "Check the build");
                            count += 1;
                            assert_eq!(has_patch, count >= 6);
                            if has_patch {
                                let draft = continuation_prompt.unwrap();
                                assert!(draft.starts_with(DRAFT));
                                if count >= 8 {
                                    assert!(
                                        draft.contains("companion")
                                            && !draft.contains("/companion")
                                    );
                                    assert!(draft.contains(if count == 8 {
                                        "+other checkout"
                                    } else {
                                        "+checked again"
                                    }));
                                    if count == 8 {
                                        std::fs::write(
                                            &companion,
                                            "checked again
",
                                        )
                                        .unwrap();
                                    }
                                } else {
                                    assert!(draft.contains("Proposed Git patch against "));
                                }
                                assert!(draft.contains(if count == 6 {
                                    "+first"
                                } else {
                                    "+approved"
                                }));
                                assert!(draft.contains("+new content"));
                                assert!(!draft.contains("not selected"));
                                if count == 6 {
                                    std::fs::write(&selected, "approved\n").unwrap();
                                }
                                desktop.answer_desktop_tool(id, Ok(json!(true)));
                                continue;
                            }
                            let expected = match count {
                                4 => Some(REVISED),
                                5 => None,
                                _ => Some(DRAFT),
                            };
                            assert_eq!(continuation_prompt.as_deref(), expected);
                            count >= 2
                        }
                        _ => panic!("unexpected review"),
                    };
                    desktop.answer_desktop_tool(id, Ok(Value::Bool(allow)));
                }
                count
            });
            let call = |name: &str, args: Value| -> Result<Value, String> {
                let tool: Tool =
                    serde_json::from_value(json!({"name":name,"arguments":args})).unwrap();
                let tool: Tool =
                    serde_json::from_value(serde_json::to_value(tool).unwrap()).unwrap();
                let Reply::Tool(result) = tool.run(caller, key, "test", Some(&peer))? else {
                    panic!()
                };
                Ok(result)
            };
            assert!(call("t3_thread_handoff", json!({"environmentId":ID})).is_err());
            let cancelled = call("t3_thread_handoff", json!({})).unwrap();
            assert_eq!(cancelled["status"], "declined");
            assert!(call("t3_thread_handoff", json!({})).is_err());
            for invalid in [" ", "/clear", "Bearer private-value"] {
                assert!(call("t3_thread_handoff", json!({"continuationPrompt":invalid})).is_err());
            }
            let declined = call("t3_thread_handoff", json!({"continuationPrompt":DRAFT})).unwrap();
            assert!(declined["message"].as_str().unwrap().contains("declined"));
            let handoff = || {
                call(
                    "t3_thread_handoff",
                    json!({"environmentId":ID,"projectId":PROJECT,"continuationPrompt":DRAFT}),
                )
            };
            let lost = handoff().unwrap_err();
            assert!(lost.contains("could not confirm") && !lost.contains(DRAFT));
            let agent = caller.read(|t| t.agent().unwrap());
            assert!(
                caller.receive(
                    agent,
                    [
                        Event::TurnFinished {
                            outcome: Outcome::Interrupted,
                        },
                        Event::Sent(Command::Prompt("Retry the copy".into())),
                        Event::TurnStarted {
                            session: SessionId::new("test"),
                            model: "fixture".into(),
                            cwd: "/".into(),
                        },
                    ]
                    .into_iter()
                    .map(Update::Event)
                )
            );
            assert!(handoff().is_err());
            call("t3_environment_link", json!({"hint":"office"})).unwrap();
            let recovered = handoff().unwrap();
            assert_eq!(recovered["state"], "proposed");
            let message = recovered["message"].as_str().unwrap();
            assert!(message.contains(&recipient.to_string()) && message.contains("already"));
            assert!(!message.contains("idle"));
            let updated = call("t3_thread_handoff", json!({"continuationPrompt":REVISED})).unwrap();
            assert!(
                updated["message"]
                    .as_str()
                    .unwrap()
                    .contains("unsent draft")
            );
            let plain = call("t3_thread_handoff", json!({})).unwrap();
            assert!(!plain["message"].as_str().unwrap().contains("draft"));
            let patch = || {
                call(
                    "t3_thread_handoff",
                    json!({"patchPaths":["selected"],"newFilePaths":["new.txt"],"continuationPrompt":DRAFT}),
                )
            };
            assert!(patch().is_err());
            assert!(
                patch().unwrap()["message"]
                    .as_str()
                    .unwrap()
                    .contains("unsent draft")
            );
            let multiple = || {
                call(
                    "t3_thread_handoff",
                    json!({"patchPaths":["selected"],"newFilePaths":["new.txt"],"repositoryPatches":[{"repository":repo,"patchPaths":["selected"]}],"continuationPrompt":DRAFT}),
                )
            };
            assert!(multiple().unwrap_err().contains("changed during review"));
            assert!(
                multiple().unwrap()["message"]
                    .as_str()
                    .unwrap()
                    .contains("unsent draft")
            );
            drop(window.feed());
            assert_eq!(reviews.join().unwrap(), 9);
        },
    );
    worker.join().unwrap();
}
