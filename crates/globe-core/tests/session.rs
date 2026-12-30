//! Reducer rules that no recording exercises.

use globe_core::session::{
    Ask, BlockContent, BlockId, BlockKind, BlockState, Command, Decision, Diagnostics, Event,
    ItemContent, Outcome, Picture, RequestId, Session, SessionId, Status, ToolCallId, TurnState,
};
use std::sync::Arc;

fn turn_started() -> Event {
    Event::TurnStarted {
        session: SessionId::new("s"),
        model: "m".to_owned(),
        cwd: "/".to_owned(),
    }
}

#[test]
fn queued_prompts_start_and_finish_in_the_order_they_were_sent() {
    let mut session = Session::new();
    for prompt in ["first", "second", "third"] {
        session.apply(Event::Sent(Command::Prompt(prompt.to_owned())));
    }
    assert_eq!(session.status(), Status::Working);

    session.apply(turn_started());
    session.apply(Event::TurnFinished {
        outcome: Outcome::Completed,
    });
    session.apply(turn_started());

    let states: Vec<(Option<&str>, &TurnState)> = session
        .turns()
        .iter()
        .map(|t| (t.prompt.as_deref(), &t.state))
        .collect();
    assert_eq!(
        states,
        [
            (Some("first"), &TurnState::Finished(Outcome::Completed)),
            (
                Some("second"),
                &TurnState::Running {
                    interrupt_requested: false
                }
            ),
            (Some("third"), &TurnState::Queued),
        ]
    );
}

#[test]
fn a_request_outlives_its_turn_and_ends_with_the_process() {
    let mut session = Session::new();
    session.apply(turn_started());
    session.apply(Event::RequestOpened {
        request: RequestId::new("permission"),
        call: ToolCallId::new("write"),
        ask: Ask::Permission {
            tool: "Write".into(),
            input: serde_json::json!({}),
            description: None,
            grants: Vec::new(),
            why: Default::default(),
        },
    });
    assert_eq!(session.status(), Status::WaitingOnUser);

    session.apply(Event::TurnFinished {
        outcome: Outcome::Completed,
    });
    assert_eq!(session.requests().len(), 1);
    assert_eq!(session.status(), Status::WaitingOnUser);
    session.apply(Event::ProcessExited { code: Some(0) });
    assert!(session.requests().is_empty());
}

fn block(id: u64) -> BlockId {
    serde_json::from_value(id.into()).expect("a block id is a number")
}

fn text(session: &Session, turn: usize, item: usize) -> &str {
    match &session.turns()[turn].items[item].content {
        ItemContent::Text(text) => text,
        other => panic!("expected text, got {other:?}"),
    }
}

fn delta(id: u64, text: &str) -> Event {
    Event::BlockDelta {
        block: block(id),
        text: text.to_owned(),
    }
}

fn started(id: u64) -> Event {
    Event::BlockStarted {
        block: block(id),
        kind: BlockKind::Text,
    }
}

#[test]
fn a_snapshot_keeps_its_state_and_shares_what_later_events_leave_alone() {
    let mut session = Session::new();
    session.import_exchange("first".to_owned(), "reply".to_owned());
    session.apply(Event::Sent(Command::Prompt("second".to_owned())));
    session.apply(Event::BlockCompleted {
        block: block(1),
        content: BlockContent::Text("settled".to_owned()),
        aborted: false,
    });
    session.apply(started(2));
    session.apply(delta(2, "so far"));

    let snapshot = session.clone();
    session.apply(delta(2, ", and more"));
    session.apply(Event::ProcessExited { code: None });

    assert_eq!(text(&snapshot, 1, 1), "so far");
    assert_eq!(snapshot.turns()[1].items[1].state, BlockState::Streaming);
    assert_eq!(snapshot.status(), Status::Working);
    assert_eq!(text(&session, 1, 1), "so far, and more");
    assert_eq!(session.turns()[1].items[1].state, BlockState::Aborted);
    assert!(Arc::ptr_eq(&snapshot.turns()[0], &session.turns()[0]));
    assert!(Arc::ptr_eq(
        &snapshot.turns()[1].items[0],
        &session.turns()[1].items[0]
    ));
}

