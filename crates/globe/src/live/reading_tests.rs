//! Reading a long thread: its size, its keys and its search.
use super::{
    Live, Way,
    tests::{open, sync},
};
use crate::{
    text_size::TextSize,
    work::{Part, count},
};
use globe_core::session::{BlockContent, BlockId, Command, Event, Outcome, Session, ToolCallId};
use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;

fn block(id: u64) -> BlockId {
    serde_json::from_value(id.into()).unwrap()
}

fn text(session: &mut Session, id: u64, text: &str) {
    session.apply(Event::BlockCompleted {
        block: block(id),
        content: BlockContent::Text(text.into()),
        aborted: false,
    });
}

fn run(session: &mut Session, id: u64, command: &str) {
    session.apply(Event::BlockCompleted {
        block: block(id),
        content: BlockContent::ToolCall {
            call: ToolCallId::new(id.to_string()),
            name: "Bash".into(),
            input: json!({ "command": command }),
        },
        aborted: false,
    });
}

fn finish(session: &mut Session) {
    session.apply(Event::TurnFinished {
        outcome: Outcome::Completed,
    });
}

/// Ten turns whose rows have many heights.
fn long() -> Session {
    let mut session = Session::new();
    for turn in 0..10 {
        session.apply(Event::Sent(Command::Prompt(format!("Prompt {turn}"))));
        let line = "Some words about bread that go on for more than one line of the page. ";
        let rows = (1..8).map(|n| line.repeat(n * 2)).collect::<Vec<_>>();
        text(&mut session, turn + 1, &rows.join("\n\n"));
        finish(&mut session);
    }
    session
}

fn go(view: &Entity<Live>, cx: &mut VisualTestContext, way: Way) {
    view.update(cx, |live, cx| live.go(way, cx));
    cx.run_until_parked();
}

/// Where a row is drawn, from the top of the page.
fn y_of(view: &Entity<Live>, cx: &VisualTestContext, row: usize) -> f32 {
    view.read_with(cx, |live, _| {
        let drift = live.drift.borrow();
        drift.start_of(row) - drift.offset()
    })
}

fn row_at_top(view: &Entity<Live>, cx: &VisualTestContext) -> usize {
    view.read_with(cx, |live, _| {
        let drift = live.drift.borrow();
        drift.row_at(drift.offset() + 1.)
    })
}

#[gpui::test]
fn a_page_up_skips_nothing_and_a_page_down_undoes_it(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    sync(&view, &long(), cx);
    let page = view.read_with(cx, |live, _| {
        f32::from(live.drift.borrow().viewport().size.height) - 48.
    });
    // The rows above have never been drawn, so their heights are only guesses.
    for _ in 0..6 {
        let row = row_at_top(&view, cx);
        let before = y_of(&view, cx, row);
        go(&view, cx, Way::Page(false));
        let moved = y_of(&view, cx, row) - before;
        assert!((moved - page).abs() < 1.5, "{moved} instead of {page}");
    }
    view.read_with(cx, |live, _| assert!(!live.list.is_following_tail()));
    let row = row_at_top(&view, cx);
    let before = y_of(&view, cx, row);
    go(&view, cx, Way::Page(true));
    go(&view, cx, Way::Page(false));
    assert!((y_of(&view, cx, row) - before).abs() < 1.5);
    // Down to the end, which is then followed.
    for _ in 0..8 {
        go(&view, cx, Way::Page(true));
    }
    view.read_with(cx, |live, _| assert!(live.list.is_following_tail()));
}

#[gpui::test]
fn switching_activity_visibility_keeps_the_prompt_being_read(cx: &mut TestAppContext) {
    use crate::chat::activity::{Preferences, ToolCalls};

    let (view, cx) = open(cx);
    let mut session = Session::new();
    for turn in 0..12 {
        session.apply(Event::Sent(Command::Prompt(format!("Prompt {turn}"))));
        text(&mut session, 3 * turn + 1, "Examining the checkout");
        run(&mut session, 3 * turn + 2, "ls src");
        text(&mut session, 3 * turn + 3, &"The answer. ".repeat(110));
        finish(&mut session);
    }
    sync(&view, &session, cx);
    for _ in 0..4 {
        go(&view, cx, Way::Prompt(false));
    }
    let prompt = |cx: &VisualTestContext| {
        let row = row_at_top(&view, cx);
        view.read_with(cx, |live, _| {
            let section = live.sections.iter().rfind(|s| s.start <= row).unwrap();
            section.body.part(0).to_string()
        })
    };
    let before = prompt(cx);
    assert!(before.starts_with("Prompt"));
    for calls in [ToolCalls::Zen, ToolCalls::ShowAll] {
        cx.update(|_, cx| {
            cx.set_global(Preferences {
                calls,
                ..Default::default()
            })
        });
        sync(&view, &session, cx);
        assert_eq!(prompt(cx), before);
    }
}

