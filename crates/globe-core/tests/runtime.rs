mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_channel::Receiver;
use async_io::{Timer, block_on};
use common::{Line, recording, replay, transcript};
use futures_lite::future::FutureExt;
use globe_core::claude;
use globe_core::runtime::{Update, start};
use globe_core::session::{Command, Diagnostics, Event, Outcome, Session};
use rustix::process::{Pid, test_kill_process};
use tempfile::tempdir;

fn executable(folder: &Path, script: &str) -> PathBuf {
    let path = folder.join("test agent");
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{script}\n")).expect("write mock CLI");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
        .expect("make mock CLI executable");
    path
}

fn next(updates: &Receiver<Update>) -> Update {
    block_on(updates.recv().or(async {
        Timer::after(Duration::from_secs(10)).await;
        panic!("no update from worker")
    }))
    .expect("runtime stopped before next event")
}

fn event(updates: &Receiver<Update>) -> Event {
    match next(updates) {
        Update::Event(event) => event,
        Update::Error(error) => panic!("{error}"),
    }
}

fn play(session: &mut Session, scenario: &str) {
    let dir = tempdir().expect("create project");
    let mut script = String::from("printf '%s\\n' \"$@\" > args\n");
    for line in recording(scenario) {
        match line {
            Line::In(_) => {
                script.push_str("IFS= read -r msg\nprintf '%s\\n' \"$msg\" >> received\n")
            }
            Line::Out(text) => {
                let escaped = text.replace('\'', "'\\''");
                script.push_str(&format!("printf '%s\\n' '{escaped}'\n"));
            }
            _ => {}
        }
    }
    let resume = session.info().map(|info| info.id.clone());
    let program = executable(dir.path(), &script);
    let (runtime, updates) = start(program, dir.path().into(), session);
    let started = event(&updates);
    assert_eq!(started, Event::ProcessStarted);
    session.apply(started);

    let mut sent = Vec::new();
    for step in replay(recording(scenario)).steps {
        if let Event::Sent(command) = &step.event {
            sent.push(command.clone());
            runtime.send(command.clone()).expect("send recorded input");
        }
        let actual = event(&updates);
        if resume.is_none() {
            assert_eq!(actual, step.event, "{scenario}");
        }
        session.apply(actual);
    }
    let actual: Vec<_> = fs::read_to_string(dir.path().join("received"))
        .expect("read CLI input")
        .lines()
        .map(|line| {
            claude::parse_host_line(line)
                .expect("decode CLI input")
                .command
        })
        .collect();
    assert_eq!(actual, sent);
    let args = fs::read_to_string(dir.path().join("args")).expect("read CLI arguments");
    let args: Vec<_> = args.lines().collect();
    assert!(
        args.windows(2)
            .any(|a| a == ["--permission-prompt-tool", "stdio"])
    );
    assert!(args.contains(&"--safe-mode") && args.contains(&"--strict-mcp-config"));
    let target = args.windows(2).find(|a| a[0] == "--resume").map(|a| a[1]);
    assert_eq!(target, resume.as_ref().map(|id| id.as_str()));
}

#[test]
fn live_permission_decisions_and_questions() {
    for scenario in ["permission-allow", "permission-deny", "ask-question"] {
        play(&mut Session::new(), scenario);
    }
}

#[test]
fn interrupt_then_continue_in_one_process() {
    play(&mut Session::new(), "interrupt-then-continue");
}

#[test]
fn resume_preserves_existing_items() {
    let mut session = Session::new();
    play(&mut session, "resume-1");
    play(&mut session, "resume-2");
    let mut expected = recording("resume-1");
    expected.push(Line::Start);
    expected.extend(recording("resume-2"));
    assert_eq!(transcript(&session), transcript(&replay(expected).session));
    assert_eq!(session.diagnostics(), Diagnostics::default());
}

#[test]
fn startup_failure_is_reported_without_exposing_stderr() {
    let dir = tempdir().unwrap();
    let program = executable(dir.path(), "echo secret >&2\nexit 7");
    let (_runtime, updates) = start(program, dir.path().into(), &Session::new());
    assert_eq!(event(&updates), Event::ProcessStarted);
    let Update::Error(error) = next(&updates) else {
        panic!("expected an error")
    };
    assert!(
        error.contains("code 7") && !error.contains("secret"),
        "{error}"
    );
    assert_eq!(event(&updates), Event::ProcessExited { code: Some(7) });
}

