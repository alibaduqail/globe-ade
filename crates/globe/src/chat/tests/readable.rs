//! What a permission request shows before the user answers it.

use super::{Chat, open};
use crate::{archive::Worker, history::Record};
use globe_core::session::{
    Ask, BlockContent, Command, Event, Outcome, RequestId, SessionId, ToolCallId,
};
use gpui::{Entity, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px};
use serde_json::{Value, json};

/// Leaves a chat waiting for the user to allow `tool` with `input`.
fn ask(chat: &Entity<Chat>, cx: &mut VisualTestContext, request: &str, tool: &str, input: Value) {
    let block = serde_json::from_str(request).unwrap();
    let call = ToolCallId::new(request);
    let events = vec![
        Event::Sent(Command::Prompt("Do it".into())),
        Event::TurnStarted {
            session: SessionId::new("s"),
            model: "m".into(),
            cwd: "/project".into(),
        },
        Event::BlockCompleted {
            block,
            content: BlockContent::ToolCall {
                call: call.clone(),
                name: tool.into(),
                input: input.clone(),
            },
            aborted: false,
        },
        Event::RequestOpened {
            request: RequestId::new(request),
            call,
            ask: Ask::Permission {
                tool: tool.into(),
                input,
                description: None,
                grants: Vec::new(),
            },
        },
    ];
    cx.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    cx.run_until_parked();
}

fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

#[gpui::test]
fn an_edit_request_shows_its_file_and_changed_lines(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let project = tempfile::tempdir().unwrap();
    let worker = Worker::start(project.path().into());
    let (chat, cx) = open(cx, Record::new(project.path().into()), &worker);
    let file = project.path().join("src/retry.py");
    ask(
        &chat,
        cx,
        "1",
        "Edit",
        json!({ "file_path": file, "old_string": "a = 1", "new_string": "a = 2" }),
    );
    for part in ["readable-file", "readable-removed", "readable-added"] {
        assert!(cx.debug_bounds(part).is_some(), "missing {part}");
    }
}

#[gpui::test]
fn a_long_request_says_there_is_more_below_until_it_is_scrolled(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let project = tempfile::tempdir().unwrap();
    let worker = Worker::start(project.path().into());
    let (chat, cx) = open(cx, Record::new(project.path().into()), &worker);
    ask(&chat, cx, "1", "Bash", json!({ "command": "ls" }));
    frame(cx);
    assert!(cx.debug_bounds("more-below").is_none());

    let long = json!({ "command": "echo next\n".repeat(80) });
    cx.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            let withdrawn = Event::RequestWithdrawn {
                request: RequestId::new("1"),
            };
            let ended = Event::TurnFinished {
                outcome: Outcome::Completed,
            };
            chat.feed(vec![withdrawn, ended], window, cx)
        })
    });
    ask(&chat, cx, "2", "Bash", long);
    frame(cx);
    let hint = cx.debug_bounds("more-below").expect("more below");
    cx.simulate_event(ScrollEvent {
        position: hint.center() - point(px(0.), px(40.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-100_000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    frame(cx);
    assert!(cx.debug_bounds("more-below").is_none());
}
