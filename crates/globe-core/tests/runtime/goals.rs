use super::*;
use globe_core::goals::Status;

#[test]
fn claude_suggestions_require_opt_in_and_a_completed_turn_in_this_session() {
    use globe_core::runtime::suggestions::{Access, Mode};
    for paid in [false, true] {
        let dir = tempdir().unwrap();
        if paid {
            Mode::Generate.save(dir.path()).unwrap();
        }
        let script = r#"
IFS= read -r msg
printf '%s\n' "$msg" >> sent
case "$msg" in *initialize*) IFS= read -r msg;; esac
cat <<'JSON'
{"type":"system","subtype":"init","session_id":"s","model":"test","cwd":"/test"}
{"type":"prompt_suggestion","suggestion":"too soon","session_id":"s"}
{"type":"result","is_error":false,"terminal_reason":"completed"}
{"type":"prompt_suggestion","suggestion":"foreign","session_id":"child"}
{"type":"prompt_suggestion","suggestion":"Check the fix","session_id":"s"}
JSON
"#;
        let (runtime, updates) = start_claude(
            executable(dir.path(), script),
            checked(dir.path()),
            &Session::new(),
            None,
            Settings {
                prompt_suggestions: paid,
                ..Settings::default()
            },
            Box::new(|_| Ok(())),
        );
        runtime
            .send(Order {
                suggestions: Access::local(dir.path()),
                ..Command::Prompt("go".into()).into()
            })
            .unwrap();
        let mut seen = Vec::new();
        loop {
            match next(&updates) {
                Update::Suggestion(s) => seen.push(s),
                Update::Error(error) => panic!("{error}"),
                Update::Event(Event::ProcessExited { .. }) => break,
                _ => {}
            }
        }
        assert_eq!(
            seen,
            if paid {
                vec![Some("Check the fix".into())]
            } else {
                vec![]
            }
        );
        let init = fs::read_to_string(dir.path().join("sent")).unwrap();
        assert_eq!(init.contains(r#""promptSuggestions":true"#), paid);
    }
}

#[test]
fn refusing_optional_predictions_does_not_stop_the_claude_turn() {
    use globe_core::runtime::suggestions::{Access, Mode};
    let dir = tempdir().unwrap();
    Mode::Generate.save(dir.path()).unwrap();
    let script = r#"
IFS= read -r msg
id=$(printf '%s\n' "$msg" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
test -n "$id"
echo "{\"type\":\"control_response\",\"response\":{\"subtype\":\"error\",\"request_id\":\"$id\",\"error\":\"unsupported\"}}"
IFS= read -r msg
echo '{"type":"system","subtype":"init","session_id":"s","model":"test","cwd":"/test"}'
echo '{"type":"result","is_error":false,"terminal_reason":"completed"}'
"#;
    let (runtime, updates) = start_claude(
        executable(dir.path(), script),
        checked(dir.path()),
        &Session::new(),
        None,
        Settings {
            prompt_suggestions: true,
            ..Settings::default()
        },
        Box::new(|_| Ok(())),
    );
    runtime
        .send(Order {
            suggestions: Access::local(dir.path()),
            ..Command::Prompt("ordinary turn".into()).into()
        })
        .unwrap();
    loop {
        match next(&updates) {
            Update::Event(Event::TurnFinished {
                outcome: Outcome::Completed,
            }) => break,
            Update::Event(Event::ProcessExited { .. }) => {
                panic!("optional suggestions ended the session")
            }
            Update::Error(error) => panic!("{error}"),
            _ => {}
        }
    }
}

fn feed(decoder: &mut claude::Decoder, session: &mut Session, line: &str) {
    for event in decoder.decode(claude::parse(line).expect("Claude fixture line")) {
        session.apply(event);
    }
}

#[test]
fn claude_goal_tracks_only_root_provider_acknowledgements_and_real_checks() {
    let mut decoder = claude::Decoder::new();
    let session = &mut Session::new();
    let init =
        r#"{"type":"system","subtype":"init","session_id":"s","model":"test","cwd":"/test"}"#;
    let set = r#"{"type":"assistant","message":{"id":"a","model":"<synthetic>","content":[{"type":"text","text":"Goal set: tests pass"}]},"parent_tool_use_id":null}"#;
    let reply = r#"{"type":"assistant","message":{"id":"b","model":"test","content":[{"type":"text","text":"Goal cleared: tests pass"}]},"parent_tool_use_id":null}"#;
    let check = r#"{"type":"user","message":{"content":[{"type":"text","text":"Stop hook feedback:\n[tests pass]: one failed"}]},"isSynthetic":true,"parent_tool_use_id":null}"#;
    let blocked = r#"{"type":"system","subtype":"notification","key":"stop-hook-block-cap"}"#;
    let finished = r#"{"type":"result","is_error":false,"terminal_reason":"completed"}"#;
    let stopped = r#"{"type":"result","terminal_reason":"aborted_tools"}"#;
    feed(&mut decoder, session, init);
    let child = claude::parse(&set.replace("null", "\"child\"")).unwrap();
    assert!(
        !decoder
            .decode(child)
            .iter()
            .any(|event| matches!(event, Event::GoalChanged(_)))
    );
    assert_eq!(session.goal(), None);
    for line in [set, reply, check, blocked, finished] {
        feed(&mut decoder, session, line);
    }
    let goal = session.goal().expect("provider acknowledged a goal");
    assert_eq!(goal.objective, "tests pass");
    assert_eq!(goal.status, Status::Active);
    assert_eq!(goal.checks, Some(1));
    assert_eq!(goal.last_check.as_deref(), Some("one failed"));
    for line in [init, reply, stopped] {
        feed(&mut decoder, session, line);
    }
    assert!(session.goal().unwrap().active());
    for line in [init, reply, finished] {
        feed(&mut decoder, session, line);
    }
    assert_eq!(session.goal().unwrap().status, Status::Complete);
    feed(
        &mut decoder,
        session,
        &set.replace("Goal set:", "Goal cleared:"),
    );
    assert_eq!(session.goal(), None);
    assert_eq!(session.diagnostics(), Diagnostics::default());
}
