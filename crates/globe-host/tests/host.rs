//! `globe host` and its windows as real processes, with fake CLIs in temporary
//! folders. The host and the window that gets killed are this test program,
//! started again.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

#[path = "../../globe-engine/tests/common/mod.rs"]
mod common;

use async_tungstenite::tungstenite::{self, Message, WebSocket};
use common::{HALF, limited, replay, talker};
use globe_connect::list::Kind;
use globe_engine::{
    archive::Worker,
    engine::{Engine, Feed, Left, Space, ThreadHandle, greet},
    history::{History, Record, millis},
    models::Model,
    thread::{Action, State},
};
use globe_host::{
    Say,
    phone::{Ask, Link, Pairing, Status},
};
use serde_json::Value;
use std::{
    env, fs,
    net::TcpStream,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant, SystemTime},
};

const BUILD: &str = "test";
const DATA: &str = "GLOBE_TEST_HOST_DATA";
const AGENT: &str = "GLOBE_TEST_HOST_AGENT";
const IDLE: &str = "GLOBE_TEST_HOST_IDLE_MS";
const TAILSCALE: &str = "GLOBE_TEST_HOST_TAILSCALE";
const WINDOW: &str = "GLOBE_TEST_WINDOW_DATA";
/// Where a host notes what it would show the user.
const SHOWN: &str = "shown";

/// The host process. Does nothing when run as a test.
#[test]
fn host_process() -> ExitCode {
    let Some(data) = env::var_os(DATA) else {
        return ExitCode::SUCCESS;
    };
    let data = PathBuf::from(data);
    let idle = env::var(IDLE).map_or(600_000, |ms| ms.parse().unwrap());
    globe_host::run(globe_host::Options {
        shown: Some(data.join(SHOWN)),
        data,
        build: BUILD.into(),
        kind: Kind::Computer,
        idle: Duration::from_millis(idle),
        program: env::var_os(AGENT).map(PathBuf::from),
        tailscale: env::var_os(TAILSCALE).map_or_else(|| "/no-tailscale".into(), PathBuf::from),
    })
}

/// A window process: starts ten turns, says when each reply is half there, and
/// waits to be killed.
#[test]
fn window_process() {
    let Some(data) = env::var_os(WINDOW).map(PathBuf::from) else {
        return;
    };
    let window = window(&data);
    let threads = ten(&window, &data);
    for thread in &threads {
        until("half a reply", || said(thread).contains(HALF));
    }
    fs::write(data.join("window-ready"), "").unwrap();
    loop {
        thread::park();
    }
}

#[track_caller]
fn until(what: &str, done: impl FnMut() -> bool) {
    until_for(what, Duration::from_secs(20), done);
}

