use super::*;
use globe_core::goals::Status;

fn run(dir: &Path, prompt: &str, script: &str, settings: Settings) -> (Runtime, Receiver<Update>) {
    run_on(dir, prompt, script, settings, None)
}

fn run_on(
    dir: &Path,
    prompt: &str,
    script: &str,
    settings: Settings,
    resume: Option<globe_core::session::SessionId>,
) -> (Runtime, Receiver<Update>) {
    let config = json!({
        "thread":{"id":"root"}, "model":"test", "cwd":dir, "sandbox":{"type":"readOnly"},
        "approvalPolicy":"untrusted", "approvalsReviewer":"user"
    });
    let program = dir.join("codex");
    let setup = r#"#!/bin/sh
set -eu
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> received; }
recv
echo '{"id":0,"result":{"userAgent":"codex"}}'
recv
recv
case "$msg" in
    *thread/resume*)
        echo '{"method":"thread/goal/updated","params":{"threadId":"root","goal":{"objective":"the saved goal","status":"paused"}}}'
        echo '{"method":"thread/goal/cleared","params":{"threadId":"other"}}'
        ;;
esac
echo '{"id":1,"result":CONFIG}'
"#
    .replace("CONFIG", &config.to_string());
    globe_testing::script(&program, &(setup + script));
    let (runtime, updates) = start_codex(
        program,
        checked(dir),
        &Session::new(),
        resume,
        None,
        settings,
        Box::new(|_| Ok(())),
    );
    runtime
        .send(Order {
            suggestions: globe_core::runtime::suggestions::Access::local(dir),
            ..Command::Prompt(prompt.into()).into()
        })
        .expect("send the opening command");
    (runtime, updates)
}

#[test]
fn a_goal_report_during_resume_survives_the_first_regular_turn() {
    let dir = tempdir().unwrap();
    let (_runtime, updates) = run_on(
        dir.path(),
        "continue",
        r#"
recv
echo '{"id":2,"result":{"turn":{"id":"a"}}}'
echo '{"method":"turn/completed","params":{"threadId":"root","turn":{"id":"a","status":"completed"}}}'
"#,
        Settings::default(),
        Some(globe_core::session::SessionId::new("root")),
    );
    let mut session = Session::new();
    drain(&updates, &mut session, |_| {});
    let goal = session.goal().expect("the goal announced during resume");
    assert_eq!(goal.objective, "the saved goal");
    assert_eq!(goal.status, Status::Paused);
    assert_eq!(received(dir.path()).len(), 4);
}

#[test]
fn pause_requires_confirmation_from_codex() {
    let dir = tempdir().unwrap();
    let (_runtime, updates) = run(
        dir.path(),
        "/goal pause",
        r#"
recv
echo '{"id":2,"result":{"goal":{"objective":"check","status":"active"}}}'
recv
echo '{"id":3,"result":{"goal":{"objective":"check","status":"active"}}}'
"#,
        Settings::default(),
    );
    loop {
        let next = block_on(updates.recv().or(async {
            Timer::after(Duration::from_secs(8)).await;
            panic!("no reply to pause")
        }))
        .unwrap();
        match next {
            Update::Error(e) => {
                assert!(e.contains("pause"), "{e}");
                break;
            }
            Update::Event(
                Event::TurnFinished {
                    outcome: Outcome::Completed,
                }
                | Event::ProcessExited { .. },
            ) => panic!("a still-active goal was reported as paused"),
            _ => {}
        }
    }
    let calls = received(dir.path());
    assert_eq!(calls[4]["method"], "thread/goal/set");
    assert_eq!(calls[4]["params"]["status"], "paused");
    assert_eq!(calls.len(), 5);
}

