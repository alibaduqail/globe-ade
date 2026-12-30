use super::*;
use crate::projection;
use globe_engine::models::LocalAgent;
use rustix::fs::{Mode, OFlags, open};
use std::io::Write;

async fn shared_acp(host: &Host) -> (Shared, ThreadHandle, Value, fs::File) {
    let (shared, thread, mut launch, release) =
        start_acp(host, false, InteractionMode::Default).await;
    (shared, thread, launch["modelSelection"].take(), release)
}

async fn start_acp(
    host: &Host,
    images: bool,
    interaction: InteractionMode,
) -> (Shared, ThreadHandle, Value, fs::File) {
    start_command(host, "agent", images, interaction).await
}

async fn start_command(
    host: &Host,
    program: &str,
    images: bool,
    interaction: InteractionMode,
) -> (Shared, ThreadHandle, Value, fs::File) {
    let path = host.dir.path().join(program);
    let gate = host.space.root.join("release");
    assert!(
        std::process::Command::new("/usr/bin/mkfifo")
            .arg(&gate)
            .status()
            .unwrap()
            .success()
    );
    let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let release = fs::File::from(open(gate, flags, Mode::empty()).unwrap());
    globe_testing::script(
        &path,
        &r#"#!/bin/sh
set -eu
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> received; }
recv
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"promptCapabilities":{"image":IMAGES}}}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"private","modes":{"currentModeId":"ACTIVE","availableModes":[{"id":"plan","name":"Plan"},{"id":"default","name":"Build"}]},"models":{"currentModelId":"small","availableModels":[{"modelId":"small"},{"modelId":"large"}]}}}'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{}}'
recv
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"private","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Working"}}}}'
IFS= read -r signal < release
if [ "$signal" != finish ]; then recv; fi
if [ "$signal" = restart ]; then
  echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}'
else
  echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
fi
recv
echo '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}'
recv
echo '{"jsonrpc":"2.0","id":5,"result":{"stopReason":"end_turn"}}'
recv
"#.replace("IMAGES", &images.to_string()).replace("ACTIVE", if interaction == InteractionMode::Plan { "plan" } else { "default" }),
    );
    let mut agent = LocalAgent::new(
        "Local".into(),
        path,
        vec![],
        vec!["small".into(), "large".into()],
    )
    .unwrap();
    agent.set_shared(true);
    agent.set_plan_support(interaction == InteractionMode::Plan);
    let mut catalog = host.engine.models();
    catalog.set_local_agents(vec![agent.clone()]);
    host.engine.set_models(catalog);
    let shared = lease(&host.engine, &host.space);
    let model =
        json!({"instanceId":ids::agent_instance(&shared.environment, &agent.id()),"model":"large"});
    let mut initial = host.payload("Start");
    initial["interactionMode"] = json!(interaction);
    initial["modelSelection"] = model;
    if images {
        let correlation = Uuid::new_v4().to_string();
        initial["threadId"] = json!(correlation);
        initial["initialMessage"]["attachments"] = upload(&shared, &correlation, "first").await;
    }
    let id = super::super::launch(&shared, &host.space, initial.clone())
        .await
        .unwrap();
    let thread = host.engine.thread(&id).unwrap();
    let wake = thread.wake();
    while thread.read(|current| {
        current
            .record()
            .session
            .turns()
            .first()
            .is_none_or(|turn| turn.items.is_empty())
    }) {
        wake.recv().await.unwrap();
    }
    (shared, thread, initial, release)
}

