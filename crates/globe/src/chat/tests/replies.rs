//! What the agent receives when the user types instead of allowing.
use super::{
    Chat, Record, Worker, click,
    follow::{at_end, scroll_up},
    open, wait,
};
use crate::{accounts::Provider, models::Model};
use globe_core::{
    claude,
    session::{BlockContent, BlockKind, Command, Decision, Event, RequestId},
};
use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const PERMISSION: &str = include_str!("../../../../../fixtures/claude-code/permission-deny.jsonl");
const QUESTION: &str = include_str!("../../../../../fixtures/claude-code/ask-question.jsonl");
const PLAIN: &str = "Declined by the user.";
const REPLY: &str = "The user declined this request and said:\nUse hello.md";

// Every line the agent reads lands in `sent`. It passes a gate once that file exists.
const SHELL: &str = r#"#!/bin/sh
set -eu
recv() { IFS= read -r line; printf '%s\n' "$line" >> sent; }
"#;

fn write_agent(dir: &Path, script: &str) -> PathBuf {
    let path = dir.join("replay");
    let gate = globe_testing::until("\"$1\"");
    let script = format!("{SHELL}gate() {{ {gate}; }}\n{script}while recv; do :; done\n");
    globe_testing::script(&path, &script);
    path
}

fn say(message: &Value) -> String {
    format!(
        "printf '%s\\n' '{}'\n",
        message.to_string().replace('\'', "'\\''")
    )
}

/// Replays a recorded request. With `replaced`, the CLI withdraws it and opens
/// another one before reading an answer.
fn claude_agent(dir: &Path, fixture: &str, replaced: bool) -> PathBuf {
    let mut script = String::new();
    for line in fixture.lines() {
        let step: Value = serde_json::from_str(line).unwrap();
        let message = &step["msg"];
        match (step["dir"].as_str(), message["type"].as_str()) {
            (Some("in"), Some("control_response")) => script.push_str("recv\ngate finish\n"),
            (Some("in"), _) => script.push_str("recv\n"),
            (Some("out"), Some("control_request")) => {
                script.push_str("gate ask\n");
                script.push_str(&say(message));
                if replaced {
                    let mut next = message.clone();
                    next["request_id"] = "replacement".into();
                    script.push_str("gate withdraw\n");
                    script.push_str(&say(&serde_json::json!({
                        "type": "control_cancel_request",
                        "request_id": message["request_id"],
                    })));
                    script.push_str(&say(&next));
                    script.push_str(": > withdrawn\n");
                }
            }
            (Some("out"), _) => script.push_str(&say(message)),
            _ => {}
        }
    }
    write_agent(dir, &script)
}

struct Run {
    dir: tempfile::TempDir,
    _worker: Worker,
}