#[track_caller]
fn until_for(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !done() {
        assert!(Instant::now() < deadline, "no {what} after {timeout:?}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn project(data: &Path) -> PathBuf {
    data.join("project").canonicalize().unwrap()
}

/// A window linked to the host of `data`, once there is one.
fn window(data: &Path) -> Engine {
    let engine = Engine::linked(Some(Worker::read_only(data.to_owned())));
    engine.set_spaces(vec![Space {
        root: project(data),
        name: "project".into(),
        symbol: "P".into(),
        colors: (0, 0),
        model: Model::default(),
        instructions: None,
    }]);
    link(&engine, data);
    engine
}

fn link(window: &Engine, data: &Path) {
    until("host", || {
        let stream = globe_host::connect(data);
        stream.is_ok_and(|stream| window.connect(stream, BUILD).is_ok())
    });
}

/// Ten new threads of the window's, each with a turn under way.
fn ten(window: &Engine, data: &Path) -> Vec<ThreadHandle> {
    let threads: Vec<_> = (0..10)
        .map(|i| {
            let thread = window.adopt(Record::new(project(data)), Model::default());
            thread
                .desk(Action::Submit(format!("Prompt {i}").into()))
                .unwrap();
            thread
        })
        .collect();
    threads
}

fn said(thread: &ThreadHandle) -> String {
    thread.read(|t| format!("{:?}", t.record().session.turns()))
}

fn done(thread: &ThreadHandle) -> bool {
    thread.read(|t| !t.busy() && t.state() == State::Done)
}

fn saved(data: &Path) -> Vec<Record> {
    History::new(data.to_owned()).load(&project(data)).unwrap()
}

/// Every process whose command line names `folder`, such as its fake agents.
fn agents(folder: &Path) -> Vec<String> {
    let mut ps = Command::new("ps");
    ps.args(["-A", "-o", "pid=,args="])
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    let out = globe_core::process::capture(
        &mut ps,
        Duration::from_secs(10),
        globe_core::process::Limit::Complete(4 << 20),
        globe_core::process::Leftovers::Stop,
        |_| false,
    )
    .unwrap();
    let script = folder.join("agent");
    let script = script.to_str().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(script))
        .map(|line| line.split_whitespace().next().unwrap().to_owned())
        .collect()
}

/// A temporary data folder, and every process started over it. Dropping it ends
/// them, also when a test fails.
struct Fixture {
    dir: tempfile::TempDir,
    data: PathBuf,
    started: Vec<Child>,
}

impl Fixture {
    /// Over a CLI that runs `script`, or one that talks when there is none.
    fn new(script: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        fs::create_dir(data.join("project")).unwrap();
        let talk = talker(&project(&data));
        globe_testing::script(&data.join("agent"), script.unwrap_or(&talk));
        let started = Vec::new();
        Self { dir, data, started }
    }

    /// Lets every waiting agent go on.
    fn release(&self) {
        fs::write(project(&self.data).join("go"), "").unwrap();
    }

    fn process(&mut self, test: &str, envs: &[(&str, &std::ffi::OsStr)]) -> usize {
        let child = Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--quiet", "--test-threads=1"])
            .envs(envs.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.started.push(child);
        self.started.len() - 1
    }

    fn host(&mut self) -> usize {
        self.host_with(600_000)
    }

    fn host_with(&mut self, idle_ms: u32) -> usize {
        let (data, agent) = (self.data.clone(), self.data.join("agent"));
        let idle = idle_ms.to_string();
        let tailscale = data.join("tailscale");
        let mut envs = vec![
            (DATA, data.as_os_str()),
            (AGENT, agent.as_os_str()),
            (IDLE, idle.as_ref()),
        ];
        if tailscale.exists() {
            envs.push((TAILSCALE, tailscale.as_os_str()));
        }
        self.process("host_process", &envs)
    }

    fn kill(&mut self, process: usize) {
        self.started[process].kill().unwrap();
        self.started[process].wait().unwrap();
    }

    /// Waits for a process to end by itself, and says whether it succeeded.
    #[track_caller]
    fn ended(&mut self, process: usize) -> bool {
        let child = &mut self.started[process];
        let mut status = None;
        until("process to end", || {
            status = child.try_wait().unwrap();
            status.is_some()
        });
        status.unwrap().success()
    }

    fn running(&mut self, process: usize) -> bool {
        self.started[process].try_wait().unwrap().is_none()
    }

    /// Asks the host to end, as a window of any build can.
    fn end(&self, now: bool) {
        until("host", || {
            let stream = globe_host::connect(&self.data);
            stream.is_ok_and(|stream| globe_engine::engine::end(stream, now).is_ok())
        });
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for child in &mut self.started {
            let _ = child.kill();
            let _ = child.wait();
        }
        for pid in agents(self.dir.path()).iter().chain(&agents(&self.data)) {
            let _ = Command::new("kill").args(["-9", pid]).status();
        }
        if let Ok(socket) = globe_host::socket_path(&self.data) {
            let _ = fs::remove_file(socket);
        }
    }
}

#[test]
fn one_host_has_a_folder_and_only_its_owner_reaches_it() {
    let mut fixture = Fixture::new(None);
    let host = fixture.host();
    until("socket", || globe_host::connect(&fixture.data).is_ok());
    let socket = globe_host::socket_path(&fixture.data).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&socket), 0o600);
    assert_eq!(mode(socket.parent().unwrap()), 0o700);
    // The copies of projects in it have the modes that Git gives them.
    assert_eq!(mode(&fixture.data), 0o700);

    let second = fixture.host();
    assert!(!fixture.ended(second), "a second host took the folder");
    assert!(fixture.running(host));
    assert!(globe_host::taken(&fixture.data));

    fixture.end(true);
    assert!(fixture.ended(host));
    assert!(!globe_host::taken(&fixture.data));
    assert!(!socket.exists());
    let log = fs::read_to_string(fixture.data.join("host.log")).unwrap();
    assert!(
        log.contains("start, process") && log.contains("stopped"),
        "{log}"
    );
}

