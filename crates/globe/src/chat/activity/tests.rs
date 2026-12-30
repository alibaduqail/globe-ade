use super::{Preferences, ToolCalls};
use crate::{
    archive::Worker,
    chat::{Chat, tests::open},
    history::Record,
};
use globe_core::session::{BlockContent, Command, Event, Outcome, ToolCallId};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use serde_json::json;

fn chat<'a>(
    cx: &'a mut TestAppContext,
    path: &std::path::Path,
    calls: ToolCalls,
) -> (Entity<Chat>, &'a mut VisualTestContext, Worker) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(Preferences {
            calls,
            ..Default::default()
        })
    });
    let worker = Worker::start(path.join("support"));
    let (chat, cx) = open(cx, Record::new(path.into()), &worker);
    cx.simulate_resize(size(px(900.), px(950.)));
    (chat, cx, worker)
}

fn feed(chat: &Entity<Chat>, cx: &mut VisualTestContext, events: Vec<Event>) {
    cx.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    cx.run_until_parked();
}

fn block(id: u64, content: BlockContent) -> Event {
    Event::BlockCompleted {
        block: serde_json::from_value(id.into()).unwrap(),
        content,
        aborted: false,
    }
}

fn command(id: u64, command: &str) -> Event {
    block(
        id,
        BlockContent::ToolCall {
            call: ToolCallId::new(id.to_string()),
            name: "Bash".into(),
            input: json!({"command": command}),
        },
    )
}

fn result(id: u64, is_error: bool) -> Event {
    Event::ToolFinished {
        call: ToolCallId::new(id.to_string()),
        output: if is_error { "Missing file" } else { "OK" }.into(),
        is_error,
    }
}

#[gpui::test]
fn hide_successful_keeps_running_and_failed_calls_without_empty_groups(cx: &mut TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let (chat, cx, _worker) = chat(cx, project.path(), ToolCalls::HideSuccessful);
    feed(
        &chat,
        cx,
        vec![
            Event::Sent(Command::Prompt("Check the files".into())),
            command(1, "ls"),
            command(2, "cat missing"),
        ],
    );
    assert!(cx.debug_bounds("live-steps-2").is_some());
    feed(&chat, cx, vec![result(1, false)]);
    assert!(cx.debug_bounds("live-steps-2").is_none());
    assert!(cx.debug_bounds("live-disclosure-3").is_some());
    feed(
        &chat,
        cx,
        vec![
            result(2, true),
            block(3, BlockContent::Text("Done".into())),
            Event::TurnFinished {
                outcome: Outcome::Completed,
            },
        ],
    );
    assert!(cx.debug_bounds("live-failed").is_some());
    assert!(cx.debug_bounds("live-answer").is_some());
    cx.update(|_, cx| {
        cx.set_global(Preferences::default());
        cx.refresh_windows();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("live-steps-2").is_some());
}

#[gpui::test]
fn zen_reveals_the_in_progress_reply_for_find_then_keeps_only_the_final_answer(
    cx: &mut TestAppContext,
) {
    let project = tempfile::tempdir().unwrap();
    let (chat, cx, _worker) = chat(cx, project.path(), ToolCalls::Zen);
    feed(
        &chat,
        cx,
        vec![
            Event::Sent(Command::Prompt("Check the folder".into())),
            block(1, BlockContent::Text("Checking now".into())),
            command(2, "ls"),
        ],
    );
    assert!(cx.debug_bounds("live-prompt").is_some());
    assert!(cx.debug_bounds("live-answer").is_none());
    assert!(cx.debug_bounds("live-disclosure-4").is_none());
    assert!(cx.debug_bounds("thinking").is_some());
    cx.update(|window, cx| chat.update(cx, |chat, cx| assert!(chat.find(window, cx))));
    cx.run_until_parked();
    assert!(cx.debug_bounds("live-answer").is_some());
    assert!(cx.debug_bounds("live-disclosure-4").is_none());
    cx.simulate_input("Checking");
    cx.run_until_parked();
    assert_eq!(chat.read_with(cx, |chat, cx| chat.find_state(cx)).1, 1);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("find-bar").is_none());
    assert!(cx.debug_bounds("live-answer").is_none());
    feed(
        &chat,
        cx,
        vec![
            result(2, false),
            block(3, BlockContent::Text("The folder is empty.".into())),
            Event::TurnFinished {
                outcome: Outcome::Completed,
            },
        ],
    );
    assert!(cx.debug_bounds("live-answer").is_some());
    assert!(cx.debug_bounds("live-disclosure-4").is_none());
    crate::chat::tests::settle(cx);
    let (_, reply) = chat.read_with(cx, |chat, cx| chat.reply_and_drawn_tail(cx));
    assert_eq!(reply.as_deref(), Some("The folder is empty."));
}

#[gpui::test]
fn hiding_calls_keeps_agent_text_approval_and_errors(cx: &mut TestAppContext) {
    use globe_core::session::{Ask, RequestId};
    let project = tempfile::tempdir().unwrap();
    let (chat, cx, _worker) = chat(cx, project.path(), ToolCalls::HideAll);
    let request = RequestId::new("permission");
    feed(
        &chat,
        cx,
        vec![
            Event::Sent(Command::Prompt("Read the file".into())),
            block(1, BlockContent::Text("Checking permissions.".into())),
            command(2, "cat missing"),
            Event::RequestOpened {
                request: request.clone(),
                call: ToolCallId::new("2"),
                ask: Ask::Permission {
                    tool: "Bash".into(),
                    input: json!({"command":"cat missing"}),
                    description: None,
                    grants: vec![],
                    why: Default::default(),
                },
            },
        ],
    );
    assert!(cx.debug_bounds("request-title").is_some());
    assert!(cx.debug_bounds("live-answer").is_some());
    assert!(cx.debug_bounds("live-disclosure-4").is_none());
    feed(
        &chat,
        cx,
        vec![
            Event::RequestWithdrawn { request },
            command(3, "ls missing"),
            result(3, true),
            Event::TurnFinished {
                outcome: Outcome::Failed {
                    errors: vec!["Couldn't finish".into()],
                },
            },
        ],
    );
    assert!(cx.debug_bounds("live-tool-error").is_some());
    assert!(cx.debug_bounds("live-turn-notice").is_some());
    assert!(cx.debug_bounds("request-title").is_none());
}

#[gpui::test]
fn a_chat_window_follows_its_base_title_with_status_prefixes_off(cx: &mut TestAppContext) {
    use gpui::{Context, IntoElement, ParentElement, Render, Window, div};

    struct ChatWindow(&'static str);
    impl Render for ChatWindow {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().children(super::announce(self.0, window, cx, |_, _, _| None))
        }
    }
    let (window, w) = cx.add_window_view(|_, _| ChatWindow("Draft — Project"));
    w.run_until_parked();
    assert_eq!(w.window_title().as_deref(), Some("Draft — Project"));
    window.update(w, |view, cx| {
        view.0 = "Renamed — Project";
        cx.notify();
    });
    w.run_until_parked();
    assert_eq!(w.window_title().as_deref(), Some("Renamed — Project"));
}
