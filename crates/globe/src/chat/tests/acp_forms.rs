use super::{Chat, Record, Worker, click, open, settle};
use crate::{accounts::Provider, models::Model};
use globe_core::{
    runtime::acp_form::Form,
    session::{Ask, Command, Event, Outcome, RequestId, SessionId, ToolCallId},
};
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size};
use serde_json::{Value, json};

fn chat<'a>(
    cx: &'a mut TestAppContext,
    project: &std::path::Path,
) -> (Entity<Chat>, &'a mut VisualTestContext, Worker) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let worker = Worker::start(project.join("support"));
    let mut record = Record::new(project.into());
    record.model = Some(Model {
        provider: Provider::Acp,
        backend: Some(uuid::Uuid::new_v4().to_string()),
        id: None,
    });
    let (chat, w) = open(cx, record, &worker);
    w.simulate_resize(size(px(1000.), px(1100.)));
    (chat, w, worker)
}

fn question(properties: Value, required: &[&str]) -> Ask {
    Form::parse(&json!({
        "sessionId": "test",
        "mode": "form",
        "message": "Choose settings",
        "requestedSchema": { "type": "object", "properties": properties, "required": required }
    }))
    .unwrap()
    .ask()
}

fn request(id: &str, ask: Ask) -> Event {
    Event::RequestOpened {
        request: RequestId::new(id),
        call: ToolCallId::new("call"),
        ask,
    }
}

fn feed(chat: &Entity<Chat>, w: &mut VisualTestContext, events: Vec<Event>) {
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    settle(w);
}

fn opening(ask: Ask) -> Vec<Event> {
    vec![
        Event::Sent(Command::Prompt("Configure".into())),
        Event::TurnStarted {
            session: SessionId::new("test"),
            model: "test".into(),
            cwd: "/project".into(),
        },
        request("first", ask),
    ]
}

fn begin(chat: &Entity<Chat>, w: &mut VisualTestContext, ask: Ask) {
    feed(chat, w, opening(ask));
}

#[gpui::test]
fn a_form_drawn_before_its_notification_still_accepts_choices(cx: &mut TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let (chat, w, _worker) = chat(cx, project.path());
    let ask = question(
        json!({"label": {"type":"string"}, "preview": {"type":"boolean"}}),
        &["label", "preview"],
    );
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.thread.feed(
                opening(ask)
                    .into_iter()
                    .map(globe_core::runtime::Update::Event),
            );
            // A render can observe the engine's request before the window receives its news.
            chat.prepare_card(window, cx);
            chat.hear(window, cx);
        });
    });
    settle(w);
    w.simulate_input("Keep my draft");
    click(w, "acp-field-0");
    w.simulate_input("Release");
    click(w, "choice-1-1");
    assert!(w.debug_bounds("acp-error").is_none());
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.typed(cx), "Keep my draft");
        let answers = chat.form().unwrap().answers(&chat.choices, cx).unwrap();
        assert_eq!(answers[0], ["Release"]);
        assert_eq!(answers[1], ["No"]);
    });
}

#[gpui::test]
fn answer_files_belong_to_the_custom_field_and_expire_with_the_request(cx: &mut TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let (chat, w, _worker) = chat(cx, project.path());
    w.simulate_input("saved follow-up");
    let ask = question(
        json!({
            "a": {"type":"string"},
            "b": {"type":"string"},
            "c": {"type":"integer"},
            "d": {"type":"string","enum":["One","Two"]}
        }),
        &["a", "b"],
    );
    begin(&chat, w, ask.clone());
    assert!(w.debug_bounds("attach-answer-0").is_some());
    assert!(w.debug_bounds("attach-answer-1").is_some());
    assert!(w.debug_bounds("attach-answer-2").is_none());
    assert!(w.debug_bounds("attach-answer-3").is_none());
    click(w, "acp-field-1");
    w.write_to_clipboard(super::pictures::copied());
    w.simulate_keystrokes("secondary-v");
    settle(w);
    assert!(w.debug_bounds("remove-answer-1-0").is_some());
    assert!(w.debug_bounds("remove-answer-0-0").is_none());
    assert!(w.debug_bounds("acp-error").is_some());
    click(w, "acp-field-0");
    w.simulate_input("hello");
    assert!(w.debug_bounds("acp-error").is_none());
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.typed(cx), "saved follow-up");
        assert!(chat.thread.queue().is_empty());
        assert_eq!(
            chat.form().unwrap().answers(&chat.choices, cx).unwrap()[0],
            ["hello"]
        );
    });
    click(w, "remove-answer-1-0");
    assert!(w.debug_bounds("acp-error").is_some());
    click(w, "acp-field-0");
    w.simulate_keystrokes("secondary-v");
    settle(w);
    assert!(w.debug_bounds("remove-answer-0-0").is_some());
    feed(
        &chat,
        w,
        vec![
            Event::RequestWithdrawn {
                request: RequestId::new("first"),
            },
            request("first", ask),
        ],
    );
    assert!(w.debug_bounds("remove-answer-0-0").is_none());
    assert!(w.debug_bounds("acp-error").is_some());
    chat.read_with(w, |chat, cx| assert_eq!(chat.typed(cx), "saved follow-up"));
}

