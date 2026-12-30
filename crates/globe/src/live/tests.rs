use super::{Key, Live, OpenFile, Section, Update};
use crate::{
    graph::Graph,
    theme::Theme,
    work::{Part, count},
};
use globe_core::claude::{self, Decoder};
use globe_core::session::{
    Ask, BlockContent, BlockId, BlockKind, Command, Decision, Event, Outcome, RequestId, Session,
    ToolCallId,
};
use gpui::{
    App, AppContext, Entity, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use serde_json::json;
use std::{cell::RefCell, path::Path, rc::Rc, time::Duration};

impl Live {
    /// The Markdown the last row has parsed, if that row is in view.
    pub(crate) fn drawn_tail(&self, cx: &gpui::App) -> Option<String> {
        let tail = self.tail.as_ref()?.upgrade()?;
        assert!(!tail.read(cx).is_parsing());
        Some(tail.read(cx).rendered_text().as_str().to_owned())
    }
}

fn empty_graph(cx: &mut App) -> Entity<Graph> {
    cx.new(|_| Graph::new(Theme::for_space(0)))
}

pub(super) fn open(cx: &mut TestAppContext) -> (Entity<Live>, &mut VisualTestContext) {
    cx.update(crate::initialize);
    let (live, cx) = cx.add_window_view(|_, cx| Live::new(empty_graph(cx), cx));
    cx.simulate_resize(size(px(820.), px(620.)));
    cx.run_until_parked();
    (live, cx)
}

fn press(cx: &mut VisualTestContext, name: &'static str) {
    let place = cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("missing {name}"));
    cx.simulate_click(place.center(), Modifiers::default());
}

