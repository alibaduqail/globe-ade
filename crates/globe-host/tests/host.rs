//! `globe host` and its windows as real processes, with fake CLIs in temporary
//! folders. The host and the window that gets killed are this test program,
//! started again.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

#[path = "../../globe-engine/tests/common/mod.rs"]
mod common;

use async_tungstenite::tungstenite::{self, Message, WebSocket};
use common::{HALF, limited, replay, talker};
use globe_engine::{
    archive::Worker,
    engine::{Engine, Feed, Left, Space, ThreadHandle, cli, greet},
    history::{History, Record, millis},
    models::Model,
    thread::{Action, State},
};
use globe_host::{
    Say, build_id,
    phone::{Ask, Link, Pairing, Status},
};
use serde_json::Value;
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant, SystemTime},
};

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
        build: build_id(),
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
        stream.is_ok_and(|stream| window.connect(stream, &build_id()).is_ok())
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

/// Ask only about processes the scripted providers registered at startup.
/// Their short-lived children can share their command line until exec.
fn agents(folder: &Path) -> Vec<String> {
    let registered = fs::read_to_string(folder.join("agent.pids")).expect("agent startup records");
    let ids = registered
        .lines()
        .map(|id| id.parse::<u32>().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(!ids.is_empty());
    let mut ps = Command::new("/bin/ps");
    ps.args(["-p", &ids.join(","), "-o", "pid=,pgid=,stat="])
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
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?;
            let group = fields.next()?;
            let state = fields.next()?;
            (pid == group && !state.starts_with('Z')).then(|| pid.to_owned())
        })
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
        let (shell, body) = script.unwrap_or(&talk).split_once('\n').unwrap();
        let registered = format!("{shell}\nprintf '%s\\n' \"$$\" >>\"$0.pids\"\n{body}");
        globe_testing::script(&data.join("agent"), &registered);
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
        // On a failed test use the host's crash recovery. It checks start
        // times against the stored spawn records before ending a group.
        for folder in [self.dir.path(), self.data.as_path()] {
            if fs::read_dir(folder.join("running")).is_ok_and(|mut it| it.next().is_some()) {
                drop(Worker::start(folder.to_owned()));
            }
        }
        if let Ok(socket) = globe_host::socket_path(&self.data) {
            let _ = fs::remove_file(socket);
        }
    }
}

#[test]
fn host_status_does_not_follow_another_profiles_lock_or_create_a_missing_one() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let path = data.join("lock");
    assert!(!globe_host::taken(data));
    assert!(!path.exists());
    let other = data.join("other");
    let held = fs::File::create(&other).unwrap();
    held.lock().unwrap();
    std::os::unix::fs::symlink(&other, &path).unwrap();
    assert!(!globe_host::taken(data));
    assert!(
        std::process::Command::new("/usr/bin/mkfifo")
            .arg(data.join("background-lock"))
            .status()
            .unwrap()
            .success()
    );
    assert!(!globe_host::background_active(data));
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
        greeted = stream
            .ok()
            .and_then(|s| greet(s, &build_id(), Vec::new()).ok());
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
    threads[0]
        .desk(Action::Enqueue("Then this".into()))
        .unwrap();
    let pid = i32::try_from(fixture.started[host].id()).unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(fixture.ended(host));
    assert_eq!(agents(&fixture.data), [""; 0]);
    let records = saved(&fixture.data);
    assert_eq!(records.len(), 10);
    for record in &records {
        let text = format!("{:?}", record.session.turns());
        assert!(text.contains(HALF), "the reply was lost: {text}");
    }
    let running = fs::read_dir(fixture.data.join("running")).unwrap();
    assert_eq!(running.count(), 0);
    first.shutdown();

    let next = fixture.host();
    let window = window(&fixture.data);
    let queued = records
        .into_iter()
        .find(|r| r.id == threads[0].id())
        .unwrap();
    let restored = window.adopt(queued, Model::default());
    restored.read(|thread| {
        let texts: Vec<_> = thread
            .queue()
            .prompts()
            .map(|(_, prompt)| &*prompt.text)
            .collect();
        assert_eq!(texts, ["Then this"]);
        assert!(thread.queue().paused());
    });
    window.leave(Left::End { now: true });
    assert!(fixture.ended(next));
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
fn web_dist_pairs_on_the_listener_and_issues_read_only_guests() {
    use globe_host::service::{
        self, Access, AuthAction, AuthResult, CredentialKind, Endpoint, Options,
        Pairing as LinkKind, Publication,
    };
    let mut fixture = Fixture::new(None);
    let host = fixture.host();
    let data = &fixture.data;
    let window = window(data);
    let root = project(data);
    window.loaded(&root);
    window.sync();
    let dist = tempfile::tempdir().unwrap();
    fs::create_dir(dist.path().join("assets")).unwrap();
    fs::write(dist.path().join("index.html"), "<main>Test</main>").unwrap();
    let access = Access {
        operate: true,
        files: true,
        ..Access::default()
    };
    let options = Options {
        project_id: globe_engine::engine::space_id(&root),
        access,
        token_digest: service::token_digest(&service::fresh_token().unwrap()).unwrap(),
    };
    let origin = "https://workspace.example:8443";
    let route = Publication::Direct(Endpoint::Proxy {
        origin: origin.into(),
        port: 0,
    });
    let mut controller = service::acquire_configured(
        globe_host::connect(data).unwrap(),
        &build_id(),
        options,
        &route,
        Some(dist.path()),
        || panic!("a linked window already owns the project list"),
    )
    .unwrap()
    .unwrap();
    let check = |url: &str| {
        let (address, code) = url.split_once("#token=").unwrap();
        assert_eq!(address, format!("{origin}/pair"));
        assert!(!code.is_empty() && !address.contains(code));
    };
    for kind in [LinkKind::Web, LinkKind::Guest] {
        check(&controller.pairing(kind).unwrap());
        let link = service::pair(data, kind, None, false).unwrap();
        check(&link.url);
        let action = AuthAction::List(CredentialKind::Pairing);
        let AuthResult::Listed(pending) =
            service::manage_auth(data, &globe_host::build_id(), action).unwrap()
        else {
            panic!("expected a pairing grant");
        };
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, link.id);
        assert_eq!(pending[0].guest, kind == LinkKind::Guest);
        let expected = if kind == LinkKind::Guest {
            Access::default()
        } else {
            access
        };
        assert_eq!(pending[0].access.scopes(), expected.scopes());
        assert_eq!(link.target.access.scopes(), expected.scopes());
    }
    assert!(service::pair(data, LinkKind::Guest, Some(access), false).is_err());
    drop(controller);
    until("share to stop", || {
        matches!(service::share_status(data), Ok(None))
    });
    // The window only hides this combination. The host is what refuses it.
    let refused = service::acquire_configured(
        globe_host::connect(data).unwrap(),
        &build_id(),
        Options {
            project_id: globe_engine::engine::space_id(&root),
            access: Access {
                issues: true,
                edit_issues: true,
                ..Access::default()
            },
            token_digest: service::token_digest(&service::fresh_token().unwrap()).unwrap(),
        },
        &route,
        Some(dist.path()),
        || panic!("a linked window already owns the project list"),
    );
    assert!(refused.err().unwrap().contains("issue"));
    window.leave(Left::Bye);
    assert!(fixture.ended(host));
}

