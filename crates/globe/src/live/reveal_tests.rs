use super::{Live, Update, reveal::ROOM};
use crate::{graph::Graph, theme::Theme};
use globe_core::session::{
    Ask, BlockContent, BlockId, BlockKind, Command, Decision, Event, Outcome, RequestId, Session,
    SessionId, ToolCallId,
};
use gpui::{
    AppContext, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size,
};
use std::{cell::Cell, path::Path, rc::Rc, time::Duration};

const FILES: [&str; 4] = ["src/a.rs", "src/b.rs", "src/deep/c.rs", "README.md"];
const FRAME: u64 = 16;

/// A chat on screen, and the turn that it shows.
struct Stage<'a> {
    live: Entity<Live>,
    graph: Entity<Graph>,
    session: Session,
    cx: &'a mut VisualTestContext,
}

fn block(id: u64) -> BlockId {
    serde_json::from_value(id.into()).unwrap()
}

impl<'a> Stage<'a> {
    fn open(cx: &'a mut TestAppContext) -> Self {
        cx.update(crate::initialize);
        let graph = cx.new(|_| {
            let mut graph = Graph::new(Theme::for_space(0));
            graph.show(&FILES);
            graph
        });
        let mut live = None;
        let shown = graph.clone();
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Live::new(shown, cx));
            live = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        cx.simulate_resize(size(px(820.), px(620.)));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        Self {
            live: live.unwrap(),
            graph,
            session: Session::new(),
            cx,
        }
    }

    /// Shows what the session has gained since `ago` milliseconds.
    fn show(&mut self, ago: Option<u64>) {
        let session = &self.session;
        self.live.update(self.cx, |live, cx| {
            let now = cx.background_executor().now();
            let update = Update {
                session,
                sources: &Default::default(),
                next: None,
                folder: Path::new("/project"),
                pictures: None,
                arrived: ago.map(|ago| now - Duration::from_millis(ago)),
            };
            live.sync(update, cx);
        });
        self.cx.run_until_parked();
    }

    fn feed(&mut self, events: impl IntoIterator<Item = Event>) {
        for event in events {
            self.session.apply(event);
        }
        self.show(Some(0));
    }

    fn ask(&mut self) {
        self.feed([
            Event::Sent(Command::Prompt("Why?".into())),
            Event::TurnStarted {
                session: SessionId::new("s"),
                model: "m".into(),
                cwd: "/real/project".into(),
            },
        ]);
    }

    fn write(&mut self, id: u64, text: &str) {
        self.session.apply(Event::BlockStarted {
            block: block(id),
            kind: BlockKind::Text,
        });
        self.stream(id, text);
    }

    fn stream(&mut self, id: u64, text: &str) {
        self.feed([Event::BlockDelta {
            block: block(id),
            text: text.into(),
        }]);
    }

    fn finish(&mut self, id: u64, text: &str) {
        self.feed([Event::BlockCompleted {
            block: block(id),
            content: BlockContent::Text(text.into()),
            aborted: false,
        }]);
    }

    fn read(&mut self, id: u64, path: &str) {
        self.feed([Event::BlockCompleted {
            block: block(id),
            content: BlockContent::ToolCall {
                call: ToolCallId::new(id.to_string()),
                name: "Read".into(),
                input: serde_json::json!({ "file_path": path }),
            },
            aborted: false,
        }]);
    }

    /// The words beside the globe.
    fn status(&self) -> String {
        self.live.read_with(self.cx, |live, cx| live.status(cx))
    }

    /// Draws one frame.
    fn step(&mut self) {
        self.cx
            .executor()
            .advance_clock(Duration::from_millis(FRAME));
        self.cx.update(|window, cx| window.simulate_next_frame(cx));
        self.cx.run_until_parked();
    }

    fn play(&mut self, ms: u64) {
        (0..ms.div_ceil(FRAME)).for_each(|_| self.step());
    }

    fn unfinished(&self) -> usize {
        self.live
            .read_with(self.cx, |live, _| live.reveal.unfinished())
    }

    fn flies(&self) -> bool {
        self.live.read_with(self.cx, |live, _| live.reveal.flies())
    }

    fn lit(&self) -> Vec<String> {
        self.live.read_with(self.cx, |live, _| live.reveal.lit())
    }

    /// The height of the row where the globe waits.
    fn room(&mut self) -> Option<f32> {
        let rows = self
            .live
            .read_with(self.cx, |live, _| live.waiting_row().is_some());
        let bounds = rows.then(|| self.cx.debug_bounds("waiting")).flatten();
        bounds.map(|bounds| f32::from(bounds.size.height))
    }

    /// How often the view asks to be drawn while `ms` pass.
    fn draws(&mut self, ms: u64) -> usize {
        let count = Rc::new(Cell::new(0));
        let seen = count.clone();
        let live = self.live.clone();
        let _watch = self
            .cx
            .update(|_, cx| cx.observe(&live, move |_, _| seen.set(seen.get() + 1)));
        self.play(ms);
        count.get()
    }
}