#[gpui::test]
fn keys_go_from_prompt_to_prompt(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    sync(&view, &long(), cx);
    let prompt = |cx: &VisualTestContext| {
        let row = row_at_top(&view, cx);
        assert!(y_of(&view, cx, row).abs() < 1.5);
        view.read_with(cx, |live, _| {
            let section = live.sections.iter().rfind(|s| s.start <= row).unwrap();
            section.body.part(0).to_string()
        })
    };
    for turn in [9, 8, 7] {
        go(&view, cx, Way::Prompt(false));
        assert_eq!(prompt(cx), format!("Prompt {turn}"));
    }
    go(&view, cx, Way::Prompt(true));
    assert_eq!(prompt(cx), "Prompt 8");
    go(&view, cx, Way::Start);
    assert!(row_at_top(&view, cx) == 0);
    go(&view, cx, Way::Prompt(true));
    assert_eq!(prompt(cx), "Prompt 1");
    go(&view, cx, Way::End);
    view.read_with(cx, |live, _| assert!(live.list.is_following_tail()));
}

fn resize(cx: &mut VisualTestContext, percent: u16) {
    cx.update(|_, cx| {
        cx.set_global(TextSize::from(percent));
        cx.refresh_windows();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_larger_size_makes_the_rows_higher_and_keeps_the_place(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    sync(&view, &long(), cx);
    go(&view, cx, Way::Prompt(false));
    go(&view, cx, Way::Prompt(false));
    let row = row_at_top(&view, cx);
    let total = |cx: &VisualTestContext| view.read_with(cx, |l, _| l.drift.borrow().total());
    let usual = total(cx);
    resize(cx, 200);
    assert_eq!(row_at_top(&view, cx), row);
    assert!(total(cx) > usual * 1.8);
    resize(cx, 80);
    assert_eq!(row_at_top(&view, cx), row);
    assert!(total(cx) < usual);
}

fn find(view: &Entity<Live>, session: &Session, cx: &mut VisualTestContext, words: &str) {
    view.update_in(cx, |live, window, cx| live.open_find(window, cx));
    cx.run_until_parked();
    cx.simulate_input(words);
    view.update(cx, |live, cx| live.look(session.clone(), cx));
    cx.run_until_parked();
}

/// Two steps between two texts. "rye" is in the prompt, a step and the reply.
fn with_steps() -> Session {
    let mut session = Session::new();
    session.apply(Event::Sent(Command::Prompt("How much rye?".into())));
    run(&mut session, 1, "ls");
    run(&mut session, 2, "grep rye shelf.txt");
    session.apply(Event::ToolFinished {
        call: ToolCallId::new("2"),
        output: "Rye bread, 6 left".into(),
        is_error: false,
    });
    text(&mut session, 3, "There are **six** rye loaves.\n\nNo more.");
    finish(&mut session);
    session
}

#[gpui::test]
fn a_search_goes_through_the_matches_and_opens_the_steps_with_one(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let session = with_steps();
    sync(&view, &session, cx);
    find(&view, &session, cx, "RYE");
    let state = |cx: &VisualTestContext| view.read_with(cx, |live, _| live.find_state());
    assert_eq!(state(cx), (Some(0), 4));
    assert!(cx.debug_bounds("live-detail").is_none());
    cx.simulate_keystrokes("enter");
    assert_eq!(state(cx), (Some(1), 4));
    assert!(cx.debug_bounds("live-detail").is_some());
    cx.simulate_keystrokes("enter enter");
    assert_eq!(state(cx), (Some(3), 4));
    assert!(
        cx.debug_bounds("live-detail").is_none(),
        "the steps stay open"
    );
    // Around the end, and back.
    cx.simulate_keystrokes("enter");
    assert_eq!(state(cx), (Some(0), 4));
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(state(cx), (Some(3), 4));
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("find-bar").is_none());
}

#[gpui::test]
fn the_words_that_are_marked_are_the_words_on_screen(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let session = with_steps();
    sync(&view, &session, cx);
    // The signs around the bold word are in the text of the reply, and not on screen.
    find(&view, &session, cx, "six rye");
    view.read_with(cx, |live, _| {
        assert_eq!(live.find_state(), (Some(0), 1));
        let rows = live.match_rows();
        let section = live
            .sections
            .iter()
            .rfind(|s| s.start == rows[0].0)
            .unwrap();
        let [(place, here)] = &live.marks(section, 0)[..] else {
            panic!("one mark");
        };
        assert!(here);
        assert_eq!(&section.body.part(0)[place.clone()], "six** rye");
    });
}

#[gpui::test]
fn a_search_marks_the_prompt_and_a_split_followup_separately(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    session.apply(Event::Sent(Command::Prompt("unique_identifier\n\n".into())));
    text(&mut session, 1, "Starting");
    session.apply(Event::Sent(Command::Steer {
        turn: "t".into(),
        text: format!("{}unique_identifier\n", "x".repeat(3065)),
    }));
    text(&mut session, 2, "Done");
    finish(&mut session);
    sync(&view, &session, cx);
    go(&view, cx, Way::Start);
    find(&view, &session, cx, "unique_identifier");
    view.read_with(cx, |live, _| {
        assert_eq!(live.find_state(), (Some(0), 2));
        assert_eq!(live.marks(&live.sections[0], 0), [(0..17, true)]);
    });
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |live, _| {
        assert_eq!(live.find_state(), (Some(1), 2));
        let followup = live
            .sections
            .iter()
            .find(|section| section.key == super::Key::Prompt((0, Some(0))))
            .unwrap();
        assert_eq!(live.marks(&live.sections[0], 0), [(0..17, false)]);
        assert_eq!(live.marks(followup, 0), [(3065..3072, true)]);
        assert_eq!(live.marks(followup, 1), [(0..10, true)]);
    });
}

#[gpui::test]
fn a_hidden_tool_only_matches_the_error_on_screen(cx: &mut TestAppContext) {
    use crate::chat::activity::{Preferences, ToolCalls};

    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        cx.set_global(Preferences {
            calls: ToolCalls::HideAll,
            ..Default::default()
        })
    });
    let mut session = Session::new();
    session.apply(Event::Sent(Command::Prompt("Read a file".into())));
    run(&mut session, 1, "cat missing");
    session.apply(Event::ToolFinished {
        call: ToolCallId::new("1"),
        output: "File missing\nMore missing details".into(),
        is_error: true,
    });
    finish(&mut session);
    sync(&view, &session, cx);
    find(&view, &session, cx, "missing");
    assert!(cx.debug_bounds("live-tool-error").is_some());
    view.read_with(cx, |live, _| {
        assert_eq!(live.find_state(), (Some(0), 1));
        let error = live.sections.last().unwrap();
        assert_eq!(live.match_rows(), [(error.start, true)]);
        assert_eq!(live.marks(error, 0), [(5..12, true)]);
    });
}