#[test]
fn closing_the_last_window_finishes_a_cli_reply_larger_than_the_socket() {
    let words = "x".repeat(1 << 20);
    let text = include_str!("../../../fixtures/claude-code/text.jsonl").replace(HALF, &words);
    let mut fixture = Fixture::new(Some(&replay(&text, &[])));
    let host = fixture.host();
    let window = window(&fixture.data);
    let root = project(&fixture.data);
    let thread = window.adopt(Record::new(root.clone()), Model::default());
    window.loaded(&root);
    window.sync();

    let socket = globe_host::socket_path(&fixture.data).unwrap();
    // A normal reader can drain the entire answer while the host finishes saving.
    let mut input = BufReader::with_capacity(8, globe_host::connect(&fixture.data).unwrap());
    input
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let greeting = serde_json::json!({"Command": {"build": build_id()}});
    writeln!(input.get_mut(), "{greeting}").unwrap();
    let mut line = String::new();
    input.read_line(&mut line).unwrap();
    serde_json::from_str::<Result<(), String>>(&line)
        .unwrap()
        .unwrap();
    let send = cli::Command::Send {
        thread: thread.id().into(),
        prompt: "Explain worktrees".into(),
        wait: true,
    };
    writeln!(input.get_mut(), "{}", serde_json::to_string(&send).unwrap()).unwrap();

    // Read the start of the answer, then leave the writer blocked until shutdown.
    assert!(!input.fill_buf().unwrap().is_empty());
    window.leave(Left::Bye);
    until("host shutdown", || !socket.exists());
    line.clear();
    let bytes = input.read_line(&mut line).unwrap();
    assert!(
        line.ends_with('\n'),
        "CLI reply cut off after {bytes} bytes"
    );
    let reply = serde_json::from_str::<Result<cli::Reply, String>>(&line)
        .unwrap()
        .unwrap();
    let cli::Reply::Finished(result) = reply else {
        panic!("expected the completed CLI reply");
    };
    assert!(result.reply.unwrap().contains(&words));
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
    let project = project(&data);
    first.loaded(&project);
    let team = globe_engine::board::Say::Team {
        space: globe_engine::engine::space_id(&project),
        team: globe_engine::board::Team::default(),
    };
    ask(&first, globe_host::Ask::Board(Box::new(team)));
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
    let hello = phone.until(|m| m["type"] == "hello");
    let features = hello["features"].as_array().unwrap();
    assert!(features.iter().any(|feature| feature == "board"));
    assert!(features.iter().any(|feature| feature == "board_actions"));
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
    let (host, mut phone, port, code) = phone_on(&mut fixture);
    thread::sleep(Duration::from_millis(700));
    assert!(fixture.running(host));
    // The same board service still answers a paired phone after the window leaves.
    phone.send(2, serde_json::json!({"op": "watch_boards"}));
    let boards = phone.until(|m| m["type"] == "boards");
    let space = globe_engine::engine::space_id(&project(&fixture.data));
    assert_eq!(boards["boards"][0]["space"], space);
    phone.send(
        3,
        serde_json::json!({"op": "set_username", "username": "sam"}),
    );
    let updated = phone.until(|m| m["type"] == "boards");
    assert_eq!(updated["username"], "sam");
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