#[gpui::test]
fn the_globe_waits_from_the_prompt_until_the_text(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    assert_eq!(stage.room(), None);
    stage.feed([Event::Sent(Command::Prompt("Why?".into()))]);
    assert_eq!(stage.room(), Some(ROOM));
    // The author is there from the start, and thinking does not end the wait.
    assert_eq!(
        stage
            .live
            .read_with(stage.cx, |live, _| live.sections.len()),
        3
    );
    stage.feed([
        Event::BlockStarted {
            block: block(1),
            kind: BlockKind::Thinking,
        },
        Event::BlockDelta {
            block: block(1),
            text: "Hmm".into(),
        },
    ]);
    stage.play(100);
    assert_eq!(stage.room(), Some(ROOM));
    // An empty reply has not started.
    stage.write(2, "");
    assert_eq!(stage.room(), Some(ROOM));
    stage.stream(2, "It is ");
    assert_eq!(stage.room(), None);
    stage.finish(2, "It is done.");
    stage.feed([Event::TurnFinished {
        outcome: Outcome::Completed,
    }]);
    stage.play(1000);
    assert_eq!(stage.room(), None);
}

#[gpui::test]
fn later_in_a_turn_the_globe_comes_back_after_a_pause(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    stage.ask();
    stage.write(1, "Looking. ");
    stage.finish(1, "Looking. ");
    stage.play(250);
    assert_eq!(stage.room(), None);
    stage.play(100);
    let first = stage.room().unwrap();
    assert!(first < ROOM / 2., "{first}");
    stage.play(250);
    assert_eq!(stage.room(), Some(ROOM));
    // Text that comes at once leaves no time for a globe.
    stage.write(2, "One ");
    stage.finish(2, "One ");
    stage.play(100);
    stage.write(3, "Two ");
    stage.play(600);
    assert_eq!(stage.room(), None);
}

#[gpui::test]
fn the_globe_leaves_when_the_agent_waits_or_stops(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    stage.ask();
    let request = RequestId::new("r");
    stage.feed([Event::RequestOpened {
        request: request.clone(),
        call: ToolCallId::new("t"),
        ask: Ask::Permission {
            tool: "Bash".into(),
            input: serde_json::json!({}),
            description: None,
            grants: Vec::new(),
            why: Default::default(),
        },
    }]);
    stage.play(200);
    let half = stage.room().unwrap();
    assert!(half > 0. && half < ROOM, "{half}");
    stage.play(400);
    assert_eq!(stage.room(), None);
    stage.feed([Event::Sent(Command::Answer {
        request,
        decision: Decision::Deny {
            message: "No".into(),
        },
    })]);
    stage.play(700);
    assert_eq!(stage.room(), Some(ROOM));
    stage.feed([Event::Sent(Command::Interrupt)]);
    stage.play(600);
    assert_eq!(stage.room(), None);
    stage.feed([Event::TurnFinished {
        outcome: Outcome::Interrupted,
    }]);
    stage.play(600);
    assert_eq!(stage.room(), None);
    assert_eq!(stage.draws(500), 0);
}