#[test]
fn suggestions_only_an_opted_in_human_turn_can_make_one_non_tool_sample() {
    use globe_core::runtime::suggestions::Mode;
    for paid in [false, true] {
        let dir = tempdir().unwrap();
        if paid {
            Mode::Generate.save(dir.path()).unwrap();
        }
        let (runtime, updates) = run(
            dir.path(),
            "fix tests",
            r#"
recv
echo '{"id":2,"result":{"turn":{"id":"a"}}}'
echo '{"method":"turn/completed","params":{"threadId":"root","turn":{"id":"a","status":"completed"}}}'
recv
case "$msg" in
    *thread/sample*)
        echo '{"id":3,"result":{"sourceTurnId":"a","text":"Try again","inputTokens":11,"cachedInputTokens":3,"outputTokens":2}}'
        recv ;;
esac
"#,
            Settings::default(),
        );
        let mut candidate = None;
        let mut bill = None;
        loop {
            match block_on(updates.recv().or(async {
                Timer::after(Duration::from_secs(8)).await;
                panic!("no response to the sample")
            }))
            .unwrap()
            {
                Update::Suggestion(text) => {
                    candidate = text;
                    runtime.send(Command::Prompt("next".into())).unwrap();
                }
                Update::Spent(spent) => bill = Some(spent),
                Update::Event(Event::TurnFinished {
                    outcome: Outcome::Completed,
                }) if !paid => {
                    runtime.send(Command::Prompt("next".into())).unwrap();
                }
                Update::Event(Event::ProcessExited { .. }) => break,
                _ => {}
            }
        }
        assert_eq!(candidate.as_deref(), paid.then_some("Try again"));
        assert_eq!(bill.as_ref().map(|s| s.tokens.output), paid.then_some(2));
        let calls = received(dir.path());
        assert_eq!(calls.last().unwrap()["method"], "turn/start");
        assert_eq!(calls.len(), if paid { 6 } else { 5 });
        if paid {
            let sample = &calls[4];
            assert_eq!(sample["method"], "thread/sample");
            assert_eq!(sample["params"]["expectedTurnId"], "a");
            assert_eq!(sample["params"]["turnTrigger"], "automation");
            assert_eq!(sample["params"]["effort"], "low");
        }
    }
}

#[test]
fn stopping_a_resumed_goal_pauses_it_before_interruption_and_clear_does_not_prompt() {
    let dir = tempdir().unwrap();
    let (runtime, updates) = run(
        dir.path(),
        "/goal resume",
        r#"
recv
echo '{"id":2,"result":{"goal":{"objective":"check","status":"paused"}}}'
recv
echo '{"id":3,"result":{"turn":{"id":"work"}}}'
recv
echo '{"id":4,"result":{"goal":{"objective":"check","status":"active"}}}'
recv
echo '{"id":5,"result":{"goal":{"objective":"check","status":"paused"}}}'
recv
echo '{"id":6,"result":{}}'
echo '{"method":"turn/completed","params":{"threadId":"root","turn":{"id":"work","status":"interrupted"}}}'
recv
echo '{"id":7,"result":{"goal":{"objective":"check","status":"paused"}}}'
recv
echo '{"id":8,"result":{"cleared":true}}'
recv
echo '{"id":9,"result":{"goal":null}}'
"#,
        Settings::default(),
    );
    let mut session = Session::new();
    let mut turns = 0;
    drain(&updates, &mut session, |event| match event {
        Event::GoalChanged(Some(goal)) if goal.active() => {
            runtime.send(Command::Interrupt).unwrap()
        }
        Event::TurnFinished { outcome } => {
            turns += 1;
            match turns {
                1 => {
                    assert_eq!(*outcome, Outcome::Interrupted);
                    runtime.send(Command::Prompt("/goal clear".into())).unwrap();
                }
                2 => runtime
                    .send(Command::Prompt("/goal resume".into()))
                    .unwrap(),
                _ => {}
            }
        }
        _ => {}
    });
    assert_eq!(turns, 3);
    assert_eq!(session.goal(), None);
    let calls = received(dir.path());
    assert_eq!(calls[4]["params"]["input"], json!([]));
    assert_eq!(calls[6]["params"]["status"], "paused");
    assert_eq!(calls[7]["method"], "turn/interrupt");
    assert_eq!(calls[9]["method"], "thread/goal/clear");
    assert_eq!(
        calls
            .iter()
            .filter(|call| call["method"] == "turn/start")
            .count(),
        1
    );
    assert!(
        matches!(&session.turns()[2].items[0].content,ItemContent::Text(s) if s=="No goal is set.")
    );
}

