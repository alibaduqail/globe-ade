//! One test per recorded scenario, asserting what a user would see. Expected
//! values come from `fixtures/claude-code/README.md` or the recording itself.

mod common;

use common::{Line, only, recording, records, replay, results, texts, tool_call};
use globe_core::claude;
use globe_core::session::{
    Ask, BlockState, Command, Decision, Diagnostics, Event, ItemContent, Outcome, Process, Session,
    Status, ToolCall, ToolResult, Turn, TurnState,
};

const COMPLETED: TurnState = TurnState::Finished(Outcome::Completed);
const INTERRUPTED: TurnState = TurnState::Finished(Outcome::Interrupted);

fn result_text(name: &str, index: usize) -> String {
    results(name)[index]["result"]
        .as_str()
        .expect("a successful result has text")
        .to_owned()
}

fn numbers(last: u32) -> String {
    (1..=last)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn text() {
    let replay = replay(recording("text"));
    let streaming = replay.after_first(|e| matches!(e, Event::BlockDelta { .. }));
    assert_eq!(streaming.status(), Status::Working);

    let turn = only(replay.session.turns());
    assert_eq!(turn.state, COMPLETED);
    assert_eq!(texts(turn), [result_text("text", 0)]);
    assert_eq!(only(&turn.items).state, BlockState::Completed);
    assert_eq!(replay.session.process(), Process::Exited { code: Some(0) });
}

#[test]
fn tool() {
    let replay = replay(recording("tool"));
    let turn = only(replay.session.turns());
    assert_eq!(turn.state, COMPLETED);

    let [bash, read, answer] = turn.items.as_slice() else {
        panic!("expected two tool calls and a reply: {:?}", turn.items);
    };
    let (bash, read) = (tool_call(bash), tool_call(read));
    assert_eq!((bash.name.as_str(), read.name.as_str()), ("Bash", "Read"));
    assert_eq!(bash.result.as_ref().map(|r| r.is_error), Some(false));
    assert_eq!(
        read.result,
        Some(ToolResult {
            output: "1\tFirst line of the notes.".to_owned(),
            is_error: false,
        })
    );
    assert_eq!(
        answer.content,
        ItemContent::Text(result_text("tool", 0)),
        "the text comes after both calls"
    );
}

#[test]
fn permission_allow() {
    let replay = replay(recording("permission-allow"));

    let asked = replay.after_first(|e| matches!(e, Event::RequestOpened { .. }));
    assert_eq!(asked.status(), Status::WaitingOnUser);
    let request = only(asked.requests());
    assert!(
        matches!(&request.ask, Ask::Permission { tool, .. } if tool == "Bash"),
        "{request:?}"
    );

    let answered = replay.after_first(|e| matches!(e, Event::Sent(Command::Answer { .. })));
    assert_ne!(answered.status(), Status::WaitingOnUser);
    assert!(answered.requests().is_empty());

    let turn = only(replay.session.turns());
    assert_eq!(turn.state, COMPLETED);
    assert!(replay.session.requests().is_empty());
    assert_eq!(
        tool_call(&turn.items[0]).result,
        Some(ToolResult {
            output: "hi".to_owned(),
            is_error: false,
        })
    );
}

#[test]
fn permission_deny() {
    let replay = replay(recording("permission-deny"));
    let asked = replay.after_first(|e| matches!(e, Event::RequestOpened { .. }));
    assert_eq!(asked.status(), Status::WaitingOnUser);

    let message = replay
        .steps
        .iter()
        .find_map(|s| match &s.event {
            Event::Sent(Command::Answer {
                decision: Decision::Deny { message },
                ..
            }) => Some(message.clone()),
            _ => None,
        })
        .expect("the host denied the request");

    let turn = only(replay.session.turns());
    assert_eq!(turn.state, COMPLETED);
    assert_eq!(
        tool_call(&turn.items[0]).result,
        Some(ToolResult {
            output: message,
            is_error: true,
        })
    );
    assert!(replay.session.requests().is_empty());
}

#[test]
fn permission_interrupt() {
    let replay = replay(recording("permission-interrupt"));
    let opened = replay.position(|e| matches!(e, Event::RequestOpened { .. }));
    let Event::RequestOpened { request, .. } = &replay.steps[opened].event else {
        unreachable!()
    };
    let withdrawn =
        replay.position(|e| matches!(e, Event::RequestWithdrawn { request: r } if r == request));
    assert!(opened < withdrawn);
    assert!(
        !replay
            .steps
            .iter()
            .any(|s| matches!(s.event, Event::Sent(Command::Answer { .. }))),
        "the host interrupted instead of answering"
    );

    let interrupted = replay.position(|e| matches!(e, Event::Sent(Command::Interrupt)));
    assert!(interrupted < withdrawn);
    assert_eq!(
        replay.steps[interrupted].after.status(),
        Status::Interrupting,
        "once the user interrupts, nothing is waiting on them"
    );

    let after = &replay.steps[withdrawn].after;
    assert!(
        after.request(request).is_none(),
        "a withdrawn request cannot be answered"
    );
    assert_eq!(after.status(), Status::Interrupting);

    let turn = only(replay.session.turns());
    assert_eq!(turn.state, INTERRUPTED);
    assert!(replay.session.requests().is_empty());
}

#[test]
fn ask_question() {
    let replay = replay(recording("ask-question"));
    let asked = replay.after_first(|e| matches!(e, Event::RequestOpened { .. }));
    assert_eq!(asked.status(), Status::WaitingOnUser);
    let Ask::Question { questions, .. } = &only(asked.requests()).ask else {
        panic!("expected a question: {:?}", asked.requests());
    };
    let labels: Vec<&str> = only(questions)
        .options
        .iter()
        .map(|c| c.label.as_str())
        .collect();
    assert_eq!(labels, ["Tabs", "Spaces"]);

    // Answering "Tabs" must produce the line the recording's host wrote.
    let request = only(asked.requests());
    let Ask::Question { questions, input } = &request.ask else {
        unreachable!()
    };
    let answer = Command::Answer {
        request: request.id.clone(),
        decision: claude::answer_questions(input, &[(&only(questions).text, "Tabs")]),
    };
    let recorded = records("ask-question")
        .into_iter()
        .find(|r| r.dir == "in" && r.msg["type"] == "control_response")
        .expect("the host answered");
    let line = claude::encode(&answer, None, Vec::new(), "");
    let encoded: serde_json::Value = serde_json::from_str(&line).expect("an encoded line is JSON");
    assert_eq!(encoded, recorded.msg);

    let turn = only(replay.session.turns());
    assert_eq!(turn.state, COMPLETED);
    assert_eq!(texts(turn), ["Tabs"]);
}

#[test]
fn interrupt() {
    let replay = replay(recording("interrupt"));
    let sent = replay.position(|e| matches!(e, Event::Sent(Command::Interrupt)));
    let finished = replay.position(|e| matches!(e, Event::TurnFinished { .. }));
    assert!(sent < finished);
    for step in &replay.steps[sent..finished] {
        assert_eq!(
            step.after.status(),
            Status::Interrupting,
            "{:?}",
            step.event
        );
    }

    let turn = only(replay.session.turns());
    assert_eq!(turn.state, INTERRUPTED);
    let block = only(&turn.items);
    assert_eq!(block.state, BlockState::Aborted);
    assert_eq!(block.content, ItemContent::Text(numbers(48)));
}

#[test]
fn interrupt_then_continue() {
    let replay = replay(recording("interrupt-then-continue"));
    let turns = replay.session.turns();
    let states: Vec<&TurnState> = turns.iter().map(|t| &t.state).collect();
    assert_eq!(states, [&INTERRUPTED, &COMPLETED]);
    assert_eq!(texts(&turns[1]), ["resumed"]);
}

#[test]
fn interrupt_tool() {
    let replay = replay(recording("interrupt-tool"));
    let turn = only(replay.session.turns());
    assert_eq!(turn.state, INTERRUPTED);
    let item = only(&turn.items);
    let call = tool_call(item);
    assert_eq!(call.name, "Bash");
    assert_eq!(call.result.as_ref().map(|r| r.is_error), Some(true));
}

#[test]
fn two_turns() {
    let replay = replay(recording("two-turns"));
    let turns = replay.session.turns();
    assert_eq!(turns.len(), 2);
    for (turn, word) in turns.iter().zip(["one", "two"]) {
        assert_eq!(turn.state, COMPLETED);
        assert_eq!(
            turn.prompt.as_deref(),
            Some(format!("Reply with only the word: {word}.").as_str())
        );
        assert_eq!(texts(turn), [word]);
    }
}

#[test]
fn queued_prompt() {
    let replay = replay(recording("queued-prompt"));
    let second = replay
        .steps
        .iter()
        .enumerate()
        .filter(|(_, s)| matches!(s.event, Event::Sent(Command::Prompt(_))))
        .nth(1)
        .map(|(i, _)| i)
        .expect("two prompts were sent");
    let states: Vec<&TurnState> = replay.steps[second]
        .after
        .turns()
        .iter()
        .map(|t| &t.state)
        .collect();
    assert!(
        matches!(
            states.as_slice(),
            [TurnState::Running { .. }, TurnState::Queued]
        ),
        "{states:?}"
    );

    let turns = replay.session.turns();
    assert_eq!(turns.len(), 2);
    assert!(turns.iter().all(|t| t.state == COMPLETED));
    assert_eq!(texts(&turns[0]), [result_text("queued-prompt", 0)]);
    assert_eq!(
        only(&turns[1].items).content,
        ItemContent::Text("second".to_owned())
    );
}

#[test]
fn kill_mid_turn() {
    let replay = replay(recording("kill-mid-turn"));
    let turn = only(replay.session.turns());
    assert_eq!(turn.state, TurnState::Finished(Outcome::Abandoned));
    assert_eq!(replay.session.status(), Status::Exited);
    assert_eq!(
        replay.session.process(),
        Process::Exited { code: Some(143) }
    );

    let block = only(&turn.items);
    assert_eq!(block.state, BlockState::Aborted);
    assert_eq!(block.content, ItemContent::Text(numbers(100)));
}

#[test]
fn resume() {
    let first = replay(recording("resume-1")).session;
    let second = replay(recording("resume-2")).session;
    let id = |s: &globe_core::session::Session| s.info().expect("a turn started").id.clone();
    assert_eq!(id(&first), id(&second));
    let turn = only(second.turns());
    assert_eq!(texts(turn), ["marigold"]);
}

#[test]
fn one_session_spans_the_process_that_resumes_it() {
    let lines = recording("resume-1")
        .into_iter()
        .chain([Line::Start])
        .chain(recording("resume-2"));
    let replay = replay(lines);

    let restarted = replay.position(|e| matches!(e, Event::ProcessStarted));
    assert_eq!(replay.steps[restarted - 1].after.status(), Status::Exited);
    assert_eq!(replay.steps[restarted].after.status(), Status::Idle);

    let [first, second] = replay.session.turns() else {
        panic!("expected two turns: {:?}", replay.session.turns());
    };
    assert_eq!(first.state, COMPLETED);
    assert_eq!(second.state, COMPLETED);
    assert_eq!(texts(first), ["noted."]);
    assert_eq!(texts(second), ["marigold"]);
    assert_ne!(
        first.items[0].block, second.items[0].block,
        "block ids stay unique across processes"
    );
    assert_eq!(replay.session.diagnostics(), Diagnostics::default());
}

#[test]
fn resume_missing() {
    let replay = replay(recording("resume-missing"));
    let recorded = &results("resume-missing")[0]["errors"];
    let errors: Vec<String> = recorded
        .as_array()
        .expect("errors is a list")
        .iter()
        .map(|e| e.as_str().expect("an error is text").to_owned())
        .collect();
    assert!(!errors.is_empty());

    let turn = only(replay.session.turns());
    assert_eq!(turn.state, TurnState::Finished(Outcome::Failed { errors }));
    assert!(replay.session.info().is_none(), "no turn started");
    assert_eq!(replay.session.process(), Process::Exited { code: Some(1) });
}

/// Without this the user reads "Turn failed", or takes the reason for a reply.
#[test]
fn a_turn_that_the_service_refused_says_why_and_has_no_reply() {
    for (name, reason) in [
        (
            "usage-limit",
            "You've hit your 5-hour limit · resets Jan 1, 2030 at 12am (UTC)",
        ),
        ("api-error", "API Error: 400 The request is not valid."),
        (
            "signed-out",
            "Claude Code is signed out. Sign in under Settings → Accounts, \
             then send your message again.",
        ),
    ] {
        let replay = replay(recording(name));
        let turn = only(replay.session.turns());
        let errors = vec![reason.to_owned()];
        assert_eq!(turn.state, TurnState::Finished(Outcome::Failed { errors }));
        assert!(turn.items.is_empty(), "{name}: {:?}", turn.items);
    }
}

/// The calls that started subagents.
fn helpers(turn: &Turn) -> Vec<&ToolCall> {
    let calls = turn.items.iter().filter_map(|item| match &item.content {
        ItemContent::ToolCall(call) if call.name == "Agent" => Some(call),
        _ => None,
    });
    calls.collect()
}

/// The words of a subagent, and the results of its own calls.
fn work(call: &ToolCall) -> Vec<&str> {
    let said = call.work.iter().map(|item| match &item.content {
        ItemContent::Text(text) | ItemContent::Thinking(text) => text.as_str(),
        ItemContent::ToolCall(call) => call.result.as_ref().map_or("", |r| &r.output),
    });
    said.collect()
}

#[test]
fn background_agents() {
    let replay = replay(recording("background-agents"));
    let ends: Vec<&Session> = replay
        .steps
        .iter()
        .filter(|step| matches!(step.event, Event::TurnFinished { .. }))
        .map(|step| &step.after)
        .collect();
    // The second helper asks during the first turn. Neither the end of that
    // turn, nor the one that reports on the first helper, takes its request.
    let running = |session: &Session| -> Vec<String> {
        let tasks = session.background().iter();
        tasks.map(|task| task.description.clone()).collect()
    };
    assert_eq!(ends.len(), 3);
    for (end, left) in [
        (ends[0], vec!["Look around", "Write the date"]),
        (ends[1], vec!["Write the date"]),
    ] {
        assert_eq!(end.status(), Status::WaitingOnUser);
        assert_eq!(end.requests().len(), 1);
        assert_eq!(running(end), left);
        assert_eq!(end.background_turn(), Some(0));
    }
    let answered = replay.after_first(|e| matches!(e, Event::Sent(Command::Answer { .. })));
    assert_eq!(answered.status(), Status::Background);
    assert_eq!(ends[2].status(), Status::Idle);

    let turns = replay.session.turns();
    let prompts: Vec<_> = turns.iter().map(|turn| turn.prompt.as_deref()).collect();
    assert_eq!(prompts, [Some("Ask two helpers."), None, None]);
    assert!(turns.iter().all(|turn| turn.state == COMPLETED));
    // What a helper says is under the call that started it, and nowhere else.
    assert_eq!(texts(&turns[0]), ["The helpers are at work."]);
    assert_eq!(texts(&turns[1]), ["One helper is done."]);
    let calls = helpers(&turns[0]);
    let [first, second] = calls[..] else {
        panic!("expected two helpers: {calls:?}");
    };
    assert_eq!(work(first), ["There was nothing to do."]);
    assert_eq!(
        work(second),
        [
            "I will write the date.",
            "(Bash completed with no output)",
            "The date is written."
        ]
    );
    // The result is the helper's report, once it has one.
    let result = |call: &ToolCall| call.result.clone().map(|r| (r.output, r.is_error));
    let started = helpers(&ends[0].turns()[0])[0];
    assert_eq!(
        result(started),
        Some(("It works in the background.".into(), false))
    );
    assert_eq!(
        result(first),
        Some(("There was nothing to do.".into(), false))
    );
}

#[test]
fn a_subagent_the_main_agent_waits_for() {
    let replay = replay(recording("subagent"));
    let turn = only(replay.session.turns());
    let calls = helpers(turn);
    let call = only(&calls);
    assert_eq!(texts(turn), ["The date is written."]);
    // The CLI leaves out what this one said. Its report has the last of it.
    assert_eq!(work(call), ["(Bash completed with no output)"]);
    let report = &call.result.as_ref().unwrap().output;
    assert!(report.contains("The date is written."), "{report}");
    let mut steps = replay.steps.iter();
    assert!(!steps.any(|step| matches!(step.event, Event::Background { .. })));
}

#[test]
fn background_command() {
    let replay = replay(recording("background-command"));
    let left = replay.after_first(|e| matches!(e, Event::TurnFinished { .. }));
    assert_eq!(left.status(), Status::Background);
    let turns = replay.session.turns();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].prompt, None);
    let end = tool_call(&turns[0].items[0]).result.as_ref().unwrap();
    assert_eq!(
        end.output,
        "Background command \"Build\" completed (exit code 0)"
    );
}

