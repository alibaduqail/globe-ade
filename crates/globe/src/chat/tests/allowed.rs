//! Allowing a request for the session, through a scripted CLI.

use super::{Chat, Record, Worker, click, open, wait, wait_for};
use crate::{chat::request_card::session_name, models::Catalog};
use globe_core::claude;
use globe_core::runtime::Permissions;
use globe_core::session::{Ask, Command, Decision, Event, Grant, RequestId, ToolCallId};
use globe_engine::thread::Action;
use gpui::{Entity, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};

/// A CLI that asks to run a command for each prompt. It offers a rule for every
/// prompt but those saying `plain`, a long one for those saying `long`, and
/// records its launches and the answers.
fn program(folder: &Path) -> std::path::PathBuf {
    let request = |command: &str, suggestions: Value| {
        json!({"type":"control_request","request_id":"REQUEST","request":{
            "subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"call",
            "input":{"command":command},
            "permission_suggestions":suggestions}})
        .to_string()
    };
    let rule = |rule: &str| {
        json!([{"type":"addRules","behavior":"allow","destination":"localSettings",
            "rules":[{"toolName":"Bash","ruleContent":rule}]}])
    };
    let offered = request("git commit -m one", rule("git commit *"));
    let words = "make every part of the whole project again ".repeat(30);
    let long = request(&words, rule(&words));
    let init = json!({"type":"system","subtype":"init","session_id":"s","model":"m","cwd":"/"});
    let result = json!({"type":"result","subtype":"success","is_error":false,"session_id":"s",
        "result":"ok","result_index":0});
    let program = folder.join("claude");
    globe_testing::script(
        &program,
        &format!(
            r#"#!/bin/sh
cd "$(dirname "$0")"
echo launch >> launches
n=0
while IFS= read -r line; do
  n=$((n+1))
  case "$line" in
    *control_response*) printf '%s\n' "$line" >> answers; printf '%s\n' '{result}' ;;
    *hold*) printf '%s\n' '{init}' ;;
    *plain*) printf '%s\n' '{init}'; printf '%s\n' '{plain}' | sed "s/REQUEST/$$-$n/" ;;
    *long*) printf '%s\n' '{init}'; printf '%s\n' '{long}' | sed "s/REQUEST/$$-$n/" ;;
    *) printf '%s\n' '{init}'; printf '%s\n' '{offered}' | sed "s/REQUEST/$$-$n/" ;;
  esac
done
"#,
            plain = request("git commit -m one", json!([])),
        ),
    );
    program
}

fn ask(chat: &Entity<Chat>, cx: &mut VisualTestContext, prompt: &str) {
    cx.simulate_input(prompt);
    cx.simulate_keystrokes("enter");
    wait(chat, cx, |chat| chat.thread.request_id().is_some());
    // A narrow card can hide Allow until the user has read the request.
    wait_for(cx, "the card", |cx| cx.debug_bounds("request").is_some());
}

fn answered(chat: &Entity<Chat>, cx: &mut VisualTestContext) {
    wait(chat, cx, |chat| !chat.thread.busy());
}

fn last_answer(folder: &Path) -> Decision {
    let answers = fs::read_to_string(folder.join("answers")).unwrap();
    let line = answers.lines().last().unwrap();
    match claude::parse_host_line(line).unwrap().command {
        Command::Answer { decision, .. } => decision,
        other => panic!("not an answer: {other:?}"),
    }
}