#[gpui::test]
fn nothing_jumps_when_the_text_takes_the_place_of_the_globe(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    for long in [false, true] {
        if long {
            for i in 0..30 {
                stage
                    .session
                    .import_exchange(format!("Question {i}"), "Answer.\n\nMore.".into());
            }
            stage.show(None);
        }
        let id = if long { 19_000 } else { 9000 };
        stage.ask();
        stage.play(1000);
        let author = stage
            .live
            .read_with(stage.cx, |live, _| live.waiting_row().unwrap() - 1);
        let place = |stage: &Stage| {
            let list = stage.live.read_with(stage.cx, |live, _| live.list.clone());
            f32::from(list.bounds_for_item(author).unwrap().top())
        };
        let start = place(&stage);
        let mut last = start;
        stage.write(id, "One line of text.\n");
        // A second paragraph starts while the room for the globe still closes.
        for i in 0..60 {
            if i == 12 {
                stage.stream(id, "\nAnother ");
            } else {
                stage.step();
            }
            let now = place(&stage);
            assert!(
                (-0.1..9.).contains(&(now - last)),
                "frame {i}: {last} to {now}"
            );
            last = now;
        }
        stage.finish(id, "One line of text.\n\nAnother ");
        stage.feed([Event::TurnFinished {
            outcome: Outcome::Completed,
        }]);
        stage.play(1000);
        assert_eq!(place(&stage), last);
        // A long chat keeps its end in view, and the text takes less room than the globe.
        assert_eq!(last - start, if long { ROOM - 68. } else { 0. });
    }
}

#[gpui::test]
fn text_sharpens_only_if_it_was_seen_to_arrive(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    // A saved chat, and one that streamed while it was out of sight.
    stage
        .session
        .import_exchange("Hi".into(), "Hello there".into());
    stage.show(None);
    assert_eq!(stage.unfinished(), 0);
    stage
        .session
        .apply(Event::Sent(Command::Prompt("Go".into())));
    stage.session.apply(Event::BlockStarted {
        block: block(50),
        kind: BlockKind::Text,
    });
    stage.session.apply(Event::BlockDelta {
        block: block(50),
        text: "Four words were missed. ".into(),
    });
    stage.show(None);
    assert_eq!(stage.unfinished(), 0);
    // Only what comes from now on moves.
    stage.stream(50, "And four more came. ");
    assert_eq!(stage.unfinished(), 4);
    stage.play(1500);
    assert_eq!(stage.unfinished(), 0);
    assert_eq!(stage.draws(300), 0);

    // The first of these came long ago.
    stage.session.apply(Event::BlockDelta {
        block: block(50),
        text: "Late words. ".into(),
    });
    stage.show(Some(2000));
    assert_eq!(stage.unfinished(), 0);
}

#[gpui::test]
fn text_that_streams_while_nothing_is_drawn_is_whole_afterwards(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    stage.ask();
    stage.write(1, "Seen ");
    stage.play(1500);
    // The chat is not on screen, so it takes text but draws no frame.
    for _ in 0..20 {
        stage.session.apply(Event::BlockDelta {
            block: block(1),
            text: "unseen words ".into(),
        });
        let session = &stage.session;
        stage.live.update(stage.cx, |live, cx| {
            let now = cx.background_executor().now();
            let text = match &session.turns()[0].items[0].content {
                globe_core::session::ItemContent::Text(text) => text,
                _ => unreachable!(),
            };
            live.reveal.write(block(1), text, false, Some(now), now);
        });
        stage
            .cx
            .executor()
            .advance_clock(Duration::from_millis(100));
    }
    stage.live.update(stage.cx, |_, cx| cx.notify());
    stage.cx.run_until_parked();
    // Only the words of the last moment still move.
    assert!(stage.unfinished() <= 6, "{}", stage.unfinished());
}

