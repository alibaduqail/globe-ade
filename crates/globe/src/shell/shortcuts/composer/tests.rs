use super::PickerShortcut;
use crate::{
    chat::{Chat, State, tests::wait_for},
    shell::tests::setup,
};
use globe_core::session::{Outcome, TurnState};
use globe_engine::engine::ThreadHandle;
use gpui::{
    Entity, KeyContext, KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext, VisualTestContext, px,
    size,
};

// The simulated IME otherwise inserts a second newline after a propagated Enter.
fn enter(w: &mut VisualTestContext) {
    let keystroke = Keystroke {
        key: "enter".into(),
        key_char: None,
        modifiers: Default::default(),
    };
    w.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    w.simulate_event(KeyUpEvent { keystroke });
    w.run_until_parked();
}

fn open(
    cx: &mut TestAppContext,
) -> (
    Entity<Chat>,
    ThreadHandle,
    &mut VisualTestContext,
    tempfile::TempDir,
) {
    let (shell, w) = setup(cx);
    let project = tempfile::tempdir().unwrap();
    w.simulate_resize(size(px(1220.), px(810.)));
    w.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.engine.use_program(project.path().join("provider"));
            s.open_folders(vec![project.path().to_owned()], window, cx);
        });
    });
    w.run_until_parked();
    let (chat, handle) = shell.read_with(w, |s, cx| {
        let space = &s.spaces[s.active];
        let chat = space.threads[space.selected].clone();
        let handle = s.engine.thread(chat.read(cx).id()).unwrap();
        (chat, handle)
    });
    (chat, handle, w, project)
}

#[gpui::test]
fn effort_wraps_and_the_picker_opens_on_the_effort_column(cx: &mut TestAppContext) {
    let (chat, handle, w, _project) = open(cx);
    w.simulate_input("leave this draft");
    w.simulate_keystrokes("ctrl-> ctrl-> ctrl->");
    assert_eq!(handle.record().effort.as_deref(), Some("low"));
    w.simulate_keystrokes("ctrl-<");
    assert_eq!(handle.record().effort.as_deref(), Some("max"));
    w.simulate_keystrokes("secondary-alt-e down enter");
    assert_eq!(handle.record().effort.as_deref(), Some("xhigh"));
    assert!(w.debug_bounds("model-picker").is_none());
    assert_eq!(
        chat.read_with(w, |chat, cx| chat.draft_text(cx)).as_deref(),
        Some("leave this draft")
    );
}

#[gpui::test]
fn edit_last_queued_keeps_the_draft_and_changes_only_the_last_message(cx: &mut TestAppContext) {
    use globe_core::{
        runtime::Update,
        session::{Command, Event, SessionId},
    };
    let (chat, handle, w, _project) = open(cx);
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.receive(
                [
                    Event::ProcessStarted,
                    Event::Sent(Command::Prompt("start".into())),
                    Event::TurnStarted {
                        session: SessionId::new("one"),
                        model: "test".into(),
                        cwd: "/test".into(),
                    },
                ]
                .into_iter()
                .map(Update::Event),
                window,
                cx,
            );
        })
    });
    w.run_until_parked();
    for text in ["second", "third"] {
        w.simulate_input(text);
        enter(w);
    }
    w.simulate_input("unsent");
    w.simulate_keystrokes("alt-up");
    assert!(w.debug_bounds("queue-field").is_none());
    w.simulate_keystrokes("secondary-left alt-up");
    assert!(w.debug_bounds("queue-field").is_some());
    assert!(w.debug_bounds("queue-steer").is_none());
    assert!(w.update(|window, _| {
        window
            .context_stack()
            .iter()
            .any(|context| context.contains("QueueEdit"))
    }));
    w.simulate_input(" edited");
    enter(w);
    assert!(w.debug_bounds("queue-field").is_none());
    assert_eq!(
        chat.read_with(w, |chat, cx| chat.draft_text(cx)).as_deref(),
        Some("unsent")
    );
    assert_eq!(
        handle
            .queue()
            .prompts()
            .map(|(_, message)| message.text.as_str())
            .collect::<Vec<_>>(),
        ["second", "third edited"]
    );
}

