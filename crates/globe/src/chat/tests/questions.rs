use super::{Record, Worker, click, open, wait, wait_for, worktrees};
use crate::{accounts::Provider, models::Model};
use gpui::{TestAppContext, px, size};
use serde_json::{Value, json};
use std::fs;

#[gpui::test]
fn mixed_codex_questions_send_the_last_answer_for_each_field(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let worker = Worker::start(root.join("support"));
    let mut record = Record::new(root.clone());
    record.model = Some(Model {
        provider: Provider::Codex,
        ..Model::default()
    });
    let (chat, w) = open(cx, record, &worker);
    w.simulate_resize(size(px(740.), px(960.)));
    let program = worktrees::codex(&root, &root, "gpt-6.2-sol");
    let ask = json!({"id":9,"method":"item/tool/requestUserInput","params":{
        "threadId":"thread","turnId":"t","isBlocking":true,"itemId":"q","questions":[
            {"id":"color","question":"Color?","options":[{"label":"Blue"}]},
            {"id":"notes","question":"Notes?","isOther":true,"options":null},
            {"id":"style","question":"Style?","isOther":true,"options":[{"label":"Plain"}]}
        ]
    }});
    let script = fs::read_to_string(&program).unwrap();
    let before_reply = r#"echo '{"method":"item/started""#;
    globe_testing::script(
        &program,
        &script.replace(before_reply, &format!("echo '{ask}'\nrecv\n{before_reply}")),
    );
    chat.update(w, |chat, _| chat.thread.use_program(program));
    w.simulate_input("Ask me");
    click(w, "send");
    wait_for(w, "the question card", |w| {
        w.debug_bounds("acp-field-1").is_some()
    });
    assert!(w.debug_bounds("acp-field-0").is_none());
    click(w, "choice-0-0");
    click(w, "acp-field-2");
    w.simulate_input("Replace this");
    click(w, "choice-2-0");
    click(w, "acp-field-1");
    w.simulate_input("  ");
    click(w, "allow");
    w.run_until_parked();
    assert!(w.debug_bounds("request").is_some());
    click(w, "acp-field-1");
    w.simulate_input("1, 2, 3");
    // Starting a custom answer must never fall back to the previous selection.
    click(w, "acp-field-2");
    w.simulate_input("  ");
    click(w, "allow");
    w.run_until_parked();
    assert!(w.debug_bounds("request").is_some());
    click(w, "choice-2-0");
    click(w, "allow");
    wait(&chat, w, |chat| !chat.thread.busy());
    let received = fs::read_to_string(root.join("codex-input")).unwrap();
    let reply: Value = serde_json::from_str(received.lines().last().unwrap()).unwrap();
    assert_eq!(
        reply,
        json!({"id":9,"result":{"answers":{
            "color":{"answers":["Blue"]}, "notes":{"answers":["1, 2, 3"]},
            "style":{"answers":["Plain"]}
        }}})
    );
    w.simulate_input("Follow up");
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.draft_value(cx).as_ref(), "Follow up")
    });
    chat.update(w, |chat, _| chat.shutdown());
}

#[gpui::test]
fn text_only_questions_leave_digits_in_the_composer_and_reused_ids_start_fresh(
    cx: &mut TestAppContext,
) {
    use globe_core::session::{Ask, Command, Event, Question, RequestId, SessionId, ToolCallId};
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let worker = Worker::start(dir.path().join("support"));
    let mut record = Record::new(dir.path().into());
    record.model = Some(Model {
        provider: Provider::Codex,
        ..Model::default()
    });
    let (chat, w) = open(cx, record, &worker);
    w.simulate_resize(size(px(740.), px(900.)));
    let open_question = || Event::RequestOpened {
        request: RequestId::new("same"),
        call: ToolCallId::new("input"),
        ask: Ask::Question {
            questions: vec![Question {
                text: "Which file?".into(),
                header: None,
                options: Vec::new(),
                multi_select: false,
                allow_custom_answer: true,
            }],
            input: Value::Null,
        },
    };
    let events = vec![
        Event::Sent(Command::Prompt("Read a file".into())),
        Event::TurnStarted {
            session: SessionId::new("test"),
            model: "test".into(),
            cwd: "/project".into(),
        },
        open_question(),
    ];
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    super::settle(w);
    w.simulate_keystrokes("1 2");
    assert_eq!(chat.read_with(w, |chat, cx| chat.typed(cx)), "12");
    assert!(w.debug_bounds("reply").is_some());
    click(w, "acp-field-0");
    w.simulate_input("original.md");
    assert!(w.debug_bounds("acp-error").is_none());

    let events = vec![
        Event::RequestWithdrawn {
            request: RequestId::new("same"),
        },
        open_question(),
    ];
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    super::settle(w);
    assert!(w.debug_bounds("acp-error").is_some());
    assert!(w.debug_bounds("reply").is_none());
    assert!(w.debug_bounds("queue").is_some());
    w.simulate_input("3");
    assert_eq!(chat.read_with(w, |chat, cx| chat.typed(cx)), "123");
}