#[test]
fn missing_executable_reports_exit_and_no_sent_prompt() {
    let dir = tempdir().unwrap();
    let (runtime, updates) = start(
        dir.path().join("missing"),
        dir.path().into(),
        &Session::new(),
    );
    let _ = runtime.send(Command::Prompt("try to send".into()));
    assert!(matches!(next(&updates), Update::Error(_)));
    assert_eq!(event(&updates), Event::ProcessExited { code: None });
}

#[test]
fn stop_terminates_an_unresponsive_cli() {
    let dir = tempdir().unwrap();
    let program = executable(dir.path(), "exec /bin/sleep 30");
    let (runtime, updates) = start(program, dir.path().into(), &Session::new());
    let prompt = Command::Prompt("hello".into());
    runtime.send(prompt.clone()).unwrap();
    runtime.send(Command::Interrupt).unwrap();
    assert_eq!(event(&updates), Event::ProcessStarted);
    assert_eq!(event(&updates), Event::Sent(prompt));
    assert_eq!(event(&updates), Event::Sent(Command::Interrupt));
    assert!(matches!(next(&updates), Update::Error(message) if message.contains("Stop")));
    assert_eq!(event(&updates), Event::ProcessExited { code: None });
}

// Enough updates to leave subsequent messages waiting in stdout.
const BURST: &str = "i=0\nwhile [ $i -lt 1100 ]; do echo '{}'; i=$((i+1)); done\n";

fn expect_burst(updates: &Receiver<Update>) {
    for _ in 0..1100 {
        assert!(matches!(event(updates), Event::Unrecognized { .. }));
    }
}

