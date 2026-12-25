//! Repeatable cost measurements. Run them with `scripts/perf.sh`.
//!
//! The UI figures are CPU time on the test's own thread, which plays the UI
//! thread. Unlike wall time, they hold still on a busy machine. Work moved to
//! another thread shows up in the `other` column instead of disappearing.
use super::{Page, Shell};
use crate::{
    chat::Chat,
    graph,
    history::{History, Record},
    spaces::{Project, Settings},
    theme::Theme,
    work::{Part, count},
};
use globe_core::session::{BlockId, BlockKind, Event, Session};
use gpui::{
    AppContext, Entity, ScrollDelta, ScrollEvent, TestAppContext, TestDispatcher,
    VisualTestContext, point, px, size,
};
use rustix::time::{ClockId, clock_gettime};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn clock(id: ClockId) -> f64 {
    let t = clock_gettime(id);
    t.tv_sec as f64 * 1e3 + t.tv_nsec as f64 / 1e6
}

#[derive(Clone, Copy)]
struct Cost {
    ui: f64,
    other: f64,
    wall: f64,
}

fn cost<R>(f: impl FnOnce() -> R) -> (Cost, R) {
    let wall = Instant::now();
    let (all, ui) = (
        clock(ClockId::ProcessCPUTime),
        clock(ClockId::ThreadCPUTime),
    );
    let result = f();
    let ui = clock(ClockId::ThreadCPUTime) - ui;
    let cost = Cost {
        ui,
        other: (clock(ClockId::ProcessCPUTime) - all - ui).max(0.),
        wall: wall.elapsed().as_secs_f64() * 1e3,
    };
    (cost, result)
}

fn report(name: &str, samples: &[Cost]) {
    let rank = |pick: fn(&Cost) -> f64, q: f64| {
        let mut values: Vec<_> = samples.iter().map(pick).collect();
        values.sort_by(f64::total_cmp);
        values[((values.len() - 1) as f64 * q).round() as usize]
    };
    println!(
        "PERF {name:<28} n={:<4} ui_p50={:<9.3} ui_p95={:<9.3} other_p50={:<9.3} wall_p50={:.3}",
        samples.len(),
        rank(|c| c.ui, 0.5),
        rank(|c| c.ui, 0.95),
        rank(|c| c.other, 0.5),
        rank(|c| c.wall, 0.5),
    );
}

const REPLY: &str = "The importer walks **each folder** once, then checks `src/index.rs` for \
references.\n\n- It keeps the *local* copy.\n- It skips `target/`.\n\n```rust\nfn scan(root: &Path) \
-> io::Result<Snapshot> {\n    let files = list(root);\n    Ok(Snapshot { files })\n}\n```\n\nThat \
leaves one question about the order of the results, so the next step reads the test.\n\n";

fn conversation(bytes: usize) -> Session {
    let mut session = Session::new();
    let turns = (bytes / 3000).clamp(1, 600);
    let reply = REPLY.repeat((bytes / turns / REPLY.len()).max(1));
    for i in 0..turns {
        session.import_exchange(format!("Question {i} about the importer"), reply.clone());
    }
    session
}

/// Spaces and threads on disk, as Globe saves them.
struct Store {
    dir: tempfile::TempDir,
    projects: Vec<PathBuf>,
}

impl Store {
    fn new(spaces: usize, threads: usize, scale: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let projects: Vec<_> = (0..spaces)
            .map(|i| {
                let project = root.join(format!("projects/p{i}"));
                fs::create_dir_all(&project).unwrap();
                project
            })
            .collect();
        // Sizes and skew follow a real store: a median near 9 KB, a mean near
        // 24 KB, and one space that holds about a seventh of the threads.
        const KB: [usize; 8] = [2, 4, 7, 9, 12, 20, 45, 90];
        let history = History::new(root.clone());
        for i in 0..threads {
            let project = if i % 7 == 0 { 0 } else { i % spaces };
            let mut record = Record::new(projects[project].clone());
            record.title = format!("Thread {i}");
            record.session = conversation(KB[i % KB.len()] * 1024 * scale);
            history.save(&record).unwrap();
        }
        Settings {
            projects: projects
                .iter()
                .enumerate()
                .map(|(i, root)| Project {
                    root: root.clone(),
                    theme: Theme::for_space(i),
                    profile: Default::default(),
                    last_thread: None,
                    groups: Default::default(),
                    used_ms: 0,
                    instructions: None,
                })
                .collect(),
            ..Default::default()
        }
        .save(&root.join("spaces.json"))
        .unwrap();
        Self { dir, projects }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn settings(&self) -> PathBuf {
        self.root().join("spaces.json")
    }
}

fn write_released(root: &Path, record: &Record) {
    let key = uuid::Uuid::new_v5(
        &uuid::Uuid::NAMESPACE_URL,
        record.project.as_os_str().as_encoded_bytes(),
    );
    let dir = root.join("threads/v1").join(key.to_string());
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(format!("{}.json", record.id)),
        serde_json::to_vec(record).unwrap(),
    )
    .unwrap();
}