#[test]
fn shared_acp_plan_refusal_keeps_the_draft_and_never_retries_as_default() {
    run(async {
        for refused in [false, true] {
            let host = Host::new();
            let path = host.dir.path().join("agent");
            let mode = if refused {
                r#"echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s","modes":{"currentModeId":"build","availableModes":[{"id":"build","name":"Build"},{"id":"plan","name":"Plan"}]}}}'
recv
echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32602,"message":"Plan not available here"}}'"#
            } else {
                r#"echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s"}}'"#
            };
            globe_testing::script(
                &path,
                &format!(
                    r#"#!/bin/sh
set -eu
recv() {{ IFS= read -r msg; printf '%s\n' "$msg" >> received; }}
recv
echo '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":1}}}}'
recv
{mode}
recv
"#
                ),
            );
            let mut agent = LocalAgent::new("Planner".into(), path, vec![], vec![]).unwrap();
            agent.set_plan_support(true);
            agent.set_shared(true);
            let mut catalog = host.engine.models();
            catalog.set_local_agents(vec![agent.clone()]);
            host.engine.set_models(catalog);
            let shared = lease(&host.engine, &host.space);
            let mut request = host.payload("Propose only");
            let thread_id = Uuid::new_v4().to_string();
            request["threadId"] = json!(thread_id);
            request["interactionMode"] = json!("plan");
            request["modelSelection"] = json!({"instanceId":ids::agent_instance(&shared.environment, &agent.id()), "model":"default"});
            let mut reader = shared.clone();
            reader.access.operate = false;
            assert_eq!(
                super::super::launch(&reader, &host.space, request.clone()).await,
                Err(Fault::Denied)
            );
            assert!(host.received().is_empty());
            let submit = || super::super::launch(&shared, &host.space, request.clone());
            assert_eq!(submit().await, Err(Fault::Unknown));
            assert_eq!(submit().await, Err(Fault::Unknown));
            let record = host.engine.thread(&thread_id).unwrap().record();
            assert_eq!(record.interaction, InteractionMode::Plan);
            assert_eq!(record.permissions, Permissions::Manual);
            assert!(record.unsent());
            assert_eq!(record.draft, "Propose only");
            let frames = host.received();
            assert_eq!(frames.len(), if refused { 3 } else { 2 });
            assert!(
                frames
                    .iter()
                    .all(|frame| frame["method"] != "session/prompt")
            );
        }
    });
}

#[test]
fn shared_acp_plan_queue_preserves_the_mode_until_the_host_explicitly_exits() {
    run(async {
        let mut host = Host::new();
        let (shared, thread, initial, mut release) =
            start_acp(&host, false, InteractionMode::Plan).await;
        let mut request = queue(&thread, "next", "Revise the proposal");
        request["modelSelection"] = initial["modelSelection"].clone();
        let snapshot = projection::snapshot(&shared, &thread, &host.space, true).unwrap();
        let turns = &snapshot["projection"]["providerSessions"][0]["capabilities"]["turns"];
        assert_eq!(turns["supportsQueuedMessages"], true);
        assert_eq!(turns["supportsSteeringByInterruptRestart"], true);
        super::super::dispatch(&shared, &host.space, request)
            .await
            .unwrap();
        assert!(
            thread
                .desk(Action::SetInteraction(InteractionMode::Default))
                .is_err()
        );
        writeln!(release, "finish").unwrap();
        until(&thread, State::Done).await;
        assert_eq!(
            host.received()[4]["params"]["prompt"][0]["text"],
            "Revise the proposal"
        );
        let id = thread.id().to_owned();
        let catalog = host.engine.models();
        shared.reads.finish();
        drop(shared);
        host.restart();
        host.engine.set_models(catalog);
        let reopened = host.engine.thread(&id).unwrap();
        let _ = reopened.opened().recv().await;
        assert_eq!(reopened.record().interaction, InteractionMode::Plan);
        assert_eq!(reopened.record().permissions, Permissions::Manual);
        assert!(reopened.record().resume(&reopened.choice()).is_some());
        reopened
            .desk(Action::SetInteraction(InteractionMode::Default))
            .unwrap();
        assert_eq!(reopened.record().interaction, InteractionMode::Default);
        assert!(reopened.record().resume(&reopened.choice()).is_none());
        assert_eq!(reopened.record().turn_count(), 2);
    });
}

fn restart(thread: &ThreadHandle, model: &Value, command: &str) -> Value {
    let mut request = send(thread, command, "Replace the proposal");
    request["modelSelection"] = model.clone();
    request["deliveryIntent"] = json!("restart");
    request["dispatchMode"] = json!({
        "type":"restart_active","targetRunId":thread.record().run_id(0)
    });
    request
}

