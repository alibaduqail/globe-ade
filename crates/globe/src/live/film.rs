//! Pictures of a streaming reply, drawn off screen with the real fonts and renderer. Run it with
//! `scripts/film.sh`.
use crate::{
    chat::Chat,
    graph::Graph,
    history::Record,
    models::Model,
    theme::{Grain, Theme},
};
use globe_core::session::{
    BlockContent, BlockId, BlockKind, Command, Event, Outcome, SessionId, ToolCallId,
};
use gpui::{
    AppContext as _, Context, Entity, HeadlessAppContext, IntoElement, ParentElement as _, Render,
    Styled as _, Window, div, px, rgb, size,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

const PROMPT: &str = "Why does the sidebar jump when I drop a thread into a group?";
const REPLY: &str = "Found it. The sidebar measures the group **before** the new row exists, so \
the list jumps by one row when the drop lands. It only shows up when the group is already open. \
I moved the measurement below the insert in `groups.rs`:\n\n- The group opens *once*, at its \
final height.\n- Closed groups are left alone.\n\n```rust\nself.rows.insert(index, thread);\nlet \
height = self.measure(cx);\nself.animate_to(height, cx);\n```\n\nThe group now opens smoothly and \
nothing else moves. Want me to do the same for pinned threads?";
const AFTER: &str = "All 214 tests pass. The list keeps its place now, also when the group is \
taller than the sidebar.";

/// The sizes of the recorded chunks of text, and when each came, in milliseconds.
fn chunks() -> Vec<(u64, usize)> {
    let recording = include_str!("../../../../fixtures/claude-code/text.jsonl");
    let lines = recording.lines().filter_map(|line| {
        let record: serde_json::Value = serde_json::from_str(line).unwrap();
        let text = record["msg"]["event"]["delta"]["text"].as_str()?;
        Some((record["t"].as_u64().unwrap(), text.chars().count()))
    });
    let chunks: Vec<_> = lines.collect();
    let first = chunks[0].0;
    chunks.into_iter().map(|(t, n)| (t - first, n)).collect()
}

#[derive(Default)]
struct Script {
    events: Vec<(u64, Event)>,
    now: u64,
    blocks: u64,
}

impl Script {
    fn push(&mut self, event: Event) {
        self.events.push((self.now, event));
    }

    fn block(&mut self) -> BlockId {
        self.blocks += 1;
        serde_json::from_value(self.blocks.into()).unwrap()
    }

    fn tool(&mut self, name: &str, input: serde_json::Value) {
        let call = ToolCallId::new(format!("call-{}", self.blocks));
        let block = self.block();
        let started = BlockKind::ToolCall {
            call: call.clone(),
            name: name.into(),
        };
        self.push(Event::BlockStarted {
            block,
            kind: started,
        });
        self.now += 60;
        self.push(Event::BlockCompleted {
            block,
            content: BlockContent::ToolCall {
                call: call.clone(),
                name: name.into(),
                input,
            },
            aborted: false,
        });
        self.now += 60;
        self.push(Event::ToolFinished {
            call,
            output: "ok".into(),
            is_error: false,
        });
    }

    /// Streams `text` as the recording did, at a third of its speed.
    fn text(&mut self, text: &str) {
        let block = self.block();
        self.push(Event::BlockStarted {
            block,
            kind: BlockKind::Text,
        });
        let (start, recorded) = (self.now, chunks());
        let mut left = text.chars();
        let round = recorded.last().unwrap().0 + 21;
        for i in 0.. {
            let (at, size) = recorded[i % recorded.len()];
            let piece: String = left.by_ref().take(size).collect();
            if piece.is_empty() {
                break;
            }
            self.now = start + 3 * (at + round * (i / recorded.len()) as u64);
            self.push(Event::BlockDelta { block, text: piece });
        }
        self.push(Event::BlockCompleted {
            block,
            content: BlockContent::Text(text.into()),
            aborted: false,
        });
    }
}

fn scene(root: &str) -> Script {
    let mut script = Script::default();
    script.push(Event::ProcessStarted);
    script.push(Event::Sent(Command::Prompt(PROMPT.into())));
    script.push(Event::TurnStarted {
        session: SessionId::new("film"),
        model: "claude-opus-5-6".into(),
        cwd: root.into(),
    });
    script.now = 400;
    let read = |file: &str| serde_json::json!({ "file_path": format!("{root}/{file}") });
    script.tool("Read", read("crates/globe/src/shell/sidebar.rs"));
    script.now += 1000;
    script.tool("Read", read("crates/globe/src/groups.rs"));
    script.now += 1000;
    let reply = std::env::var("FILM_TEXT").map(|file| std::fs::read_to_string(file).unwrap());
    script.text(reply.as_deref().unwrap_or(REPLY));
    script.now += 100;
    script.tool("Bash", serde_json::json!({ "command": "cargo test" }));
    script.now += 2000;
    script.text(AFTER);
    script.push(Event::TurnFinished {
        outcome: Outcome::Completed,
    });
    script
}

struct Stage(Entity<Chat>);

impl Render for Stage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let chat = div().size_full().child(self.0.clone());
        div()
            .size_full()
            .bg(rgb(0x1b1b1f))
            .text_color(rgb(0xe8e6f0))
            .child(chat)
    }
}

