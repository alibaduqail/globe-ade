use super::{click, setup, until, until_with_context};
use globe_engine::{
    accounts::Provider,
    archive::Worker,
    engine::{Engine, Space},
    history::Record,
    thread::Action,
};
use gpui::{TestAppContext, px, size};
use t3_client::Steering::{InterruptAndRestart, Live};
use t3_host::{Access, Listener, Options, token_digest};

fn connected(
    cx: &mut TestAppContext,
    provider: Provider,
    check: impl FnOnce(
        gpui::Entity<super::Server>,
        &mut gpui::VisualTestContext,
        globe_engine::engine::ThreadHandle,
    ),
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("project");
    std::fs::create_dir(&project).unwrap();
    let program = root.join("provider");
    let claude = r#"#!/bin/sh
set -eu
while IFS= read -r line; do
  case "$line" in
    *'"subtype":"interrupt"'*) echo '{"type":"result","terminal_reason":"aborted_streaming"}' ;;
    *'"type":"user"'*)
      echo '{"type":"system","subtype":"init","session_id":"test","model":"mock","cwd":"/"}'
      case "$line" in
        *blocked*) ;;
        *) echo '{"type":"result","result":"finished"}' ;;
      esac ;;
  esac
done
"#;
    let codex = include_str!("../../../../../../fixtures/codex/steering.sh");
    let acp = r#"#!/bin/sh
set -eu
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"fixture"}}'
IFS= read -r msg
IFS= read -r msg
case "$msg" in *session/cancel*) ;; *) exit 1 ;; esac
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"cancelled"}}'
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
IFS= read -r msg
"#;
    globe_testing::script(
        &program,
        match provider {
            Provider::Claude => claude,
            Provider::Codex => codex,
            Provider::Acp => acp,
        },
    );
    let engine = Engine::new(Some(Worker::start(root.join("profile"))));
    let model = if provider == Provider::Acp {
        let mut agent =
            globe_engine::models::LocalAgent::new("Shared".into(), program, vec![], vec![])
                .unwrap();
        agent.set_shared(true);
        let model = agent.shared_model("default").unwrap();
        let mut catalog = engine.models();
        catalog.set_local_agents(vec![agent]);
        engine.set_models(catalog);
        model
    } else {
        engine.use_program(program);
        globe_engine::models::Model {
            provider,
            ..Default::default()
        }
    };
    let space = Space {
        root: project.clone(),
        name: "Workspace".into(),
        symbol: "W".into(),
        colors: (0, 0),
        model,
        instructions: None,
    };
    engine.set_spaces(vec![space.clone()]);
    let thread = engine.adopt(Record::new(project.clone()), space.model.clone());
    engine.loaded(&project);
    thread.desk(Action::Submit("blocked one".into())).unwrap();
    let key = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let listener = Listener::start(
        engine.test_owner(),
        Options {
            project_id: space.id(),
            token_digest: token_digest(&key).unwrap(),
            access: Access {
                operate: true,
                ..Default::default()
            },
        },
    )
    .unwrap();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(980.), px(650.)));
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    let server = shell.read_with(w, |s, _| s.server_view().unwrap());
    w.simulate_input(&format!("http://127.0.0.1:{}", listener.port()));
    click(w, "use-token");
    w.simulate_input(&key);
    click(w, "connect-direct");
    until(&server, w, "the first running turn", |s| match provider {
        Provider::Claude => s.delivery_target(InterruptAndRestart).is_some(),
        Provider::Codex => s.delivery_target(Live).is_some(),
        Provider::Acp => s.can_queue_host_agent(),
    });
    check(server, w, thread);
    drop(listener);
    engine.shutdown();
}

