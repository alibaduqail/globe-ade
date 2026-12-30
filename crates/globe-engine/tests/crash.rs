//! What is left after Globe dies in the middle of a reply, and what the next one does about it.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;

use common::{RESULT, replay};
use globe_core::{
    process::birth,
    runtime::PANIC,
    session::{BlockState, ItemContent, Outcome, TurnState},
};
use globe_engine::{
    archive::Worker,
    engine::{Engine, ThreadHandle},
    history::{History, Record},
    models::Model,
    thread::{Action, State},
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const TEXT: &str = include_str!("../../../fixtures/claude-code/text.jsonl");
const FOLDER: &str = "GLOBE_TEST_CRASH_FOLDER";
const PROMPT: &str = "What is a git worktree?";

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < deadline, "still not: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn support(folder: &Path) -> PathBuf {
    folder.join("support")
}

fn project(folder: &Path) -> PathBuf {
    folder.join("project").canonicalize().unwrap()
}

/// A folder with a project, and a CLI that notes its process id and then runs this.
fn folder(script: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("project")).unwrap();
    let script = script.replacen('\n', "\necho $$ > pid\n", 1);
    globe_testing::script(&dir.path().join("cli"), &script);
    dir
}

/// Starts Globe's engine there and sends a prompt.
fn begin(folder: &Path) -> (Engine, ThreadHandle) {
    let engine = Engine::new(Some(Worker::start(support(folder))));
    engine.use_program(folder.join("cli"));
    let thread = engine.adopt(Record::new(project(folder)), Model::default());
    submit(&thread);
    (engine, thread)
}

fn submit(thread: &ThreadHandle) {
    let _ = thread.desk(Action::Submit(PROMPT.into()));
}

fn agent(folder: &Path) -> Option<u32> {
    let text = fs::read_to_string(project(folder).join("pid")).ok()?;
    text.trim().parse().ok()
}

fn saved(folder: &Path) -> Option<Record> {
    let history = History::new(support(folder));
    history.load(&project(folder)).unwrap().pop()
}

fn text(record: &Record) -> String {
    let items = record.session.turns().iter().flat_map(|turn| &turn.items);
    items
        .filter_map(|item| match &item.content {
            ItemContent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// Kills a process when the test ends, however it does.
struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Not a test by itself. The one below runs it as the Globe that dies.
#[test]
#[ignore = "run by the test below"]
fn globe() {
    let folder = PathBuf::from(env::var_os(FOLDER).expect("started by the test below"));
    let (_engine, _thread) = begin(&folder);
    thread::sleep(Duration::from_secs(60));
}

#[test]
fn the_next_globe_ends_what_a_killed_one_left_running() {
    let dir = folder(&replay(TEXT, &[RESULT]));
    let mut globe = Kill(
        Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "globe"])
            .env(FOLDER, dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    // The agent has said something and gone quiet, and all of it is on disk.
    wait_until("the quiet reply is saved", || {
        saved(dir.path()).is_some_and(|record| text(&record).contains("worktree"))
    });
    let pid = agent(dir.path()).unwrap();
    assert!(birth(pid).is_some());

    // A second Globe leaves the agents of a running one alone.
    let second = Worker::start(support(dir.path()));
    assert!(!second.crashed);
    assert!(birth(pid).is_some());
    drop(second);

    globe.0.kill().unwrap();
    globe.0.wait().unwrap();
    assert!(birth(pid).is_some(), "the agent outlives its Globe");

    let next = Worker::start(support(dir.path()));
    assert!(next.crashed);
    wait_until("the agent has ended", || birth(pid).is_none());
    let record = saved(dir.path()).unwrap();
    let turn = &record.session.turns()[0];
    assert_eq!(turn.state, TurnState::Finished(Outcome::Abandoned));
    assert!(turn.items.iter().all(|i| i.state != BlockState::Streaming));
    drop(next);

    // That one quit, so there is nothing to clean up.
    assert!(!Worker::start(support(dir.path())).crashed);
}

#[test]
fn a_missing_agent_registry_leaves_the_prompt_unsent_and_the_draft_intact() {
    for lost_after_open in [false, true] {
        let dir = folder(&replay(TEXT, &[]));
        let root = support(dir.path());
        let running = root.join("running");
        if !lost_after_open {
            fs::create_dir_all(&root).unwrap();
            fs::write(&running, "not a directory").unwrap();
        }
        let engine = Engine::new(Some(Worker::start(root.clone())));
        if lost_after_open {
            // An open file still accepts writes after recovery has lost its path.
            fs::rename(&running, root.join("moved")).unwrap();
        }
        engine.use_program(dir.path().join("cli"));
        let thread = engine.adopt(Record::new(project(dir.path())), Model::default());
        thread.desk(Action::KeepDraft(PROMPT.into())).unwrap();
        submit(&thread);
        wait_until("the launch ended", || !thread.busy());
        assert_eq!(thread.state(), State::Error);
        assert!(thread.error().unwrap().contains(running.to_str().unwrap()));
        assert!(!project(dir.path()).join("received").exists());
        assert!(agent(dir.path()).is_none_or(|pid| birth(pid).is_none()));
        engine.shutdown();
        let record = saved(dir.path()).unwrap();
        assert_eq!(record.draft, PROMPT);
        assert!(record.session.turns().is_empty());
    }
}

#[test]
fn an_agent_that_goes_quiet_leaves_nothing_unsaved() {
    // The text is still streaming, so nothing but the time makes it due.
    let dir = folder(&replay(TEXT, &[(r#""type":"assistant""#, "release")]));
    let (engine, thread) = begin(dir.path());
    wait_until("some text", || {
        thread.read(|t| text(t.record()).contains("worktree"))
    });
    wait_until("it is saved", || {
        let shown = thread.read(|t| text(t.record()));
        saved(dir.path()).is_some_and(|record| text(&record) == shown)
    });
    assert!(thread.busy());
    engine.shutdown();
}

/// Checks that a thread whose reply was cut off says so and takes a prompt.
fn goes_on(dir: &Path, thread: &ThreadHandle) {
    wait_until("the reply has ended", || !thread.busy());
    assert_eq!(thread.state(), State::CutOff);
    let reason = thread.read(|t| t.record().session.turns()[0].reason.clone());
    assert!(reason.unwrap().contains("lost track of"));
    wait_until("the agent has ended", || {
        agent(dir).is_some_and(|pid| birth(pid).is_none())
    });
    globe_testing::script(&dir.join("cli"), &replay(TEXT, &[]));
    submit(thread);
    wait_until("the next reply is whole", || {
        thread.state() == State::Done && thread.error().is_none()
    });
}

#[test]
fn a_chat_goes_on_after_the_worker_of_its_agent_panics() {
    let dir = folder(&format!(
        "#!/bin/sh\nread -r line\necho {PANIC}\nsleep 60\n"
    ));
    let (_engine, thread) = begin(dir.path());
    goes_on(dir.path(), &thread);
}

#[test]
fn a_chat_goes_on_after_the_reader_of_its_agent_panics() {
    let dir = folder(&replay(TEXT, &[(r#""type":"assistant""#, "release")]));
    let (_engine, thread) = begin(dir.path());
    wait_until("some text", || {
        thread.read(|t| text(t.record()).contains("worktree"))
    });
    thread.trip_reader();
    fs::write(project(dir.path()).join("release"), "").unwrap();
    goes_on(dir.path(), &thread);
}