#[track_caller]
fn wait_until(seconds: u64, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "condition still false after {seconds}s"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_reap(dir: &Path, seconds: u64) {
    let pid = fs::read_to_string(dir.join("pid")).expect("read test process ID");
    let pid = Pid::from_raw(pid.trim().parse().expect("numeric ID")).expect("valid process ID");
    wait_until(seconds, || test_kill_process(pid).is_err());
}

#[test]
fn stop_reaps_the_cli_while_the_update_queue_is_full() {
    let dir = tempdir().unwrap();
    let program = executable(
        dir.path(),
        "echo $$ > pid\nread -r prompt\nread -r interrupt\nwhile :; do echo '{}'; done",
    );
    let (runtime, updates) = start(program, dir.path().into(), &Session::new());
    let prompt = Command::Prompt("hello".into());
    runtime.send(prompt.clone()).unwrap();
    runtime.send(Command::Interrupt).unwrap();
    assert_eq!(event(&updates), Event::ProcessStarted);
    assert_eq!(event(&updates), Event::Sent(prompt));
    assert_eq!(event(&updates), Event::Sent(Command::Interrupt));
    wait_until(3, || updates.is_full());
    wait_for_reap(dir.path(), 7);
    while let Update::Event(event) = next(&updates) {
        assert!(matches!(event, Event::Unrecognized { .. }));
    }
    assert_eq!(event(&updates), Event::ProcessExited { code: None });
}

#[test]
fn stop_can_be_queued_after_the_consumer_has_already_paused() {
    let dir = tempdir().unwrap();
    let program = executable(
        dir.path(),
        "echo $$ > pid\nread -r prompt\nwhile :; do echo '{}'; done",
    );
    let (runtime, updates) = start(program, dir.path().into(), &Session::new());
    runtime.send(Command::Prompt("hello".into())).unwrap();
    wait_until(3, || updates.is_full());
    runtime.send(Command::Interrupt).unwrap();
    wait_for_reap(dir.path(), 7);
}

#[test]
fn a_descendant_writing_to_stdout_cannot_hide_the_exit_or_final_result() {
    let dir = tempdir().unwrap();
    let result = common::results("text")[0]
        .to_string()
        .replace('\'', "'\\''");
    let program = executable(
        dir.path(),
        &format!(
            "{BURST}printf '%s\\n' '{result}'\n(while :; do echo; sleep 0.05; done) &\necho $! > pid\ntouch done\nexit 17"
        ),
    );
    let (_runtime, updates) = start(program, dir.path().into(), &Session::new());
    assert_eq!(event(&updates), Event::ProcessStarted);
    wait_until(3, || updates.is_full() && dir.path().join("done").exists());
    wait_for_reap(dir.path(), 3);
    expect_burst(&updates);
    assert_eq!(
        event(&updates),
        Event::TurnFinished {
            outcome: Outcome::Completed
        }
    );
    assert!(matches!(next(&updates), Update::Error(message) if message.contains("code 17")));
    assert_eq!(event(&updates), Event::ProcessExited { code: Some(17) });
}

#[test]
fn drop_stops_the_group_even_while_the_pipe_is_full() {
    let dir = tempdir().unwrap();
    let program = executable(dir.path(), "/bin/sleep 30 &\necho $$ $! > pids\nwait");
    let (runtime, updates) = start(program, dir.path().into(), &Session::new());
    assert_eq!(event(&updates), Event::ProcessStarted);
    runtime
        .send(Command::Prompt("x".repeat(1_000_000)))
        .unwrap();
    let start = Instant::now();
    let pids = loop {
        if let Ok(text) = fs::read_to_string(dir.path().join("pids"))
            && text.split_whitespace().count() == 2
        {
            break text;
        }
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(10));
    };
    drop(runtime);
    for raw in pids.split_whitespace() {
        let pid = Pid::from_raw(raw.parse().unwrap()).unwrap();
        while test_kill_process(pid).is_ok() {
            assert!(start.elapsed() < Duration::from_secs(3), "leaked {pid}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn a_click_after_a_withdrawal_never_reaches_the_child() {
    let dir = tempdir().unwrap();
    let mut decoder = claude::Decoder::new();
    let mut script = String::new();
    for line in recording("permission-interrupt") {
        if let Line::Out(line) = line
            && let [event @ (Event::RequestOpened { .. } | Event::RequestWithdrawn { .. })] =
                decoder.decode(claude::parse(&line).unwrap()).as_slice()
        {
            if matches!(event, Event::RequestWithdrawn { .. }) {
                script.push_str(BURST);
            }
            let escaped = line.replace('\'', "'\\''");
            script.push_str(&format!("printf '%s\\n' '{escaped}'\n"));
        }
    }
    script.push_str("touch withdrawn\nIFS= read -r msg\nprintf '%s\\n' \"$msg\" > received");
    let program = executable(dir.path(), &script);
    let (runtime, updates) = start(program, dir.path().into(), &Session::new());
    assert_eq!(event(&updates), Event::ProcessStarted);
    let Event::RequestOpened {
        request,
        ask: globe_core::session::Ask::Permission { input, .. },
        ..
    } = event(&updates)
    else {
        panic!("expected a permission request")
    };
    let answer = Command::Answer {
        request: request.clone(),
        decision: globe_core::session::Decision::Allow { input },
    };
    // The child withdrew the request but the caller has yet to see it.
    wait_until(3, || {
        updates.is_full() && dir.path().join("withdrawn").exists()
    });
    runtime.send(answer.clone()).unwrap();
    expect_burst(&updates);
    assert_eq!(event(&updates), Event::RequestWithdrawn { request });
    runtime.send(answer).unwrap();
    let prompt = Command::Prompt("a new\nmultiline prompt".into());
    runtime.send(prompt.clone()).unwrap();
    assert_eq!(event(&updates), Event::Sent(prompt.clone()));
    assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
    let line = fs::read_to_string(dir.path().join("received")).unwrap();
    assert_eq!(claude::parse_host_line(&line).unwrap().command, prompt);
}

#[test]
fn malformed_output_cannot_leave_an_agent_waiting_for_permission() {
    let dir = tempdir().unwrap();
    let program = executable(dir.path(), "echo 'not a JSON line'\nexec /bin/sleep 30");
    let (_runtime, updates) = start(program, dir.path().into(), &Session::new());
    assert_eq!(event(&updates), Event::ProcessStarted);
    assert!(matches!(next(&updates), Update::Error(message) if message.contains("not JSON")));
    assert_eq!(event(&updates), Event::ProcessExited { code: None });
}

#[test]
fn shutdown_with_a_full_output_queue_does_not_need_a_reader() {
    let dir = tempdir().unwrap();
    let program = executable(dir.path(), "while true; do echo '{}'; done");
    let (runtime, updates) = start(program, dir.path().into(), &Session::new());
    wait_until(3, || updates.is_full());
    drop(runtime);
    assert!(updates.is_closed());
}