#[test]
fn a_folder_too_deep_for_a_socket_still_gets_one() {
    let mut fixture = Fixture::new(None);
    let deep = fixture.data.join("d".repeat(90)).join("e".repeat(90));
    fs::create_dir_all(deep.join("project")).unwrap();
    fixture.data = deep;
    let host = fixture.host();
    let window = window(&fixture.data);
    let socket = globe_host::socket_path(&fixture.data).unwrap();
    assert!(socket.starts_with("/tmp"), "{}", socket.display());
    let mode = fs::metadata(socket.parent().unwrap()).unwrap();
    assert_eq!(mode.permissions().mode() & 0o777, 0o700);
    window.shutdown();
    fixture.end(true);
    assert!(fixture.ended(host));
}

#[test]
fn a_killed_window_costs_no_agent_and_no_event() {
    let mut fixture = Fixture::new(None);
    let host = fixture.host();
    let data = fixture.data.clone();
    let first = fixture.process("window_process", &[(WINDOW, data.as_os_str())]);
    until("ten half replies", || data.join("window-ready").exists());
    fixture.kill(first);
    fixture.release();

    // A new window reads the threads from disk, then links.
    let again = Engine::linked(Some(Worker::read_only(data.clone())));
    let mut records = Vec::new();
    until("ten saved threads", || {
        records = saved(&data);
        records.len() == 10
    });
    let threads: Vec<_> = records
        .into_iter()
        .map(|record| again.adopt(record, Model::default()))
        .collect();
    link(&again, &data);
    for thread in &threads {
        until("a finished turn", || done(thread));
    }
    assert!(fixture.running(host));
    // A window still linked hears how its threads ended before the host goes.
    let feed = again.feed();
    fixture.end(true);
    while !matches!(feed.recv_blocking().unwrap(), Feed::Lost) {}
    assert!(fixture.ended(host));
    let records = saved(&data);
    for thread in &threads {
        let held = thread.record();
        let kept = records.iter().find(|record| record.id == held.id).unwrap();
        assert_eq!(held.session.turns(), kept.session.turns());
        // Every agent was idle and running when the host stopped, and reading a
        // file adds the end of such a process.
        assert_eq!(held.session.event_count() + 1, kept.session.event_count());
        let text = said(thread);
        assert_eq!(text.matches(HALF).count(), 1, "{text}");
        assert_eq!(text.matches("Prompt ").count(), 1, "{text}");
    }
}

#[test]
fn a_killed_host_leaves_no_agent_to_the_next_and_loses_under_two_seconds() {
    let mut fixture = Fixture::new(None);
    let host = fixture.host();
    let first = window(&fixture.data);
    let threads = ten(&first, &fixture.data);
    for thread in &threads {
        until("half a reply", || said(thread).contains(HALF));
    }
    // What the host had 2 s before it dies has to be on disk.
    thread::sleep(Duration::from_secs(2));
    fixture.kill(host);
    first.shutdown();
    assert!(
        !agents(&fixture.data).is_empty(),
        "the agents went by themselves"
    );

    let next = fixture.host();
    let again = Engine::linked(None);
    let mut greeted = None;
    until("host", || {
        let stream = globe_host::connect(&fixture.data);
        greeted = stream.ok().and_then(|s| greet(s, BUILD, Vec::new()).ok());
        greeted.is_some()
    });
    assert!(
        greeted.unwrap().crashed(),
        "a window can't say what happened"
    );
    // The host answers only after it has ended what the last one left.
    assert_eq!(agents(&fixture.data), [""; 0], "an old agent still runs");
    let records = saved(&fixture.data);
    assert_eq!(records.len(), 10);
    for record in records {
        let text = format!("{:?}", record.session.turns());
        assert!(text.contains(HALF), "the reply was lost: {text}");
    }
    again.shutdown();
    fixture.end(true);
    assert!(fixture.ended(next));
}