#[gpui::test]
fn a_request_is_allowed_for_the_session_only_by_its_own_button(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let program = program(folder.path());
    let worker = Worker::start(folder.path().into());
    let (chat, cx) = open(cx, Record::new(folder.path().into()), &worker);
    cx.simulate_resize(size(px(740.), px(700.)));
    chat.update(cx, |chat, _| chat.thread.use_program(program));
    let launches = || {
        let launches = fs::read_to_string(folder.path().join("launches")).unwrap();
        launches.lines().count()
    };

    // The allow key still means once, with the other choice on the card.
    ask(&chat, cx, "first");
    assert!(cx.debug_bounds("session-offer").is_some());
    assert!(cx.debug_bounds("allow-session").is_some());
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.update(|window, cx| chat.update(cx, |chat, cx| chat.allow_key(false, window, cx)));
    answered(&chat, cx);
    assert!(matches!(last_answer(folder.path()), Decision::Allow { .. }));
    assert!(cx.debug_bounds("allowed").is_none());

    ask(&chat, cx, "second");
    click(cx, "allow-session");
    answered(&chat, cx);
    let Decision::AllowForSession { grants, .. } = last_answer(folder.path()) else {
        panic!("not for the session")
    };
    let rule = Grant::Tool {
        tool: "Bash".into(),
        rule: Some("git commit *".into()),
    };
    assert_eq!(grants, [rule]);
    let sent = fs::read_to_string(folder.path().join("answers")).unwrap();
    assert!(!sent.contains("localSettings"), "{sent}");
    // One line says so, and a click says exactly what.
    let height = |cx: &mut VisualTestContext| cx.debug_bounds("allowed").unwrap().size.height;
    let line = height(cx);
    assert!(line < px(40.), "{line:?}");
    click(cx, "allowed-show");
    cx.run_until_parked();
    assert!(height(cx) > line + px(10.));
    click(cx, "allowed-show");
    cx.run_until_parked();
    assert_eq!(height(cx), line);

    // A request with nothing to offer has no third choice.
    ask(&chat, cx, "plain");
    assert!(cx.debug_bounds("allow").is_some());
    assert!(cx.debug_bounds("allow-session").is_none());
    assert!(cx.debug_bounds("session-offer").is_none());
    // The card has the room to itself until it is answered.
    assert!(cx.debug_bounds("allowed").is_none());
    click(cx, "allow");
    answered(&chat, cx);
    assert_eq!(launches(), 1);

    click(cx, "ask-again");
    cx.run_until_parked();
    assert!(cx.debug_bounds("allowed").is_none());
    ask(&chat, cx, "third");
    assert_eq!(launches(), 2);
    assert!(cx.debug_bounds("allowed").is_none());
    click(cx, "deny");
    answered(&chat, cx);

    // Nothing is taken back under a running reply.
    ask(&chat, cx, "fourth");
    click(cx, "allow-session");
    answered(&chat, cx);
    cx.simulate_input("hold");
    cx.simulate_keystrokes("enter");
    wait(&chat, cx, |chat| {
        chat.thread.busy() && chat.thread.read(|thread| thread.pending().is_none())
    });
    click(cx, "ask-again");
    cx.run_until_parked();
    assert!(chat.read_with(cx, |chat, _| chat.thread.agent().is_some()));
    assert!(cx.debug_bounds("allowed").is_some());
    chat.update(cx, |chat, _| chat.shutdown());
}

