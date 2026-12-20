//! Reducer rules that no recording exercises.

use globe_core::session::{
    Ask, Command, Event, Outcome, RequestId, Session, SessionId, Status, ToolCallId, TurnState,
};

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
fn finishing_a_turn_closes_requests_even_without_a_withdrawal() {
    let mut session = Session::new();
    session.apply(turn_started());
    session.apply(Event::RequestOpened {
        request: RequestId::new("permission"),
        call: ToolCallId::new("write"),
        ask: Ask::Permission {
            tool: "Write".into(),
            input: serde_json::json!({}),
            description: None,
        },
    });
    assert_eq!(session.status(), Status::WaitingOnUser);

    session.apply(Event::TurnFinished {
        outcome: Outcome::Interrupted,
    });
    assert!(session.requests().is_empty());
    session.apply(turn_started());
    assert_eq!(session.status(), Status::Working);
}