/// `kill`, a logout and a shutdown end the host in good order. The file of its
/// agents is gone, so the next one has no crash to tell of.
#[test]
fn a_host_that_is_told_to_end_by_the_system_saves_and_ends_its_agents() {
    let mut fixture = Fixture::new(None);
    let host = fixture.host();
    let first = window(&fixture.data);
    let threads = ten(&first, &fixture.data);
    for thread in &threads {
        until("half a reply", || said(thread).contains(HALF));
    }
    let pid = i32::try_from(fixture.started[host].id()).unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(fixture.ended(host));
    assert_eq!(agents(&fixture.data), [""; 0]);
    let records = saved(&fixture.data);
    assert_eq!(records.len(), 10);
    for record in records {
        let text = format!("{:?}", record.session.turns());
        assert!(text.contains(HALF), "the reply was lost: {text}");
    }
    let running = fs::read_dir(fixture.data.join("running")).unwrap();
    assert_eq!(running.count(), 0);
    first.shutdown();
}

#[test]
fn one_adapter_that_panics_ends_its_own_agent_only() {
    let mut fixture = Fixture::new(None);
    let data = fixture.data.clone();
    // The agent of the prompt that says so sends the line that panics.
    let talk = talker(&project(&data));
    let broken = talk.replacen(
        "case \"$line\" in *'\"type\":\"user\"'*) ;; *) continue ;; esac\n",
        "case \"$line\" in *'\"type\":\"user\"'*) ;; *) continue ;; esac\n\
         case \"$line\" in *'Prompt 3\"'*) printf 'panic\\n'; sleep 60 ;; esac\n",
        1,
    );
    assert_ne!(broken, talk);
    globe_testing::script(&data.join("agent"), &broken);
    let host = fixture.host();
    let window = window(&data);
    let threads = ten(&window, &data);
    let failed = &threads[3];
    until("the broken agent to stop", || {
        failed.read(|t| {
            let turns = t.record().session.turns();
            let reason = turns.last().and_then(|turn| turn.reason.as_deref());
            !t.busy() && reason.is_some_and(|why| why.contains("lost track"))
        })
    });
    fixture.release();
    for (i, thread) in threads.iter().enumerate() {
        if i != 3 {
            until("a finished turn", || done(thread));
        }
    }
    assert!(fixture.running(host));
    window.shutdown();
    fixture.end(true);
    assert!(fixture.ended(host));
    let log = fs::read_to_string(data.join(globe_host::crash::FILE)).unwrap();
    assert!(log.contains("Place: crates/globe-core/"), "{log}");
    assert!(!log.contains("Prompt") && !log.contains(data.to_str().unwrap()));
}

#[test]
fn a_noted_process_id_that_now_is_another_programs_kills_nothing() {
    let mut fixture = Fixture::new(None);
    let mut other = Command::new("sleep")
        .arg("60")
        .process_group(0)
        .spawn()
        .unwrap();
    let running = fixture.data.join("running");
    fs::create_dir_all(&running).unwrap();
    let note = running.join("earlier.agents");
    fs::write(&note, format!("{} Mon Jan 1 00:00:00 2001\n", other.id())).unwrap();
    let host = fixture.host();
    // It answers only after it has read the note.
    window(&fixture.data).shutdown();
    let alive = other.try_wait().unwrap().is_none();
    let _ = other.kill();
    let _ = other.wait();
    assert!(alive, "it killed another program");
    assert!(!note.exists());
    fixture.end(true);
    assert!(fixture.ended(host));
}

#[test]
fn a_window_that_closes_takes_an_idle_host_with_it() {
    let mut fixture = Fixture::new(None);
    let host = fixture.host();
    let window = window(&fixture.data);
    window.leave(Left::Bye);
    assert!(fixture.ended(host));
}