#[test]
fn shared_acp_restart_cancels_once_and_runs_the_plan_replacement_first() {
    run(async {
        let mut host = Host::new();
        let (shared, thread, initial, mut release) =
            start_acp(&host, true, InteractionMode::Plan).await;
        let model = &initial["modelSelection"];
        let mut later = queue(&thread, "later", "Review last");
        later["modelSelection"] = model.clone();
        super::super::dispatch(&shared, &host.space, later)
            .await
            .unwrap();
        let mut stale = restart(&thread, model, "stale");
        stale["dispatchMode"]["targetRunId"] = json!(ids::run_at(thread.id(), 0, Some(1)));
        assert_eq!(
            super::super::dispatch(&shared, &host.space, stale).await,
            Err(Fault::Stale)
        );
        let mut request = restart(&thread, model, "replace");
        request["attachments"] = upload(&shared, thread.id(), "msg-replace").await;
        let submit = || super::super::dispatch(&shared, &host.space, request.clone());
        assert_eq!(zip(submit(), submit()).await, (Ok(()), Ok(())));
        assert_eq!(thread.queue().len(), 2);
        writeln!(release, "restart").unwrap();
        until(&thread, State::Done).await;
        assert_eq!(submit().await, Ok(()));
        let record = thread.record();
        assert_eq!(record.interaction, InteractionMode::Plan);
        assert_eq!(record.permissions, Permissions::Manual);
        assert_eq!(record.turn_count(), 3);
        assert_eq!(message_ids(&record)[&1], "msg-replace");
        assert_eq!(message_ids(&record)[&2], "msg-later");
        assert!(thread.queue().is_empty());
        let frames = host.received();
        assert_eq!(frames.len(), 7);
        assert_eq!(frames[4]["method"], "session/cancel");
        assert_eq!(frames[4]["params"], json!({"sessionId":"private"}));
        assert_eq!(frames[5]["method"], "session/prompt");
        assert_eq!(frames[5]["params"]["sessionId"], "private");
        assert_eq!(frames[5]["params"]["prompt"][0]["type"], "image");
        assert_eq!(
            frames[5]["params"]["prompt"][1]["text"],
            "Replace the proposal"
        );
        assert_eq!(frames[6]["params"]["prompt"][0]["text"], "Review last");
        shared.reads.finish();
        drop(shared);
        host.restart();
        assert_eq!(host.dispatch(request).await, Ok(()));
        assert_eq!(host.received(), frames);
    });
}

#[test]
fn shared_acp_restart_holds_when_the_agent_finished_without_cancelling() {
    run(async {
        let host = Host::new();
        let (shared, thread, model, mut release) = shared_acp(&host).await;
        let request = restart(&thread, &model, "late");
        let submit = || super::super::dispatch(&shared, &host.space, request.clone());
        submit().await.unwrap();
        writeln!(release, "already-finished").unwrap();
        until(&thread, State::Done).await;
        assert_eq!(submit().await, Ok(()));
        assert!(thread.queue().paused());
        assert_eq!(thread.queue().len(), 1);
        let frames = host.received();
        assert_eq!(frames.len(), 5);
        assert_eq!(frames[4]["method"], "session/cancel");
    });
}

#[test]
fn shared_acp_restart_holds_the_replacement_if_sharing_changes_during_save() {
    run(async {
        let host = Host::new();
        let (shared, thread, model, mut release) = shared_acp(&host).await;
        let mut image = restart(&thread, &model, "image");
        image["attachments"] = upload(&shared, thread.id(), "msg-image").await;
        assert_eq!(
            super::super::dispatch(&shared, &host.space, image).await,
            Err(Fault::Stale)
        );
        let request = restart(&thread, &model, "replace");
        let saving = host.engine.hold_steps();
        let submit = || super::super::dispatch(&shared, &host.space, request.clone());
        let mut receipt = std::pin::pin!(submit());
        assert!(poll_once(&mut receipt).await.is_none());
        assert_eq!(thread.queue().len(), 1);
        let original = host.engine.models();
        let mut private = original.clone();
        private.set_local_agents(vec![]);
        host.engine.set_models(private);
        host.engine.set_models(original);
        drop(saving);
        receipt.await.unwrap();
        assert_eq!(submit().await, Ok(()));
        assert_eq!(thread.state(), State::Running);
        assert!(thread.queue().paused());
        writeln!(release, "finish").unwrap();
        until(&thread, State::Done).await;
        assert_eq!(host.received().len(), 4);
        assert_eq!(thread.queue().len(), 1);
    });
}

