use super::super::tests::{open, settle};
use crate::{archive::Worker, history::Record};
use globe_core::{
    runtime::Update,
    session::{Command, Event, Outcome, SessionId},
};
use gpui::TestAppContext;

#[gpui::test]
fn claude_goal_shows_the_objective_and_clear_until_the_provider_removes_it(
    cx: &mut TestAppContext,
) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let mut worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    let active = serde_json::from_value(serde_json::json!({
        "objective":"fix the tests", "status":"active","checks":1,"lastCheck":"still failing"
    }))
    .expect("a native goal");
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.receive(
                [
                    Event::ProcessStarted,
                    Event::Sent(Command::Prompt("/goal fix the tests".into())),
                    Event::TurnStarted {
                        session: SessionId::new("s"),
                        model: "test".into(),
                        cwd: "/test".into(),
                    },
                    Event::GoalChanged(Some(active)),
                    Event::TurnFinished {
                        outcome: Outcome::Completed,
                    },
                ]
                .into_iter()
                .map(Update::Event),
                window,
                cx,
            );
        })
    });
    settle(w);
    assert!(w.debug_bounds("goal-objective").is_some());
    assert!(w.debug_bounds("clear-goal").is_some());
    assert!(w.debug_bounds("pause-goal").is_none());
    assert!(w.debug_bounds("resume-goal").is_none());
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.receive(
                std::iter::once(Update::Event(Event::GoalChanged(None))),
                window,
                cx,
            );
        })
    });
    settle(w);
    assert!(w.debug_bounds("thread-goal").is_none());
    worker.finish();
}

#[gpui::test]
fn tab_and_right_fill_the_draft_escape_dismisses_and_none_send(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let mut worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    for (index, key) in ["tab", "right", "escape"].into_iter().enumerate() {
        if index != 0 {
            w.simulate_keystrokes("secondary-a backspace");
            settle(w);
        }
        w.update(|window, cx| {
            chat.update(cx, |chat, cx| {
                let mut updates = Vec::new();
                if index == 0 {
                    updates.push(Update::Event(Event::ProcessStarted));
                }
                updates.extend([
                    Update::Event(Event::Sent(Command::Prompt("what changed?".into()))),
                    Update::Event(Event::TurnStarted {
                        session: SessionId::new("s"),
                        model: "test".into(),
                        cwd: "/test".into(),
                    }),
                    Update::Suggestion(Some("Show me the tests".into())),
                    Update::Event(Event::TurnFinished {
                        outcome: Outcome::Completed,
                    }),
                ]);
                chat.receive(updates.into_iter(), window, cx);
            })
        });
        settle(w);
        assert!(w.debug_bounds("prompt-suggestion").is_some(), "{key}");
        w.simulate_keystrokes(key);
        settle(w);
        assert!(w.debug_bounds("prompt-suggestion").is_none(), "{key}");
        chat.read_with(w, |chat, cx| {
            assert_eq!(
                chat.draft_value(cx).as_ref(),
                if key == "escape" {
                    ""
                } else {
                    "Show me the tests"
                }
            );
            assert_eq!(chat.turns().len(), index + 1);
        });
    }
    worker.finish();
}

#[gpui::test]
fn goal_menu_completes_the_command_and_reports_claude_controls(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let mut worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    w.simulate_input("/goa");
    settle(w);
    assert!(w.debug_bounds("mentions").is_some());
    w.simulate_keystrokes("tab");
    settle(w);
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.draft_value(cx).as_ref(), "/goal ")
    });
    w.simulate_input("pause");
    w.simulate_keystrokes("enter");
    settle(w);
    chat.read_with(w, |chat, cx| {
        assert!(chat.turns().is_empty());
        assert_eq!(chat.draft_value(cx).as_ref(), "/goal pause");
        assert!(chat.thread.read(|thread| {
            thread
                .error()
                .is_some_and(|text| text.contains("cannot be paused"))
        }));
    });
    worker.finish();
}
