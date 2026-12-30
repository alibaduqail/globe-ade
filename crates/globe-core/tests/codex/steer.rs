use super::*;

fn replay(reply: &str) -> (Vec<Value>, Session, Vec<(String, bool)>) {
    let dir = tempdir().expect("temporary project");
    let mut session = Session::new();
    let script = format!(
        r#"
recv
{reply}
echo '{{"method":"turn/completed","params":{{"threadId":"thread","turn":{{"id":"t","status":"completed"}}}}}}'
"#
    );
    let (runtime, updates) = start(dir.path(), &session, "test", &script);
    let mut rejected = Vec::new();
    loop {
        let update = block_on(updates.recv().or(async {
            Timer::after(Duration::from_secs(10)).await;
            panic!("timed out waiting for the steer receipt")
        }))
        .expect("Codex update");
        match update {
            Update::SteerReady(turn) => {
                assert_eq!(turn, "t");
                runtime
                    .send(Command::Steer {
                        turn: "previous".into(),
                        text: "stale".into(),
                    })
                    .expect("queue stale input");
                runtime
                    .send(Command::Steer {
                        turn,
                        text: "also check tests".into(),
                    })
                    .expect("queue matching input");
            }
            Update::SteerRejected {
                turn, uncertain, ..
            } => rejected.push((turn, uncertain)),
            Update::Event(event) => {
                let done = matches!(event, Event::ProcessExited { .. });
                let receipt = matches!(event, Event::Sent(Command::Steer { .. }));
                session.apply(event);
                if receipt && let Some(request) = session.requests().first() {
                    runtime
                        .send(Command::Answer {
                            request: request.id.clone(),
                            decision: Decision::Deny {
                                message: "no".into(),
                            },
                        })
                        .expect("answer the approval after the receipt");
                }
                if done {
                    break;
                }
            }
            Update::Error(error) => panic!("{error}"),
            _ => {}
        }
    }
    (received(dir.path()), session, rejected)
}

#[test]
fn steer_accepts_only_the_matching_turn_and_receipt_without_restarting() {
    let (sent, session, rejected) = replay(
        r#"echo '{"id":99,"result":{"turnId":"t"}}'
echo '{"id":3,"result":{"turnId":"t"}}'
echo '{"id":3,"result":{"turnId":"t"}}'"#,
    );
    let methods = sent
        .iter()
        .filter_map(|line| line["method"].as_str())
        .filter(|method| method.starts_with("turn/"))
        .collect::<Vec<_>>();
    assert_eq!(methods, ["turn/start", "turn/steer"]);
    let params = &sent.last().unwrap()["params"];
    assert_eq!(params["threadId"], "thread");
    assert_eq!(params["expectedTurnId"], "t");
    assert_eq!(
        params["input"],
        json!([{"type":"text","text":"also check tests"}])
    );
    assert!(
        params["clientUserMessageId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    assert_eq!(rejected, [("previous".into(), false)]);
    assert_eq!(session.turns().len(), 1);
    let turn = &session.turns()[0];
    assert_eq!(turn.followups.len(), 1);
    assert_eq!(turn.followups[0].text, "also check tests");
    assert_eq!(turn.state, TurnState::Finished(Outcome::Completed));
    let restored: Session = serde_json::from_slice(&serde_json::to_vec(&session).unwrap()).unwrap();
    assert_eq!(restored.turns()[0].followups, turn.followups);
}

#[test]
fn steer_denied_wrong_turn_and_missing_receipt_never_look_delivered() {
    for (reply, uncertain) in [
        (
            r#"echo '{"id":3,"error":{"code":-1,"message":"denied"}}'"#,
            false,
        ),
        (r#"echo '{"id":3,"result":{"turnId":"different"}}'"#, true),
        ("", true),
    ] {
        let (sent, session, rejected) = replay(reply);
        assert_eq!(
            rejected,
            [("previous".into(), false), ("t".into(), uncertain)]
        );
        assert_eq!(sent.last().unwrap()["method"], "turn/steer");
        assert_eq!(session.turns().len(), 1);
        assert!(session.turns()[0].followups.is_empty());
    }
}

#[test]
fn approving_a_tool_is_independent_of_the_in_flight_followup() {
    let (sent, session, rejected) = replay(
        r#"
echo '{"id":7,"method":"item/commandExecution/requestApproval","params":{"threadId":"thread","turnId":"t","itemId":"cmd","command":"pwd"}}'
echo '{"id":3,"result":{"turnId":"t"}}'
recv"#,
    );
    assert_eq!(rejected, [("previous".into(), false)]);
    assert_eq!(
        sent.last().unwrap(),
        &json!({"id":7,"result":{"decision":"decline"}})
    );
    assert_eq!(session.turns()[0].followups.len(), 1);
    assert!(session.requests().is_empty());
}