#[gpui::test]
fn a_split_identifier_is_one_match_with_a_mark_in_each_row(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    session.apply(Event::Sent(Command::Prompt("Find it".into())));
    let reply = format!("{}unique_identifier", "x".repeat(3065));
    text(&mut session, 1, &reply);
    finish(&mut session);
    sync(&view, &session, cx);
    find(&view, &session, cx, "unique_identifier");
    view.read_with(cx, |live, _| {
        assert_eq!(live.find_state(), (Some(0), 1));
        let section = live.sections.last().unwrap();
        assert_eq!(live.match_rows(), [(section.start, true)]);
        assert_eq!(live.marks(section, 0), [(3065..3072, true)]);
        assert_eq!(live.marks(section, 1), [(0..10, true)]);
    });
}

#[gpui::test]
fn a_repeated_code_fence_does_not_interrupt_or_receive_a_match(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    session.apply(Event::Sent(Command::Prompt("Show code".into())));
    let reply = format!("```rust\n{}test\n日本語\n```", "line\n".repeat(62));
    text(&mut session, 1, &reply);
    finish(&mut session);
    sync(&view, &session, cx);
    find(&view, &session, cx, "test 日本語");
    view.read_with(cx, |live, _| {
        assert_eq!(live.find_state(), (Some(0), 1));
        let section = live.sections.last().unwrap();
        for (part, expected) in ["test\n", "日本語"].into_iter().enumerate() {
            let marks = live.marks(section, part);
            assert_eq!(marks.len(), 1);
            assert!(marks[0].1);
            assert_eq!(&section.body.part(part)[marks[0].0.clone()], expected);
        }
    });
}