/// A test context that shapes real glyphs on macOS instead of using the test font.
fn context() -> TestAppContext {
    let cx = unopened();
    cx.executor().allow_parking();
    cx.update(crate::initialize);
    cx
}

/// A test context that shapes real glyphs on macOS instead of using the test font.
fn unopened() -> TestAppContext {
    let dispatcher = TestDispatcher::new(0);
    #[cfg(target_os = "macos")]
    let cx = {
        let text = std::sync::Arc::new(gpui_platform_apple::AppleTextSystem::new());
        TestAppContext::build_with_text_system(dispatcher, None, text)
    };
    #[cfg(not(target_os = "macos"))]
    let cx = TestAppContext::build(dispatcher, None);
    cx
}

fn launch<'a>(
    store: &Store,
    cx: &'a mut TestAppContext,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let file = store.settings();
    let (root, cx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::open(Some(file), window, cx));
        gpui_component::Root::new(shell, window, cx)
    });
    let shell = root.read_with(cx, |root, _| {
        root.view().clone().downcast::<Shell>().unwrap()
    });
    // Globe draws less behind another app.
    cx.update(|window, _| window.activate_window());
    (shell, cx)
}

fn wait(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done(cx) {
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_micros(500));
        cx.run_until_parked();
    }
}

fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
}

fn listed(shell: &Entity<Shell>, cx: &mut VisualTestContext, space: usize) -> usize {
    shell.read_with(cx, |s, cx| {
        s.spaces[space]
            .threads
            .iter()
            .filter(|t| t.read(cx).with_summary(|s| s.title != "New thread"))
            .count()
    })
}

fn quit(cx: TestAppContext) {
    cx.quit();
}

fn startup(name: &str, spaces: usize, threads: usize, scale: usize, samples: usize) {
    let store = Store::new(spaces, threads, scale);
    let (mut active, mut all) = (Vec::new(), Vec::new());
    for _ in 0..samples {
        let mut cx = context();
        let (first, (shell, view)) = cost(|| {
            let (shell, view) = launch(&store, &mut cx);
            view.simulate_resize(size(px(1320.), px(840.)));
            let count = threads.div_ceil(7);
            wait(view, |cx| listed(&shell, cx, 0) >= count);
            frame(view);
            (shell, view)
        });
        let (second, _) = cost(|| {
            wait(view, |cx| {
                (0..spaces).map(|i| listed(&shell, cx, i)).sum::<usize>() == threads
            });
            frame(view);
        });
        active.push(first);
        all.push(Cost {
            ui: first.ui + second.ui,
            other: first.other + second.other,
            wall: first.wall + second.wall,
        });
        quit(cx);
    }
    report(&format!("startup_{name}_active"), &active);
    report(&format!("startup_{name}_all"), &all);
}

#[test]
#[ignore = "measurement"]
fn startup_today() {
    startup("today", 28, 357, 1, 7);
}

#[test]
#[ignore = "measurement"]
fn startup_heavy() {
    startup("heavy", 50, 1500, 4, 3);
}

fn block(id: u64) -> BlockId {
    serde_json::from_str(&id.to_string()).unwrap()
}

/// One frame of a reply that streams at 1,000 chunks per second.
fn stream(name: &str, bytes: usize) {
    let store = Store::new(28, 357, 1);
    let mut cx = context();
    let (shell, view) = launch(&store, &mut cx);
    view.simulate_resize(size(px(1320.), px(840.)));
    wait(view, |cx| {
        (0..28).map(|i| listed(&shell, cx, i)).sum::<usize>() == 357
    });
    let mut record = Record::new(store.projects[0].clone());
    record.title = "Streaming".into();
    record.session = conversation(bytes);
    let chat = open(&shell, view, record);
    let id = block(9_000_000);
    let begin = [
        Event::ProcessStarted,
        Event::Sent(globe_core::session::Command::Prompt("Go".into())),
        Event::BlockStarted {
            block: id,
            kind: BlockKind::Text,
        },
    ];
    feed(&chat, view, begin.into());
    frame(view);
    let text = REPLY.repeat(200);
    let words: Vec<_> = text.split_inclusive(' ').collect();
    let mut samples = Vec::new();
    for chunk in words.chunks(17).cycle().take(240) {
        let events = chunk
            .iter()
            .map(|w| Event::BlockDelta {
                block: id,
                text: (*w).into(),
            })
            .collect();
        samples.push(
            cost(|| {
                feed(&chat, view, events);
                // Two animation frames can follow each batch, but only one draws it.
                view.run_until_parked();
            })
            .0,
        );
    }
    report(name, &samples);
    quit(cx);
}

