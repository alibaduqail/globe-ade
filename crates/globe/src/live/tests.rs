use super::{Key, Live};
use globe_core::claude::{self, Decoder};
use globe_core::session::{
    BlockContent, BlockId, BlockKind, Command, Event, Outcome, Session, ToolCallId,
};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};

impl Live {
    /// The Markdown the last row has parsed, if that row is in view.
    pub(crate) fn drawn_tail(&self, cx: &gpui::App) -> Option<String> {
        let tail = self.tail.as_ref()?.upgrade()?;
        assert!(!tail.read(cx).is_parsing());
        Some(tail.read(cx).rendered_text().as_str().to_owned())
    }
}

fn open(cx: &mut TestAppContext) -> (Entity<Live>, &mut VisualTestContext) {
    cx.update(crate::initialize);
    let (live, cx) = cx.add_window_view(|_, cx| Live::new(cx));
    cx.simulate_resize(size(px(820.), px(620.)));
    cx.run_until_parked();
    (live, cx)
}

fn sync(view: &Entity<Live>, session: &Session, cx: &mut VisualTestContext) {
    view.update(cx, |live, cx| live.sync(session, &Default::default(), cx));
    cx.run_until_parked();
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
    let first = cx.debug_bounds("live-disclosure-2").unwrap().center();
    cx.simulate_click(first, Modifiers::default());
    assert!(cx.debug_bounds("live-detail").is_some());
    view.read_with(cx, |live, _| {
        assert_eq!(live.finished_turns, 1);
        let tool = live.sections[2].details.as_ref().unwrap();
        assert!(tool.expanded);
        assert!(tool.output.as_ref().unwrap().len() > 0);
        assert!(!live.sections[3].details.as_ref().unwrap().expanded);
    });
    let first = cx.debug_bounds("live-disclosure-2").unwrap().center();
    cx.simulate_click(first, Modifiers::default());
    assert!(cx.debug_bounds("live-detail").is_none());
    assert!(cx.debug_bounds("live-answer").is_some());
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
        let section = &live.sections[2];
        let details = section.details.as_ref().unwrap();
        let output = details.output.as_ref().map(|o| o.part(0).to_string());
        (details.finished, section.body.len(), output)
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
    view.update(cx, |live, cx| live.toggle(2, cx));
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