/// The prompt went out just before the CLI said that it had begun a turn of
/// its own, and nothing told the two apart until that turn ended.
#[test]
fn background_prompt() {
    let replay = replay(recording("background-prompt"));
    let turns = replay.session.turns();
    let prompts: Vec<_> = turns.iter().map(|turn| turn.prompt.as_deref()).collect();
    assert_eq!(
        prompts,
        [
            Some("Run the build in the background."),
            None,
            Some("Say hello.")
        ]
    );
    assert!(turns.iter().all(|turn| turn.state == COMPLETED));
    assert_eq!(texts(&turns[2]), ["Hello."]);
}

#[test]
fn background_interrupt() {
    let replay = replay(recording("background-interrupt"));
    let states: Vec<_> = replay.session.turns().iter().map(|t| &t.state).collect();
    assert_eq!(states, [&COMPLETED, &INTERRUPTED]);
}

#[test]
fn background_stop() {
    let replay = replay(recording("background-stop"));
    let asked = replay.after_first(|e| matches!(e, Event::TurnFinished { .. }));
    assert_eq!(asked.status(), Status::WaitingOnUser);
    let turn = only(replay.session.turns());
    assert_eq!(turn.state, COMPLETED, "no turn follows");
    assert!(replay.session.background().is_empty() && replay.session.requests().is_empty());
    let calls = helpers(turn);
    let ItemContent::ToolCall(write) = &only(&calls).work[1].content else {
        panic!("expected a call: {calls:?}");
    };
    assert!(write.refused(), "it never got its answer");
    let ends = turn.items.iter().filter_map(|item| match &item.content {
        ItemContent::ToolCall(call) => call.result.clone(),
        _ => None,
    });
    let stopped = ToolResult {
        output: "Stopped.".to_owned(),
        is_error: false,
    };
    assert!(ends.clone().count() == 2 && ends.clone().all(|end| end == stopped));
}