#[gpui::test]
fn a_small_window_shows_the_request_first_and_the_grant_before_it_can_be_given(
    cx: &mut TestAppContext,
) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let program = program(folder.path());
    let worker = Worker::start(folder.path().into());
    let (chat, cx) = open(cx, Record::new(folder.path().into()), &worker);
    cx.simulate_resize(size(px(448.), px(484.)));
    chat.update(cx, |chat, _| chat.thread.use_program(program));
    let settle = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    };
    ask(&chat, cx, "long");
    settle(cx);
    // Beside a sidebar the card can be this narrow. The request comes first, and
    // the buttons leave it room.
    for width in [448., 252.] {
        cx.simulate_resize(size(px(width), px(484.)));
        settle(cx);
        let card = cx.debug_bounds("request").unwrap();
        let text = cx.debug_bounds("request-text").unwrap();
        assert!(text.size.height > px(50.), "{width} {text:?}");
        for button in ["deny", "read-on"] {
            let bounds = cx.debug_bounds(button).unwrap();
            assert!(
                bounds.bottom() <= card.bottom()
                    && bounds.left() >= card.left()
                    && bounds.right() <= card.right(),
                "{button} {bounds:?} {card:?}"
            );
        }
        assert!(card.bottom() <= cx.debug_bounds("composer").unwrap().top());
        assert!(cx.debug_bounds("more-below").is_some());
        assert!(cx.debug_bounds("allow").is_none());
        assert!(cx.debug_bounds("allow-session").is_none());
    }

    // With more room the button is there. What it covers is still out of view,
    // so it does nothing.
    cx.simulate_resize(size(px(740.), px(400.)));
    settle(cx);
    assert!(cx.debug_bounds("more-below").is_some());
    click(cx, "allow-session");
    cx.run_until_parked();
    assert!(chat.read_with(cx, |chat, _| {
        chat.thread.read(|thread| thread.pending().is_none())
    }));
    assert!(cx.debug_bounds("request").is_some());

    cx.simulate_resize(size(px(448.), px(484.)));
    settle(cx);
    let text = cx.debug_bounds("request-text").unwrap();
    cx.simulate_event(ScrollEvent {
        position: text.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-100_000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    settle(cx);
    assert!(cx.debug_bounds("more-below").is_none());
    click(cx, "allow-session");
    answered(&chat, cx);
    let answer = last_answer(folder.path());
    assert!(matches!(answer, Decision::AllowForSession { .. }));
    chat.update(cx, |chat, _| chat.shutdown());
}

#[gpui::test]
fn a_plan_has_buttons_that_say_what_they_begin(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    for (tool, input, answers, decline) in [
        (
            "ExitPlanMode",
            json!({"plan":"# Bake\n\n1. Mix\n2. Wait","planFilePath":"/plans/a.md"}),
            ["Start", "Start and allow edits", "Keep planning"],
            "Send and keep planning",
        ),
        // The agent wrote none, and to agree lets it begin all the same.
        (
            "ExitPlanMode",
            json!({}),
            ["Start", "Start and allow edits", "Keep planning"],
            "Send and keep planning",
        ),
        (
            "Bash",
            json!({"command":"date"}),
            ["Allow once", "Allow for session", "Deny"],
            "Deny and send",
        ),
    ] {
        let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
        w.simulate_resize(size(px(1000.), px(800.)));
        let ask = Ask::Permission {
            tool: tool.into(),
            input,
            description: None,
            grants: vec![Grant::Edits],
            why: Default::default(),
        };
        let request = Event::RequestOpened {
            request: RequestId::new("r"),
            call: ToolCallId::new("c"),
            ask,
        };
        let events = vec![Event::Sent(Command::Prompt("Bake".into())), request];
        w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
        w.run_until_parked();
        for button in ["allow", "allow-session", "deny", "session-offer"] {
            assert!(w.debug_bounds(button).is_some(), "{button}");
        }
        chat.read_with(w, |chat, _| {
            let body = &chat.card.as_ref().unwrap().body;
            let [yes, no] = body.answers();
            assert_eq!([yes, session_name(body.is_plan()), no], answers);
            assert_eq!(chat.decline_name(), decline);
        });
    }
}

#[gpui::test]
fn planning_and_permissions_are_independent_across_providers(cx: &mut TestAppContext) {
    use globe_core::runtime::InteractionMode;
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    w.simulate_resize(size(px(1000.), px(800.)));
    let settings = |w: &VisualTestContext| {
        chat.read_with(w, |chat, _| {
            let record = chat.thread.record();
            (record.permissions, record.interaction)
        })
    };
    click(w, "toggle-plan");
    w.run_until_parked();
    assert_eq!(settings(w), (Permissions::Manual, InteractionMode::Plan));
    let codex = w.update(|_, cx| cx.global::<Catalog>().groups()[1].model("gpt-6.2-sol"));
    chat.read_with(w, |chat, _| {
        chat.thread.desk(Action::SetModel(codex)).unwrap()
    });
    w.run_until_parked();
    click(w, "choose-permissions");
    w.run_until_parked();
    assert!(w.debug_bounds("permissions-plan").is_none());
    click(w, "permissions-edits");
    w.run_until_parked();
    assert_eq!(settings(w), (Permissions::Edits, InteractionMode::Plan));
    click(w, "toggle-plan");
    w.run_until_parked();
    assert_eq!(settings(w), (Permissions::Edits, InteractionMode::Default));
}

/// Enter comes before the file is written, and the answer names it all the same.
#[gpui::test]
fn an_answer_waits_for_the_long_text_that_was_pasted_into_it(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let program = program(folder.path());
    let worker = Worker::start(folder.path().into());
    let (chat, cx) = open(cx, Record::new(folder.path().into()), &worker);
    chat.update(cx, |chat, _| chat.thread.use_program(program));
    ask(&chat, cx, "plain");
    cx.simulate_input("Look at this: ");
    let log = gpui::ClipboardItem::new_string("a line\n".repeat(2_000));
    cx.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            assert!(chat.paste(&log, window, cx));
            chat.submit(window, cx);
            assert!(chat.thread.request_id().is_some(), "not without the file");
        })
    });
    answered(&chat, cx);
    let Decision::Deny { message } = last_answer(folder.path()) else {
        panic!("not an answer in words")
    };
    assert!(message.contains("Look at this: "), "{message}");
    assert!(message.contains("pasted-1.txt"), "{message}");
}