#[test]
fn shared_acp_copilot_can_queue_but_cannot_restart_background_work() {
    run(async {
        let host = Host::new();
        let (shared, thread, initial, mut release) =
            start_command(&host, "copilot", false, InteractionMode::Default).await;
        let snapshot = projection::snapshot(&shared, &thread, &host.space, true).unwrap();
        let turns = &snapshot["projection"]["providerSessions"][0]["capabilities"]["turns"];
        assert_eq!(turns["supportsQueuedMessages"], true);
        assert_eq!(turns["supportsSteeringByInterruptRestart"], false);
        let request = restart(&thread, &initial["modelSelection"], "replace");
        assert_eq!(
            super::super::dispatch(&shared, &host.space, request).await,
            Err(Fault::Stale)
        );
        assert!(thread.queue().is_empty());
        writeln!(release, "finish").unwrap();
        until(&thread, State::Done).await;
        assert_eq!(host.received().len(), 4);
    });
}

#[test]
fn shared_acp_attachments_survive_queue_and_restart() {
    run(async {
        let mut host = Host::new();
        let (shared, thread, initial, mut release) =
            start_acp(&host, true, InteractionMode::Default).await;
        let mut request = queue(&thread, "next", "");
        request["modelSelection"] = initial["modelSelection"].clone();
        request["attachments"] =
            upload_batch(&shared, thread.id(), "msg-next", Some(b"private data")).await;
        let mut forged = request.clone();
        forged["attachments"][1]["name"] = json!("replaced.csv");
        assert!(
            super::super::dispatch(&shared, &host.space, forged)
                .await
                .is_err()
        );
        let dispatch = || super::super::dispatch(&shared, &host.space, request.clone());
        assert_eq!(zip(dispatch(), dispatch()).await, (Ok(()), Ok(())));
        assert_eq!(queued(&shared, &host, &thread).len(), 1);
        writeln!(release, "finish").unwrap();
        until(&thread, State::Done).await;
        assert!(thread.queue().is_empty());
        let received = host.received();
        assert_eq!(received.len(), 5);
        let prompt = &received[4]["params"]["prompt"];
        assert_eq!(prompt[0]["type"], "image");
        assert_eq!(
            prompt[0]["data"],
            received[3]["params"]["prompt"][0]["data"]
        );
        assert!(prompt[1]["text"].as_str().unwrap().contains("prices.csv"));
        assert!(!prompt.to_string().contains("private data"));
        let id = thread.id().to_owned();
        shared.reads.finish();
        drop(shared);
        host.restart();
        assert_eq!(host.dispatch(request.clone()).await, Ok(()));
        assert_eq!(
            launch(&host.engine, &host.space, initial.clone()).await,
            Ok(id.clone())
        );
        let reopened = host.engine.thread(&id).unwrap();
        let folder = reopened.read(|thread| thread.pictures_folder().unwrap());
        let record = reopened.record();
        assert_eq!(
            record.session.turns()[1].pictures[1]
                .document_bytes(&folder)
                .unwrap(),
            b"private data"
        );
        request["attachments"][0]["sizeBytes"] = json!(1);
        assert!(host.dispatch(request).await.is_err());
        assert_eq!(host.received(), received);
    });
}

