use super::*;
use crate::projection;

const CODEX: &str = include_str!("../../../../../fixtures/codex/steering.sh");

async fn ready(thread: &ThreadHandle) {
    let wake = thread.wake();
    while thread.read(|current| current.queue().live_turn().is_none()) {
        assert!(!matches!(
            thread.state(),
            State::Error | State::Failed | State::Done
        ));
        wake.recv().await.unwrap();
    }
}

#[test]
fn shared_pi_steering_rechecks_the_grant_after_the_save() {
    use globe_core::runtime::PI_RPC_ARGS;
    use globe_engine::models::LocalAgent;
    run(async {
        for revoke in [false, true] {
            let host = Host::new();
            let program = host.dir.path().join("pi");
            globe_testing::script(
                &program,
                r#"#!/bin/sh
set -eu
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> received; }
recv
echo '{"type":"extension_ui_request","method":"setStatus","id":"ready","statusKey":"globe-approval","statusText":"ready"}'
echo '{"id":"pi-0","command":"get_state","type":"response","success":true,"data":{"sessionId":"00000000-0000-4000-8000-000000000002","model":{"provider":"test","id":"chat","input":["text"]}}}'
recv
echo '{"id":"pi-1","command":"prompt","type":"response","success":true,"data":{"disposition":"started"}}'
echo '{"type":"agent_start"}'
recv
echo '{"id":"pi-2","command":"steer","type":"response","success":true,"data":{"disposition":"handled"}}'
echo '{"type":"agent_settled","aborted":false}'
"#,
            );
            let mut agent = LocalAgent::new(
                "Test Pi".into(),
                program,
                PI_RPC_ARGS.iter().map(|arg| (*arg).to_owned()).collect(),
                vec![],
            )
            .unwrap();
            agent.set_shared(true);
            let mut catalog = host.engine.models();
            catalog.set_local_agents(vec![agent.clone()]);
            host.engine.set_models(catalog.clone());
            let shared = lease(&host.engine, &host.space);
            let selection = json!({"instanceId":ids::agent_instance(&shared.environment, &agent.id()),"model":"default"});
            let mut initial = host.payload("first");
            initial["modelSelection"] = selection.clone();
            let id = super::super::launch(&shared, &host.space, initial)
                .await
                .unwrap();
            let thread = host.engine.thread(&id).unwrap();
            ready(&thread).await;
            let projection =
                projection::snapshot(&shared, &thread, &host.space, true).unwrap()["projection"]
                    .take();
            let turns = &projection["providerSessions"][0]["capabilities"]["turns"];
            assert_eq!(turns["supportsActiveSteering"], true);
            assert_eq!(turns["supportsSteeringByInterruptRestart"], false);
            let mut command = send(&thread, "during", "More context");
            command["deliveryIntent"] = json!("steer");
            command["modelSelection"] = selection;
            let save = host.engine.hold_steps();
            let mut sending = std::pin::pin!(super::super::dispatch(&shared, &host.space, command));
            assert!(poll_once(&mut sending).await.is_none());
            if revoke {
                agent.set_shared(false);
                catalog.set_local_agents(vec![agent]);
                host.engine.set_models(catalog);
            }
            drop(save);
            if revoke {
                assert_eq!(sending.await, Err(Fault::Unavailable));
                assert!(thread.record().session.turns()[0].followups.is_empty());
                assert_eq!(host.received().len(), 2);
            } else {
                sending.await.unwrap();
                until(&thread, State::Done).await;
                assert_eq!(host.received()[2]["type"], "steer");
                assert_eq!(thread.record().session.turns()[0].followups.len(), 1);
            }
        }
    });
}