pub(super) fn sync(view: &Entity<Live>, session: &Session, cx: &mut VisualTestContext) {
    let update = Update {
        session,
        sources: &Default::default(),
        next: None,
        folder: Path::new("/project"),
        pictures: None,
        arrived: None,
    };
    view.update(cx, |live, cx| live.sync(update, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn accepted_followups_stay_between_replies_and_are_searchable(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    session.apply(Event::Sent(Command::Prompt("First".into())));
    let reply = |number, text: &str| Event::BlockCompleted {
        block: serde_json::from_value(json!(number)).expect("block number"),
        content: BlockContent::Text(text.into()),
        aborted: false,
    };
    session.apply(reply(1, "Starting"));
    sync(&view, &session, cx);
    for text in ["More", "Even more"] {
        session.apply(Event::Sent(Command::Steer {
            turn: "t".into(),
            text: text.into(),
        }));
        sync(&view, &session, cx);
    }
    session.apply(reply(2, "Done"));
    session.apply(Event::TurnFinished {
        outcome: Outcome::Completed,
    });
    sync(&view, &session, cx);
    let expected = ["First", "Starting", "More", "Even more", "Done"];
    view.read_with(cx, |live, _| {
        let words = live
            .sections
            .iter()
            .filter(|s| matches!(s.key, Key::Prompt(_) | Key::Item(_)))
            .map(|s| s.body.source_text().to_string())
            .collect::<Vec<_>>();
        assert_eq!(words, expected);
    });
    let passages = super::said(&session);
    assert_eq!(
        passages.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        passages.iter().map(|p| p.yours).collect::<Vec<_>>(),
        [true, false, true, true, false]
    );
}

#[gpui::test]
fn recorded_tools_expand_and_collapse_independently(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    let mut decoder = Decoder::new();
    let recording = include_str!("../../../../fixtures/claude-code/tool.jsonl");
    for line in recording.lines() {
        let record: serde_json::Value = serde_json::from_str(line).unwrap();
        let msg = record["msg"].to_string();
        match record["dir"].as_str() {
            Some("in") => {
                session.apply(Event::Sent(claude::parse_host_line(&msg).unwrap().command));
            }
            Some("out") => {
                for event in decoder.decode(claude::parse(&msg).unwrap()) {
                    session.apply(event);
                }
            }
            _ => {}
        }
        sync(&view, &session, cx);
    }
    assert!(cx.debug_bounds("live-detail").is_none());
    // Both calls are behind one line.
    assert!(cx.debug_bounds("live-disclosure-3").is_none());
    press(cx, "live-steps-2");
    let first = cx.debug_bounds("live-disclosure-3").unwrap().center();
    cx.simulate_click(first, Modifiers::default());
    assert!(cx.debug_bounds("live-detail").is_some());
    view.read_with(cx, |live, _| {
        assert_eq!(live.finished_turns, 1);
        let tool = live.sections[3].details.as_ref().unwrap();
        assert!(tool.expanded);
        assert!(tool.output.as_ref().unwrap().len() > 0);
        assert!(!live.sections[4].details.as_ref().unwrap().expanded);
    });
    let first = cx.debug_bounds("live-disclosure-3").unwrap().center();
    cx.simulate_click(first, Modifiers::default());
    assert!(cx.debug_bounds("live-detail").is_none());
    assert!(cx.debug_bounds("live-answer").is_some());
}

/// A new window draws a thread from the disk, where a reply that waits for an
/// answer looks cut off. Then the engine says how it is.
#[gpui::test]
fn a_reply_that_only_looked_cut_off_goes_on(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let block: BlockId = serde_json::from_str("5").unwrap();
    let mut session = Session::new();
    session.import_exchange("First".into(), "Done.".into());
    session.apply(Event::ProcessStarted);
    session.apply(Event::Sent(Command::Prompt("Write a file".into())));
    session.apply(Event::BlockStarted {
        block,
        kind: BlockKind::Text,
    });
    let mut on_disk = session.clone();
    on_disk.apply(Event::ProcessExited { code: None });
    let keys = |cx: &mut VisualTestContext| {
        view.read_with(cx, |live, _| {
            // A press looks up its row by the places that the map has.
            assert_eq!(live.drift.borrow().len(), live.list.item_count());
            let keys = live.sections.iter().map(|section| section.key);
            (keys.collect::<Vec<_>>(), live.finished_turns)
        })
    };
    sync(&view, &on_disk, cx);
    let (cut, finished) = keys(cx);
    assert!(cut.contains(&Key::Notice(1)) && finished == 2);

    sync(&view, &session, cx);
    let (running, finished) = keys(cx);
    assert!(!running.contains(&Key::Notice(1)) && finished == 1);
    session.apply(Event::BlockCompleted {
        block,
        content: BlockContent::Text("Here it is.".into()),
        aborted: false,
    });
    session.apply(Event::TurnFinished {
        outcome: Outcome::Completed,
    });
    sync(&view, &session, cx);
    let answer = view.read_with(cx, |live, _| {
        live.sections.last().unwrap().body.source_text()
    });
    assert_eq!(answer, "Here it is.");
    let (done, finished) = keys(cx);
    assert!(!done.contains(&Key::Notice(1)) && finished == 2);
    // Below the last line, a press belongs to the last row.
    let all = view.read_with(cx, |live, _| live.drift.borrow().viewport());
    let below = point(all.center().x, all.bottom() - px(4.));
    cx.simulate_mouse_down(below, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(all.center(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_up(all.center(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn scrolling_up_pauses_follow_and_the_final_block_replaces_the_stream(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    let block: BlockId = serde_json::from_str("5").unwrap();
    session.apply(Event::Sent(Command::Prompt("Help".into())));
    session.apply(Event::BlockStarted {
        block,
        kind: BlockKind::Text,
    });
    session.apply(Event::BlockDelta {
        block,
        text: "**Read** `this`.\n\n```rust\nfn foo() {}\n```\n\n".repeat(300),
    });
    sync(&view, &session, cx);
    let list = view.read_with(cx, |live, _| live.list.clone());
    assert!(list.is_following_tail());
    assert!(list.logical_scroll_top().item_ix > 5);
    list.scroll_by(px(-160.));
    let position = list.logical_scroll_top();
    session.apply(Event::BlockDelta {
        block,
        text: "more\n".repeat(600),
    });
    sync(&view, &session, cx);
    assert!(!list.is_following_tail());
    assert_eq!(position.item_ix, list.logical_scroll_top().item_ix);
    let latest = cx.debug_bounds("latest").unwrap().center();
    cx.simulate_click(latest, Modifiers::default());
    assert!(list.is_following_tail());
    assert!(list.logical_scroll_top().item_ix > position.item_ix);
    session.apply(Event::BlockCompleted {
        block,
        content: BlockContent::Text("Corrected".to_owned()),
        aborted: false,
    });
    session.apply(Event::TurnFinished {
        outcome: Outcome::Interrupted,
    });
    sync(&view, &session, cx);
    view.read_with(cx, |live, _| {
        assert_eq!(live.sections[2].body.part(0).as_str(), "Corrected");
        assert!(matches!(live.sections[3].key, Key::Notice(0)));
        assert_eq!(live.sections[3].body.part(0).as_str(), "Stopped");
        assert_eq!(live.list.item_count(), 4);
    });
}

#[gpui::test]
fn a_collapsed_tool_shows_the_result_that_arrived_after_its_input(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    let block: BlockId = serde_json::from_str("5").unwrap();
    let call = ToolCallId::new("call");
    let tool = |live: &Live| {
        let section = &live.sections[3];
        let details = section.details.as_ref().unwrap();
        let output = details.output.as_ref().map(|o| o.part(0).to_string());
        (details.finished, details.input.len(), output)
    };
    session.apply(Event::Sent(Command::Prompt("Look".into())));
    session.apply(Event::BlockCompleted {
        block,
        content: BlockContent::ToolCall {
            call: call.clone(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "ls" }),
        },
        aborted: false,
    });
    sync(&view, &session, cx);
    view.read_with(cx, |live, _| assert_eq!(tool(live), (false, 0, None)));

    session.apply(Event::ToolFinished {
        call,
        output: "src".into(),
        is_error: false,
    });
    sync(&view, &session, cx);
    // The header shows the result, but nobody needs its rows yet.
    view.read_with(cx, |live, _| {
        assert_eq!(tool(live), (true, 0, None));
        assert_eq!(live.list.item_count(), 3);
    });
    view.update(cx, |live, cx| live.toggle(3, cx));
    view.read_with(cx, |live, _| {
        assert_eq!(tool(live), (true, 1, Some("src".to_owned())));
        assert_eq!(live.list.item_count(), 5);
    });
}

#[gpui::test]
fn the_transcript_never_holds_a_block_that_still_streams(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    let block: BlockId = serde_json::from_str("5").unwrap();
    let holders = |session: &Session| std::sync::Arc::strong_count(&session.turns()[0].items[0]);
    session.apply(Event::Sent(Command::Prompt("Help".into())));
    session.apply(Event::BlockStarted {
        block,
        kind: BlockKind::Text,
    });
    session.apply(Event::BlockDelta {
        block,
        text: "So far".into(),
    });
    sync(&view, &session, cx);
    // A second holder would make the next delta copy the whole reply.
    assert_eq!(holders(&session), 1);
    session.apply(Event::TurnFinished {
        outcome: Outcome::Interrupted,
    });
    sync(&view, &session, cx);
    assert_eq!(holders(&session), 2);
    view.read_with(cx, |live, _| {
        assert_eq!(live.sections[2].body.part(0).as_str(), "So far");
    });
}

const REPLY: &str = "The importer walks **each folder** once.\n\n- It keeps the *local* copy.\n- It \
skips `target/`.\n\n```rust\nfn scan(root: &Path) {\n    list(root);\n}\n```\n\nThat leaves one \
question about the order of the results.\n\n";

/// A conversation much longer than the window, scrolled to its end. A tool call ends each turn.
fn long(cx: &mut TestAppContext) -> (Entity<Live>, Session, &mut VisualTestContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    for i in 0..12 {
        session.apply(Event::Sent(Command::Prompt(format!(
            "Question {i}\nand more"
        ))));
        let mut complete = |id: usize, content| {
            session.apply(Event::BlockCompleted {
                block: serde_json::from_value((i * 10 + id).into()).unwrap(),
                content,
                aborted: false,
            });
        };
        complete(1, BlockContent::Text(REPLY.repeat(3)));
        let call = BlockContent::ToolCall {
            call: ToolCallId::new(format!("call{i}")),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "ls" }),
        };
        complete(2, call);
        session.apply(Event::TurnFinished {
            outcome: Outcome::Completed,
        });
    }
    sync(&view, &session, cx);
    (view, session, cx)
}

/// Scrolls by `y` where a positive number shows earlier rows, then draws the next frame.
fn scroll(cx: &mut VisualTestContext, y: f32) {
    cx.executor().advance_clock(Duration::from_millis(16));
    if y != 0. {
        cx.simulate_event(ScrollEvent {
            position: point(px(300.), px(280.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(y))),
            ..Default::default()
        });
    }
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

fn shifts(view: &Entity<Live>, cx: &VisualTestContext) -> Vec<(usize, f32)> {
    view.read_with(cx, |live, _| live.drift.borrow().shifts())
}

fn drifts(view: &Entity<Live>, cx: &VisualTestContext) -> bool {
    shifts(view, cx).iter().any(|(_, shift)| *shift != 0.)
}

/// The tool headers on screen, by section, with how far each is drawn from its place in the list.
fn headers(view: &Entity<Live>, cx: &mut VisualTestContext) -> Vec<(usize, Point<Pixels>, f32)> {
    let places: Vec<_> = view.read_with(cx, |live, _| {
        let tools = live.sections.iter().enumerate();
        tools
            .filter(|(_, section)| section.details.is_some())
            .filter_map(|(i, s)| Some((i, live.list.bounds_for_item(s.start)?.top(), s.gap(0))))
            .collect()
    });
    let mut found = Vec::new();
    for (i, top, gap) in places {
        let selector: &'static str = format!("live-disclosure-{i}").leak();
        if let Some(bounds) = cx.debug_bounds(selector)
            && (0. ..600.).contains(&f32::from(bounds.top()))
        {
            found.push((i, bounds.center(), f32::from(bounds.top() - top) - gap));
        }
    }
    found
}

#[gpui::test]
fn scrolling_makes_rows_trail_and_then_settle_in_place(cx: &mut TestAppContext) {
    let (view, _, cx) = long(cx);
    assert!(!drifts(&view, cx));
    let mut furthest = 0_f32;
    for _ in 0..30 {
        scroll(cx, 50.);
        let shifts = shifts(&view, cx);
        for (i, _, drawn) in headers(&view, cx) {
            let row = view.read_with(cx, |live, _| live.sections[i].start);
            let (_, shift) = shifts.iter().find(|(index, _)| *index == row).unwrap();
            // The row is drawn, and can be clicked, where the motion has it.
            assert!((drawn - shift).abs() < 0.6, "{drawn} is not {shift}");
        }
        for (_, shift) in shifts {
            assert!(shift <= 0., "a row ran ahead by {shift}");
            furthest = furthest.min(shift);
        }
    }
    assert!(furthest < -25., "the rows only trailed by {furthest}");
    let frames = (0..90)
        .take_while(|_| {
            scroll(cx, 0.);
            drifts(&view, cx)
        })
        .count();
    assert!((3..60).contains(&frames), "settled after {frames} frames");
    assert!(
        headers(&view, cx)
            .iter()
            .all(|(_, _, drawn)| drawn.abs() < 0.6)
    );
}

#[gpui::test]
fn a_reply_that_streams_does_not_sway(cx: &mut TestAppContext) {
    let (view, mut session, cx) = long(cx);
    let block: BlockId = serde_json::from_str("900").unwrap();
    session.apply(Event::Sent(Command::Prompt("More".into())));
    session.apply(Event::BlockStarted {
        block,
        kind: BlockKind::Text,
    });
    let mut stream = |view: &Entity<Live>, cx: &mut VisualTestContext| {
        session.apply(Event::BlockDelta {
            block,
            text: "Another paragraph that moves the page.\n\n".into(),
        });
        sync(view, &session, cx);
        scroll(cx, 0.);
    };
    for _ in 0..20 {
        stream(&view, cx);
        assert!(!drifts(&view, cx));
    }
    // Reading further up, new text arrives out of sight and moves nothing.
    for _ in 0..12 {
        scroll(cx, 60.);
    }
    for _ in 0..90 {
        scroll(cx, 0.);
    }
    let top = view.read_with(cx, |live, _| live.list.logical_scroll_top());
    for _ in 0..10 {
        stream(&view, cx);
        assert!(!drifts(&view, cx));
    }
    let now = view.read_with(cx, |live, _| live.list.logical_scroll_top());
    assert_eq!(top, now);
}

#[gpui::test]
fn reduce_motion_keeps_rows_in_place(cx: &mut TestAppContext) {
    let (view, _, cx) = long(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let top = view.read_with(cx, |live, _| live.list.logical_scroll_top().item_ix);
    for _ in 0..10 {
        scroll(cx, 80.);
        assert!(!drifts(&view, cx));
    }
    let now = view.read_with(cx, |live, _| live.list.logical_scroll_top().item_ix);
    assert!(now < top);
}

#[gpui::test]
fn a_moving_row_opens_where_it_is_drawn(cx: &mut TestAppContext) {
    let (view, _, cx) = long(cx);
    let moving = (0..40).find_map(|_| {
        scroll(cx, 50.);
        let mut headers = headers(&view, cx).into_iter();
        headers.find(|(_, at, drawn)| *drawn < -20. && at.y > px(80.) && at.y < px(560.))
    });
    let (section, at, _) = moving.expect("a tool moved past");
    cx.simulate_click(at, Modifiers::default());
    view.read_with(cx, |live, _| {
        assert!(live.sections[section].details.as_ref().unwrap().expanded);
    });
}

#[gpui::test]
fn the_map_reuses_its_lines_until_rows_or_height_change(cx: &mut TestAppContext) {
    let (view, mut session, cx) = long(cx);
    let map = cx.debug_bounds("map").unwrap();
    // Lay out the rows either side of this small scroll first.
    scroll(cx, 30.);
    scroll(cx, -30.);
    assert_eq!(count(Part::MapLines, || sync(&view, &session, cx)), 0);
    let rebuilt = count(Part::MapLines, || {
        let at = point(map.right() - px(12.), map.top() + px(20.));
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("map-hint").is_some());
        scroll(cx, 20.);
    });
    assert_eq!(rebuilt, 0);
    let resized = count(Part::MapLines, || {
        cx.simulate_resize(size(px(820.), px(580.)));
        cx.run_until_parked();
    });
    assert!(resized > 0);
    session.apply(Event::Sent(Command::Prompt("Another question".into())));
    assert!(count(Part::MapLines, || sync(&view, &session, cx)) > 0);
}

#[gpui::test]
fn clicking_the_middle_of_the_map_can_leave_the_tail_for_an_unmeasured_row(
    cx: &mut TestAppContext,
) {
    let (view, _, cx) = long(cx);
    let map = cx.debug_bounds("map").unwrap();
    let middle = point(map.right() - px(12.), map.center().y);
    cx.simulate_click(middle, Modifiers::default());
    cx.run_until_parked();
    let position = view.read_with(cx, |live, _| {
        let drift = live.drift.borrow();
        drift.offset() / drift.limit()
    });
    assert!((0.4..0.6).contains(&position), "landed at {position}");
}

#[gpui::test]
fn the_first_scroll_from_the_tail_moves_only_the_requested_distance(cx: &mut TestAppContext) {
    let (view, _, cx) = long(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let list = view.read_with(cx, |live, _| live.list.clone());
    let row = list.item_count() - 4;
    let at = || list.bounds_for_item(row).unwrap().top();
    for delta in [80., 1., 28., 60.] {
        let before = at();
        scroll(cx, delta);
        assert_eq!(at() - before, px(delta));
        cx.update(|_, cx| view.update(cx, Live::follow));
        cx.run_until_parked();
        assert_eq!(at(), before);
    }
}

#[gpui::test]
fn the_map_shows_prompts_and_scrolls(cx: &mut TestAppContext) {
    let (view, _, cx) = long(cx);
    let map = cx.debug_bounds("map").unwrap();
    let list = view.read_with(cx, |live, _| live.list.clone());
    assert!(list.is_following_tail());
    let at = |y: f32| point(map.right() - px(12.), map.top() + px(y));

    assert!(cx.debug_bounds("map-hint").is_none());
    cx.simulate_mouse_move(at(20.), None, Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("map-hint").is_some());

    // A click outside the part on screen goes there, and the drag carries on from it.
    cx.simulate_mouse_down(at(18.), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(!list.is_following_tail());
    assert_eq!(list.logical_scroll_top().item_ix, 0);
    let prompt = view.read_with(cx, |live, _| live.drift.borrow().offset());
    assert!(prompt.abs() < 1., "the first prompt is {prompt} away");
    cx.simulate_mouse_move(at(330.), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let middle = view.read_with(cx, |live, _| {
        let drift = live.drift.borrow();
        drift.offset() / drift.limit()
    });
    assert!((0.25..0.75).contains(&middle), "dragged to {middle}");
    assert!(!drifts(&view, cx));

    // The end of the map is the end of the conversation, which follows new text again.
    cx.simulate_mouse_move(at(900.), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_up(at(900.), MouseButton::Left, Modifiers::default());
    assert!(list.is_following_tail());
    cx.simulate_mouse_move(at(100.), None, Modifiers::default());
    cx.run_until_parked();
    assert!(list.is_following_tail());
}

#[gpui::test]
fn a_short_conversation_has_no_map(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    session.import_exchange("Hello".into(), "Hi".into());
    sync(&view, &session, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("map").is_none());
}

/// Replays a recording, answering its requests as it did.
fn replay(view: &Entity<Live>, recording: &str, cx: &mut VisualTestContext) -> Session {
    let mut session = Session::new();
    let mut decoder = Decoder::new();
    for line in recording.lines() {
        let record: serde_json::Value = serde_json::from_str(line).unwrap();
        let msg = record["msg"].to_string();
        match record["dir"].as_str() {
            Some("in") => {
                session.apply(Event::Sent(claude::parse_host_line(&msg).unwrap().command));
            }
            Some("out") => {
                for event in decoder.decode(claude::parse(&msg).unwrap()) {
                    session.apply(event);
                }
            }
            _ => {}
        }
        sync(view, &session, cx);
    }
    session
}

#[gpui::test]
fn a_call_the_user_declined_says_so(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let recording = include_str!("../../../../fixtures/claude-code/permission-deny.jsonl");
    replay(&view, recording, cx);
    assert!(cx.debug_bounds("live-declined").is_some());
    assert!(cx.debug_bounds("live-failed").is_none());
}

/// The next day, the thread still says why the plan is as it is.
#[gpui::test]
fn what_the_user_said_about_a_plan_stays_in_the_thread(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let recording = include_str!("../../../../fixtures/claude-code/plan.jsonl");
    let said = "Ask first which file to change.";
    let more = "Leave the page alone.";
    let sent = format!("The user wants you to change the plan and said:\\n{said}\\n\\n{more}");
    replay(&view, &recording.replace(said, &sent), cx);
    let plans = view.read_with(cx, |live, _| {
        let details = live.sections.iter().filter_map(|s| s.details.as_ref());
        let plans =
            details.filter(|details| details.work == Some(globe_core::readable::Work::Plan));
        let shown = plans.map(|details| (details.summary.to_string(), details.expanded));
        shown.collect::<Vec<_>>()
    });
    assert_eq!(
        plans,
        [
            (format!("You said: {said}  {more}"), false),
            // The one that the work follows is open.
            ("Date the notes".to_owned(), true),
        ]
    );
    // The line has no room for all of a long answer. Opened, the plan has it below.
    let found = view.read_with(cx, |live, _| {
        let sections = live.sections.iter();
        let mut plans = sections.filter(|s| {
            let details = s.details.as_ref();
            details.is_some_and(|d| d.work == Some(globe_core::readable::Work::Plan))
        });
        let details = plans.next().unwrap().details.as_ref().unwrap();
        details.unopened.is_some()
    });
    assert!(found, "it is put together when it is opened");
}

/// The words on screen that count as the agent's reply.
fn replies(view: &Entity<Live>, cx: &VisualTestContext) -> Vec<String> {
    view.read_with(cx, |live, _| {
        let text = live
            .sections
            .iter()
            .filter(|section| matches!(section.key, Key::Item(_)) && section.details.is_none());
        text.map(|section| section.body.part(0).to_string())
            .collect()
    })
}

#[gpui::test]
fn a_reply_that_waits_for_another_try_says_why(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let recording = include_str!("../../../../fixtures/claude-code/retry.jsonl");
    let last = recording.rfind(r#""subtype": "api_retry""#).unwrap();
    let waits = last + recording[last..].find('\n').unwrap();
    replay(&view, &recording[..waits], cx);
    assert!(cx.debug_bounds("retry").is_some());
    let says = view.read_with(cx, |live, _| live.retry.clone());
    let says = says.unwrap();
    assert_eq!(says, "Claude is overloaded. Trying again (3 of 10)…");

    let (view, cx) = open(cx);
    replay(&view, recording, cx);
    assert!(cx.debug_bounds("retry").is_none());
}

#[gpui::test]
fn what_a_subagent_says_is_in_its_step_and_not_in_the_reply(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let recording = include_str!("../../../../fixtures/claude-code/background-agents.jsonl");
    replay(&view, recording, cx);
    let helpers = "The helpers are at work.";
    let one = "One helper is done.";
    assert_eq!(replies(&view, cx), [helpers, one, one]);
    press(cx, "live-steps-2");
    press(cx, "live-disclosure-4");
    view.read_with(cx, |live, _| {
        let body = &live.sections[4].body;
        let steps: String = (0..body.len()).map(|i| body.part(i).to_string()).collect();
        assert_eq!(
            steps,
            "I will write the date.\nRan date > second.txt\nThe date is written."
        );
    });
}

/// The turn that started it has long ended when the command does.
#[gpui::test]
fn a_command_in_the_background_runs_until_it_ends(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let recording = include_str!("../../../../fixtures/claude-code/background-command.jsonl");
    let end = recording.find(r#""subtype": "task_updated""#).unwrap();
    let end = recording[..end].rfind('\n').unwrap();
    let step = |live: &Live| {
        let mut shown = live.sections.iter().filter(|section| section.len() > 0);
        shown.find_map(Section::spoken).unwrap()
    };
    replay(&view, &recording[..end], cx);
    let running = view.read_with(cx, |live, _| step(live));
    assert_eq!(running, "Running sleep 1; echo built");
    assert!(cx.debug_bounds("live-background").is_some());

    let (view, cx) = open(cx);
    replay(&view, recording, cx);
    let ran = view.read_with(cx, |live, _| step(live));
    assert_eq!(ran, "Ran sleep 1; echo built");
    assert!(cx.debug_bounds("live-background").is_none());
}

#[gpui::test]
fn a_closed_row_says_what_the_call_did(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let recording = include_str!("../../../../fixtures/claude-code/tool.jsonl");
    replay(&view, recording, cx);
    assert!(cx.debug_bounds("live-summary").is_none());
    press(cx, "live-steps-2");
    assert!(cx.debug_bounds("live-summary").is_some());
}

#[gpui::test]
fn an_open_row_cuts_a_long_input_into_pieces_that_keep_its_lines(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    let command: String = (0..200).map(|i| format!("echo {i}\n")).collect();
    session.apply(Event::Sent(Command::Prompt("Count".into())));
    session.apply(Event::BlockCompleted {
        block: serde_json::from_str("5").unwrap(),
        content: BlockContent::ToolCall {
            call: ToolCallId::new("call"),
            name: "Bash".into(),
            input: serde_json::json!({ "command": command, "timeout": 5 }),
        },
        aborted: false,
    });
    sync(&view, &session, cx);
    view.update(cx, |live, cx| live.toggle(3, cx));
    view.read_with(cx, |live, _| {
        let details = live.sections[3].details.as_ref().unwrap();
        assert_eq!(details.summary.as_str(), "echo 0 …");
        let names: Vec<_> = details.input.iter().map(|p| p.name.as_deref()).collect();
        assert_eq!(names, [Some("timeout"), Some("command"), None, None, None]);
        let text: Vec<_> = details.input[1..]
            .iter()
            .map(|p| p.text.to_string())
            .collect();
        assert_eq!(text.join("\n"), command.trim_end());
        assert_eq!(live.list.item_count(), 2 + 1 + 5);
    });
}

/// A thread in a real window root, which owns the text selection.
fn selectable<'a>(
    reply: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Live>, &'a mut VisualTestContext) {
    cx.update(crate::initialize);
    let mut live = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Live::new(empty_graph(cx), cx));
        live = Some(view.clone());
        gpui_component::Root::new(view, window, cx)
    });
    let view = live.unwrap();
    cx.simulate_resize(size(px(820.), px(620.)));
    let mut session = Session::new();
    session.import_exchange("Go".into(), reply.into());
    sync(&view, &session, cx);
    (view, cx)
}

fn copy(cx: &mut VisualTestContext) -> String {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
    cx.simulate_keystrokes("secondary-c");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    copied.unwrap_or_default()
}

#[gpui::test]
fn the_message_menu_copies_the_whole_reply_as_markdown(cx: &mut TestAppContext) {
    let reply = "**First**\n\nSecond 🍊";
    let (view, cx) = selectable(reply, cx);
    let row = view.read_with(cx, |live, _| live.list.bounds_for_item(2).unwrap());
    let at = row.bottom_left() + point(px(50.), px(-12.));
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(reply)
    );
}

#[gpui::test]
fn a_sent_prompt_can_be_selected_and_copied(cx: &mut TestAppContext) {
    let (_view, cx) = selectable("Answer", cx);
    let bubble = cx.debug_bounds("live-prompt").unwrap();
    let from = point(bubble.left() + px(19.), bubble.center().y);
    let to = point(bubble.right() - px(17.), bubble.center().y);
    cx.simulate_mouse_move(from, None, Modifiers::default());
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    assert_eq!(copy(cx), "Go");
}

#[gpui::test]
fn text_can_be_selected_across_rows(cx: &mut TestAppContext) {
    let (view, cx) = selectable("First words.\n\nMiddle.\n\nLast words.", cx);
    let row =
        |index: usize| view.read_with(cx, |live, _| live.list.bounds_for_item(index).unwrap());
    let from = row(2).bottom_left() + point(px(39.), px(-12.));
    let to = row(4).bottom_right() + point(px(-60.), px(-12.));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    assert_eq!(copy(cx), "First words.\n\nMiddle.\n\nLast words.");
}

#[gpui::test]
fn a_selection_keeps_rows_that_scroll_away(cx: &mut TestAppContext) {
    let reply: String = (0..60).map(|i| format!("Row {i} ends.\n\n")).collect();
    let (view, cx) = selectable(&reply, cx);
    let list = view.read_with(cx, |live, _| live.list.clone());
    list.scroll_to(gpui::ListOffset::default());
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();

    let from = point(px(39.), px(200.));
    let to = point(px(600.), px(480.));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    let first = view.read_with(cx, |live, _| live.selection.unwrap().first);
    for _ in 0..12 {
        scroll(cx, -60.);
    }
    let to = to + point(px(1.), px(0.));
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    assert!(list.logical_scroll_top().item_ix > first + 2);
    // The prompt and the author come before the reply.
    let copied = copy(cx);
    let expected = (first - 2..60).map(|i| format!("Row {i} ends."));
    let rows: Vec<_> = expected.take(copied.lines().count().div_ceil(2)).collect();
    assert!(rows.len() > 20, "{copied:?}");
    assert_eq!(copied, rows.join("\n\n"));

    // It is still there after scrolling somewhere else, and gone with the next click.
    for _ in 0..40 {
        scroll(cx, -80.);
    }
    assert!(list.logical_scroll_top().item_ix > first + rows.len() + 1);
    assert_eq!(copy(cx), copied);
    cx.simulate_click(from, Modifiers::default());
    scroll(cx, 0.);
    assert_eq!(copy(cx), "");
    assert!(view.read_with(cx, |live, _| live.selection.is_none()));
}

#[gpui::test]
fn a_release_outside_the_window_ends_the_drag(cx: &mut TestAppContext) {
    let (view, _, cx) = long(cx);
    let map = cx.debug_bounds("map").unwrap();
    let at = |y: f32| point(map.right() - px(12.), map.top() + px(y));
    cx.simulate_mouse_down(at(100.), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let place = |cx: &VisualTestContext| {
        view.read_with(cx, |live, _| live.list.logical_scroll_top().item_ix)
    };
    let held = place(cx);
    // No button is down any more, and nobody said so.
    cx.simulate_mouse_move(at(300.), None, Modifiers::default());
    cx.simulate_mouse_move(at(500.), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(place(cx), held);
}

/// A turn whose steps come one at a time.
struct Working<'a> {
    view: Entity<Live>,
    cx: &'a mut VisualTestContext,
    session: Session,
    next: u64,
}

impl<'a> Working<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let (view, cx) = open(cx);
        let mut session = Session::new();
        session.apply(Event::Sent(Command::Prompt("Go".into())));
        Self {
            view,
            cx,
            session,
            next: 1,
        }
    }

    fn block(&mut self, content: BlockContent) {
        let block = serde_json::from_value(self.next.into()).unwrap();
        self.next += 1;
        self.session.apply(Event::BlockCompleted {
            block,
            content,
            aborted: false,
        });
        self.sync();
    }

    fn call(&mut self, name: &str, input: serde_json::Value) -> ToolCallId {
        let call = ToolCallId::new(format!("call-{}", self.next));
        self.block(BlockContent::ToolCall {
            call: call.clone(),
            name: name.into(),
            input,
        });
        call
    }

    fn result(&mut self, call: ToolCallId, is_error: bool) {
        self.session.apply(Event::ToolFinished {
            call,
            output: "out".into(),
            is_error,
        });
        self.sync();
    }

    fn done(&mut self, name: &str, input: serde_json::Value) {
        let call = self.call(name, input);
        self.result(call, false);
    }

    fn finish(&mut self, outcome: Outcome) {
        self.session.apply(Event::TurnFinished { outcome });
        self.sync();
    }

    fn sync(&mut self) {
        sync(&self.view, &self.session, self.cx);
    }

    /// Each row of steps on screen, as VoiceOver would read it.
    fn lines(&self) -> Vec<String> {
        self.view.read_with(self.cx, |live, _| {
            let shown = live.sections.iter().filter(|section| section.len() > 0);
            shown.filter_map(Section::spoken).collect()
        })
    }

    fn rows(&self) -> usize {
        self.view
            .read_with(self.cx, |live, _| live.list.item_count())
    }
}

#[gpui::test]
fn steps_share_one_line_that_names_the_one_at_hand_and_then_counts_them(cx: &mut TestAppContext) {
    let mut turn = Working::new(cx);
    turn.done("Bash", json!({ "command": "ls" }));
    // One step needs no line above it.
    assert_eq!(turn.lines(), ["Ran ls"]);
    let rows = turn.rows();
    turn.done("Read", json!({ "file_path": "/project/a.rs" }));
    turn.done("Read", json!({ "file_path": "/project/a.rs" }));
    let call = turn.call("Bash", json!({ "command": "cargo test" }));
    assert_eq!(turn.lines(), ["Running cargo test"]);
    assert!(turn.cx.debug_bounds("live-count").is_some());
    turn.result(call, false);
    assert_eq!(turn.lines(), ["Ran cargo test"]);
    assert_eq!(turn.rows(), rows);

    turn.block(BlockContent::Text("Both pass.".into()));
    assert_eq!(turn.lines(), ["Ran 2 commands, read 1 file"]);
    assert!(turn.cx.debug_bounds("live-count").is_none());
    // Steps after the text are a run of their own.
    turn.block(BlockContent::Thinking("Now the edit".into()));
    turn.done(
        "Edit",
        json!({ "file_path": "/project/b.rs", "old_string": "a", "new_string": "b" }),
    );
    turn.finish(Outcome::Completed);
    assert_eq!(
        turn.lines(),
        ["Ran 2 commands, read 1 file", "Edited 1 file"]
    );

    press(turn.cx, "live-steps-2");
    let open = [
        "Ran 2 commands, read 1 file",
        "Ran ls",
        "Read a.rs",
        "Read a.rs",
        "Ran cargo test",
    ];
    assert_eq!(turn.lines()[..5], open);
    press(turn.cx, "live-steps-2");
    assert_eq!(
        turn.lines(),
        ["Ran 2 commands, read 1 file", "Edited 1 file"]
    );
}

#[gpui::test]
fn a_step_the_user_opened_stays_open_when_more_follow(cx: &mut TestAppContext) {
    let mut turn = Working::new(cx);
    turn.done("Bash", json!({ "command": "ls" }));
    press(turn.cx, "live-disclosure-3");
    assert!(turn.cx.debug_bounds("live-detail").is_some());
    turn.done("Bash", json!({ "command": "pwd" }));
    assert!(turn.cx.debug_bounds("live-detail").is_some());
    assert_eq!(turn.lines(), ["Ran pwd", "Ran ls", "Ran pwd"]);
}

#[gpui::test]
fn a_closed_line_says_what_failed_and_that_a_stopped_step_is_over(cx: &mut TestAppContext) {
    let mut turn = Working::new(cx);
    let call = turn.call("Bash", json!({ "command": "false" }));
    turn.result(call, true);
    turn.call("Bash", json!({ "command": "sleep 100" }));
    assert_eq!(turn.lines(), ["Running sleep 100"]);
    assert!(turn.cx.debug_bounds("live-failed").is_some());
    turn.finish(Outcome::Interrupted);
    assert_eq!(turn.lines(), ["Ran 2 commands"]);
    assert!(turn.cx.debug_bounds("live-failed").is_some());
    press(turn.cx, "live-steps-2");
    assert_eq!(turn.lines()[1..], ["Ran false", "Ran sleep 100"]);
}

/// Someone who said no needs to read that nothing changed.
#[gpui::test]
fn an_edit_that_was_not_made_is_never_called_one(cx: &mut TestAppContext) {
    let mut turn = Working::new(cx);
    let edit = |file: &str| json!({ "file_path": file, "old_string": "a", "new_string": "b" });
    let ask = |turn: &mut Working, call: &ToolCallId| {
        let request = RequestId::new(call.as_str());
        turn.session.apply(Event::RequestOpened {
            request: request.clone(),
            call: call.clone(),
            ask: Ask::Permission {
                tool: "Edit".into(),
                input: json!({}),
                description: None,
                grants: Vec::new(),
                why: Default::default(),
            },
        });
        request
    };
    turn.done("Read", json!({ "file_path": "/project/a.rs" }));
    let declined = turn.call("Edit", edit("/project/a.rs"));
    let request = ask(&mut turn, &declined);
    turn.session.apply(Event::Sent(Command::Answer {
        request,
        decision: Decision::Deny {
            message: "No".into(),
        },
    }));
    turn.result(declined, true);
    let failed = turn.call("Edit", edit("/project/b.rs"));
    turn.result(failed, true);
    let stopped = turn.call("Edit", edit("/project/c.rs"));
    ask(&mut turn, &stopped);
    // The process ends with it, and the call never gets a result.
    turn.session.apply(Event::ProcessExited { code: None });
    turn.sync();
    assert_eq!(turn.lines(), ["Read 1 file"]);
    press(turn.cx, "live-steps-2");
    assert_eq!(
        turn.lines()[1..],
        [
            "Read a.rs",
            "Didn’t edit a.rs",
            "Tried to edit b.rs",
            "Didn’t edit c.rs"
        ]
    );
}

/// With three commands waiting, the line above the card said "Ran" or "Running",
/// and named another command than the card.
#[gpui::test]
fn a_command_that_waits_is_never_said_to_run(cx: &mut TestAppContext) {
    let mut turn = Working::new(cx);
    let commands = ["git status", "git push --force", "rm -rf src"];
    let calls: Vec<_> = commands
        .iter()
        .map(|command| turn.call("Bash", json!({ "command": command })))
        .collect();
    for (command, call) in commands.iter().zip(&calls) {
        turn.session.apply(Event::RequestOpened {
            request: RequestId::new(*command),
            call: call.clone(),
            ask: Ask::Permission {
                tool: "Bash".into(),
                input: json!({ "command": command }),
                description: None,
                grants: Vec::new(),
                why: Default::default(),
            },
        });
    }
    turn.sync();
    assert_eq!(turn.lines()[0], "Wants to run git status");
    let answer = |turn: &mut Working, command: &str, decision: Decision| {
        let request = RequestId::new(command);
        turn.session
            .apply(Event::Sent(Command::Answer { request, decision }));
        turn.sync();
    };
    let input = json!({ "command": "git status" });
    answer(&mut turn, "git status", Decision::Allow { input });
    assert_eq!(turn.lines()[0], "Wants to run git push --force");
    press(turn.cx, "live-steps-2");
    assert_eq!(
        turn.lines()[1..],
        [
            "Running git status",
            "Wants to run git push --force",
            "Wants to run rm -rf src"
        ]
    );
    // Quitting with the last one open leaves it as it is: it never ran.
    let message = "No".into();
    answer(&mut turn, "git push --force", Decision::Deny { message });
    turn.session.apply(Event::ProcessExited { code: None });
    turn.sync();
    assert_eq!(
        turn.lines()[2..],
        ["Didn’t run git push --force", "Didn’t run rm -rf src"]
    );
}

#[gpui::test]
fn answer_files_stay_visible_without_a_tool_call(cx: &mut TestAppContext) {
    use globe_core::session::{
        AttachedAnswer,
        attachments::{AnswerFile, Media},
    };
    let mut turn = Working::new(cx);
    let file = AnswerFile::new(1, "reference.txt".into(), Media::File, vec![1]).unwrap();
    turn.session.apply(Event::QuestionAnswered(AttachedAnswer {
        request: RequestId::new("request"),
        opened_at: 3,
        answers: vec!["First".into(), String::new()],
        files: vec![file.info],
    }));
    turn.finish(Outcome::Completed);
    assert!(turn.cx.debug_bounds("live-answer-files").is_some());
}

#[gpui::test]
fn an_answered_question_stays_readable(cx: &mut TestAppContext) {
    let mut turn = Working::new(cx);
    turn.done("Read", json!({ "file_path": "/project/a.rs" }));
    let input = json!({ "questions": [
        { "question": "When to close?", "options": [{"label": "16:00"}, {"label": "18:00"}] },
        { "question": "Bags?", "options": [{"label": "Paper"}] },
    ]});
    let call = turn.call("AskUserQuestion", input.clone());
    let request = RequestId::new("1");
    turn.session.apply(Event::RequestOpened {
        request: request.clone(),
        call: call.clone(),
        ask: Ask::Question {
            questions: Vec::new(),
            input: input.clone(),
        },
    });
    turn.sync();
    // The card shows the rest while it is open.
    assert_eq!(turn.lines(), ["Read a.rs", "Asks you When to close? Bags?"]);
    assert!(turn.cx.debug_bounds("readable-question").is_none());

    let chosen = [("When to close?", "16:00"), ("Bags?", "Paper")];
    let decision = claude::answer_questions(&input, &chosen);
    turn.session
        .apply(Event::Sent(Command::Answer { request, decision }));
    turn.result(call, false);
    turn.done("Read", json!({ "file_path": "/project/b.rs" }));
    turn.finish(Outcome::Completed);
    // Its own line, open, between the steps before and after it.
    assert_eq!(
        turn.lines(),
        ["Read a.rs", "You answered 16:00 · Paper", "Read b.rs"]
    );
    for part in ["readable-question", "readable-answer"] {
        assert!(turn.cx.debug_bounds(part).is_some(), "{part}");
    }
}

#[gpui::test]
fn steps_that_did_nothing_name_the_last_one(cx: &mut TestAppContext) {
    let mut turn = Working::new(cx);
    turn.block(BlockContent::Thinking("Hm".into()));
    let call = turn.call("Write", json!({ "file_path": "/project/a.rs" }));
    turn.result(call, true);
    turn.finish(Outcome::Completed);
    assert_eq!(turn.lines(), ["Tried to edit a.rs"]);
}

#[gpui::test]
fn the_small_globe_turns_only_while_the_agent_thinks(cx: &mut TestAppContext) {
    let mut turn = Working::new(cx);
    let thinks = |turn: &Working| {
        turn.view.read_with(turn.cx, |live, _| {
            let shown = live.sections.iter().filter(|section| section.len() > 0);
            shown.filter(|section| section.thinks()).count()
        })
    };
    turn.block(BlockContent::Thinking("Where is it?".into()));
    assert_eq!((turn.lines(), thinks(&turn)), (vec!["Thinking".into()], 1));
    turn.done("Bash", json!({ "command": "ls" }));
    assert_eq!(thinks(&turn), 0);
    turn.block(BlockContent::Thinking("There".into()));
    assert_eq!((turn.lines(), thinks(&turn)), (vec!["Thinking".into()], 1));
    turn.finish(Outcome::Completed);
    assert_eq!(
        (turn.lines(), thinks(&turn)),
        (vec!["Ran 1 command".into()], 0)
    );
}

/// Clicks what stands at the start of the reply, and says which file it asked for.
fn click_start(
    view: &Entity<Live>,
    button: MouseButton,
    cx: &mut VisualTestContext,
) -> Option<OpenFile> {
    let asked = Rc::new(RefCell::new(None));
    let heard = asked.clone();
    let _listen = cx.update(|_, cx| {
        cx.subscribe(view, move |_, file: &OpenFile, _| {
            *heard.borrow_mut() = Some(file.clone())
        })
    });
    let row = view.read_with(cx, |live, _| live.list.bounds_for_item(2).unwrap());
    let at = row.bottom_left() + point(px(50.), px(-12.));
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_mouse_down(at, button, Modifiers::default());
    cx.simulate_mouse_up(at, button, Modifiers::default());
    cx.run_until_parked();
    asked.take()
}

#[gpui::test]
fn a_turn_requested_before_loading_survives_activity_filtering(cx: &mut TestAppContext) {
    use crate::chat::activity::{Preferences, ToolCalls};

    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        cx.set_global(Preferences {
            calls: ToolCalls::Zen,
            ..Default::default()
        });
    });
    view.update(cx, |live, cx| live.show_turn(4, cx));
    cx.run_until_parked();
    let mut session = Session::new();
    for number in 1..=40 {
        session.import_exchange(format!("Question {number}"), "Answer".into());
    }
    sync(&view, &session, cx);
    let viewport = cx.debug_bounds("live-transcript").unwrap();
    assert!(viewport.contains(&cx.debug_bounds("live-turn-4").unwrap().center()));
}

#[gpui::test]
fn a_click_on_a_native_search_result_requests_review_instead_of_launching_a_url(
    cx: &mut TestAppContext,
) {
    use crate::shell::prompt_links::LocalThread;
    let address = "globe://threads/8f552606-9577-5212-90ff-055276523aa3/7662d24e-6685-4f21-bfeb-4eba392af765?turn=3";
    let (view, cx) = selectable(&format!("[Open turn 3]({address})"), cx);
    let clicked = Rc::new(RefCell::new(None));
    let received = clicked.clone();
    let _listen = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, link: &LocalThread, _| {
            *received.borrow_mut() = Some(link.clone())
        })
    });
    assert_eq!(click_start(&view, MouseButton::Left, cx), None);
    assert_eq!(cx.opened_url(), None);
    assert_eq!(clicked.take().unwrap().turn, Some(3));
}

#[gpui::test]
fn a_click_on_a_link_opens_the_web_or_a_file(cx: &mut TestAppContext) {
    let (view, cx) = selectable("[docs](https://x.dev/a) for you", cx);
    assert_eq!(click_start(&view, MouseButton::Right, cx), None);
    assert_eq!(cx.opened_url(), None);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(click_start(&view, MouseButton::Left, cx), None);
    assert_eq!(cx.opened_url().as_deref(), Some("https://x.dev/a"));
}

#[gpui::test]
fn a_click_on_a_path_asks_for_the_file(cx: &mut TestAppContext) {
    for reply in [
        "`src/a.ts:12` has it",
        "[here](/project/src/a.ts#L12) it is",
    ] {
        let (view, cx) = selectable(reply, cx);
        let file = click_start(&view, MouseButton::Left, cx).expect(reply);
        assert_eq!(
            (file.path.to_str(), file.line),
            (Some("src/a.ts"), Some(12))
        );
        assert_eq!(cx.opened_url(), None);
    }
}

#[gpui::test]
fn a_link_that_shows_another_address_asks_first(cx: &mut TestAppContext) {
    let (view, cx) = selectable("[https://x.dev](https://y.dev/b) is safe", cx);
    click_start(&view, MouseButton::Left, cx);
    assert_eq!(cx.opened_url(), None);
    press(cx, "link-cancel");
    assert!(cx.debug_bounds("link-asked").is_none());
    assert_eq!(cx.opened_url(), None);
    click_start(&view, MouseButton::Left, cx);
    assert!(cx.debug_bounds("link-address").is_some());
    press(cx, "link-open");
    assert_eq!(cx.opened_url().as_deref(), Some("https://y.dev/b"));
}

#[gpui::test]
fn a_link_that_moves_under_the_pointer_does_not_open(cx: &mut TestAppContext) {
    let reply = "[docs](https://x.dev/a) for you\n\n".repeat(60);
    let (view, cx) = selectable(&reply, cx);
    let row = view.read_with(cx, |live, _| {
        let last = live.list.item_count() - 4;
        live.list.bounds_for_item(last).unwrap()
    });
    let at = row.bottom_left() + point(px(50.), px(-12.));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    let step = row.size.height;
    view.update(cx, |live, cx| {
        live.list.scroll_by(-step);
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    assert_eq!(cx.opened_url(), None);
    // The next click there is meant for it.
    cx.simulate_click(at, Modifiers::default());
    assert_eq!(cx.opened_url().as_deref(), Some("https://x.dev/a"));
}

#[gpui::test]
fn tags_and_hidden_characters_can_be_read_and_copied(cx: &mut TestAppContext) {
    let (view, cx) = selectable("Take a Vec<String> or\u{202e} <Form /> of `Box<T>`.", cx);
    let shown = "Take a Vec<String> or\\u{202e} <Form /> of Box<T>.";
    let drawn = view.read_with(cx, |live, cx| live.drawn_tail(cx));
    assert_eq!(drawn.as_deref().map(str::trim_end), Some(shown));
    let row = view.read_with(cx, |live, _| live.list.bounds_for_item(2).unwrap());
    let from = row.bottom_left() + point(px(39.), px(-12.));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(row.bottom_right(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_up(row.bottom_right(), MouseButton::Left, Modifiers::default());
    assert_eq!(copy(cx), shown);
}

#[gpui::test]
fn a_hidden_reply_keeps_all_its_text_but_only_the_tail_to_animate(cx: &mut TestAppContext) {
    let (_, cx) = open(cx);
    // Only the other transcript is in the window. This one still receives deltas.
    let hidden = cx.update(|_, cx| {
        let graph = empty_graph(cx);
        cx.new(|cx| Live::new(graph, cx))
    });
    let mut session = Session::new();
    let block = serde_json::from_str("5").unwrap();
    session.apply(Event::Sent(Command::Prompt("Go".into())));
    session.apply(Event::BlockStarted {
        block,
        kind: BlockKind::Text,
    });
    session.apply(Event::BlockDelta {
        block,
        text: "First. ".into(),
    });
    sync(&hidden, &session, cx);
    let drawn = count(Part::MessageRow, || {
        for _ in 0..10 {
            session.apply(Event::BlockDelta {
                block,
                text: "word ".repeat(100),
            });
            assert!(hidden.update(cx, |live, cx| live.stream(&session, block, cx)));
            cx.run_until_parked();
        }
    });
    assert_eq!(drawn, 0);
    hidden.read_with(cx, |live, _| {
        assert_eq!(live.reveal.unfinished(), 120);
        let body = &live.sections.last().unwrap().body;
        assert_eq!(
            body.source_text(),
            format!("First. {}", "word ".repeat(1000))
        );
    });
}

#[gpui::test]
fn text_for_a_closed_step_draws_nothing_and_is_there_later(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    let block: BlockId = serde_json::from_str("5").unwrap();
    session.apply(Event::Sent(Command::Prompt("Why?".into())));
    let kind = BlockKind::Thinking;
    session.apply(Event::BlockStarted { block, kind });
    session.apply(Event::BlockDelta {
        block,
        text: "First. ".into(),
    });
    sync(&view, &session, cx);
    let drawn = count(Part::MessageRow, || {
        for _ in 0..20 {
            session.apply(Event::BlockDelta {
                block,
                text: "More. ".into(),
            });
            assert!(view.update(cx, |live, cx| live.stream(&session, block, cx)));
            cx.run_until_parked();
        }
    });
    assert_eq!(drawn, 0);
    press(cx, "live-disclosure-3");
    view.read_with(cx, |live, _| {
        let text = live.sections[3].body.part(0);
        assert_eq!(text.as_str(), format!("First. {}", "More. ".repeat(20)));
    });
    // Open, it shows what comes.
    session.apply(Event::BlockDelta {
        block,
        text: "End.".into(),
    });
    assert!(!view.update(cx, |live, cx| live.stream(&session, block, cx)));
}

#[gpui::test]
fn the_button_for_the_end_hides_when_all_of_it_shows(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    session.apply(Event::Sent(Command::Prompt("Go".into())));
    for id in 1..=2 {
        session.apply(Event::BlockCompleted {
            block: serde_json::from_value(id.into()).unwrap(),
            content: BlockContent::ToolCall {
                call: ToolCallId::new(id.to_string()),
                name: "Bash".into(),
                input: json!({ "command": "ls" }),
            },
            aborted: false,
        });
    }
    sync(&view, &session, cx);
    press(cx, "live-steps-2");
    assert!(cx.debug_bounds("live-disclosure-3").is_some());
    assert!(cx.debug_bounds("latest").is_none());
}

#[gpui::test]
fn the_next_paragraph_never_shows_in_the_row_of_the_last_one(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut session = Session::new();
    let block: BlockId = serde_json::from_str("5").unwrap();
    session.apply(Event::Sent(Command::Prompt("Go".into())));
    let kind = BlockKind::Text;
    session.apply(Event::BlockStarted { block, kind });
    let text = "First.".into();
    session.apply(Event::BlockDelta { block, text });
    sync(&view, &session, cx);
    let row = view.read_with(cx, |live, _| live.tail.as_ref().unwrap().upgrade().unwrap());
    // Both pieces come before the next frame.
    view.update(cx, |live, cx| {
        for text in ["\n\nSecond", " one."] {
            let text = text.into();
            session.apply(Event::BlockDelta { block, text });
            assert!(live.stream(&session, block, cx));
            let drawn = row.read(cx).rendered_text();
            assert_eq!(drawn.source().trim_end(), "First.");
        }
    });
    cx.run_until_parked();
    let tail = view.read_with(cx, |live, cx| live.drawn_tail(cx));
    assert_eq!(tail.as_deref().map(str::trim_end), Some("Second one."));
}