#[gpui::test]
fn alternate_and_queued_steering_each_interrupt_once_and_keep_draft_and_order(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    let (chat, handle, w, project) = open(cx);
    let program = project.path().join("provider");
    globe_testing::script(
        &program,
        r#"#!/bin/sh
set -eu
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> received; }
init() { echo '{"type":"system","subtype":"init","session_id":"one","model":"test","cwd":"/test"}'; }
recv
init
recv
echo '{"type":"result","terminal_reason":"aborted_tools"}'
recv
init
recv
echo '{"type":"result","terminal_reason":"aborted_tools"}'
recv
init
echo '{"type":"result","terminal_reason":"completed"}'
recv
init
echo '{"type":"result","terminal_reason":"completed"}'
"#,
    );
    w.simulate_input("first");
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.submit_to(program, window, cx)));
    let running = |w: &VisualTestContext, count: usize| {
        chat.read_with(w, |chat, _| {
            let turns = chat.turns();
            turns.len() == count
                && chat.summary().state == State::Running
                && matches!(turns[count - 1].state, TurnState::Running { .. })
        })
    };
    wait_for(w, "first reply", |w| running(w, 1));
    for text in ["second", "third"] {
        w.simulate_input(text);
        enter(w);
    }
    assert!(w.debug_bounds("queue-steer").is_some());
    w.simulate_input("urgent");
    w.simulate_keystrokes("secondary-enter");
    assert_eq!(
        chat.read_with(w, |chat, cx| chat.draft_text(cx)).as_deref(),
        Some("")
    );
    let keystroke = w.update(|_, cx| {
        Keystroke::parse_with_os("secondary-enter", cx.platform_info().os).unwrap()
    });
    w.simulate_event(KeyUpEvent { keystroke });
    wait_for(w, "steered reply", |w| running(w, 2));
    w.simulate_input("unsent");
    w.simulate_keystrokes("secondary-shift-enter");
    wait_for(w, "queued replies", |_| {
        handle.record().turn_count() == 4 && !handle.busy()
    });
    let turns = chat.read_with(w, |chat, _| chat.turns());
    let interrupted = TurnState::Finished(Outcome::Interrupted);
    let completed = TurnState::Finished(Outcome::Completed);
    assert_eq!(
        turns
            .iter()
            .map(|turn| (turn.prompt.as_deref().unwrap(), &turn.state))
            .collect::<Vec<_>>(),
        [
            ("first", &interrupted),
            ("urgent", &interrupted),
            ("second", &completed),
            ("third", &completed),
        ]
    );
    assert_eq!(
        chat.read_with(w, |chat, cx| chat.draft_text(cx)).as_deref(),
        Some("unsent")
    );
    assert!(handle.queue().is_empty());
    let sent = std::fs::read_to_string(project.path().join("received")).unwrap();
    assert_eq!(
        sent.lines()
            .filter(|line| line.contains("interrupt"))
            .count(),
        2
    );
}

#[gpui::test]
fn native_steer_needs_a_receipt_and_never_retries_a_declined_message(cx: &mut TestAppContext) {
    use crate::{accounts::Provider, models::Model};
    use globe_engine::thread::Action;
    cx.executor().allow_parking();
    let (chat, handle, w, project) = open(cx);
    let program = project.path().join("provider");
    let thread = serde_json::json!({"id":1,"result":{
        "thread":{"id":"thread"}, "model":"gpt-6.2-sol", "modelProvider":"openai", "cwd":project.path(),
        "sandbox":{"type":"readOnly"}, "approvalPolicy":"untrusted", "approvalsReviewer":"user"
    }});
    let script = r#"#!/bin/sh
set -eu
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> received; }
recv
echo '{"id":0,"result":{}}'
recv
recv
echo 'THREAD'
recv
echo '{"id":2,"result":{"turn":{"id":"t","status":"inProgress"}}}'
recv
echo '{"id":3,"result":{"turnId":"t"}}'
recv
echo '{"id":4,"error":{"code":-32600,"message":"declined"}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'
"#;
    globe_testing::script(&program, &script.replace("THREAD", &thread.to_string()));
    handle
        .desk(Action::SetModel(Model {
            provider: Provider::Codex,
            ..Default::default()
        }))
        .unwrap();
    w.simulate_input("first");
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.submit_to(program, window, cx)));
    wait_for(w, "Codex turn", |_| handle.queue().live_turn() == Some("t"));
    w.simulate_input("second");
    enter(w);
    w.simulate_input("urgent");
    w.simulate_keystrokes("secondary-enter");
    let keystroke = w.update(|_, cx| {
        Keystroke::parse_with_os("secondary-enter", cx.platform_info().os).unwrap()
    });
    w.simulate_event(KeyUpEvent { keystroke });
    wait_for(w, "first steer receipt", |_| {
        handle.record().session.turns()[0].followups.len() == 1
    });
    assert!(handle.busy());
    w.simulate_input("unsent");
    w.simulate_keystrokes("secondary-shift-enter");
    wait_for(w, "refusal and completion", |_| !handle.busy());
    let turns = chat.read_with(w, |chat, _| chat.turns());
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].followups.len(), 1);
    assert_eq!(turns[0].followups[0].text, "urgent");
    assert!(handle.queue().paused());
    assert_eq!(handle.queue().len(), 1);
    assert_eq!(handle.queue().prompts().next().unwrap().1.text, "second");
    assert_eq!(
        chat.read_with(w, |chat, cx| chat.draft_text(cx)).as_deref(),
        Some("unsent")
    );
    let sent = std::fs::read_to_string(project.path().join("received")).unwrap();
    assert_eq!(sent.matches("turn/start").count(), 1);
    assert_eq!(sent.matches("turn/steer").count(), 2);
    assert!(!sent.contains("turn/interrupt"));
}