#[gpui::test]
fn a_correction_shows_at_once(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    stage.ask();
    stage.write(1, "The first draft of this ");
    stage.step();
    assert!(stage.unfinished() > 0);
    stage.finish(1, "Something else");
    assert_eq!(stage.unfinished(), 0);

    // The end of a reply that streamed as it is does not cut it short.
    stage.write(2, "The final draft ");
    stage.step();
    stage.finish(2, "The final draft of this");
    assert_eq!(stage.unfinished(), 5);
}

#[gpui::test]
fn reduced_motion_shows_text_at_once_and_holds_the_globe_still(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    stage.cx.update(|_, cx| cx.set_reduce_motion(true));
    stage.ask();
    stage.read(1, "/project/src/a.rs");
    assert_eq!(stage.lit(), ["a.rs"]);
    let camera = |stage: &Stage| {
        stage
            .live
            .read_with(stage.cx, |live, _| live.reveal.camera())
    };
    let before = camera(&stage);
    // Words say that the agent works, and they change once a second.
    assert_eq!(stage.status(), "Working");
    assert_eq!(stage.draws(3000), 3);
    assert_eq!(stage.status(), "Working · 3 s");
    assert_eq!(camera(&stage), before);
    stage.write(2, "All of it is here. ");
    assert_eq!(stage.unfinished(), 0);
    assert!(!stage.flies());
    assert_eq!(stage.room(), None);
    assert_eq!(stage.draws(500), 0);
}

#[gpui::test]
fn only_files_of_the_project_light_up(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    stage.ask();
    let paths = [
        ("/project/src/a.rs", vec!["a.rs"]),
        // The agent can know the folder by another path.
        ("/real/project/src/b.rs", vec!["a.rs", "b.rs"]),
        ("./src/../README.md", vec!["a.rs", "b.rs", "README.md"]),
        ("/etc/README.md", vec!["a.rs", "b.rs", "README.md"]),
        (
            "/project/../src/deep/c.rs",
            vec!["a.rs", "b.rs", "README.md"],
        ),
        ("../README.md", vec!["a.rs", "b.rs", "README.md"]),
        ("src/missing.rs", vec!["a.rs", "b.rs", "README.md"]),
        // Opening a file again makes it the newest.
        ("src/a.rs", vec!["b.rs", "README.md", "a.rs"]),
    ];
    for (i, (path, lit)) in paths.into_iter().enumerate() {
        stage.read(i as u64 + 1, path);
        assert_eq!(stage.lit(), lit, "{path}");
    }
    // A file that the agent wrote lights up once the graph has found it.
    stage.graph.update(stage.cx, |graph, cx| {
        graph.show(&["README.md", "src/a.rs", "src/b.rs", "src/missing.rs"]);
        cx.notify();
    });
    stage.play(100);
    assert_eq!(stage.lit(), ["b.rs", "README.md", "missing.rs", "a.rs"]);
}

#[gpui::test]
fn the_globe_turns_to_the_newest_file_and_then_spins_slowly(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    stage.ask();
    let camera = |stage: &Stage| {
        let camera = stage
            .live
            .read_with(stage.cx, |live, _| live.reveal.camera());
        camera.unwrap()
    };
    let facing = |stage: &Stage, file: usize| {
        let graph = stage.graph.read_with(stage.cx, |graph, _| graph.small());
        let ([yaw, pitch], now) = (graph.facing(file), camera(stage));
        let turn = (now[0] - yaw).rem_euclid(std::f32::consts::TAU);
        turn.min(std::f32::consts::TAU - turn) < 0.01 && (now[1] - pitch).abs() < 0.01
    };
    stage.play(300);
    assert!(camera(&stage)[0] > 0.24, "it spins before any file opens");
    // The second and third file come before the globe has had time for them.
    stage.read(1, "src/a.rs");
    stage.read(2, "src/b.rs");
    stage.play(660);
    assert!(facing(&stage, 0));
    stage.read(3, "src/deep/c.rs");
    stage.play(760);
    assert!(facing(&stage, 2));
    assert_eq!(stage.lit(), ["a.rs", "b.rs", "c.rs"]);
    stage.play(600);
    assert!(facing(&stage, 2));
    stage.play(1500);
    assert!(!facing(&stage, 2));
    // A spin asks for a frame every 30 ms, which a display rounds up to 30 frames per second.
    let draws = stage.draws(1600);
    assert!((40..=54).contains(&draws), "{draws} frames in 1.6 seconds");
}