#[gpui::test]
fn a_long_command_keeps_line_breaks_but_stays_separate_from_its_description(
    cx: &mut TestAppContext,
) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    session.apply(Event::Sent(Command::Prompt("Run it".into())));
    let command = format!("{}prepare\nreport", "line\n".repeat(63));
    session.apply(Event::BlockCompleted {
        block: block(1),
        content: BlockContent::ToolCall {
            call: ToolCallId::new("1"),
            name: "Bash".into(),
            input: json!({ "description": "check", "command": command }),
        },
        aborted: false,
    });
    finish(&mut session);
    sync(&view, &session, cx);
    find(&view, &session, cx, "prepare report");
    view.read_with(cx, |live, _| {
        assert_eq!(live.find_state(), (Some(0), 1));
        let section = live.sections.last().unwrap();
        for (part, expected) in [(2, "prepare"), (3, "report")] {
            let marks = live.marks(section, part);
            assert_eq!(marks.len(), 1);
            assert!(marks[0].1);
            assert_eq!(&section.text(part).unwrap()[marks[0].0.clone()], expected);
        }
    });
    find(&view, &session, cx, "check line");
    assert_eq!(view.read_with(cx, |live, _| live.find_state()), (None, 0));
}

#[gpui::test]
fn a_phrase_across_plan_lines_is_marked_as_one_match(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    session.apply(Event::Sent(Command::Prompt("Make a plan".into())));
    let plan = format!(
        "prepare the\nreport\ncheck the report\n{}unique_identifier",
        "x".repeat(3065)
    );
    session.apply(Event::BlockCompleted {
        block: block(1),
        content: BlockContent::ToolCall {
            call: ToolCallId::new("plan"),
            name: "ExitPlanMode".into(),
            input: json!({
                "plan": plan,
                "planFilePath": "/plans/a.md"
            }),
        },
        aborted: false,
    });
    finish(&mut session);
    sync(&view, &session, cx);
    assert_eq!(super::said(&session).last().unwrap().text, plan);
    find(&view, &session, cx, "the report");
    for selected in [0, 1] {
        view.read_with(cx, |live, _| {
            assert_eq!(live.find_state(), (Some(selected), 2));
            let section = live.sections.last().unwrap();
            assert_eq!(live.marks(section, 1), [(8..11, selected == 0)]);
            assert_eq!(live.marks(section, 2), [(0..6, selected == 0)]);
            assert_eq!(live.marks(section, 3), [(6..16, selected == 1)]);
        });
        if selected == 0 {
            cx.simulate_keystrokes("enter");
        }
    }
    find(&view, &session, cx, "the report check");
    view.read_with(cx, |live, _| {
        assert_eq!(live.find_state(), (Some(0), 1));
        let section = live.sections.last().unwrap();
        assert_eq!(live.marks(section, 1), [(8..11, true)]);
        assert_eq!(live.marks(section, 2), [(0..6, true)]);
        assert_eq!(live.marks(section, 3), [(0..5, true)]);
    });
}

#[gpui::test]
fn news_moves_nobody_who_searches(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = with_steps();
    sync(&view, &session, cx);
    find(&view, &session, cx, "rye");
    cx.simulate_keystrokes("enter enter enter");
    let found = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        view.read_with(cx, |live, _| live.find_state())
    };
    assert_eq!(found(cx), (Some(3), 4));
    session.apply(Event::Sent(Command::Prompt("And rye rolls?".into())));
    sync(&view, &session, cx);
    assert_eq!(found(cx), (Some(3), 5));
}

#[gpui::test]
fn a_match_far_away_draws_only_the_rows_around_it(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    session.apply(Event::Sent(Command::Prompt("The needle".into())));
    text(&mut session, 1, &"A line of hay.\n\n".repeat(3000));
    finish(&mut session);
    sync(&view, &session, cx);
    let drawn = count(Part::MessageRow, || find(&view, &session, cx, "needle"));
    view.read_with(cx, |live, _| {
        assert_eq!(live.find_state(), (Some(0), 1));
        assert_eq!(live.drift.borrow().drawn().start, 0);
    });
    assert!(drawn < 900, "{drawn} rows for one search");
}