fn setting<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[test]
#[ignore = "writes pictures"]
fn film() {
    const FRAME: u64 = 16;
    let Ok(out) = std::env::var("FILM_OUT").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&out).unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = root.canonicalize().unwrap();
    let scene = scene(root.to_str().unwrap());
    let end = scene.now + 1500;
    let mut wanted: Vec<u64> = std::env::var("FILM_AT")
        .unwrap_or_default()
        .split(',')
        .filter_map(|ms| ms.trim().parse().ok())
        .collect();
    if wanted.is_empty() {
        wanted = (0..end).step_by(250).collect();
    }
    let theme = Theme {
        grain: Grain::new(setting("FILM_GRAIN", 50)),
        ..Theme::for_space(setting("FILM_THEME", 0))
    };

    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_platform_apple::AppleTextSystem::new()),
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.allow_parking();
    cx.update(crate::initialize);
    cx.update(|cx| cx.set_reduce_motion(setting("FILM_STILL", false)));
    let (width, height) = (setting("FILM_WIDTH", 860.), setting("FILM_HEIGHT", 760.));
    let chat = cx.update(|cx| {
        let home = crate::chat::Home {
            graph: cx.new(|_| Graph::scanned(&root, theme)),
            environment: cx.new(|_| Default::default()),
            computer: None,
        };
        let record = Record::new(root.clone());
        let model = Model::default();
        let engine = globe_engine::engine::Engine::new(None);
        cx.new(|_| Chat::with_default(&engine, record, model, home))
    });
    let window = {
        let chat = chat.clone();
        cx.open_window(size(px(width), px(height)), move |window, cx| {
            let stage = cx.new(|_| Stage(chat));
            cx.new(|cx| gpui_component::Root::new(stage, window, cx))
        })
        .unwrap()
        .into()
    };
    let mut events = scene.events.into_iter().peekable();
    for now in (0..=end).step_by(FRAME as usize) {
        let mut due = Vec::new();
        while let Some((_, event)) = events.next_if(|(at, _)| *at <= now) {
            due.push(event);
        }
        cx.update_window(window, |_, window, cx| {
            if !due.is_empty() {
                chat.update(cx, |chat, cx| chat.feed(due, window, cx));
            }
            window.simulate_next_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        if wanted.iter().any(|at| (now..now + FRAME).contains(at)) {
            let picture = cx.capture_screenshot(window).unwrap();
            picture.save(out.join(format!("{now:05}.png"))).unwrap();
        }
        cx.advance_clock(Duration::from_millis(FRAME));
    }
}