fn open(shell: &Entity<Shell>, cx: &mut VisualTestContext, record: Record) -> Entity<Chat> {
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let space = &s.spaces[0];
            let chat = s.chat(record, &space.project, space.home(), window, cx);
            s.spaces[0].threads.insert(0, chat.clone());
            s.spaces[0].selected = 0;
            s.show(Page::Chat, window, cx);
            chat
        })
    })
}

fn feed(chat: &Entity<Chat>, cx: &mut VisualTestContext, events: Vec<Event>) {
    cx.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
}

#[test]
#[ignore = "measurement"]
fn stream_new_thread() {
    stream("stream_frame_new", 3000);
}

#[test]
#[ignore = "measurement"]
fn stream_long_thread() {
    stream("stream_frame_5mb", 5 << 20);
}

/// The same for a thread on another computer, whose words come over the connection.
#[test]
#[ignore = "measurement"]
fn stream_elsewhere() {
    let mut cx = unopened();
    let mut samples = Vec::new();
    let text = REPLY.repeat(200);
    let words: Vec<_> = text.split_inclusive(' ').collect();
    let chunks: Vec<_> = words.chunks(17).map(<[_]>::concat).collect();
    let chunks = chunks.iter().cycle().take(240);
    super::host::elsewhere::stream(&mut cx, &REPLY.repeat(3000 / REPLY.len()), chunks, |draw| {
        samples.push(cost(draw).0);
    });
    report("stream_frame_elsewhere", &samples);
}

/// A thread that has just been sent a prompt, with the graph of this repository.
fn waiting(cx: &mut TestAppContext) -> (Entity<Chat>, &mut VisualTestContext) {
    let store = Store::new(1, 7, 1);
    let (shell, view) = launch(&store, cx);
    view.simulate_resize(size(px(1320.), px(840.)));
    wait(view, |cx| listed(&shell, cx, 0) == 7);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let theme = Theme::for_space(0);
    let scanned = graph::Graph::scanned(&root.canonicalize().unwrap(), theme);
    let graph = view.update(|_, cx| cx.new(|_| scanned));
    shell.update(view, |shell, _| shell.spaces[0].graph = graph);
    let mut record = Record::new(store.projects[0].clone());
    record.title = "Waiting".into();
    let chat = open(&shell, view, record);
    let prompt = globe_core::session::Command::Prompt("Go".into());
    feed(
        &chat,
        view,
        vec![Event::ProcessStarted, Event::Sent(prompt)],
    );
    (chat, view)
}

/// Draws the next frame of the display, `ms` after the last.
fn tick(cx: &mut VisualTestContext, ms: u64) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

/// One frame of the globe that spins while the agent works, and of what follows it: files that
/// fly to the text, and words that sharpen.
#[test]
#[ignore = "measurement"]
fn globe_wait() {
    let mut cx = context();
    let (chat, view) = waiting(&mut cx);
    (0..60).for_each(|_| tick(view, 16));
    let mut spin = Vec::new();
    let rows = count(Part::MessageRow, || {
        spin.extend((0..120).map(|_| cost(|| tick(view, 30)).0));
    });
    assert!(
        rows >= 120,
        "the globe stood still, so this measured nothing"
    );
    report("globe_wait", &spin);
    let id = block(9_000_000);
    let begin = Event::BlockStarted {
        block: id,
        kind: BlockKind::Text,
    };
    feed(&chat, view, vec![begin]);
    let text = REPLY.repeat(6);
    let mut samples = Vec::new();
    // A chunk of about four words every 48 ms, faster than the recorded replies.
    let words: Vec<_> = text.split_inclusive(' ').collect();
    for (i, chunk) in words
        .chunks(4)
        .flat_map(|chunk| [chunk, &[], &[]])
        .enumerate()
    {
        let frame = cost(|| {
            if i % 3 == 0 {
                let delta = Event::BlockDelta {
                    block: id,
                    text: chunk.concat(),
                };
                feed(&chat, view, vec![delta]);
            }
            tick(view, 16);
        });
        samples.push(frame.0);
    }
    report("reveal", &samples);
    quit(cx);
}