#[test]
fn shared_acp_queue_holds_after_revocation_a_model_change_or_a_missing_executable() {
    run(async {
        for change in ["revoked", "model", "selection", "missing"] {
            let host = Host::new();
            let (shared, thread, model, mut release) = shared_acp(&host).await;
            let mut request = queue(&thread, "next", "Wait for review");
            request["modelSelection"] = model.clone();
            super::super::dispatch(&shared, &host.space, request.clone())
                .await
                .unwrap();
            let rows = queued(&shared, &host, &thread);
            let original = host.engine.models();
            let mut catalog = original.clone();
            let mut agent = catalog.local_agents()[0].clone();
            let path = agent.executable().to_owned();
            match change {
                "missing" => fs::remove_file(&path).unwrap(),
                "selection" => {
                    thread
                        .desk(Action::SetModel(agent.shared_model("small").unwrap()))
                        .unwrap();
                }
                "model" => {
                    agent = LocalAgent::new("Local".into(), path, vec![], vec!["small".into()])
                        .unwrap();
                    agent.set_shared(true);
                }
                _ => agent.set_shared(false),
            }
            if matches!(change, "model" | "revoked") {
                catalog.set_local_agents(vec![agent]);
                host.engine.set_models(catalog);
            }
            let snapshot = projection::snapshot(&shared, &thread, &host.space, true).unwrap();
            assert_eq!(snapshot["projection"]["providerSessions"], json!([]));
            assert!(queued(&shared, &host, &thread).is_empty());
            let mut another = queue(&thread, "another", "Not authorized");
            another["modelSelection"] = model;
            assert_eq!(
                super::super::dispatch(&shared, &host.space, another).await,
                Err(Fault::Stale)
            );
            let edit = json!({"type":"queued-run.edit","commandId":"edit","threadId":thread.id(),"runId":rows[0].0,"text":"Not authorized"});
            assert_eq!(
                super::super::dispatch(&shared, &host.space, edit).await,
                Err(Fault::Stale)
            );
            if matches!(change, "revoked" | "model") {
                host.engine.set_models(original);
            }
            writeln!(release, "finish").unwrap();
            until(&thread, State::Done).await;
            assert!(thread.queue().paused(), "{change}");
            assert_eq!(thread.queue().len(), 1);
            assert_eq!(
                super::super::dispatch(&shared, &host.space, request).await,
                Ok(())
            );
            assert_eq!(host.received().len(), 4);
        }
    });
}

#[test]
fn shared_acp_queue_keeps_the_active_provider_while_saving() {
    run(async {
        let host = Host::new();
        let (shared, thread, model, _release) = shared_acp(&host).await;
        let active = || {
            projection::shell_for(&thread, &host.space, Some(&shared)).unwrap()
                ["activeProviderThreadId"].take()
        };
        let provider = active();
        assert!(provider.is_string());
        let saving = host.engine.hold_steps();
        let mut request = queue(&thread, "first", "First");
        request["modelSelection"] = model.clone();
        let mut receipt = std::pin::pin!(super::super::dispatch(&shared, &host.space, request));
        assert!(poll_once(&mut receipt).await.is_none());
        assert_eq!(thread.queue().len(), 1);
        assert_eq!(active(), provider);
        let snapshot = projection::snapshot(&shared, &thread, &host.space, true).unwrap();
        assert_eq!(snapshot["projection"]["providerThreads"][0]["id"], provider);
        assert!(queued(&shared, &host, &thread).is_empty());
        let mut busy = queue(&thread, "busy", "Too soon");
        busy["modelSelection"] = model.clone();
        assert_eq!(
            super::super::dispatch(&shared, &host.space, busy).await,
            Err(Fault::Busy)
        );
        drop(saving);
        receipt.await.unwrap();
        assert_eq!(active(), provider);
        let mut next = queue(&thread, "second", "Second");
        next["modelSelection"] = model;
        super::super::dispatch(&shared, &host.space, next)
            .await
            .unwrap();
        assert_eq!(queued(&shared, &host, &thread).len(), 2);
    });
}