#[test]
fn a_saved_session_keeps_what_subagents_did() {
    let session = replay(recording("background-agents")).session;
    let saved = serde_json::to_string(&session).unwrap();
    let mut loaded: Session = serde_json::from_str(&saved).unwrap();
    assert_eq!(loaded.turns(), session.turns());
    // The last block belongs to a subagent, and a new one must not take its id.
    let blocks = |session: &Session| {
        let own = |turn: &std::sync::Arc<Turn>| turn.items.len();
        session.turns().iter().map(own).sum::<usize>()
    };
    let before = blocks(&loaded);
    loaded.import_exchange("Go on".into(), "Yes".into());
    assert_eq!(blocks(&loaded), before + 1);
    assert_eq!(loaded.diagnostics(), Diagnostics::default());
}

#[test]
fn retry() {
    let replay = replay(recording("retry"));
    let waits = replay.steps.iter().filter_map(|step| step.after.retry());
    let mut waits: Vec<_> = waits.map(|r| (r.reason.as_str(), r.attempt)).collect();
    waits.dedup();
    let overloaded = "Claude is overloaded.";
    assert_eq!(
        waits,
        [
            (overloaded, Some((1, 10))),
            (overloaded, Some((2, 10))),
            (overloaded, Some((3, 10)))
        ]
    );
    let answers = replay.after_first(|e| matches!(e, Event::BlockStarted { .. }));
    assert_eq!(answers.retry(), None);
    let turn = only(replay.session.turns());
    assert_eq!(texts(turn), ["Hello."]);
}