impl Run {
    /// Sends a first prompt and leaves its turn running before the request opens.
    fn start(
        cx: &mut TestAppContext,
        model: Model,
        agent: impl FnOnce(&Path) -> PathBuf,
    ) -> (Self, Entity<Chat>, &mut VisualTestContext) {
        cx.update(crate::initialize);
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("support"));
        let mut record = Record::new(dir.path().into());
        record.model = Some(model);
        let (chat, w) = open(cx, record, &worker);
        chat.update(w, |c, _| c.thread.use_program(agent(dir.path())));
        w.simulate_input("first");
        click(w, "send");
        wait(&chat, w, super::begun);
        let run = Self {
            dir,
            _worker: worker,
        };
        (run, chat, w)
    }

    fn pass(&self, gate: &str) {
        fs::write(self.dir.path().join(gate), "").unwrap();
    }

    fn ask(&self, chat: &Entity<Chat>, w: &mut VisualTestContext) {
        self.pass("ask");
        wait(chat, w, |c| {
            c.thread.request_id().is_some() || !c.thread.busy()
        });
        assert!(w.debug_bounds("request").is_some());
    }

    fn lines(&self) -> Vec<String> {
        fs::read_to_string(self.dir.path().join("sent"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The message of the decline on this line, and the request it answers.
    fn denial(&self, line: usize) -> (RequestId, String) {
        match claude::parse_host_line(&self.lines()[line])
            .unwrap()
            .command
        {
            Command::Answer {
                request,
                decision: Decision::Deny { message },
            } => (request, message),
            other => panic!("expected a decline, got {other:?}"),
        }
    }

    fn prompt(&self, line: usize) -> String {
        match claude::parse_host_line(&self.lines()[line])
            .unwrap()
            .command
        {
            Command::Prompt(text) => text.trim().to_owned(),
            other => panic!("expected a prompt, got {other:?}"),
        }
    }
}

// Test keystrokes add a newline on Enter that macOS does not, so drafts are
// compared without surrounding whitespace.
fn draft(chat: &Entity<Chat>, w: &mut VisualTestContext) -> String {
    chat.read_with(w, |c, cx| c.draft_value(cx).trim().to_owned())
}

fn placeholder(chat: &Entity<Chat>, w: &mut VisualTestContext) -> String {
    chat.read_with(w, |c, cx| {
        c.draft_field()
            .unwrap()
            .read(cx)
            .presentation()
            .placeholder()
            .to_string()
    })
}

#[gpui::test]
fn typing_over_a_request_declines_it_with_that_text(cx: &mut TestAppContext) {
    for (fixture, button) in [
        (PERMISSION, None),
        (PERMISSION, Some("deny")),
        (PERMISSION, Some("reply")),
        (QUESTION, None),
        (QUESTION, Some("deny")),
        (QUESTION, Some("reply")),
    ] {
        let (run, chat, w) = Run::start(cx, Model::default(), |dir| {
            claude_agent(dir, fixture, false)
        });
        let idle = placeholder(&chat, w);
        run.ask(&chat, w);
        assert_ne!(placeholder(&chat, w), idle);
        let request = chat.read_with(w, |c, _| c.thread.request_id().unwrap());
        let label = w.debug_bounds("deny").unwrap().size.width;
        w.simulate_input("Use hello.md");
        w.simulate_keystrokes("shift-enter");
        w.simulate_input("instead");
        assert!(w.debug_bounds("deny").unwrap().size.width > label);
        assert!(w.debug_bounds("queue").is_none() && w.debug_bounds("stop").is_some());
        if let Some(button) = button {
            click(w, button);
            // Enter would send the same answer, so check the click first.
            assert!(
                chat.read_with(w, |c, _| c.thread.read(|t| t.pending().is_some())
                    || c.thread.request_id().is_none()),
                "{button} did nothing"
            );
            w.simulate_keystrokes("enter");
        } else {
            w.simulate_keystrokes("enter enter");
        }
        assert!(w.debug_bounds("queue-bar").is_none());
        wait(&chat, w, |c| c.thread.request_id().is_none());
        assert_eq!(draft(&chat, w), "");
        assert_eq!(placeholder(&chat, w), idle);
        w.simulate_keystrokes("enter");
        run.pass("finish");
        wait(&chat, w, |c| !c.thread.busy());
        assert_eq!(run.lines().len(), 2);
        assert_eq!(run.denial(1), (request, format!("{REPLY}\ninstead")));
        assert!(w.debug_bounds("queue-bar").is_none());
        chat.update(w, |c, _| c.shutdown());
    }
}

#[gpui::test]
fn the_answer_field_sends_its_picture_and_leaves_the_composer_alone(cx: &mut TestAppContext) {
    let (run, chat, w) = Run::start(cx, Model::default(), |dir| {
        claude_agent(dir, QUESTION, false)
    });
    w.simulate_input("Keep my follow-up");
    run.ask(&chat, w);
    click(w, "acp-field-0");
    w.simulate_input("As shown");
    w.write_to_clipboard(super::pictures::copied());
    w.simulate_keystrokes("secondary-v");
    super::settle(w);
    assert!(w.debug_bounds("remove-answer-0-0").is_some());
    assert_eq!(run.lines().len(), 1);
    click(w, "allow");
    wait(&chat, w, |chat| chat.thread.request_id().is_none());
    run.pass("finish");
    wait(&chat, w, |chat| !chat.thread.busy());
    assert_eq!(draft(&chat, w), "Keep my follow-up");
    chat.read_with(w, |chat, _| {
        assert!(chat.pictures.list.is_empty());
        assert!(chat.thread.queue().is_empty());
        assert_eq!(
            chat.thread.record().session.turns()[0].question_answers[0].files[0].name,
            "Pasted image.png"
        );
    });
    let lines = run.lines();
    assert_eq!(lines.len(), 2);
    let Command::Answer {
        decision: Decision::Allow { input },
        ..
    } = claude::parse_host_line(&lines[1]).unwrap().command
    else {
        panic!("missing answer")
    };
    let text = input["answers"]["Do you prefer tabs or spaces?"]
        .as_str()
        .unwrap();
    let path = text
        .strip_prefix("As shown\n\nAttached image \"Pasted image.png\": ")
        .unwrap();
    let path: PathBuf = serde_json::from_str(path).unwrap();
    assert!(path.starts_with(run.dir.path().join("support")));
    assert_eq!(image::image_dimensions(path).unwrap(), (120, 80));
    chat.update(w, |chat, _| chat.shutdown());
}

#[gpui::test]
fn skipping_a_question_drops_its_unsent_files(cx: &mut TestAppContext) {
    let (run, chat, w) = Run::start(cx, Model::default(), |dir| {
        claude_agent(dir, QUESTION, false)
    });
    run.ask(&chat, w);
    click(w, "acp-field-0");
    w.write_to_clipboard(super::pictures::copied());
    w.simulate_keystrokes("secondary-v");
    super::settle(w);
    assert!(w.debug_bounds("remove-answer-0-0").is_some());
    click(w, "deny");
    wait(&chat, w, |chat| chat.thread.request_id().is_none());
    run.pass("finish");
    wait(&chat, w, |chat| !chat.thread.busy());
    assert_eq!(run.denial(1).1, PLAIN);
    chat.read_with(w, |chat, _| {
        assert!(chat.pictures.list.is_empty());
        assert!(
            chat.thread.record().session.turns()[0]
                .question_answers
                .is_empty()
        );
        assert!(
            !chat
                .thread
                .read(|thread| thread.pictures_folder().unwrap().with_file_name("answers"))
                .exists()
        );
    });
    chat.update(w, |chat, _| chat.shutdown());
}

#[gpui::test]
fn an_answer_leaves_pictures_for_the_next_message(cx: &mut TestAppContext) {
    let (run, chat, w) = Run::start(cx, Model::default(), |dir| {
        claude_agent(dir, PERMISSION, false)
    });
    run.ask(&chat, w);
    w.write_to_clipboard(super::pictures::copied());
    w.simulate_keystrokes("secondary-v");
    w.run_until_parked();
    w.simulate_input("Use hello.md");
    click(w, "reply");
    wait(&chat, w, |c| c.thread.request_id().is_none());
    assert_eq!(draft(&chat, w), "");
    chat.read_with(w, |c, _| {
        assert_eq!(c.pictures.list.len(), 1);
        assert_eq!(c.thread.record().draft_pictures, c.pictures.list);
    });
    run.pass("finish");
    wait(&chat, w, |c| !c.thread.busy());
    assert_eq!(run.denial(1).1, REPLY);
    chat.update(w, |c, _| c.shutdown());
}

/// Adds a text to the running reply that is longer than any window.
fn long_reply(chat: &Entity<Chat>, w: &mut VisualTestContext) {
    // Far from the numbers that the agent's own blocks get.
    let block = serde_json::from_value(9000.into()).unwrap();
    let events = vec![
        Event::BlockStarted {
            block,
            kind: BlockKind::Text,
        },
        Event::BlockCompleted {
            block,
            content: BlockContent::Text("an earlier line\n\n".repeat(200)),
            aborted: false,
        },
    ];
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    w.run_until_parked();
}

#[gpui::test]
fn a_reply_to_a_request_brings_the_transcript_to_its_end(cx: &mut TestAppContext) {
    for button in ["deny", "reply"] {
        let (run, chat, w) = Run::start(cx, Model::default(), |dir| {
            claude_agent(dir, PERMISSION, false)
        });
        // Too long to fit once the request has gone, whatever the fonts and the window.
        long_reply(&chat, w);
        run.ask(&chat, w);
        if button == "reply" {
            w.simulate_input("Use hello.md");
        }
        w.run_until_parked();
        scroll_up(w);
        click(w, button);
        // A plain Deny sends no words, so it leaves the reader where they are.
        assert_eq!(at_end(w), button == "reply");
        run.pass("finish");
        wait(&chat, w, |c| !c.thread.busy());
        chat.update(w, |c, _| c.shutdown());
    }
}

#[gpui::test]
fn a_followup_begun_elsewhere_never_answers_the_request(cx: &mut TestAppContext) {
    let (run, chat, w) = Run::start(cx, Model::default(), |dir| {
        claude_agent(dir, PERMISSION, false)
    });
    w.simulate_input("Then run the ");
    run.ask(&chat, w);
    w.simulate_input("tests");
    assert!(w.debug_bounds("queue").is_some());
    w.simulate_keystrokes("enter");
    assert!(w.debug_bounds("queue-bar").is_some());
    // Rewritten, it is still a follow-up.
    click(w, "queue-edit-0");
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("Then run the tests twice");
    click(w, "queue-save");
    assert!(w.debug_bounds("queue-bar").is_some());
    assert_eq!(draft(&chat, w), "");
    assert_eq!(
        chat.read_with(w, |c, _| c.thread.state().label()),
        "Waiting"
    );
    assert_eq!(run.lines().len(), 1);
    w.simulate_input("Use hello.md");
    w.simulate_keystrokes("enter");
    run.pass("finish");
    // Between the reply and the prompt that waited, the thread can look idle.
    wait(&chat, w, |_| run.lines().len() == 3);
    assert_eq!(run.denial(1).1, REPLY);
    assert_eq!(run.prompt(2), "Then run the tests twice");
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn erasing_a_followup_makes_the_next_text_a_reply(cx: &mut TestAppContext) {
    let (run, chat, w) = Run::start(cx, Model::default(), |dir| {
        claude_agent(dir, PERMISSION, false)
    });
    w.simulate_input("Hm");
    run.ask(&chat, w);
    w.simulate_keystrokes("backspace backspace");
    w.simulate_input("Use hello.md");
    w.simulate_keystrokes("enter");
    run.pass("finish");
    wait(&chat, w, |c| !c.thread.busy());
    assert_eq!(run.lines().len(), 2);
    assert_eq!(run.denial(1).1, REPLY);
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn deny_leaves_an_unrelated_draft_alone(cx: &mut TestAppContext) {
    let (run, chat, w) = Run::start(cx, Model::default(), |dir| {
        claude_agent(dir, PERMISSION, false)
    });
    w.simulate_input("Then run the tests");
    run.ask(&chat, w);
    click(w, "deny");
    run.pass("finish");
    wait(&chat, w, |c| !c.thread.busy());
    assert_eq!(run.lines().len(), 2);
    assert_eq!(run.denial(1).1, PLAIN);
    assert_eq!(draft(&chat, w), "Then run the tests");
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn a_reply_to_a_withdrawn_request_survives_without_answering_the_next(cx: &mut TestAppContext) {
    let (run, chat, w) = Run::start(cx, Model::default(), |dir| {
        claude_agent(dir, PERMISSION, true)
    });
    run.ask(&chat, w);
    let first = chat.read_with(w, |c, _| c.thread.request_id().unwrap());
    w.simulate_input("Use hello.md");
    // The first request is gone, but the window has not heard yet.
    run.pass("withdraw");
    let withdrawn = run.dir.path().join("withdrawn");
    let deadline = Instant::now() + Duration::from_secs(75);
    while !withdrawn.exists() {
        assert!(Instant::now() < deadline, "the agent never withdrew it");
        std::thread::sleep(Duration::from_millis(5));
    }
    w.simulate_keystrokes("enter");
    wait(&chat, w, |c| {
        c.thread.state().label() == "Waiting" && c.thread.request_id().as_ref() != Some(&first)
    });
    assert_eq!(run.lines().len(), 1);
    assert_eq!(draft(&chat, w), "Use hello.md");
    w.simulate_keystrokes("enter");
    assert_eq!(
        chat.read_with(w, |c, _| c.thread.state().label()),
        "Waiting"
    );
    assert!(w.debug_bounds("queue-bar").is_some());
    click(w, "deny");
    run.pass("finish");
    // Between the reply and the prompt that waited, the thread can look idle.
    wait(&chat, w, |_| run.lines().len() == 3);
    assert_eq!(run.denial(1), (RequestId::new("replacement"), PLAIN.into()));
    assert_eq!(run.prompt(2), "Use hello.md");
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn codex_declines_and_takes_the_text_as_the_next_prompt(cx: &mut TestAppContext) {
    let model = Model {
        provider: Provider::Codex,
        ..Default::default()
    };
    let (run, chat, w) = Run::start(cx, model, |dir| {
        let thread = serde_json::json!({"id": 1, "result": {
            "model": "gpt-6.2-sol", "modelProvider": "openai", "thread": {"id": "thread"}, "cwd": dir,
            "sandbox": {"type": "readOnly"}, "approvalPolicy": "untrusted", "approvalsReviewer": "user",
        }});
        let script = r#"recv
echo '{"id":0,"result":{}}'
recv
recv
THREAD
recv
echo '{"id":2,"result":{"turn":{"id":"t","status":"inProgress"}}}'
gate ask
echo '{"id":7,"method":"item/commandExecution/requestApproval","params":{"threadId":"thread","turnId":"t","itemId":"cmd","command":"rm notes"}}'
recv
gate finish
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"t","status":"completed"}}}'
recv
echo '{"id":3,"result":{"turn":{"id":"u","status":"inProgress"}}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"u","status":"completed"}}}'
"#;
        write_agent(dir, &script.replace("THREAD\n", &say(&thread)))
    });
    run.ask(&chat, w);
    w.simulate_input("Move them instead");
    assert!(w.debug_bounds("queue").is_none());
    w.simulate_keystrokes("enter enter");
    assert_eq!(draft(&chat, w), "");
    assert!(w.debug_bounds("queue-bar").is_some());
    wait(&chat, w, |c| c.thread.request_id().is_none());
    run.pass("finish");
    wait(&chat, w, |c| !c.thread.busy());
    let sent: Vec<Value> = run
        .lines()
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(sent.len(), 6);
    assert_eq!(
        sent[4],
        serde_json::json!({"id": 7, "result": {"decision": "decline"}})
    );
    assert_eq!(sent[5]["method"], "turn/start");
    let prompt = sent[5]["params"]["input"][0]["text"].as_str().unwrap();
    assert_eq!(prompt.trim(), "Move them instead");
    assert!(w.debug_bounds("queue-bar").is_none());
    chat.update(w, |c, _| c.shutdown());
}