#[test]
fn a_window_that_closes_over_working_agents_leaves_them_until_they_are_stopped() {
    let mut fixture = Fixture::new(None);
    let host = fixture.host();
    let first = window(&fixture.data);
    let threads = ten(&first, &fixture.data);
    for thread in &threads {
        until("half a reply", || said(thread).contains(HALF));
    }
    first.leave(Left::Bye);
    // A second window finds them all still at work.
    let again = window(&fixture.data);
    assert!(fixture.running(host));
    assert_eq!(agents(&fixture.data).len(), 10);
    again.leave(Left::End { now: true });
    assert!(fixture.ended(host));
    assert_eq!(agents(&fixture.data), [""; 0]);
}

/// The user went to bed. A limit stopped the thread, and starts again at night.
#[test]
fn a_thread_that_continues_later_does_so_without_a_window() {
    let mut fixture = Fixture::new(Some(&limited()));
    let host = fixture.host_with(200);
    let first = window(&fixture.data);
    let thread = first.adopt(Record::new(project(&fixture.data)), Model::default());
    thread.desk(Action::Submit("Go".into())).unwrap();
    until("the limit", || thread.read(|t| t.state() == State::Failed));
    let at_ms = millis(SystemTime::now() + Duration::from_secs(2));
    let later = Action::GoOnAt { at_ms, again: true };
    thread.desk(later).unwrap();
    first.leave(Left::Bye);
    thread::sleep(Duration::from_millis(1000));
    assert!(fixture.running(host), "nobody is there to send it");
    let replied = || {
        let record = saved(&fixture.data).remove(0);
        let turns = record.session.turns();
        turns.len() == 2 && format!("{:?}", turns[1]).contains("cloning the repo again")
    };
    until("a reply", replied);
    // Then it has nothing to do.
    assert!(fixture.ended(host));
}

#[test]
fn a_host_that_the_system_ends_stops_its_agents_and_saves_everything() {
    let mut fixture = Fixture::new(None);
    let host = fixture.host();
    let window = window(&fixture.data);
    let threads = ten(&window, &fixture.data);
    for thread in &threads {
        until("half a reply", || said(thread).contains(HALF));
    }
    threads[0]
        .desk(Action::Enqueue("Then this".into()))
        .unwrap();
    // As at a logout or a shutdown.
    let pid = fixture.started[host].id().to_string();
    let sent = Command::new("kill").args(["-TERM", &pid]).status();
    assert!(sent.unwrap().success());
    assert!(fixture.ended(host));
    assert_eq!(agents(&fixture.data), [""; 0]);
    let records = saved(&fixture.data);
    assert_eq!(records.len(), 10);
    for record in &records {
        let text = format!("{:?}", record.session.turns());
        assert!(text.contains(HALF), "the reply was lost: {text}");
    }
    window.shutdown();

    let next = fixture.host();
    let window = self::window(&fixture.data);
    let first = records.into_iter().find(|r| r.id == threads[0].id());
    let thread = window.adopt(first.unwrap(), Model::default());
    thread.read(|t| {
        let queued: Vec<_> = t
            .queue()
            .prompts()
            .map(|(_, prompt)| &*prompt.text)
            .collect();
        assert_eq!(queued, ["Then this"]);
    });
    window.leave(Left::End { now: true });
    assert!(fixture.ended(next));
}

#[test]
fn a_crashed_window_leaves_the_host_until_it_has_had_nothing_to_do() {
    let mut fixture = Fixture::new(None);
    let host = fixture.host_with(1500);
    let window = window(&fixture.data);
    // The link just ends, without a word.
    window.shutdown();
    thread::sleep(Duration::from_millis(500));
    assert!(fixture.running(host));
    assert!(fixture.ended(host));
}

#[test]
fn a_replaced_host_finishes_its_turns_takes_no_new_prompt_and_goes() {
    let mut fixture = Fixture::new(None);
    let host = fixture.host();
    let window = window(&fixture.data);
    let threads = ten(&window, &fixture.data);
    for thread in &threads {
        until("half a reply", || said(thread).contains(HALF));
    }
    fixture.end(false);
    until("prompts to be refused", || {
        threads[0].desk(Action::Enqueue("More".into())).is_err()
    });
    assert!(fixture.running(host));
    fixture.release();
    assert!(fixture.ended(host));
    let records = saved(&fixture.data);
    assert!(records.iter().all(|r| r.session.turns().len() == 1));
    window.shutdown();
}