/// Written by the build before turns were shared. Released builds must keep
/// reading what this one writes, so the text has to match exactly.
const SAVED: &str = r#"{"next_seq":9,"info":null,"process":"Running","turns":[{"prompt":"a","state":{"Finished":"Completed"},"items":[{"block":7,"state":"Completed","content":{"Text":"done"}},{"block":4,"state":"Completed","content":{"ToolCall":{"call":"c","name":"Bash","input":{"Complete":{"command":"ls"}},"result":{"output":"x","is_error":false}}}}]},{"prompt":null,"state":{"Running":{"interrupt_requested":false}},"items":[]},{"prompt":"b","state":"Queued","items":[]}],"diagnostics":{"discrepancies":0,"unrecognized":0,"unmatched":0}}"#;

#[test]
fn the_saved_form_does_not_show_that_turns_are_shared() {
    let session: Session = serde_json::from_str(SAVED).unwrap();
    assert_eq!(serde_json::to_string(&session).unwrap(), SAVED);
}

#[test]
fn saved_choice_questions_stay_closed_to_written_answers() {
    let saved = serde_json::json!({
        "text":"Which?", "header":null, "multi_select":false,
        "options":[{"label":"One","description":null}]
    });
    let mut question: globe_core::session::Question =
        serde_json::from_value(saved.clone()).unwrap();
    assert!(!question.allow_custom_answer);
    assert_eq!(serde_json::to_value(&question).unwrap(), saved);

    question.allow_custom_answer = true;
    let encoded = serde_json::to_value(&question).unwrap();
    assert_eq!(encoded["allow_custom_answer"], true);
    assert_eq!(
        serde_json::from_value::<globe_core::session::Question>(encoded).unwrap(),
        question
    );
}

#[test]
fn interrupted_imports_keep_their_history_without_reopening_a_tool() {
    use globe_core::session::{ImportedItem, ToolResult};
    let mut session = Session::new();
    let tool = |result| ImportedItem::Tool {
        name: "Read".into(),
        input: serde_json::json!({"file_path":"notes.txt"}),
        result,
    };
    session.import_turn(
        "Read notes".into(),
        [ImportedItem::Text("Partial reply".into()), tool(None)],
        Outcome::Interrupted,
    );
    let saved = serde_json::to_string(&session).unwrap();
    let mut loaded: Session = serde_json::from_str(&saved).unwrap();
    let result = ToolResult {
        output: "Done".into(),
        is_error: false,
    };
    loaded.import_turn(
        "Retry".into(),
        [tool(Some(result.clone()))],
        Outcome::Completed,
    );

    let [first, second] = loaded.turns() else {
        panic!("expected both turns");
    };
    assert_eq!(first.state, TurnState::Finished(Outcome::Interrupted));
    assert_eq!(second.state, TurnState::Finished(Outcome::Completed));
    assert_eq!(text(&loaded, 0, 0), "Partial reply");
    assert_eq!(first.items[1].state, BlockState::Aborted);
    assert_ne!(first.items[1].block, second.items[0].block);
    let (ItemContent::ToolCall(old), ItemContent::ToolCall(new)) =
        (&first.items[1].content, &second.items[0].content)
    else {
        panic!("expected both calls");
    };
    assert_ne!(old.call, new.call);
    assert!(old.result.is_none());
    assert_eq!(new.result.as_ref(), Some(&result));
    assert!(loaded.requests().is_empty());
    assert_eq!(loaded.status(), Status::Idle);
    assert_eq!(loaded.diagnostics(), Diagnostics::default());
}