#[gpui::test]
fn remapped_model_numbers_only_change_the_detached_picker(cx: &mut TestAppContext) {
    use crate::shell::{NewThread, PopOutThread};
    let (shell, main) = setup(cx);
    let profile = tempfile::tempdir().unwrap();
    std::fs::write(profile.path().join("keybindings.json"),
        r#"[{"command":"modelPicker.jump.2","key":"mod+alt+y","when":"modelPickerOpen && isDesktop"}]"#).unwrap();
    shell.update(main, |s, cx| {
        s.preferences = Some(profile.path().join("spaces.json"));
        s.load_shortcuts(cx);
        s.popouts.enabled = true;
    });
    main.simulate_input("first draft");
    let first = shell.read_with(main, |s, cx| {
        s.engine
            .thread(s.spaces[0].threads[0].read(cx).id())
            .unwrap()
    });
    let before = first.record().model;
    main.dispatch_action(PopOutThread);
    main.run_until_parked();
    let here = main.update(|w, _| w.window_handle());
    let other = main.cx.windows().into_iter().find(|w| *w != here).unwrap();
    let mut popout = VisualTestContext::from_window(other, &main.cx);
    main.dispatch_action(NewThread);
    main.run_until_parked();
    main.simulate_input("another draft");
    popout.simulate_keystrokes("secondary-shift-m");
    popout.simulate_keystrokes("secondary-shift-down secondary-2");
    assert!(popout.debug_bounds("model-picker").is_some());
    assert_eq!(first.record().model, before);
    popout.simulate_keystrokes("secondary-alt-y enter");
    assert_eq!(
        first.record().model.unwrap().id.as_deref(),
        Some("gpt-6.2-sol")
    );
    assert_eq!(first.record().draft, "first draft");
    shell.read_with(main, |s, cx| {
        let space = &s.spaces[s.active];
        let current = space.threads[space.selected].read(cx);
        assert_eq!(current.draft_text(cx).as_deref(), Some("another draft"));
        assert_eq!(
            s.engine.thread(current.id()).unwrap().record().model,
            before
        );
    });
}

#[gpui::test]
fn model_numbers_are_exclusive_to_the_picker(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.update(|cx| {
        let map = cx.key_bindings();
        let map = map.borrow();
        let stack = |names: &[&str]| {
            names
                .iter()
                .map(|name| KeyContext::parse(name).unwrap())
                .collect::<Vec<_>>()
        };
        let picker = stack(&["Conversation", "ModelPicker", "Input"]);
        let draft = stack(&["Conversation", "Input"]);
        for slot in 0..9 {
            let action = PickerShortcut::Jump(slot);
            let key = map.bindings_for_action(&action).next_back().unwrap();
            assert!(key.predicate().unwrap().depth_of(&picker).is_some());
            assert!(key.predicate().unwrap().depth_of(&draft).is_none());
        }
        for entry in super::super::table(false).iter().filter(|entry| {
            entry.command.starts_with("thread.jump.") || entry.command.starts_with("project.jump.")
        }) {
            for binding in map.bindings_for_action(entry.action.as_ref()) {
                assert!(binding.predicate().unwrap().depth_of(&picker).is_none());
                assert!(binding.predicate().unwrap().depth_of(&draft).is_some());
            }
        }
    });
}