#[test]
fn stale_suggestions_are_accounted_for_during_the_next_turn_start_without_being_offered() {
    use globe_core::runtime::suggestions::Mode;
    let dir = tempdir().unwrap();
    Mode::Generate.save(dir.path()).unwrap();
    let (runtime, updates) = run(
        dir.path(),
        "first",
        r#"
recv
echo '{"id":2,"result":{"turn":{"id":"a"}}}'
echo '{"method":"turn/completed","params":{"threadId":"root","turn":{"id":"a","status":"completed"}}}'
recv
recv
echo '{"id":3,"result":{"sourceTurnId":"a","text":"Old prediction","inputTokens":9,"outputTokens":2}}'
echo '{"id":4,"result":{"turn":{"id":"b"}}}'
echo '{"method":"turn/completed","params":{"threadId":"root","turn":{"id":"b","status":"completed"}}}'
"#,
        Settings::default(),
    );
    let mut output_tokens = 0;
    let mut turns = 0;
    while let Ok(update) = block_on(updates.recv().or(async {
        Timer::after(Duration::from_secs(8)).await;
        panic!("no second turn")
    })) {
        match update {
            Update::Event(Event::TurnFinished { .. }) => {
                turns += 1;
                if turns == 1 {
                    runtime.send(Command::Prompt("second".into())).unwrap();
                }
            }
            Update::Spent(s) => output_tokens += s.tokens.output,
            Update::Suggestion(_) => panic!("stale candidate"),
            Update::Error(e) => panic!("{e}"),
            Update::Event(Event::ProcessExited { .. }) => break,
            _ => {}
        }
    }
    assert_eq!(turns, 2);
    assert_eq!(output_tokens, 2);
}

#[test]
fn codex_owns_continuations_and_controls_never_become_model_prompts() {
    let dir = tempdir().unwrap();
    let (runtime, updates) = run(
        dir.path(),
        "/goal fix tests",
        r#"
recv
echo '{"id":2,"result":{"goal":{"objective":"old","status":"paused"}}}'
recv
echo '{"id":3,"result":{"cleared":true}}'
recv
echo '{"id":4,"result":{"goal":{"objective":"fix tests","status":"paused"}}}'
recv
echo '{"id":5,"result":{"turn":{"id":"first"}}}'
recv
echo '{"method":"item/completed","params":{"threadId":"root","turnId":"first","item":{"id":"one","type":"agentMessage","text":"First"}}}'
echo '{"id":6,"result":{"goal":{"objective":"fix tests","status":"active"}}}'
echo '{"method":"turn/completed","params":{"threadId":"root","turn":{"id":"first","status":"completed"}}}'
echo '{"method":"thread/goal/cleared","params":{"threadId":"child"}}'
echo '{"method":"turn/started","params":{"threadId":"root","turn":{"id":"second"}}}'
echo '{"method":"item/completed","params":{"threadId":"root","turnId":"second","item":{"id":"two","type":"agentMessage","text":"Second"}}}'
echo '{"method":"thread/goal/updated","params":{"threadId":"root","goal":{"objective":"fix tests","status":"complete","tokensUsed":139}}}'
echo '{"method":"turn/completed","params":{"threadId":"root","turn":{"id":"second","status":"completed"}}}'
recv
echo '{"id":7,"result":{"goal":{"objective":"fix tests","status":"complete","tokensUsed":139}}}'
"#,
        Settings::default(),
    );
    let mut session = Session::new();
    let mut closed = 0;
    drain(&updates, &mut session, |e| {
        if matches!(
            e,
            Event::TurnFinished {
                outcome: Outcome::Completed
            }
        ) {
            closed += 1;
            if closed == 1 {
                runtime.send(Command::Prompt("/goal".into())).unwrap();
            }
        }
    });
    let wire = received(dir.path());
    let methods: Vec<_> = wire[3..]
        .iter()
        .map(|m| m["method"].as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        [
            "thread/goal/get",
            "thread/goal/clear",
            "thread/goal/set",
            "turn/start",
            "thread/goal/set",
            "thread/goal/get"
        ]
    );
    assert_eq!(
        wire[5]["params"],
        json!({"threadId":"root","objective":"fix tests","status":"paused"})
    );
    assert_eq!(
        wire[6]["params"]["sandboxPolicy"],
        json!({"type":"readOnly","networkAccess":false})
    );
    assert_eq!(
        wire[6]["params"]["input"][0]["text"],
        "This thread's goal is already set. Do not call create_goal. Start working on it now: fix tests"
    );
    assert_eq!(
        wire[7]["params"],
        json!({"threadId":"root","status":"active"})
    );
    assert_eq!(closed, 2);
    assert_eq!(session.turns().len(), 2);
    assert_eq!(
        session.turns()[0].prompt.as_deref(),
        Some("/goal fix tests")
    );
    assert_eq!(session.turns()[0].items.len(), 2);
    assert!(
        matches!(&session.turns()[1].items[0].content,ItemContent::Text(s) if s=="Goal complete: fix tests")
    );
    assert_eq!(session.goal().unwrap().status, Status::Complete);
    assert_eq!(session.goal().unwrap().tokens_used, Some(139));
    assert!(session.before(1).goal().is_none());
}