#[test]
fn a_replaced_host_waits_for_no_answer_and_keeps_what_was_queued() {
    let asks = include_str!("../../../fixtures/claude-code/permission-allow.jsonl");
    let mut fixture = Fixture::new(Some(&replay(asks, &[])));
    let host = fixture.host();
    let first = window(&fixture.data);
    let thread = first.adopt(Record::new(project(&fixture.data)), Model::default());
    thread
        .desk(Action::Submit("Create hello.txt".into()))
        .unwrap();
    until("request", || thread.read(|t| t.request_id().is_some()));
    thread.desk(Action::Enqueue("Then this".into())).unwrap();
    first.leave(Left::Bye);

    // A window of another build tells it to finish, and can't answer for it.
    fixture.end(false);
    assert!(fixture.ended(host));
    assert_eq!(agents(&fixture.data), [""; 0]);

    fixture.host();
    let next = window(&fixture.data);
    let record = saved(&fixture.data).remove(0);
    let thread = next.adopt(record, Model::default());
    thread.drain_saves();
    thread.read(|t| {
        assert!(!t.busy());
        let queued: Vec<_> = t
            .queue()
            .prompts()
            .map(|(_, prompt)| &*prompt.text)
            .collect();
        assert_eq!((queued, t.queue().paused()), (vec!["Then this"], true));
    });
    next.leave(Left::End { now: true });
}

fn ask(window: &Engine, ask: globe_host::Ask) {
    window.ask_host(serde_json::to_value(ask).unwrap());
}

/// What the host would have shown: a thread's title, and what it says.
fn shown(data: &Path) -> Vec<String> {
    let shown = fs::read_to_string(data.join(SHOWN)).unwrap_or_default();
    let lines = shown.lines().map(|line| line.split_once(" | ").unwrap().1);
    lines.map(str::to_owned).collect()
}

/// A thread whose agent asks for permission once `asks` is called.
fn about_to_ask(window: &Engine, data: &Path) -> ThreadHandle {
    let thread = window.adopt(Record::new(project(data)), Model::default());
    let prompt = Action::Submit("Create hello.txt".into());
    thread.desk(prompt).unwrap();
    until("the turn", || {
        !thread.read(|t| t.record().session.turns().is_empty())
    });
    thread
}

fn asks(data: &Path) {
    fs::write(project(data).join("ask"), "").unwrap();
}

fn asking_agent() -> String {
    let asks = include_str!("../../../fixtures/claude-code/permission-allow.jsonl");
    replay(asks, &[("can_use_tool", "ask")])
}

#[test]
fn with_no_window_the_host_says_that_a_thread_needs_the_user() {
    let mut fixture = Fixture::new(Some(&asking_agent()));
    let data = fixture.data.clone();
    let host = fixture.host();
    let first = window(&data);
    ask(&first, globe_host::Ask::Notify(true));
    about_to_ask(&first, &data);
    first.leave(Left::Bye);
    asks(&data);
    until("the notification", || !shown(&data).is_empty());
    fixture.end(true);
    assert!(fixture.ended(host));
    // Stopping cuts the reply off, which is no news.
    assert_eq!(shown(&data), ["Create hello.txt | Needs you · project"]);
}

#[test]
fn the_host_is_quiet_beside_a_window_and_when_the_user_wants_nothing() {
    for (wanted, open) in [(true, true), (false, false)] {
        let mut fixture = Fixture::new(Some(&asking_agent()));
        let data = fixture.data.clone();
        fixture.host();
        let first = window(&data);
        ask(&first, globe_host::Ask::Notify(wanted));
        let mut thread = about_to_ask(&first, &data);
        if !open {
            first.leave(Left::Bye);
        }
        asks(&data);
        let next = (!open).then(|| window(&data));
        if let Some(next) = &next {
            let record = thread.read(|t| t.record().clone());
            thread = next.adopt(record, Model::default());
        }
        until("the request", || thread.read(|t| t.request_id().is_some()));
        thread::sleep(Duration::from_millis(200));
        assert_eq!(shown(&data), [""; 0], "wanted {wanted}, open {open}");
        next.unwrap_or(first).leave(Left::End { now: true });
    }
}