#[test]
fn shared_acp_queue_requires_resume_after_regrant_during_delivery_save() {
    run(async {
        let host = Host::new();
        let (shared, thread, model, mut release) = shared_acp(&host).await;
        let mut request = queue(&thread, "next", "Wait for review");
        request["modelSelection"] = model;
        super::super::dispatch(&shared, &host.space, request.clone())
            .await
            .unwrap();
        let rows = queued(&shared, &host, &thread);
        let saving = host.engine.hold_steps();
        let wake = thread.wake();
        writeln!(release, "finish").unwrap();
        while !thread.queue().sending() {
            wake.recv().await.unwrap();
        }

        let original = host.engine.models();
        let mut private = original.clone();
        let mut agent = private.local_agents()[0].clone();
        agent.set_shared(false);
        private.set_local_agents(vec![agent]);
        host.engine.set_models(private);
        host.engine.set_models(original);
        drop(saving);
        until(&thread, State::Done).await;
        super::super::dispatch(&shared, &host.space, request)
            .await
            .unwrap();
        assert!(thread.queue().paused());
        assert_eq!(queued(&shared, &host, &thread), rows);
        assert_eq!(host.received().len(), 4);

        let resume = json!({"type":"queued-run.start","threadId":thread.id(),
            "commandId":"resume","runId":rows[0].0});
        super::super::dispatch(&shared, &host.space, resume)
            .await
            .unwrap();
        until(&thread, State::Done).await;
        assert!(thread.queue().is_empty());
        assert_eq!(message_ids(&thread.record())[&1], "msg-next");
        assert_eq!(host.received().len(), 5);
    });
}

#[test]
fn shared_acp_queue_delivers_text_once_and_preserves_the_receipt() {
    run(async {
        let mut host = Host::new();
        let (shared, thread, initial, mut release) =
            start_acp(&host, false, InteractionMode::Default).await;
        let model = initial["modelSelection"].clone();
        let snapshot = projection::snapshot(&shared, &thread, &host.space, true).unwrap();
        let turns = &snapshot["projection"]["providerSessions"][0]["capabilities"]["turns"];
        assert_eq!(turns["supportsQueuedMessages"], true);
        assert_eq!(turns["supportsActiveSteering"], false);
        assert_eq!(turns["supportsSteeringByInterruptRestart"], true);
        assert_eq!(
            super::super::dispatch(
                &shared,
                &host.space,
                queue(&thread, "missing", "No selection")
            )
            .await,
            Err(Fault::Stale)
        );
        let mut invalid = queue(&thread, "invalid", "Wrong selection");
        invalid["modelSelection"] = model.clone();
        invalid["modelSelection"]["model"] = json!("small");
        assert_eq!(
            super::super::dispatch(&shared, &host.space, invalid).await,
            Err(Fault::Stale)
        );
        let mut image = queue(&thread, "image", "With image");
        image["modelSelection"] = model.clone();
        image["attachments"] = upload(&shared, thread.id(), "msg-image").await;
        assert_eq!(
            super::super::dispatch(&shared, &host.space, image).await,
            Err(Fault::Stale)
        );
        assert!(thread.queue().is_empty());
        let mut request = queue(&thread, "next", "Second");
        request["modelSelection"] = model;
        let dispatch = || super::super::dispatch(&shared, &host.space, request.clone());
        assert_eq!(zip(dispatch(), dispatch()).await, (Ok(()), Ok(())));
        reject_conflicts(&host, &request).await;
        let rows = queued(&shared, &host, &thread);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, "Second");
        let mut reader = shared.clone();
        reader.access.operate = false;
        let guest = projection::snapshot(&reader, &thread, &host.space, true).unwrap();
        assert_eq!(guest["projection"]["providerSessions"], json!([]));
        assert!(queued(&reader, &host, &thread).is_empty());
        assert_eq!(
            super::super::dispatch(&reader, &host.space, request.clone()).await,
            Err(Fault::Denied)
        );
        let edit = json!({"type":"queued-run.edit", "threadId":thread.id(), "commandId":"edit", "runId":rows[0].0, "text":"Revised"});
        super::super::dispatch(&shared, &host.space, edit)
            .await
            .unwrap();
        assert_eq!(host.received().len(), 4);
        writeln!(release, "finish").unwrap();
        until(&thread, State::Done).await;
        assert!(thread.queue().is_empty());
        assert_eq!(message_ids(&thread.record())[&1], "msg-next");
        assert_eq!(dispatch().await, Ok(()));
        let mut idle = queue(&thread, "idle", "Too late");
        idle["modelSelection"] = request["modelSelection"].clone();
        assert_eq!(
            super::super::dispatch(&shared, &host.space, idle).await,
            Err(Fault::Stale)
        );
        let received = host.received();
        assert_eq!(received.len(), 5);
        assert_eq!(received[4]["method"], "session/prompt");
        assert_eq!(
            received[4]["params"]["prompt"],
            json!([{"type":"text","text":"Revised"}])
        );
        fs::remove_file(host.dir.path().join("agent")).unwrap();
        assert_eq!(
            super::super::launch(&shared, &host.space, initial.clone()).await,
            Ok(thread.id().to_owned())
        );
        host.restart();
        assert_eq!(
            launch(&host.engine, &host.space, initial.clone()).await,
            Ok(thread.id().to_owned())
        );
        let mut changed = initial;
        changed["initialMessage"]["text"] = json!("different");
        assert_eq!(
            launch(&host.engine, &host.space, changed).await,
            Err(Fault::Unsupported)
        );
        assert_eq!(host.dispatch(request.clone()).await, Ok(()));
        reject_conflicts(&host, &request).await;
        assert_eq!(host.received(), received);
    });
}

