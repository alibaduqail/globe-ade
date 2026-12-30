use super::{hear, open_talk, said, shows};
use crate::shell::tests::click;
use globe_engine::board::{By, Fact, Say};
use gpui::{Modifiers, TestAppContext, VisualTestContext};

fn hover(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn replying_to_a_post_can_be_cancelled_or_sent(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    said(&shell, cx, 1);
    hover(cx, "post-2");
    click(cx, "board-reply-2");
    assert!(shows(cx, "cancel-board-reply"));

    cx.simulate_keystrokes("escape");
    assert!(!shows(cx, "cancel-board-reply"));
    hover(cx, "post-2");
    click(cx, "board-reply-2");
    cx.simulate_input("It should check the database.");
    assert_eq!(said(&shell, cx, 1), []);
    cx.simulate_keystrokes("enter");
    click(cx, "board-confirm");
    let request = said(&shell, cx, 1);
    let [Say::Did { id, fact, .. }] = request.as_slice() else {
        panic!("{request:?}");
    };
    assert!(matches!(fact, Fact::Posted { reply: Some(2), .. }));
    let seq = script.add_as(id, By::User, fact.clone());
    hear(&shell, cx, script.news());
    assert!(!shows(cx, "cancel-board-reply"));
    assert!(shows(cx, "board-quote-2"));
    click(cx, "board-quote-2");
    assert!(shows(cx, "post-2"));
    assert!(shows(cx, &format!("post-{seq}")));
}

#[gpui::test]
fn a_pasted_reply_needs_a_new_preview_when_the_recipients_change(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let message = "Check the redirect.\nKeep the previous page.";
    script.add(By::Main, super::posted(message, false));
    hear(&shell, cx, script.news());
    said(&shell, cx, 1);
    hover(cx, "post-3");
    click(cx, "board-copy-3");
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some(message)
    );
    hover(cx, "post-3");
    click(cx, "board-reply-3");
    cx.simulate_keystrokes("secondary-v");
    assert_eq!(super::draft(&shell, cx), message);
    cx.simulate_keystrokes("enter");
    assert!(shows(cx, "board-confirm"));
    assert!(said(&shell, cx, 1).is_empty());

    let board = super::board(&shell, cx, 1);
    board.update(cx, |board, cx| {
        let mut team = board.team().clone();
        team.seats.push(globe_engine::board::Seat {
            name: "claude-tester".into(),
            title: "Tester".into(),
            ..Default::default()
        });
        board.set_team(team, "", cx);
    });
    assert!(matches!(said(&shell, cx, 1).as_slice(), [Say::Team { .. }]));
    hear(&shell, cx, [script.board()]);
    click(cx, "board-confirm");
    assert!(said(&shell, cx, 1).is_empty());
    assert!(shows(cx, "board-confirm"));
    click(cx, "board-confirm");
    assert!(matches!(
        said(&shell, cx, 1).as_slice(),
        [Say::Did { fact: Fact::Posted { text, reply: Some(3), .. }, .. }] if text == message
    ));
}

#[gpui::test]
fn reacting_pinning_and_removing_act_on_the_displayed_post(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    said(&shell, cx, 1);

    hover(cx, "post-1");
    click(cx, "board-bar-react-1");
    click(cx, "board-reaction-1-👍");
    let request = said(&shell, cx, 1);
    let [Say::Did { id, fact, .. }] = request.as_slice() else {
        panic!("{request:?}");
    };
    assert_eq!(
        fact,
        &Fact::Reacted {
            post: 1,
            emoji: "👍".into(),
            on: true
        }
    );
    script.add_as(id, By::User, fact.clone());
    hear(&shell, cx, script.news());
    assert!(shows(cx, "board-reaction-1-👍"));

    hover(cx, "post-2");
    click(cx, "board-pin-2");
    let request = said(&shell, cx, 1);
    let [Say::Did { id, fact, .. }] = request.as_slice() else {
        panic!("{request:?}");
    };
    assert_eq!(fact, &Fact::Pinned { post: 2, on: true });
    script.add_as(id, By::User, fact.clone());
    hear(&shell, cx, script.news());
    click(cx, "board-pins");
    click(cx, "board-quote-2");
    assert!(!shows(cx, "board-pin-list"));

    hover(cx, "post-1");
    click(cx, "board-remove-1");
    let request = said(&shell, cx, 1);
    let [Say::Did { id, fact, .. }] = request.as_slice() else {
        panic!("{request:?}");
    };
    assert_eq!(fact, &Fact::Removed { post: 1 });
    script.add_as(id, By::User, fact.clone());
    hear(&shell, cx, script.news());
    assert!(!shows(cx, "board-react-1"));
}