#[gpui::test]
fn a_failed_paste_blocks_submission_without_adding_a_partial_set(cx: &mut TestAppContext) {
    use gpui::{ClipboardEntry, ClipboardItem, ExternalPaths};
    use std::{fs, os::unix::fs::symlink};

    let project = tempfile::tempdir().unwrap();
    let good = project.path().join("sample.txt");
    fs::write(&good, b"sample").unwrap();
    let link = project.path().join("alias.txt");
    symlink(&good, &link).unwrap();
    let (chat, w, _worker) = chat(cx, project.path());
    begin(&chat, w, question(json!({"a": {"type":"string"}}), &["a"]));
    click(w, "acp-field-0");
    let paste = |w: &mut VisualTestContext, paths: Vec<_>| {
        w.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                paths.into_iter().collect(),
            ))],
        });
        w.simulate_keystrokes("secondary-v");
        settle(w);
    };
    paste(w, vec![good.clone()]);
    assert!(w.debug_bounds("remove-answer-0-0").is_some());
    assert!(w.debug_bounds("acp-error").is_none());
    paste(w, vec![good, link]);
    assert!(w.debug_bounds("dismiss-answer-0").is_some());
    assert!(w.debug_bounds("remove-answer-0-1").is_none());
    assert!(w.debug_bounds("acp-error").is_some());
    click(w, "dismiss-answer-0");
    assert!(w.debug_bounds("acp-error").is_none());
    chat.read_with(w, |chat, cx| {
        let files = chat
            .form()
            .unwrap()
            .files
            .as_ref()
            .unwrap()
            .read(cx)
            .ready()
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].info.name, "sample.txt");
        assert_eq!(&*files[0].data, b"sample");
    });
}

#[gpui::test]
fn text_and_selections_are_checked_together_without_sending_the_draft(cx: &mut TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let (chat, w, _worker) = chat(cx, project.path());
    w.simulate_input("my follow-up");
    let ask = question(
        json!({
            "a": {"type": "string", "title": "Name", "minLength": 3},
            "b": {"type": "integer", "minimum": 2, "maximum": 9},
            "c": {"type": "array", "items": {"type": "string", "enum": ["Red, blue", "White"]}, "minItems": 2},
            "d": {"type": "boolean"}
        }),
        &["a", "b", "c"],
    );
    begin(&chat, w, ask);
    w.simulate_input(" draft");
    w.simulate_keystrokes("enter");
    assert!(w.debug_bounds("acp-error").is_some());
    assert!(w.debug_bounds("allow-session").is_none());
    assert!(w.debug_bounds("reply").is_none());
    click(w, "acp-field-0");
    w.simulate_input("  Ash  ");
    w.simulate_keystrokes("tab");
    w.simulate_input("1");
    w.simulate_keystrokes("enter");
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            assert!(chat.allow_key(false, window, cx));
            assert!(chat.form_focused(window, cx));
        })
    });
    w.simulate_keystrokes("backspace 7");
    click(w, "choice-2-0");
    assert!(w.debug_bounds("acp-error").is_some());
    click(w, "choice-2-1");
    assert!(w.debug_bounds("acp-error").is_none());
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.typed(cx), "my follow-up draft");
        assert!(chat.thread.queue().is_empty());
        let answers = chat.form().unwrap().answers(&chat.choices, cx).unwrap();
        assert_eq!(
            json!(answers),
            json!([["  Ash  "], ["7"], ["Red, blue", "White"], []])
        );
    });
    click(w, "choice-2-1");
    click(w, "allow");
    assert!(w.debug_bounds("acp-error").is_some());
    assert!(w.debug_bounds("request").is_some());
}

#[gpui::test]
fn old_editors_and_clicks_cannot_answer_a_replacement(cx: &mut TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let (chat, w, _worker) = chat(cx, project.path());
    let ask = question(
        json!({
            "name": {"type": "string"},
            "pick": {"type": "string", "enum": ["Red", "White"]}
        }),
        &["name", "pick"],
    );
    begin(&chat, w, ask.clone());
    w.simulate_keystrokes("down down enter");
    click(w, "acp-field-0");
    w.simulate_input("first answer");
    assert!(w.debug_bounds("acp-error").is_none());
    let old = chat.read_with(w, |chat, _| chat.form().unwrap().input(0).unwrap().clone());
    let position = w.debug_bounds("choice-1-0").unwrap().center();
    w.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    feed(
        &chat,
        w,
        vec![
            Event::RequestWithdrawn {
                request: RequestId::new("first"),
            },
            Event::TurnFinished {
                outcome: Outcome::Completed,
            },
        ],
    );
    assert!(w.debug_bounds("acp-field-0").is_none());
    begin(&chat, w, ask);
    w.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    w.update(|window, cx| old.update(cx, |input, cx| input.insert("late edit", window, cx)));
    w.run_until_parked();
    assert!(w.debug_bounds("acp-error").is_some());
    w.simulate_keystrokes("1");
    assert!(w.debug_bounds("acp-error").is_some());
    click(w, "acp-field-0");
    w.simulate_input("new answer");
    assert!(w.debug_bounds("acp-error").is_none());
    chat.read_with(w, |chat, cx| {
        let answers = chat.form().unwrap().answers(&chat.choices, cx).unwrap();
        assert_eq!(json!(answers), json!([["new answer"], ["Red"]]));
        assert_eq!(chat.typed(cx), "");
    });
}

#[gpui::test]
fn a_malformed_form_cannot_fall_back_to_ordinary_question_answers(cx: &mut TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let (chat, w, _worker) = chat(cx, project.path());
    let mut ask = question(json!({"x": {"type": "boolean"}}), &["x"]);
    let Ask::Question { input, .. } = &mut ask else {
        panic!("expected a form")
    };
    *input = Value::Null;
    begin(&chat, w, ask);
    click(w, "choice-0-0");
    click(w, "allow");
    assert!(w.debug_bounds("acp-error").is_some());
    assert!(w.debug_bounds("deny").is_some());
    chat.read_with(w, |chat, cx| {
        assert!(chat.form().unwrap().answers(&chat.choices, cx).is_err());
    });
}