#[test]
fn a_loaded_session_still_finds_its_blocks_and_open_turns() {
    let mut session: Session = serde_json::from_str(SAVED).unwrap();
    assert_eq!(session.status(), Status::Working);

    // Both ids are taken, although 4 is not the largest.
    session.apply(started(7));
    session.apply(started(4));
    assert_eq!(session.diagnostics().discrepancies, 2);
    // 5 is new, although a larger id exists. 9 is new and unknown to a delta.
    session.apply(started(5));
    session.apply(delta(5, "late"));
    session.apply(delta(9, "lost"));
    assert_eq!(text(&session, 1, 0), "late");
    assert_eq!(session.diagnostics().unmatched, 1);

    for expected in [Status::Working, Status::Idle] {
        session.apply(Event::TurnFinished {
            outcome: Outcome::Completed,
        });
        assert_eq!(session.status(), expected);
    }
    // The next reply opens a turn of its own instead of joining a finished one.
    session.apply(started(10));
    assert_eq!(session.turns().len(), 4);
    assert_eq!(session.status(), Status::Working);
}

/// The transcript shows what the user chose, also after a restart. An answer to
/// a command keeps nothing.
#[test]
fn a_question_keeps_what_the_user_chose() {
    let answers = |tool: &str, input: serde_json::Value, answered: serde_json::Value| {
        let call = ToolCallId::new("c");
        let request = RequestId::new("r");
        let mut session = Session::new();
        session.apply(Event::Sent(Command::Prompt("Go".into())));
        session.apply(Event::BlockCompleted {
            block: serde_json::from_str("1").unwrap(),
            content: BlockContent::ToolCall {
                call: call.clone(),
                name: tool.into(),
                input: input.clone(),
            },
            aborted: false,
        });
        session.apply(Event::RequestOpened {
            request: request.clone(),
            call: call.clone(),
            ask: Ask::Question {
                questions: Vec::new(),
                input,
            },
        });
        assert_eq!(session.asking().collect::<Vec<_>>(), [&call]);
        session.apply(Event::Sent(Command::Answer {
            request,
            decision: Decision::Allow { input: answered },
        }));
        assert_eq!(session.asking().count(), 0);
        let saved = serde_json::to_string(&session).unwrap();
        let session: Session = serde_json::from_str(&saved).unwrap();
        match &session.turns()[0].items[0].content {
            ItemContent::ToolCall(call) => call.answers.clone(),
            other => panic!("not a call: {other:?}"),
        }
    };
    let input = serde_json::json!({"questions": [
        {"question": "When?", "options": [{"label": "16:00"}]},
        {"question": "Bags?", "options": [{"label": "Paper"}]},
    ]});
    let mut answered = input.clone();
    answered["answers"] = serde_json::json!({"When?": "16:00", "Bags?": "Paper"});
    assert_eq!(
        answers("AskUserQuestion", input, answered),
        ["16:00", "Paper"]
    );
    let command = serde_json::json!({"command": "ls"});
    assert!(answers("Bash", command.clone(), command).is_empty());
}

#[test]
fn a_prompt_keeps_its_pictures_wherever_it_moves() {
    let picture = |file: &str| Picture {
        document: None,
        file: file.into(),
        width: 2,
        height: 1,
    };
    let prompt = |text: &str| Event::Sent(Command::Prompt(text.into()));
    let attached = |file| Event::Attached {
        pictures: vec![picture(file)],
    };
    let mut session = Session::new();
    for event in [
        attached("lost.png"),
        // The process ended before it said that the prompt went out.
        Event::ProcessStarted,
        prompt("none"),
        attached("a.png"),
        prompt("one"),
        // The running turn turns out to be the agent's own.
        Event::TurnStarted {
            session: SessionId::new("s"),
            model: "m".into(),
            cwd: "/".into(),
        },
        Event::TurnUnprompted,
    ] {
        session.apply(event);
    }
    let shown = |session: &Session| -> Vec<_> {
        let turns = session.turns().iter();
        turns
            .map(|turn| (turn.prompt.clone(), turn.pictures.clone()))
            .collect()
    };
    let expected = [
        (None, vec![]),
        (Some("none".into()), vec![]),
        (Some("one".into()), vec![picture("a.png")]),
    ];
    assert_eq!(shown(&session), expected);
    let saved = serde_json::to_string(&session).expect("save");
    let loaded: Session = serde_json::from_str(&saved).expect("load");
    assert_eq!(shown(&loaded), expected);
}