fn queued(shared: &Shared, host: &Host, thread: &ThreadHandle) -> Vec<(String, String)> {
    let projection =
        &projection::snapshot(shared, thread, &host.space, true).unwrap()["projection"];
    assert!(!projection.to_string().contains("desktop only"));
    let runs = projection["runs"].as_array().unwrap();
    let messages = projection["messages"].as_array().unwrap();
    runs.iter()
        .filter(|run| run["status"] == "queued" && run["explicitQueue"] == true)
        .map(|run| {
            let message = messages
                .iter()
                .find(|row| row["id"] == run["userMessageId"])
                .unwrap();
            assert_eq!(message["runId"], run["id"]);
            (
                run["id"].as_str().unwrap().into(),
                message["text"].as_str().unwrap().into(),
            )
        })
        .collect()
}

#[test]
fn queued_text_edits_preserve_exact_uploaded_files_and_hide_them_from_guests() {
    run(async {
        let host = Host::new();
        let thread = host.start("blocked").await;
        let shared = lease(&host.engine, &host.space);
        let mut send = queue(&thread, "image", "First");
        let attachments =
            upload_batch(&shared, thread.id(), "msg-image", Some(b"code,cost\nA,5")).await;
        send["attachments"] = attachments.clone();
        super::super::dispatch(&shared, &host.space, send)
            .await
            .unwrap();
        let rows = queued(&shared, &host, &thread);
        let mut edit = json!({"type":"queued-run.edit","threadId":thread.id(),
            "commandId":"edit","runId":rows[0].0,"text":"Updated","attachments":attachments});
        for key in ["type", "name", "id", "mimeType", "sizeBytes"] {
            let mut wrong = edit.clone();
            wrong["attachments"][1][key] = json!("mismatch");
            assert!(host.dispatch(wrong).await.is_err());
        }
        let mut drop_files = edit.clone();
        drop_files["attachments"] = json!([]);
        assert!(host.dispatch(drop_files).await.is_err());
        assert_eq!(queued(&shared, &host, &thread), rows);
        host.dispatch(edit.clone()).await.unwrap();
        edit.as_object_mut().unwrap().remove("attachments");
        edit["commandId"] = json!("edit-text");
        edit["text"] = json!("Final");
        host.dispatch(edit).await.unwrap();
        assert_eq!(
            queued(&shared, &host, &thread)[0],
            (rows[0].0.clone(), "Final".into())
        );
        let messages = |shared: &Shared| {
            projection::snapshot(shared,&thread,&host.space,true).unwrap()["projection"]["messages"].take()
        };
        assert_eq!(messages(&shared)[1]["attachments"], attachments);
        let mut guest = shared.clone();
        guest.access.operate = false;
        assert_eq!(messages(&guest).as_array().unwrap().len(), 1);
    });
}