#[gpui::test]
fn shared_acp_queue_accepts_documents_and_keeps_the_next_draft_on_revocation(
    cx: &mut TestAppContext,
) {
    connected(cx, Provider::Acp, |server, w, thread| {
        assert!(w.debug_bounds("remote-toggle-steer").is_none());
        assert!(w.debug_bounds("remote-toggle-restart").is_some());
        assert!(w.debug_bounds("remote-image").is_some());
        w.simulate_input("For later");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, "Private notes").unwrap();
        w.write_to_clipboard(gpui::ClipboardItem {
            entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                [file].into_iter().collect(),
            ))],
        });
        w.simulate_keystrokes("secondary-v");
        until(&server, w, "prepared document", |s| s.images.len() == 1);
        click(w, "remote-send");
        until_with_context(&server, w, "accepted ACP queue entry", |s, cx| {
            s.pending.is_none()
                && s.draft.read(cx).value().is_empty()
                && s.images.is_empty()
                && s.detail.as_ref().is_some_and(|d| {
                    d.queue.len() == 1
                        && d.queue[0].message.text == "For later"
                        && d.queue[0]
                            .message
                            .attachments
                            .first()
                            .is_some_and(|a| a.name == "notes.txt")
                })
        });
        assert!(w.debug_bounds("remote-queue-steer-0").is_none());
        w.simulate_input("Keep this");
        click(w, "remote-toggle-restart");
        w.run_until_parked();
        let original = thread.engine().models();
        let mut catalog = original.clone();
        catalog.set_local_agents(vec![]);
        thread.engine().set_models(catalog);
        until(&server, w, "revoked queue access", |s| {
            s.summary()
                .is_some_and(|row| row.model_selection.instance_id == "orbitExternal")
                && !s.can_queue_host_agent()
                && s.detail.as_ref().is_some_and(|d| d.queue.is_empty())
        });
        w.simulate_keystrokes("enter");
        w.run_until_parked();
        server.read_with(w, |s, cx| {
            assert!(s.pending.is_none() && s.delivery_changed());
            assert_eq!(s.draft.read(cx).value().as_str(), "Keep this");
        });
        thread.engine().set_models(original);
        until(&server, w, "restored paused queue", |s| {
            s.summary().is_some_and(|t| t.model_selection.host_agent())
                && s.detail.as_ref().is_some_and(|d| {
                    d.queue.len() == 1 && d.queue[0].held && d.queue[0].message.text == "For later"
                })
        });
        assert_eq!(thread.queue().len(), 1);
        assert_eq!(thread.record().turn_count(), 1);
    });
}

#[gpui::test]
fn shared_acp_restart_replaces_the_connected_turn(cx: &mut TestAppContext) {
    connected(cx, Provider::Acp, |server, w, thread| {
        w.simulate_input("Change course");
        click(w, "remote-toggle-restart");
        w.run_until_parked();
        click(w, "remote-send");
        until_with_context(&server, w, "the completed replacement", |s, cx| {
            s.steer.is_none()
                && s.pending.is_none()
                && s.draft.read(cx).value().is_empty()
                && s.summary().is_some_and(|row| row.status == "completed")
                && s.detail.as_ref().is_some_and(|detail| {
                    detail.queue.is_empty()
                        && detail
                            .messages
                            .iter()
                            .any(|m| m.role == "user" && m.text == "Change course")
                })
        });
        let record = thread.record();
        assert_eq!(record.turn_count(), 2);
        assert_eq!(
            record.session.turns()[1].prompt.as_deref(),
            Some("Change course")
        );
    });
}

#[gpui::test]
fn connected_steering_joins_the_active_turn(cx: &mut TestAppContext) {
    connected(cx, Provider::Codex, |server, w, thread| {
        w.simulate_input("Additional context");
        click(w, "remote-toggle-steer");
        w.run_until_parked();
        click(w, "remote-send");
        until_with_context(&server, w, "the accepted steer", |s, cx| {
            s.pending.is_none()
                && s.steer.is_none()
                && s.draft.read(cx).value().is_empty()
                && s.detail.as_ref().is_some_and(|d| {
                    d.queue.is_empty()
                        && d.messages
                            .iter()
                            .any(|m| m.text == "Additional context" && m.item.steer)
                })
        });
        assert_eq!(thread.record().turn_count(), 1);
        assert_eq!(thread.record().session.turns()[0].followups.len(), 1);
    });
}

#[gpui::test]
fn connected_steering_promotes_the_observed_queue_head(cx: &mut TestAppContext) {
    connected(cx, Provider::Codex, |server, w, thread| {
        w.simulate_input("Queued context");
        click(w, "remote-send");
        until(&server, w, "a queued prompt", |s| {
            s.pending.is_none() && s.detail.as_ref().is_some_and(|d| d.queue.len() == 1)
        });
        let id = server.read_with(w, |s, _| {
            s.detail.as_ref().unwrap().queue[0].message.id.clone()
        });
        w.simulate_input("Private draft");
        click(w, "remote-queue-steer-0");
        until(&server, w, "the promoted prompt", |s| {
            s.pending.is_none()
                && s.detail.as_ref().is_some_and(|d| {
                    d.queue.is_empty()
                        && d.messages
                            .iter()
                            .any(|m| m.id == id && m.text == "Queued context" && m.item.steer)
                })
        });
        server.read_with(w, |s, cx| {
            assert_eq!(s.draft.read(cx).value().as_str(), "Private draft")
        });
        assert_eq!(thread.record().turn_count(), 1);
        assert_eq!(thread.record().session.turns()[0].followups.len(), 1);
    });
}