/// The next status of phone access that `wanted` takes.
#[track_caller]
fn told(feed: &async_channel::Receiver<Feed>, wanted: impl Fn(&Status) -> bool) -> Status {
    let mut found = None;
    // A slow Tailscale call can fail. Allow for the host's 30 s retry and
    // the time spent in the original check and in publishing the listener.
    until_for("status of phone access", Duration::from_secs(50), || {
        while let Ok(heard) = feed.try_recv() {
            if let Feed::Host(value) = heard
                && let Say::Phone(status) = serde_json::from_value(value).unwrap()
                && wanted(&status)
            {
                found = Some(status);
            }
        }
        found.is_some()
    });
    found.unwrap()
}

/// A phone, coming in as a request through `tailscale serve` does.
struct Phone(WebSocket<TcpStream>);

impl Phone {
    fn connect(port: u16) -> Self {
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let url = "ws://studio.tail-net.ts.net:8790/ws";
        let (socket, _) = tungstenite::client(url, stream).unwrap();
        Self(socket)
    }

    fn send(&mut self, id: u8, mut message: Value) {
        message["id"] = format!("00000000-0000-4000-8000-0000000000{id:02}").into();
        self.0.send(Message::text(message.to_string())).unwrap();
    }

    fn pair(&mut self, code: &str) {
        let pair = serde_json::json!({"op": "pair", "protocol": 1, "code": code, "name": "Test"});
        self.send(1, pair);
    }

    /// Reads up to the next message that `wanted` takes.
    #[track_caller]
    fn until(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            if let Message::Text(text) = self.0.read().unwrap() {
                let message: Value = serde_json::from_str(&text).unwrap();
                if wanted(&message) {
                    return message;
                }
            }
        }
    }
}

/// Off is what a new user has. A window that never hears it can't offer the
/// switch.
#[test]
fn a_window_hears_that_phone_access_is_off() {
    let mut fixture = Fixture::new(None);
    fixture.host();
    for _ in 0..2 {
        let window = window(&fixture.data);
        let feed = window.feed();
        ask(&window, globe_host::Ask::Phone(Ask::Report));
        assert_eq!(told(&feed, |_| true), Status::default());
        window.shutdown();
    }
}

/// Turns phone access on and pairs a phone, from a window that then closes with
/// another code on screen. Tailscale is a fake. Returns the phone, the
/// listener's port and that code.
fn phone_on(fixture: &mut Fixture) -> (usize, Phone, u16, String) {
    let data = fixture.data.clone();
    let fake = include_str!("../../globe-remote/tests/fake-tailscale.sh");
    globe_testing::script(&data.join("tailscale"), fake);
    let status = serde_json::json!({"BackendState": "Running", "Self": {
        "DNSName": "studio.tail-net.ts.net.", "CapMap": {"https": null},
    }});
    fs::write(data.join("status.json"), status.to_string()).unwrap();
    let host = fixture.host();
    let first = window(&data);
    let feed = first.feed();
    let ask = |what: Ask| ask(&first, globe_host::Ask::Phone(what));
    ask(Ask::Switch(true));
    let ready = told(&feed, |s| matches!(s.link, Link::Ready(_)));
    let port = ready.port.unwrap();
    let code = || {
        ask(Ask::Pair);
        let shown = told(&feed, |s| matches!(s.pairing, Pairing::Code { .. }));
        let Pairing::Code { code, .. } = shown.pairing else {
            unreachable!();
        };
        code
    };
    let mut phone = Phone::connect(port);
    phone.pair(&code());
    phone.until(|m| m["result"]["kind"] == "paired");
    let another = code();
    first.leave(Left::Bye);
    (host, phone, port, another)
}