#[test]
fn connected_queue_publishes_a_fresh_snapshot_after_the_archive_releases_it() {
    run(async {
        let host = Host::new();
        let thread = host.start("approval").await;
        until(&thread, State::Waiting).await;
        let shared = lease(&host.engine, &host.space);
        let saving = host.engine.hold_steps();
        let mut receipt = std::pin::pin!(host.dispatch(queue(&thread, "one", "Next")));
        assert!(poll_once(&mut receipt).await.is_none());
        let watch = thread.watch(None).unwrap();
        assert!(queued(&shared, &host, &thread).is_empty());
        drop(saving);
        receipt.await.unwrap();
        assert_eq!(queued(&shared, &host, &thread)[0].1, "Next");
        assert!(
            watch.pushes.try_recv().is_ok(),
            "subscribers did not hear the queue became editable"
        );
    });
}

#[test]
fn only_the_observed_head_of_a_stopped_shared_queue_can_resume() {
    run(async {
        let host = Host::new();
        let thread = host.start("blocked").await;
        let shared = lease(&host.engine, &host.space);
        for (name, text) in [("one", "First"), ("two", "Second")] {
            host.dispatch(queue(&thread, name, text)).await.unwrap();
        }
        let rows = queued(&shared, &host, &thread);
        let start = |name: &str, index: usize| {
            json!({"type":"queued-run.start","threadId":thread.id(),
            "commandId":name,"runId":rows[index].0})
        };
        assert!(host.dispatch(start("running", 0)).await.is_err());
        thread.desk(Action::Stop).unwrap();
        until(&thread, State::Stopped).await;
        assert_eq!(host.dispatch(start("wrong", 1)).await, Err(Fault::Stale));
        assert!(thread.queue().paused());
        host.dispatch(start("resume", 0)).await.unwrap();
        until(&thread, State::Done).await;
        assert!(thread.queue().is_empty());
        let record = thread.record();
        assert_eq!(record.turn_count(), 3);
        assert_eq!(message_ids(&record)[&1], "msg-one");
        assert_eq!(message_ids(&record)[&2], "msg-two");
        assert_eq!(host.dispatch(start("gone", 0)).await, Err(Fault::Stale));
    });
}

#[test]
fn connected_queue_never_exposes_or_moves_private_entries() {
    run(async {
        let host = Host::new();
        let thread = host.start("blocked").await;
        let shared = lease(&host.engine, &host.space);
        host.dispatch(queue(&thread, "one", "First")).await.unwrap();
        thread.desk(Action::Enqueue("desktop only".into())).unwrap();
        host.dispatch(queue(&thread, "two", "Second"))
            .await
            .unwrap();
        let mut guest = shared.clone();
        guest.access.operate = false;
        assert!(queued(&guest, &host, &thread).is_empty());
        let rows = queued(&shared, &host, &thread);
        assert_eq!(
            rows.iter()
                .map(|(_, text)| text.as_str())
                .collect::<Vec<_>>(),
            ["First", "Second"]
        );
        let mut command = json!({"type":"queued-run.reorder","threadId":thread.id(),
            "commandId":"reorder","runId":rows[1].0,"beforeRunId":rows[0].0});
        let resume = json!({"type":"queued-run.start","threadId":thread.id(),
            "commandId":"private","runId":rows[0].0});
        assert_eq!(host.dispatch(resume).await, Err(Fault::Busy));
        assert_eq!(host.dispatch(command.clone()).await, Err(Fault::Busy));
        command["beforeRunId"] = Value::Null;
        command["commandId"] = json!("last");
        assert_eq!(host.dispatch(command).await, Err(Fault::Busy));
        let local_id = thread
            .queue()
            .pending_entries()
            .find(|(_, _, delivery, _)| delivery.is_none())
            .unwrap()
            .1
            .to_owned();
        let mut cancel = json!({"type":"queued-run.cancel","threadId":thread.id(),
            "commandId":"wrong","runId":local_id});
        assert_eq!(host.dispatch(cancel.clone()).await, Err(Fault::Stale));
        cancel["runId"] = json!(rows[0].0);
        cancel["commandId"] = json!("cancel");
        assert_eq!(
            super::super::dispatch(&guest, &host.space, cancel.clone()).await,
            Err(Fault::Denied)
        );
        host.dispatch(cancel).await.unwrap();
        assert_eq!(
            thread
                .queue()
                .previews()
                .map(|(_, text, _)| text)
                .collect::<Vec<_>>(),
            ["desktop only", "Second"]
        );
    });
}