/// One frame of a flick through a thread.
fn flick(name: &str, bytes: usize) {
    let store = Store::new(1, 7, 1);
    let mut cx = context();
    let (shell, view) = launch(&store, &mut cx);
    view.simulate_resize(size(px(1320.), px(840.)));
    wait(view, |cx| listed(&shell, cx, 0) == 7);
    let mut record = Record::new(store.projects[0].clone());
    record.title = "Long".into();
    record.session = conversation(bytes);
    open(&shell, view, record);
    view.run_until_parked();
    let mut samples = Vec::new();
    for i in 0..240 {
        view.executor().advance_clock(Duration::from_millis(16));
        let y = if i % 120 < 60 { 55. } else { -55. };
        samples.push(
            cost(|| {
                view.simulate_event(ScrollEvent {
                    position: point(px(790.), px(400.)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(y))),
                    ..Default::default()
                });
                view.run_until_parked();
            })
            .0,
        );
    }
    report(name, &samples);
    quit(cx);
}

#[test]
#[ignore = "measurement"]
fn flick_thread() {
    flick("flick_frame_24kb", 24 << 10);
}

#[test]
#[ignore = "measurement"]
fn flick_long_thread() {
    flick("flick_frame_5mb", 5 << 20);
}

#[test]
#[ignore = "measurement"]
fn save_and_open_large() {
    let store = Store::new(1, 7, 1);
    let mut cx = context();
    let (shell, view) = launch(&store, &mut cx);
    view.simulate_resize(size(px(1320.), px(840.)));
    wait(view, |cx| listed(&shell, cx, 0) == 7);
    for (name, bytes) in [("5mb", 5 << 20), ("38mb", 38 << 20)] {
        let mut opens = Vec::new();
        let mut saves = Vec::new();
        for _ in 0..5 {
            let mut record = Record::new(store.projects[0].clone());
            record.title = "Large".into();
            record.session = conversation(bytes);
            let (opened, chat) = cost(|| {
                let chat = open(&shell, view, record);
                view.run_until_parked();
                chat
            });
            opens.push(opened);
            // The first save of a thread may write all of it. Measure the next.
            chat.update(view, |chat, cx| chat.checkpoint(cx));
            chat.read_with(view, |chat, _| chat.drain());
            // A prompt is a checkpoint, so feeding it saves the thread.
            let prompt = globe_core::session::Command::Prompt("Go".into());
            saves.push(
                cost(|| {
                    feed(&chat, view, vec![Event::Sent(prompt)]);
                    chat.read_with(view, |chat, _| chat.drain());
                })
                .0,
            );
        }
        report(&format!("open_{name}"), &opens);
        report(&format!("save_{name}"), &saves);
    }
    quit(cx);
}

#[test]
#[ignore = "measurement"]
fn shell_frames() {
    let store = Store::new(28, 357, 1);
    let mut cx = context();
    let (shell, view) = launch(&store, &mut cx);
    view.simulate_resize(size(px(1320.), px(840.)));
    wait(view, |cx| {
        (0..28).map(|i| listed(&shell, cx, i)).sum::<usize>() == 357
    });
    let sample = |view: &mut VisualTestContext| {
        frame(view);
        (0..60).map(|_| cost(|| frame(view)).0).collect::<Vec<_>>()
    };
    report("frame_shell", &sample(view));
    view.update(|w, cx| shell.update(cx, |s, cx| s.switch(1, w, cx)));
    // The test clock stands still, so every frame draws the start of the slide.
    report("frame_space_slide", &sample(view));
    quit(cx);
}

#[test]
#[ignore = "measurement"]
fn project_graph() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = root.canonicalize().unwrap();
    graph::perf(&root, &mut |name, samples, run| {
        let costs: Vec<_> = (0..samples).map(|_| cost(&mut *run).0).collect();
        report(name, &costs);
    });
}

/// Leaves a store behind for `scripts/perf-launch.sh`, which starts the real app on it.
#[test]
#[ignore = "fixture"]
fn write_launch_store() {
    let Some(home) = std::env::var_os("GLOBE_PERF_HOME").map(PathBuf::from) else {
        return;
    };
    let data = home.join("Library/Application Support/Globe ADE");
    fs::create_dir_all(data.parent().unwrap()).unwrap();
    let store = Store::new(28, 357, 1);
    // The settings name the project folders by path, so keep them where they are.
    let root = store.dir.keep();
    std::os::unix::fs::symlink(root, data).unwrap();
}

#[test]
#[ignore = "measurement"]
fn list_threads() {
    let store = Store::new(28, 357, 1);
    let history = History::new(store.root());
    let samples: Vec<_> = (0..9)
        .map(|_| {
            cost(|| {
                for project in &store.projects {
                    history.list(project).unwrap();
                }
            })
            .0
        })
        .collect();
    report("list_threads_today", &samples);
}