#[test]
fn promote_only_the_first_shared_message_to_the_observed_provider_turn() {
    run(async {
        let host = Host::new();
        globe_testing::script(&host.dir.path().join("provider"), CODEX);
        let mut launch_input = host.payload("start");
        launch_input["modelSelection"]["instanceId"] = json!("codex");
        let id = launch(&host.engine, &host.space, launch_input)
            .await
            .unwrap();
        let thread = host.engine.thread(&id).unwrap();
        ready(&thread).await;
        host.dispatch(queue(&thread, "first-queued", "Additional context"))
            .await
            .unwrap();
        host.dispatch(queue(&thread, "other", "Later"))
            .await
            .unwrap();
        let rows: Vec<_> = thread
            .queue()
            .pending_entries()
            .map(|row| row.1.to_owned())
            .collect();
        let command = |name: &str, row: usize, turn: usize| {
            json!({
                "type":"queued-message.promote-to-steer", "commandId":name, "threadId":id,
                "queuedRunId":rows[row],"targetRunId":ids::run(&id,turn)
            })
        };
        assert_eq!(
            host.dispatch(command("second", 1, 0)).await,
            Err(Fault::Stale)
        );
        assert_eq!(
            host.dispatch(command("stale", 0, 1)).await,
            Err(Fault::Stale)
        );
        assert_eq!(thread.queue().len(), 2);
        host.dispatch(
            json!({"type":"queued-run.cancel","commandId":"cancel","threadId":id,"runId":rows[1]}),
        )
        .await
        .unwrap();
        host.dispatch(command("promote", 0, 0)).await.unwrap();
        until(&thread, State::Done).await;
        assert_eq!(thread.record().turn_count(), 1);
        assert!(thread.queue().is_empty());
        let detail = projection::detail(&thread, &host.space, Access::default()).unwrap();
        assert_eq!(detail["messages"][1]["text"], "Additional context");
        assert_eq!(detail["messages"][1]["id"], "msg-first-queued");
        let received = host.received();
        assert_eq!(received.last().unwrap()["method"], "turn/steer");
        assert_eq!(
            received.last().unwrap()["params"]["expectedTurnId"],
            "private-turn"
        );
    });
}

#[test]
fn direct_live_steering_uses_one_provider_receipt_and_one_turn() {
    run(async {
        let mut host = Host::new();
        globe_testing::script(&host.dir.path().join("provider"), CODEX);
        let mut launch_input = host.payload("start");
        launch_input["modelSelection"]["instanceId"] = json!("codex");
        let id = launch(&host.engine, &host.space, launch_input)
            .await
            .unwrap();
        let thread = host.engine.thread(&id).unwrap();
        ready(&thread).await;
        let mut stale = send(&thread, "stale", "do not send");
        stale["dispatchMode"] = json!({"type":"steer_active","targetRunId":ids::run("another", 0)});
        stale["deliveryIntent"] = json!("steer");
        assert_eq!(host.dispatch(stale).await, Err(Fault::Stale));
        let mut active = send(&thread, "steer", "New instructions");
        active["dispatchMode"] = json!({"type":"steer_active","targetRunId":ids::run(&id, 0)});
        active["deliveryIntent"] = json!("steer");
        let (first, second) =
            zip(host.dispatch(active.clone()), host.dispatch(active.clone())).await;
        assert_eq!((first, second), (Ok(()), Ok(())));
        until(&thread, State::Done).await;
        let received = host.received();
        let turns: Vec<_> = received
            .iter()
            .filter_map(|row| row["method"].as_str())
            .filter(|m| m.starts_with("turn/"))
            .collect();
        assert_eq!(turns, ["turn/start", "turn/steer"]);
        assert_eq!(
            received.last().unwrap()["params"]["expectedTurnId"],
            "private-turn"
        );
        host.restart();
        assert_eq!(host.dispatch(active.clone()).await, Ok(()));
        let mut conflict = active.clone();
        conflict["messageId"] = json!("duplicate");
        assert_eq!(host.dispatch(conflict).await, Err(Fault::Stale));
        active["commandId"] = json!("another");
        assert_eq!(host.dispatch(active).await, Err(Fault::Stale));
        let loaded = host.engine.thread(&id).unwrap();
        let detail = projection::detail(&loaded, &host.space, Access::default()).unwrap();
        assert_eq!(detail["runs"].as_array().unwrap().len(), 1);
        assert_eq!(detail["messages"][0]["id"], "first");
        assert_eq!(detail["messages"][1]["id"], "msg-steer");
        assert_eq!(detail["messages"][1]["text"], "New instructions");
        assert_eq!(host.received(), received);
    });
}

