use super::super::tests::{click, setup};
use crate::{
    chat::activity::{Announcements, ToolCalls},
    spaces::Settings,
};
use globe_core::session::{
    Ask, BlockContent, Choice, Command, Event, Outcome, Question, RequestId, ToolCallId,
};
use gpui::{TestAppContext, VisualTestContext, px, size};
use serde_json::json;

pub(in crate::shell) fn spoken(w: &mut VisualTestContext) -> String {
    let tree = w.update(|window, _| window.debug_a11y_tree_json().unwrap());
    let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
    tree["nodes"]
        .as_object()
        .unwrap()
        .values()
        .map(|node| &node["aria"])
        .filter(|aria| aria["role"] == "Status")
        .filter_map(|aria| aria["value"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn block(id: u64, content: BlockContent) -> Event {
    Event::BlockCompleted {
        block: serde_json::from_value(id.into()).unwrap(),
        content,
        aborted: false,
    }
}

#[gpui::test]
fn the_messages_level_reads_each_new_interim_reply_once_in_order(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1250.), px(900.)));
    w.simulate_accessibility_activation();
    w.update(|_, cx| cx.refresh_windows());
    w.run_until_parked();
    let chat = shell.read_with(w, |s, _| {
        let space = &s.spaces[s.active];
        space.threads[space.selected].clone()
    });
    let feed = |w: &mut VisualTestContext, events| {
        w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
        w.run_until_parked();
    };
    let text = |id, words: &str| block(id, BlockContent::Text(words.into()));
    feed(
        w,
        vec![
            Event::Sent(Command::Prompt("Inspect".into())),
            text(1, "Already finished"),
            block(2, BlockContent::Thinking("Private".into())),
        ],
    );
    assert_eq!(spoken(w), "Working");
    w.simulate_keystrokes("secondary-,");
    click(w, "chat-settings");
    click(w, "announce-messages");
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(spoken(w).is_empty());
    feed(
        w,
        vec![
            text(3, "First observation"),
            text(4, "Second observation"),
            block(
                5,
                BlockContent::ToolCall {
                    call: ToolCallId::new("step"),
                    name: "Bash".into(),
                    input: json!({"command":"ls src"}),
                },
            ),
        ],
    );
    assert_eq!(spoken(w), "First observation. Second observation");
    let delivery = |w: &mut VisualTestContext| {
        let tree = w.update(|window, _| window.debug_a11y_tree_json().unwrap());
        let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
        tree["nodes"]
            .as_object()
            .unwrap()
            .values()
            .find(|node| {
                node["aria"]["role"] == "Status"
                    && node["aria"]["value"] == "First observation. Second observation"
            })
            .unwrap()["accesskit_id"]
            .clone()
    };
    let first = delivery(w);
    w.update(|_, cx| cx.refresh_windows());
    w.run_until_parked();
    assert_eq!(delivery(w), first);
    feed(
        w,
        vec![
            text(6, "First observation. Second observation"),
            block(7, BlockContent::Thinking("Private".into())),
        ],
    );
    assert_ne!(delivery(w), first);
    feed(
        w,
        vec![
            text(8, &"🐝".repeat(2001)),
            block(9, BlockContent::Thinking("Private".into())),
        ],
    );
    assert_eq!(
        spoken(w),
        format!("{} More in the thread.", "🐝".repeat(2000))
    );
}

#[gpui::test]
fn the_open_chat_announces_progress_even_when_zen_hides_it(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1360.), px(920.)));
    w.simulate_accessibility_activation();
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    w.simulate_keystrokes("secondary-,");
    click(w, "chat-settings");
    click(w, "chat-zen");
    click(w, "announce-everything");
    click(w, "chat-window-title-on");
    let saved = Settings::load(&file).unwrap().activity;
    assert_eq!(saved.calls, ToolCalls::Zen);
    assert_eq!(saved.announcements, Announcements::Everything);
    assert!(saved.window_title);
    w.simulate_keystrokes("escape");
    let chat = shell.read_with(w, |s, _| {
        let space = &s.spaces[s.active];
        space.threads[space.selected].clone()
    });
    let feed = |w: &mut VisualTestContext, events| {
        w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
        w.run_until_parked();
    };
    feed(
        w,
        vec![
            Event::Sent(Command::Prompt("Inspect the project".into())),
            block(1, BlockContent::Thinking("private thought".into())),
        ],
    );
    assert!(w.window_title().unwrap().starts_with("Working"));
    assert!(spoken(w).contains("Working"));
    assert!(!spoken(w).contains("private thought"));
    feed(
        w,
        vec![block(
            2,
            BlockContent::Text("Inspecting the checkout".into()),
        )],
    );
    assert!(!spoken(w).contains("Inspecting the checkout"));
    let call = ToolCallId::new("step");
    let input = json!({"command":"ls src"});
    feed(
        w,
        vec![block(
            3,
            BlockContent::ToolCall {
                call: call.clone(),
                name: "Bash".into(),
                input: input.clone(),
            },
        )],
    );
    let words = spoken(w);
    assert!(words.contains("Inspecting the checkout"), "{words}");
    assert!(words.contains("ls src"), "{words}");
    let request = RequestId::new("approval");
    feed(
        w,
        vec![Event::RequestOpened {
            request: request.clone(),
            call,
            ask: Ask::Permission {
                tool: "Bash".into(),
                input,
                description: None,
                grants: vec![],
                why: Default::default(),
            },
        }],
    );
    assert!(w.window_title().unwrap().starts_with("Needs approval"));
    assert!(spoken(w).contains("Needs approval"));
    let question = RequestId::new("choose");
    feed(
        w,
        vec![
            Event::RequestWithdrawn { request },
            Event::RequestOpened {
                request: question.clone(),
                call: ToolCallId::new("where"),
                ask: Ask::Question {
                    questions: vec![Question {
                        text: "Where should I look?".into(),
                        header: None,
                        options: vec![Choice {
                            label: "Here".into(),
                            description: None,
                        }],
                        multi_select: false,
                        allow_custom_answer: false,
                    }],
                    input: json!({}),
                },
            },
        ],
    );
    assert!(w.window_title().unwrap().starts_with("Needs your input"));
    assert!(w.debug_bounds("choice-0-0").is_some());
    assert!(spoken(w).contains("Needs your input"));
    feed(
        w,
        vec![
            Event::RequestWithdrawn { request: question },
            block(4, BlockContent::Text("Here is the final answer".into())),
            Event::TurnFinished {
                outcome: Outcome::Completed,
            },
        ],
    );
    assert_eq!(spoken(w), "Done");
    assert!(!w.window_title().unwrap().contains("Needs your input"));
    w.simulate_keystrokes("secondary-,");
    assert_eq!(w.window_title().as_deref(), Some("Globe ADE"));
    click(w, "chat-settings");
    click(w, "chat-window-title-off");
    w.simulate_keystrokes("escape");
    assert_eq!(w.window_title().as_deref(), Some("Globe ADE"));
}