#[test]
fn a_phone_stays_connected_and_gets_its_reply_when_the_window_is_killed() {
    let mut fixture = Fixture::new(None);
    let (host, mut phone, ..) = phone_on(&mut fixture);
    let data = fixture.data.clone();
    let second = fixture.process("window_process", &[(WINDOW, data.as_os_str())]);
    until("ten half replies", || data.join("window-ready").exists());

    phone.send(2, serde_json::json!({"op": "watch_threads"}));
    let list = phone.until(|m| m["type"] == "list");
    let thread = list["threads"][0]["id"].clone();
    phone.send(
        3,
        serde_json::json!({"op": "watch_thread", "thread": thread}),
    );
    let so_far = phone.until(|m| m["type"] == "snapshot");
    assert!(so_far.to_string().contains(HALF), "{so_far}");

    fixture.kill(second);
    fixture.release();
    phone.until(|m| m["status"]["state"] == "done");
    assert!(fixture.running(host));
    fixture.end(true);
    assert!(fixture.ended(host));
    assert_eq!(agents(&fixture.data), [""; 0]);
    let left = fs::read_to_string(data.join("serve.json")).unwrap_or_default();
    assert!(!left.contains("127.0.0.1"), "a handler was left: {left}");
}

#[test]
fn with_phone_access_on_the_host_stays_when_nothing_else_keeps_it() {
    let mut fixture = Fixture::new(None);
    let (host, _phone, port, code) = phone_on(&mut fixture);
    thread::sleep(Duration::from_millis(700));
    assert!(fixture.running(host));
    // The window that showed this code is gone, and so is the code.
    let mut other = Phone::connect(port);
    other.pair(&code);
    let answer = other.until(|m| m["type"] == "reply");
    assert_eq!(answer["error"]["code"], "bad_code", "{answer}");
    fixture.end(true);
    assert!(fixture.ended(host));
}

/// The long run before a release: ten agents take turn after turn for
/// `GLOBE_SOAK_SECONDS`, and the memory of both processes is printed. The window
/// here is this test, so its figure has no GPUI in it. See `scripts/soak.sh`.
#[test]
#[ignore = "runs for as long as scripts/soak.sh says"]
fn ten_agents_for_a_long_time() {
    let seconds = env::var("GLOBE_SOAK_SECONDS").map_or(60, |s| s.parse().unwrap());
    let mut fixture = Fixture::new(None);
    fixture.release();
    let host = fixture.host();
    let window = window(&fixture.data);
    let pid = fixture.started[host].id();
    // A thread is left for a new one after a while, so that what is held stays
    // bounded and a leak shows as growth.
    let mut threads: Vec<(ThreadHandle, usize)> = ten(&window, &fixture.data)
        .into_iter()
        .map(|thread| (thread, 1))
        .collect();
    let start = Instant::now();
    let (mut turns, mut next_sample) = (10, 0);
    while start.elapsed() < Duration::from_secs(seconds) {
        for (thread, held) in &mut threads {
            if !done(thread) {
                continue;
            }
            if *held == 10 {
                thread.close();
                *thread = window.adopt(Record::new(project(&fixture.data)), Model::default());
                *held = 0;
            }
            if thread.desk(Action::Submit("Again".into())).is_ok() {
                *held += 1;
                turns += 1;
            }
        }
        if start.elapsed().as_secs() >= next_sample {
            println!(
                "SOAK at_s={next_sample} turns={turns} host_rss_kib={} window_rss_kib={}",
                memory(pid),
                memory(std::process::id())
            );
            next_sample += (seconds / 10).max(1);
        }
        thread::sleep(Duration::from_millis(200));
        assert!(fixture.running(host), "the host ended");
    }
    window.shutdown();
    fixture.end(true);
    assert!(fixture.ended(host));
}

/// The resident memory of a process, in KiB.
fn memory(pid: u32) -> u64 {
    let mut ps = Command::new("ps");
    ps.args(["-o", "rss=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    let out = globe_core::process::capture(
        &mut ps,
        Duration::from_secs(10),
        globe_core::process::Limit::Complete(4096),
        globe_core::process::Leftovers::Stop,
        |_| false,
    )
    .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}