#[gpui::test]
fn connected_queue_edit_reorder_and_cancellation_leave_the_composer_alone(cx: &mut TestAppContext) {
    connected(cx, Provider::Claude, |server, w, thread| {
        let rows = |s: &super::Server, wanted: &[&str]| {
            s.pending.is_none()
                && s.detail.as_ref().is_some_and(|detail| {
                    detail
                        .queue
                        .iter()
                        .map(|row| row.message.text.as_str())
                        .eq(wanted.iter().copied())
                })
        };
        w.simulate_input("First");
        click(w, "remote-send");
        until(&server, w, "queued first prompt", |s| rows(s, &["First"]));
        w.simulate_input("Second");
        click(w, "remote-send");
        until(&server, w, "both queued prompts", |s| {
            rows(s, &["First", "Second"])
        });
        w.simulate_input("My next draft");
        click(w, "remote-queue-down-0");
        until(&server, w, "moved prompt", |s| {
            rows(s, &["Second", "First"])
        });
        click(w, "remote-queue-up-1");
        until(&server, w, "restored order", |s| {
            rows(s, &["First", "Second"])
        });
        click(w, "remote-queue-edit-0");
        w.run_until_parked();
        w.simulate_keystrokes("secondary-a");
        w.simulate_input("Updated");
        click(w, "remote-queue-apply");
        until(&server, w, "edited prompt", |s| {
            rows(s, &["Updated", "Second"])
        });
        click(w, "remote-queue-cancel-1");
        until(&server, w, "removed prompt", |s| rows(s, &["Updated"]));
        assert!(w.debug_bounds("remote-queue-steer-0").is_none());
        server.read_with(w, |s, cx| {
            assert_eq!(s.draft.read(cx).value().as_str(), "My next draft")
        });
        assert_eq!(thread.record().turn_count(), 1);
        assert_eq!(thread.queue().len(), 1);
        thread.desk(Action::Stop).unwrap();
        until(&server, w, "a held queue on a stopped thread", |s| {
            s.detail
                .as_ref()
                .zip(s.summary())
                .is_some_and(|(d, t)| d.can_start_queue(t))
        });
        click(w, "remote-queue-resume-0");
        until(&server, w, "the resumed turn", |s| {
            rows(s, &[])
                && s.detail.as_ref().is_some_and(|detail| {
                    detail
                        .messages
                        .iter()
                        .any(|m| m.role == "user" && m.text == "Updated")
                })
        });
        assert_eq!(thread.record().turn_count(), 2);
        server.read_with(w, |s, cx| {
            assert_eq!(s.draft.read(cx).value().as_str(), "My next draft")
        });
    });
}

#[gpui::test]
fn connected_restart_requires_the_same_selected_run_and_keeps_the_draft(cx: &mut TestAppContext) {
    connected(cx, Provider::Claude, |server, w, thread| {
        assert!(w.debug_bounds("remote-toggle-steer").is_none());
        w.simulate_input("Request to restart");
        click(w, "remote-toggle-restart");
        w.run_until_parked();
        thread.desk(Action::Stop).unwrap();
        until(&server, w, "the stopped turn", |s| {
            s.summary().is_some_and(|row| row.active_run_id.is_none())
        });
        thread.desk(Action::Submit("blocked two".into())).unwrap();
        until(&server, w, "a different active turn", |s| {
            s.delivery_target(InterruptAndRestart).is_some()
        });
        click(w, "remote-send");
        w.run_until_parked();
        server.read_with(w, |s, cx| {
            assert!(s.pending.is_none() && s.delivery_changed());
            assert_eq!(s.draft.read(cx).value().as_str(), "Request to restart");
        });
        assert_eq!(thread.record().turn_count(), 2);
        click(w, "remote-toggle-restart");
        w.run_until_parked();
        click(w, "remote-toggle-restart");
        w.run_until_parked();
        click(w, "remote-send");
        until_with_context(&server, w, "an acknowledged restart", |s, cx| {
            s.steer.is_none()
                && s.pending.is_none()
                && s.draft.read(cx).value().is_empty()
                && s.detail.as_ref().is_some_and(|detail| {
                    detail
                        .messages
                        .iter()
                        .any(|m| m.role == "user" && m.text == "Request to restart")
                })
        });
        assert_eq!(thread.record().turn_count(), 3);
    });
}