#[test]
fn only_an_authorized_running_session_advertises_restart() {
    run(async {
        let host = Host::new();
        let thread = host.start("blocked").await;
        let wake = thread.wake();
        while thread.read(|current| current.record().session.info().is_none()) {
            wake.recv().await.unwrap();
        }
        let mut shared = lease(&host.engine, &host.space);
        let snapshot = |shared: &Shared| {
            projection::snapshot(shared, &thread, &host.space, true).unwrap()["projection"].take()
        };
        let active = snapshot(&shared);
        let session = &active["providerSessions"][0];
        assert_eq!(
            session["capabilities"]["turns"]["supportsSteeringByInterruptRestart"],
            true
        );
        assert_eq!(
            session["capabilities"]["turns"]["supportsActiveSteering"],
            false
        );
        assert_eq!(
            active["providerThreads"][0]["providerSessionId"],
            session["id"]
        );
        assert_eq!(
            active["thread"]["activeProviderThreadId"],
            active["providerThreads"][0]["id"]
        );
        assert_eq!(
            active["runs"][0]["providerThreadId"],
            active["providerThreads"][0]["id"]
        );
        shared.access.operate = false;
        assert_eq!(snapshot(&shared)["providerSessions"], json!([]));
        let mut unsupported = send(&thread, "steer", "new");
        unsupported["deliveryIntent"] = json!("steer");
        assert_eq!(host.dispatch(unsupported).await, Err(Fault::Stale));
        let mut restart = send(&thread, "restart", "new");
        restart["deliveryIntent"] = json!("restart");
        host.dispatch(restart).await.unwrap();
        until(&thread, State::Done).await;
        shared.access.operate = true;
        assert_eq!(snapshot(&shared)["providerSessions"], json!([]));
    });
}

#[test]
fn outside_agents_can_steer_the_observed_turn_and_retry_without_resending() {
    run(async {
        for mode in ["steer", "auto"] {
            let host = Host::new();
            globe_testing::script(&host.dir.path().join("provider"), CODEX);
            let mut input = host.payload("start");
            input["modelSelection"]["instanceId"] = json!("codex");
            let id = launch(&host.engine, &host.space, input).await.unwrap();
            let thread = host.engine.thread(&id).unwrap();
            ready(&thread).await;
            let mut shared = lease(&host.engine, &host.space);
            let request = json!({"threadId":id,"clientRequestId":"steer-once","mode":mode,
                "message":"New instructions"});
            shared.access.operate = false;
            assert!(
                crate::gateway::call(&shared, "t3_thread_send", request.clone())
                    .await
                    .is_err()
            );
            shared.access.operate = true;
            let sent = crate::gateway::call(&shared, "t3_thread_send", request.clone())
                .await
                .unwrap();
            assert_eq!(sent["delivery"], "steered");
            assert_eq!(sent["read"], true);
            assert_eq!(sent["runId"], ids::run(&id, 0));
            until(&thread, State::Done).await;
            assert_eq!(
                crate::gateway::call(&shared, "t3_thread_send", request)
                    .await
                    .unwrap(),
                sent
            );
            assert_eq!(thread.record().session.turns()[0].followups.len(), 1);
            assert_eq!(
                host.received()
                    .iter()
                    .filter(|v| v["method"] == "turn/steer")
                    .count(),
                1
            );
        }
    });
}

#[test]
fn outside_restart_tracks_the_replacement_and_never_targets_a_later_turn_on_retry() {
    run(async {
        for mode in ["restart", "steer"] {
            let host = Host::new();
            let thread = host.start("blocked").await;
            let wake = thread.wake();
            while thread.read(|current| current.record().session.info().is_none()) {
                wake.recv().await.unwrap();
            }
            let shared = lease(&host.engine, &host.space);
            let request = json!({"threadId":thread.id(),"clientRequestId":"replace-once","mode":mode,"message":"new"});
            let sent = crate::gateway::call(&shared, "t3_thread_send", request.clone())
                .await
                .unwrap();
            assert_eq!(sent["delivery"], "restarted");
            let done = crate::gateway::call(
                &shared,
                "t3_thread_wait",
                json!({"threadId":thread.id(),
                "runId":sent["runId"],"untilDelegatedWorkSettled":true}),
            )
            .await
            .unwrap();
            assert_eq!(done["resultRun"]["runId"], ids::run(thread.id(), 1));
            assert_eq!(done["resultRun"]["status"], "completed");
            assert!(crate::gateway::call(&shared,"t3_thread_send", json!({"threadId":thread.id(),"clientRequestId":"no-active","mode":"restart","message":"new"})).await.is_err());
            let later = json!({"threadId":thread.id(),"clientRequestId":"later","mode":"queue","message":"blocked"});
            let active = crate::gateway::call(&shared, "t3_thread_send", later)
                .await
                .unwrap();
            assert_eq!(active["delivery"], "started");
            assert_eq!(
                crate::gateway::call(&shared, "t3_thread_send", request)
                    .await
                    .unwrap(),
                sent
            );
            assert_eq!(thread.record().turn_count(), 3);
            assert!(thread.read(|t| t.record().session.turn_open()));
        }
    });
}