#[gpui::test]
fn the_globe_hardly_draws_while_the_user_is_in_another_app(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    stage.ask();
    stage.play(1600);
    stage.cx.deactivate_window();
    // The one that waited, and then one a second for the words.
    let draws = stage.draws(3000);
    assert!((3..=4).contains(&draws), "{draws} frames in 3 seconds");
    assert_eq!(stage.status(), "Working · 4 s");
    stage.cx.update(|window, _| window.activate_window());
    stage.play(100);
    assert!(stage.draws(1600) >= 40);
}

#[gpui::test]
fn files_fly_to_the_text_and_everything_comes_to_rest(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    stage.ask();
    stage.read(1, "src/a.rs");
    stage.play(1000);
    stage.write(2, "It is in `a.rs` and ");
    assert!(stage.flies());
    // The words wait for the files, but not for long.
    stage.play(250);
    assert_eq!(stage.unfinished(), 5);
    stage.play(1000);
    assert_eq!(stage.unfinished(), 0);
    stage.finish(2, "It is in `a.rs` and nowhere else.");
    // The next wait starts with nothing lit.
    stage.play(1500);
    assert_eq!(stage.room(), Some(ROOM));
    assert!(!stage.flies() && stage.lit().is_empty());
    stage.feed([Event::TurnFinished {
        outcome: Outcome::Completed,
    }]);
    stage.play(1000);
    assert_eq!(stage.unfinished(), 0);
    assert_eq!(stage.draws(500), 0);
}

#[gpui::test]
fn words_do_not_wait_for_a_globe_that_is_out_of_view(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    for i in 0..30 {
        let exchange = (format!("Question {i}"), "Answer.\n\nMore.".to_owned());
        stage.session.import_exchange(exchange.0, exchange.1);
    }
    stage.show(None);
    stage.ask();
    stage.play(500);
    let list = stage.live.read_with(stage.cx, |live, _| live.list.clone());
    list.scroll_to(Default::default());
    stage.live.update(stage.cx, |_, cx| cx.notify());
    stage.play(100);
    assert_eq!(stage.draws(500), 0, "nobody sees it spin");
    stage.write(900, "Unseen text ");
    assert!(!stage.flies());
}

#[gpui::test]
fn text_can_be_copied_before_it_is_sharp(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx);
    stage.ask();
    stage.play(600);
    stage.write(1, "First words.\n\nLast words. ");
    let row = |stage: &Stage, i: usize| {
        let list = stage.live.read_with(stage.cx, |live, _| live.list.clone());
        list.bounds_for_item(i).unwrap()
    };
    let from = row(&stage, 2).origin + point(px(39.), px(20.));
    let to = row(&stage, 3).top_right() + point(px(-60.), px(24.));
    let none = Modifiers::default();
    stage.cx.simulate_mouse_down(from, MouseButton::Left, none);
    stage.cx.simulate_mouse_move(to, MouseButton::Left, none);
    stage.cx.run_until_parked();
    stage.cx.simulate_mouse_up(to, MouseButton::Left, none);
    assert!(stage.unfinished() > 0);
    stage.cx.simulate_keystrokes("secondary-c");
    let copied = stage.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.unwrap(), "First words.\n\nLast words.");
}
