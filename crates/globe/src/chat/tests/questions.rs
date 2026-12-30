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
        w.debug_bounds("answer-field-1").is_some()
    });
    assert!(w.debug_bounds("answer-field-0").is_none());
    click(w, "choice-0-0");
    click(w, "answer-field-2");
    w.simulate_input("Replace this");
    click(w, "choice-2-0");
    click(w, "answer-field-1");
    w.simulate_input("  ");
    click(w, "allow");
    w.run_until_parked();
    assert!(w.debug_bounds("request").is_some());
    click(w, "answer-field-1");
    w.simulate_input("1, 2, 3");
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
