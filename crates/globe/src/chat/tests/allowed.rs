//! Allowing a request for the session, through a scripted CLI.

use super::{Chat, click, open, wait};
use crate::{archive::Worker, history::Record};
use globe_core::claude;
use globe_core::session::{Command, Decision, Grant};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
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
    wait(chat, cx, |chat| chat.request_id().is_some());
}

fn answered(chat: &Entity<Chat>, cx: &mut VisualTestContext) {
    wait(chat, cx, |chat| !chat.busy());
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
    chat.update(cx, |chat, _| chat.executable = Some(program));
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
    assert!(cx.debug_bounds("allowed").is_some());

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
        chat.pending.is_none() && chat.agent_active()
    });
    click(cx, "ask-again");
    assert!(chat.read_with(cx, |chat, _| chat.agent.is_some()));
    assert!(cx.debug_bounds("allowed").is_some());
    chat.update(cx, |chat, _| chat.shutdown());
}

#[gpui::test]
fn a_long_offer_in_a_small_window_keeps_every_button(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let program = program(folder.path());
    let worker = Worker::start(folder.path().into());
    let (chat, cx) = open(cx, Record::new(folder.path().into()), &worker);
    cx.simulate_resize(size(px(448.), px(484.)));
    chat.update(cx, |chat, _| chat.executable = Some(program));
    ask(&chat, cx, "long");
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    let card = cx.debug_bounds("request").unwrap();
    for button in ["allow-session", "deny", "allow"] {
        let bounds = cx.debug_bounds(button).unwrap();
        assert!(
            bounds.bottom() <= card.bottom(),
            "{button} {bounds:?} {card:?}"
        );
    }
    let composer = cx.debug_bounds("composer").unwrap();
    assert!(card.bottom() <= composer.top());
    assert!(composer.bottom() <= px(484.), "{composer:?}");
    // Neither the request nor what is offered is squeezed to less than two lines.
    for part in ["request-text", "session-offer"] {
        let height = cx.debug_bounds(part).unwrap().size.height;
        assert!(height >= px(40.), "{part} {height:?}");
    }
    click(cx, "allow-session");
    answered(&chat, cx);
    let answer = last_answer(folder.path());
    assert!(matches!(answer, Decision::AllowForSession { .. }));

    // With something already allowed, a second long request still fits.
    assert!(cx.debug_bounds("allowed").is_some());
    ask(&chat, cx, "long");
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("allowed").is_none());
    let card = cx.debug_bounds("request").unwrap();
    for button in ["allow-session", "deny", "allow"] {
        let bounds = cx.debug_bounds(button).unwrap();
        assert!(
            bounds.bottom() <= card.bottom(),
            "{button} {bounds:?} {card:?}"
        );
    }
    let composer = cx.debug_bounds("composer").unwrap();
    assert!(composer.bottom() <= px(484.), "{composer:?}");
    click(cx, "deny");
    answered(&chat, cx);
    chat.update(cx, |chat, _| chat.shutdown());
}
