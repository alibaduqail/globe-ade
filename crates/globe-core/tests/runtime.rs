// Fixtures write plain files. See `clippy.toml`.
#![allow(clippy::disallowed_methods)]

mod common;
#[path = "runtime/goals.rs"]
mod goals;

use std::fs;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_channel::Receiver;
use async_io::{Timer, block_on};
use common::{Line, recording, replay, transcript};
use futures_lite::future::FutureExt;
use globe_core::claude::{self, Image};
use globe_core::git::{Checked, Workspace};
use globe_core::process::{birth, end_leftover};
use globe_core::runtime::{
    Order, PANIC, Permissions, Runtime, Settings, Started, Update, start_acp, start_claude,
    start_codex,
};
use globe_core::session::{
    Command, Diagnostics, Event, Outcome, Picture, Process, Session, Status,
};
use rustix::process::{Pid, test_kill_process};
use tempfile::tempdir;

fn executable(folder: &Path, script: &str) -> PathBuf {
    let path = folder.join("test agent");
    globe_testing::script(&path, &format!("#!/bin/sh\nset -eu\n{script}\n"));
    path
}

/// Resumes the session's own conversation with nothing picked.
fn start(program: PathBuf, cwd: Checked, session: &Session) -> (Runtime, Receiver<Update>) {
    let resume = session.info().map(|info| info.id.clone());
    start_claude(
        program,
        cwd,
        session,
        resume.map(Into::into),
        Settings::default(),
        Box::new(|_| Ok(())),
    )
}

fn checked(project: &Path) -> Checked {
    Workspace::Project(project.into())
        .check()
        .expect("check project")
}

/// A busy machine can take seconds to start a script, so this only ends a test that
/// is stuck. The scripts below sleep for longer than this, so they never end by themselves.
const PATIENCE: Duration = Duration::from_secs(30);

fn next(updates: &Receiver<Update>) -> Update {
    block_on(updates.recv().or(async {
        Timer::after(PATIENCE).await;
        panic!("no update from worker")
    }))
    .expect("runtime stopped before next event")
}

fn event(updates: &Receiver<Update>) -> Event {
    loop {
        match next(updates) {
            Update::Event(event) => return event,
            Update::Error(error) => panic!("{error}"),
            Update::SteerReady(_)
            | Update::SteerRejected { .. }
            | Update::Spent(_)
            | Update::Limits(_)
            | Update::Reached(_)
            | Update::Suggestion(_) => {}
        }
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
    let (runtime, updates) = start(program, checked(dir.path()), session);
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
        if matches!(step.event, Event::ProcessExited { .. }) {
            // The script ends well, however the recorded process did.
            assert_eq!(actual, Event::ProcessExited { code: Some(0) });
        } else if resume.is_none() {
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
    // The settings of the folder can hold commands of whoever wrote it.
    assert!(args.windows(2).any(|a| a == ["--setting-sources", "user"]));
    assert!(args.contains(&"--safe-mode") && args.contains(&"--strict-mcp-config"));
    assert!(!args.contains(&"--effort"));
    assert!(
        args.windows(2)
            .any(|a| a == ["--permission-mode", "manual"])
    );
    let target = args.windows(2).find(|a| a[0] == "--resume").map(|a| a[1]);
    assert_eq!(target, resume.as_ref().map(|id| id.as_str()));
}

#[test]
fn claude_receives_the_selected_settings() {
    for (permissions, mode) in [
        (Permissions::Plan, "plan"),
        (Permissions::Manual, "manual"),
        (Permissions::Auto, "auto"),
        (Permissions::Edits, "acceptEdits"),
        (Permissions::Bypass, "bypassPermissions"),
    ] {
        let dir = tempdir().expect("project");
        let program = executable(dir.path(), "printf '%s\\n' \"$@\" > args");
        let (_runtime, updates) = start_claude(
            program,
            checked(dir.path()),
            &Session::new(),
            None,
            Settings {
                model: Some("opus".into()),
                effort: Some("xhigh".into()),
                permissions,
                ..Settings::default()
            },
            Box::new(|_| Ok(())),
        );
        assert_eq!(event(&updates), Event::ProcessStarted);
        assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
        let args = fs::read_to_string(dir.path().join("args")).expect("read CLI arguments");
        let args: Vec<_> = args.lines().collect();
        assert!(args.windows(2).any(|a| a == ["--model", "opus"]));
        assert!(args.windows(2).any(|a| a == ["--effort", "xhigh"]));
        assert!(args.windows(2).any(|a| a == ["--permission-mode", mode]));
    }
}

/// Starts an agent that notes its arguments and its first line, then answers with `reply`.
fn instructed(dir: &Path, instructions: bool, reply: &str) -> (Runtime, Receiver<Update>) {
    fs::write(dir.join("CLAUDE.md"), "Use tabs").expect("instructions");
    let script = format!(
        "printf '%s\\n' \"$@\" > args\nIFS= read -r line\nprintf '%s' \"$line\" > first\n{reply}"
    );
    let settings = Settings {
        instructions,
        ..Settings::default()
    };
    let program = executable(dir, &script);
    let started = Box::new(|_| Ok(()));
    let (runtime, updates) = start_claude(
        program,
        checked(dir),
        &Session::new(),
        None,
        settings,
        started,
    );
    assert_eq!(event(&updates), Event::ProcessStarted);
    runtime
        .send(Command::Prompt("hi".into()))
        .expect("queue prompt");
    (runtime, updates)
}

#[test]
fn claude_gets_the_projects_instructions_only_if_the_user_says_so() {
    for allowed in [true, false] {
        let dir = tempdir().expect("project");
        // The prompt comes after them, and a CLI that has left can't take it.
        let rest = if allowed { "IFS= read -r line" } else { "" };
        let (_runtime, updates) = instructed(dir.path(), allowed, rest);
        while event(&updates) != (Event::ProcessExited { code: Some(0) }) {}
        let read = |name| fs::read_to_string(dir.path().join(name)).expect("what it got");
        // Other users of the computer can read a command line.
        assert!(!read("args").contains("Use tabs"));
        let first: serde_json::Value = serde_json::from_str(&read("first")).expect("a line");
        if allowed {
            assert_eq!(first["request"]["subtype"], "initialize");
            let told = &first["request"]["appendSystemPrompt"];
            assert!(told.as_str().expect("text").contains("Use tabs"));
        } else {
            assert_eq!(first["message"]["content"], "hi");
            assert!(!read("first").contains("Use tabs"));
        }
    }
}

#[test]
fn an_agent_that_declines_the_instructions_ends_and_says_so() {
    let dir = tempdir().expect("project");
    let no = r#"{"type":"control_response","response":{"subtype":"error","request_id":"globe-instructions","error":"no"}}"#;
    let (_runtime, updates) = instructed(dir.path(), true, &format!("echo '{no}'\nsleep 60"));
    let error = loop {
        match next(&updates) {
            Update::Error(error) => break error,
            Update::Event(event) => assert_ne!(event, Event::ProcessExited { code: Some(0) }),
            Update::SteerReady(_)
            | Update::SteerRejected { .. }
            | Update::Spent(_)
            | Update::Limits(_)
            | Update::Reached(_)
            | Update::Suggestion(_) => {}
        }
    };
    assert!(
        error.contains("did not take this project’s instructions"),
        "{error}"
    );
}

#[test]
fn live_permission_decisions_and_questions() {
    for scenario in ["permission-allow", "permission-deny", "ask-question"] {
        play(&mut Session::new(), scenario);
    }
}

/// The turns are the agent's own, so no prompt of the host is under way when
/// the user answers or stops.
#[test]
fn a_request_and_a_stop_reach_the_agent_between_the_users_turns() {
    for scenario in [
        "background-agents",
        "background-interrupt",
        "background-prompt",
    ] {
        play(&mut Session::new(), scenario);
    }
}

/// An interrupt ends the subagent and leaves the command. Neither has a turn
/// whose end could say that Stop worked.
#[test]
fn stop_ends_what_runs_in_the_background() {
    let dir = tempdir().expect("project");
    let mut script = String::new();
    for line in recording("background-stop") {
        match line {
            Line::In(_) => {
                script.push_str("IFS= read -r msg\nprintf '%s\\n' \"$msg\" >> received\n")
            }
            Line::Out(text) => {
                let text = text
                    .replace("interrupt-1", "globe-1")
                    .replace("stop-task-2", "globe-2")
                    .replace('\'', "'\\''");
                script.push_str(&format!("printf '%s\\n' '{text}'\n"));
            }
            _ => {}
        }
    }
    // Nothing but Globe ends it now.
    script.push_str("exec /bin/sleep 60");
    let program = executable(dir.path(), &script);
    let mut session = Session::new();
    let (runtime, updates) = start(program, checked(dir.path()), &session);
    runtime.send(Command::Prompt("Go".into())).unwrap();
    while session.turns().is_empty() || session.turn_open() {
        session.apply(event(&updates));
    }
    assert_eq!(session.status(), Status::WaitingOnUser);
    assert_eq!(session.background().len(), 2);
    runtime.send(Command::Interrupt).unwrap();
    loop {
        let event = event(&updates);
        if event == Event::Stopped {
            break;
        }
        session.apply(event);
    }
    assert_eq!(session.status(), Status::Idle);
    let received = fs::read_to_string(dir.path().join("received")).unwrap();
    let asked: Vec<_> = received.lines().skip(1).collect();
    assert_eq!(
        asked,
        [
            r#"{"type":"control_request","request_id":"globe-1","request":{"subtype":"interrupt"}}"#,
            r#"{"type":"control_request","request_id":"globe-2","request":{"subtype":"stop_task","task_id":"task-2"}}"#,
        ]
    );
    // The time to obey is over with the last task, so the process lives on.
    runtime.send(Command::Prompt("And now?".into())).unwrap();
    assert_eq!(
        event(&updates),
        Event::Sent(Command::Prompt("And now?".into()))
    );
}

#[test]
fn stop_one_workflow_leaves_the_turn_and_ordinary_background_tasks_alone() {
    let dir = tempdir().unwrap();
    let program = executable(
        dir.path(),
        r#"
IFS= read -r prompt
echo '{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"shell","task_type":"local_bash","description":"workflow"},{"task_id":"flow","task_type":"local_workflow"},{"task_id":"other","task_type":"local_workflow"}]}'
IFS= read -r stop
printf '%s\n' "$stop" >> received
echo '{"type":"control_response","response":{"subtype":"success","request_id":"globe-1"}}'
echo '{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"shell","task_type":"local_bash"},{"task_id":"other"}]}'
IFS= read -r stop
printf '%s\n' "$stop" >> received
echo '{"type":"control_response","response":{"subtype":"error","request_id":"globe-2","error":"busy"}}'
exec /bin/sleep 60
"#,
    );
    let mut session = Session::new();
    let (runtime, updates) = start(program, checked(dir.path()), &session);
    runtime.send(Command::Prompt("Go".into())).unwrap();
    while session.background().is_empty() {
        session.apply(event(&updates));
    }
    let stop = |id: &str| runtime.stop_workflow(id).and_then(|receipt| receipt.wait());
    assert!(stop("shell").is_err());
    stop("flow").unwrap();
    while session.background().len() != 2 {
        session.apply(event(&updates));
    }
    assert!(stop("flow").is_err());
    assert!(stop("other").is_err());
    let wire = fs::read_to_string(dir.path().join("received")).unwrap();
    let requests = wire
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["request"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        requests,
        [
            serde_json::json!({"subtype":"stop_task","task_id":"flow"}),
            serde_json::json!({"subtype":"stop_task","task_id":"other"}),
        ]
    );
}

#[test]
fn interrupt_then_continue_in_one_process() {
    play(&mut Session::new(), "interrupt-then-continue");
}

#[test]
fn an_interrupted_permission_without_a_cancel_cannot_block_the_next_prompt() {
    let dir = tempdir().unwrap();
    // Some versions send the interruption result without control_cancel_request.
    let program = executable(
        dir.path(),
        r#"
        IFS= read -r prompt
        echo '{"type":"system","subtype":"init","session_id":"test","model":"mock","cwd":"/"}'
        echo '{"type":"control_request","request_id":"first","request":{"subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"tool","input":{}}}'
        IFS= read -r interrupt
        echo '{"type":"result","terminal_reason":"aborted_tools"}'
        IFS= read -r next
        printf '%s\n' "$next" > received
    "#,
    );
    let mut session = Session::new();
    let (runtime, updates) = start(program, checked(dir.path()), &session);
    runtime.send(Command::Prompt("start".into())).unwrap();
    while session.requests().is_empty() {
        session.apply(event(&updates));
    }
    let stale = Command::Answer {
        request: session.requests()[0].id.clone(),
        decision: globe_core::session::Decision::Allow {
            input: serde_json::json!({}),
        },
    };
    runtime.send(Command::Interrupt).unwrap();
    while session.turn_open() {
        session.apply(event(&updates));
    }
    assert!(session.requests().is_empty());
    assert_eq!(session.status(), Status::Idle);
    runtime.send(stale).unwrap();
    let next = Command::Prompt("continue".into());
    runtime.send(next.clone()).unwrap();
    assert_eq!(event(&updates), Event::Sent(next));
    assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
    assert!(
        fs::read_to_string(dir.path().join("received"))
            .unwrap()
            .contains("continue")
    );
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
    let (_runtime, updates) = start(program, checked(dir.path()), &Session::new());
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
        checked(dir.path()),
        &Session::new(),
    );
    let _ = runtime.send(Command::Prompt("try to send".into()));
    assert!(matches!(next(&updates), Update::Error(_)));
    assert_eq!(event(&updates), Event::ProcessExited { code: None });
}

#[test]
fn stop_terminates_an_unresponsive_cli() {
    let dir = tempdir().unwrap();
    let program = executable(dir.path(), "exec /bin/sleep 60");
    let (runtime, updates) = start(program, checked(dir.path()), &Session::new());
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
        let actual = event(updates);
        assert!(
            matches!(actual, Event::Unrecognized { .. }),
            "unexpected event during backlog: {actual:?}"
        );
    }
}

#[track_caller]
fn wait_until(ready: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "condition still false after {PATIENCE:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_reap(dir: &Path) {
    let pid = fs::read_to_string(dir.join("pid")).expect("read test process ID");
    let pid = Pid::from_raw(pid.trim().parse().expect("numeric ID")).expect("valid process ID");
    wait_until(|| test_kill_process(pid).is_err());
}

#[test]
fn stop_reaps_the_cli_while_the_update_queue_is_full() {
    let dir = tempdir().unwrap();
    let program = executable(
        dir.path(),
        "echo $$ > pid\nread -r prompt\nread -r interrupt\nwhile :; do echo '{}'; done",
    );
    let (runtime, updates) = start(program, checked(dir.path()), &Session::new());
    let prompt = Command::Prompt("hello".into());
    runtime.send(prompt.clone()).unwrap();
    runtime.send(Command::Interrupt).unwrap();
    assert_eq!(event(&updates), Event::ProcessStarted);
    assert_eq!(event(&updates), Event::Sent(prompt));
    assert_eq!(event(&updates), Event::Sent(Command::Interrupt));
    wait_until(|| updates.is_full());
    wait_for_reap(dir.path());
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
    let (runtime, updates) = start(program, checked(dir.path()), &Session::new());
    runtime.send(Command::Prompt("hello".into())).unwrap();
    wait_until(|| updates.is_full());
    runtime.send(Command::Interrupt).unwrap();
    wait_for_reap(dir.path());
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
            "{BURST}printf '%s\\n' '{result}'\n(while kill -0 $PPID; do echo; sleep 0.05; done) &\necho $! > pid\ntouch done\nexit 17"
        ),
    );
    let (_runtime, updates) = start(program, checked(dir.path()), &Session::new());
    assert_eq!(event(&updates), Event::ProcessStarted);
    wait_until(|| updates.is_full() && dir.path().join("done").exists());
    wait_for_reap(dir.path());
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
fn a_detached_process_holding_stdout_cannot_delay_cli_exit() {
    let dir = tempdir().unwrap();
    // Job control puts the background job outside the CLI's process group.
    // Stop if the tempdir disappears or the test runner dies.
    #[cfg(not(target_os = "linux"))]
    let program = executable(
        dir.path(),
        "set -m
         runner=$PPID
         touch hold
         (while [ -e hold ] && kill -0 $runner; do sleep 0.05; done; touch released) &",
    );
    #[cfg(target_os = "linux")]
    let program = executable(
        dir.path(),
        "runner=$PPID
         touch hold
         setsid sh -c 'touch ready; while [ -e hold ] && kill -0 \"$1\"; do sleep 0.05; done; touch released' sh \"$runner\" &
         while [ ! -e ready ]; do kill -0 $PPID || exit 1; sleep 0.01; done",
    );
    let (_runtime, updates) = start(program, checked(dir.path()), &Session::new());
    assert_eq!(event(&updates), Event::ProcessStarted);
    assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
    fs::remove_file(dir.path().join("hold")).unwrap();
    wait_until(|| dir.path().join("released").exists());
}

#[test]
fn drop_stops_the_group_even_while_the_pipe_is_full() {
    let dir = tempdir().unwrap();
    let program = executable(dir.path(), "/bin/sleep 60 &\necho $$ $! > pids\nwait");
    let (runtime, updates) = start(program, checked(dir.path()), &Session::new());
    assert_eq!(event(&updates), Event::ProcessStarted);
    runtime
        .send(Command::Prompt("x".repeat(1_000_000)))
        .unwrap();
    let pids = || fs::read_to_string(dir.path().join("pids")).unwrap_or_default();
    wait_until(|| pids().split_whitespace().count() == 2);
    drop(runtime);
    for raw in pids().split_whitespace() {
        let pid = Pid::from_raw(raw.parse().unwrap()).unwrap();
        wait_until(|| test_kill_process(pid).is_err());
    }
}

#[test]
fn a_click_after_a_withdrawal_never_reaches_the_child() {
    let closes = |event: &Event| matches!(event, Event::RequestWithdrawn { .. });
    let dir = tempdir().expect("create project");
    let mut decoder = claude::Decoder::new();
    let mut script = String::new();
    for line in recording("permission-interrupt") {
        let Line::Out(line) = line else { continue };
        let events = decoder.decode(claude::parse(&line).expect("parse recorded CLI output"));
        let [event] = events.as_slice() else { continue };
        if closes(event) {
            script.push_str(BURST);
        } else if !matches!(
            event,
            Event::TurnStarted { .. } | Event::RequestOpened { .. }
        ) {
            continue;
        }
        let escaped = line.replace('\'', "'\\''");
        script.push_str(&format!("printf '%s\\n' '{escaped}'\n"));
    }
    script.push_str("touch expired\nIFS= read -r msg\nprintf '%s\\n' \"$msg\" > received");
    let program = executable(dir.path(), &script);
    let mut session = Session::new();
    let (runtime, updates) = start(program, checked(dir.path()), &session);
    while session.requests().is_empty() {
        session.apply(event(&updates));
    }
    let [request] = session.requests() else {
        panic!("expected one permission request")
    };
    let globe_core::session::Ask::Permission { input, .. } = &request.ask else {
        panic!("expected permission input")
    };
    let answer = Command::Answer {
        request: request.id.clone(),
        decision: globe_core::session::Decision::Allow {
            input: input.clone(),
        },
    };

    // The CLI has closed the request, but the UI has yet to see the event.
    wait_until(|| updates.is_full() && dir.path().join("expired").exists());
    runtime
        .send(answer.clone())
        .expect("queue answer before UI catches up");
    expect_burst(&updates);
    let end = event(&updates);
    assert!(closes(&end), "unexpected event {end:?}");
    session.apply(end);
    assert!(session.requests().is_empty());

    runtime
        .send(answer)
        .expect("queue answer after request expires");
    let prompt = Command::Prompt("a new\nmultiline prompt".into());
    runtime.send(prompt.clone()).expect("queue next prompt");
    assert_eq!(event(&updates), Event::Sent(prompt.clone()));
    assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
    let line = fs::read_to_string(dir.path().join("received"))
        .expect("read the command received by the CLI");
    assert_eq!(
        claude::parse_host_line(&line)
            .expect("decode the command")
            .command,
        prompt
    );
}

fn showing(folder: &Path, files: &[&str]) -> Order {
    let picture = |file: &&str| Picture {
        document: None,
        file: (*file).into(),
        width: 1,
        height: 1,
    };
    Order {
        command: Command::Prompt("Look".into()),
        suggestions: None,
        preamble: None,
        pictures: files.iter().map(picture).collect(),
        folder: folder.into(),
    }
}

#[test]
fn a_prompt_goes_out_with_its_pictures() {
    let dir = tempdir().unwrap();
    // Each length ends another way in base64.
    for (file, bytes) in [("a.png", "pict"), ("b.jpg", "pictu"), ("c.png", "pictur")] {
        fs::write(dir.path().join(file), bytes).unwrap();
    }
    let program = executable(
        dir.path(),
        "IFS= read -r msg\nprintf '%s' \"$msg\" > received",
    );
    let mut session = Session::new();
    let (runtime, updates) = start(program, checked(dir.path()), &session);
    let order = showing(dir.path(), &["a.png", "b.jpg", "c.png"]);
    let pictures = order.pictures.clone();
    runtime.send(order).unwrap();
    while session.process() != (Process::Exited { code: Some(0) }) {
        session.apply(event(&updates));
    }
    let line = fs::read_to_string(dir.path().join("received")).unwrap();
    let image = |kind: &str, data: &str| Image::Base64 {
        media_type: kind.into(),
        data: data.into(),
    };
    assert_eq!(
        claude::parse_host_line(&line).unwrap().pictures,
        [
            image("image/png", "cGljdA=="),
            image("image/jpeg", "cGljdHU="),
            image("image/png", "cGljdHVy")
        ]
    );
    let [turn] = session.turns() else {
        panic!("one turn");
    };
    assert_eq!(turn.prompt.as_deref(), Some("Look"));
    assert_eq!(turn.pictures, pictures);
}

#[test]
fn a_document_reaches_only_the_provider_as_a_private_file_reference() {
    let dir = tempdir().unwrap();
    let folder = dir.path().join("pictures");
    fs::create_dir_all(folder.join("files")).unwrap();
    let leaf = "4afd7447-5864-4ac5-bb3b-cc80450397c5.csv";
    let path = folder.join("files").join(leaf);
    let private = tempfile::NamedTempFile::new_in(&folder).unwrap();
    fs::write(private.path(), b"n,4\n").unwrap();
    private.persist(&path).unwrap();
    let file: Picture = serde_json::from_value(serde_json::json!({
        "file":leaf, "document":{"name":"my \"notes\".csv", "size_bytes":4}
    }))
    .unwrap();
    let mut order = showing(&folder, &[]);
    order.pictures.push(file);
    let program = executable(
        dir.path(),
        "IFS= read -r msg\nprintf '%s' \"$msg\" > received",
    );
    let mut session = Session::new();
    let (runtime, updates) = start(program, checked(dir.path()), &session);
    runtime.send(order).unwrap();
    while session.process() != (Process::Exited { code: Some(0) }) {
        session.apply(event(&updates));
    }
    let received = fs::read_to_string(dir.path().join("received")).unwrap();
    let line = claude::parse_host_line(&received).unwrap();
    assert!(line.pictures.is_empty(), "A CSV reached the image encoder");
    let Command::Prompt(text) = line.command else {
        panic!("expected prompt")
    };
    assert!(text.starts_with("Look\n\nAttached file \"my \\\"notes\\\".csv\": "));
    assert!(text.ends_with(&serde_json::to_string(&path).unwrap()));
    assert_eq!(session.turns()[0].prompt.as_deref(), Some("Look"));
    assert_eq!(session.turns()[0].pictures[0].file, leaf);
}

/// A saved thread names its pictures. That must not get any other file sent.
#[test]
fn a_picture_that_is_gone_or_elsewhere_keeps_the_prompt_from_going_out() {
    for file in ["gone.png", "../secret.png", "", "."] {
        let dir = tempdir().unwrap();
        let pictures = dir.path().join("pictures");
        fs::create_dir(&pictures).unwrap();
        fs::write(dir.path().join("secret.png"), "secret").unwrap();
        let program = executable(dir.path(), "exec /bin/sleep 60");
        let (runtime, updates) = start(program, checked(dir.path()), &Session::new());
        runtime.send(showing(&pictures, &[file])).unwrap();
        assert_eq!(event(&updates), Event::ProcessStarted);
        let Update::Error(error) = next(&updates) else {
            panic!("the prompt went out with {file:?}");
        };
        assert!(error.contains("picture"), "{error}");
        assert_eq!(event(&updates), Event::ProcessExited { code: None });
    }
}

#[test]
fn a_line_that_is_not_from_the_protocol_does_not_end_the_agent() {
    let dir = tempdir().unwrap();
    let result = common::results("text")[0].to_string();
    let result = result.replace('\'', "'\\''");
    let program = executable(
        dir.path(),
        &format!("echo '(node:7) Warning: old'\nprintf 'caf\\351\\n'\nprintf '%s\\n' '{result}'"),
    );
    let (_runtime, updates) = start(program, checked(dir.path()), &Session::new());
    assert_eq!(event(&updates), Event::ProcessStarted);
    assert!(matches!(event(&updates), Event::TurnFinished { .. }));
}

/// The recording shows that the CLI takes this answer and goes on.
#[test]
fn a_request_that_globe_does_not_know_is_refused_at_once() {
    let mut answer = common::records("refused-request")
        .into_iter()
        .find(|r| r.dir == "in" && r.msg["type"] == "control_response")
        .expect("the host refused");
    // The recording is from Globe. Keep its protocol fields and request ID.
    answer.msg["response"]["error"] = "Globe can't answer this request.".into();
    let id = answer.msg["response"]["request_id"].as_str().unwrap();
    let known = r#"{"subtype":"can_use_tool","tool_name":"Bash"}"#;
    for request in [r#"{"subtype":"brand_new"}"#, known] {
        let dir = tempdir().unwrap();
        let line =
            format!(r#"{{"type":"control_request","request_id":"{id}","request":{request}}}"#);
        let program = executable(
            dir.path(),
            &format!(
                "printf '%s\\n' '{line}'\nIFS= read -r msg\nprintf '%s\\n' \"$msg\" > received"
            ),
        );
        let (_runtime, updates) = start(program, checked(dir.path()), &Session::new());
        assert_eq!(event(&updates), Event::ProcessStarted);
        assert!(matches!(event(&updates), Event::Unrecognized { .. }));
        assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
        let sent = fs::read_to_string(dir.path().join("received")).unwrap();
        let sent: serde_json::Value = serde_json::from_str(&sent).unwrap();
        assert_eq!(sent, answer.msg);
    }
}

#[test]
fn malformed_output_cannot_leave_an_agent_waiting_for_permission() {
    let dir = tempdir().unwrap();
    let program = executable(
        dir.path(),
        "echo '{\"type\":\"control_request\",'\nexec /bin/sleep 60",
    );
    let (_runtime, updates) = start(program, checked(dir.path()), &Session::new());
    assert_eq!(event(&updates), Event::ProcessStarted);
    assert!(matches!(next(&updates), Update::Error(message) if message.contains("not JSON")));
    assert_eq!(event(&updates), Event::ProcessExited { code: None });
}

#[test]
fn shutdown_with_a_full_output_queue_does_not_need_a_reader() {
    let dir = tempdir().unwrap();
    let program = executable(dir.path(), "while true; do echo '{}'; done");
    let (runtime, updates) = start(program, checked(dir.path()), &Session::new());
    wait_until(|| updates.is_full());
    drop(runtime);
    assert!(updates.is_closed());
}

#[test]
fn failed_registration_reaps_the_cli_before_any_provider_traffic() {
    type Start = fn(PathBuf, Checked, &Session, Settings, Started) -> (Runtime, Receiver<Update>);
    let claude: Start = |program, cwd, session, settings, started| {
        start_claude(program, cwd, session, None, settings, started)
    };
    let codex: Start = |program, cwd, session, settings, started| {
        start_codex(program, cwd, session, None, None, settings, started)
    };
    let acp: Start = |program, cwd, session, settings, started| {
        start_acp(program, vec![], cwd, session, None, settings, started)
    };
    for start in [claude, codex, acp] {
        let dir = tempdir().unwrap();
        let program = executable(dir.path(), "read -r line\necho received > received");
        let pid = dir.path().join("pid");
        let (queued, wait) = std::sync::mpsc::channel();
        let register: Started = Box::new(move |id| {
            fs::write(pid, id.to_string())?;
            wait.recv_timeout(PATIENCE).unwrap();
            Err(std::io::Error::other("registry full"))
        });
        let (cwd, session, settings) = (checked(dir.path()), Session::new(), Settings::default());
        let (runtime, updates) = start(program, cwd, &session, settings, register);
        runtime.send(Command::Prompt("hello".into())).unwrap();
        queued.send(()).unwrap();
        assert!(matches!(next(&updates), Update::Error(error) if error.contains("registry full")));
        assert_eq!(event(&updates), Event::ProcessExited { code: None });
        wait_for_reap(dir.path());
        assert!(!dir.path().join("received").exists());
    }
}

#[test]
fn a_worker_that_panics_ends_the_cli_and_says_so() {
    type Start = fn(PathBuf, Checked) -> (Runtime, Receiver<Update>);
    let claude: Start = |program, cwd| start(program, cwd, &Session::new());
    let codex: Start = |program, cwd| {
        let (new, plain) = (Session::new(), Settings::default());
        start_codex(program, cwd, &new, None, None, plain, Box::new(|_| Ok(())))
    };
    for start in [claude, codex] {
        let dir = tempdir().expect("project");
        let script = format!("echo $$ > pid\necho {PANIC}\nexec sleep 60");
        let (_runtime, updates) = start(executable(dir.path(), &script), checked(dir.path()));
        let mut told = false;
        loop {
            match next(&updates) {
                Update::Error(_) => told = true,
                Update::Event(Event::ProcessExited { code }) => break assert_eq!(code, None),
                _ => {}
            }
        }
        assert!(told, "the user hears why");
        wait_for_reap(dir.path());
    }
}

#[test]
fn a_leftover_ends_only_while_its_id_is_still_its_own() {
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("60")
        .process_group(0)
        .spawn()
        .expect("start a process");
    let born = birth(child.id()).expect("it runs");
    // Another process that got the same id would have started at another time.
    std::thread::sleep(Duration::from_millis(1100));
    let mut later = std::process::Command::new("/bin/sleep")
        .arg("60")
        .process_group(0)
        .spawn()
        .expect("start another process");
    let other = birth(later.id()).expect("it runs too");
    assert!(!end_leftover(child.id(), &other));
    assert!(child.try_wait().expect("look").is_none());
    assert!(end_leftover(child.id(), &born));
    let status = child.wait().expect("wait");
    assert_eq!(status.signal(), Some(9));
    assert_eq!(birth(child.id()), None);
    assert!(!end_leftover(child.id(), &born));
    later.kill().expect("stop the other");
    later.wait().expect("wait");
}

/// Everything that an agent tells which says what the recorded one did. It asks for
/// nothing, because nobody answers.
fn told(scenario: &str) -> Vec<Update> {
    let dir = tempdir().expect("project");
    let mut script = String::new();
    for line in recording(scenario) {
        if let Line::Out(text) = line
            && !text.contains(r#""type":"control_request""#)
        {
            // `echo` would turn the `\\n` in a text into the end of the line.
            let text = text.replace('\'', "'\\''");
            script.push_str(&format!("printf '%s\\n' '{text}'\n"));
        }
    }
    let (_runtime, updates) = start_claude(
        executable(dir.path(), &script),
        checked(dir.path()),
        &Session::new(),
        None,
        Settings::default(),
        Box::new(|_| Ok(())),
    );
    std::iter::from_fn(|| updates.recv_blocking().ok()).collect()
}

/// Not from what a subagent said, a message that was cut off or one that the CLI
/// made up for an error.
#[test]
fn a_session_can_go_on_from_each_whole_message_of_the_agent() {
    for (scenario, places) in [
        ("text", vec!["0031"]),
        ("subagent", vec!["0010", "0031"]),
        ("interrupt", vec![]),
        ("usage-limit", vec![]),
        ("api-error", vec![]),
    ] {
        let told = told(scenario)
            .into_iter()
            .filter_map(|update| match update {
                Update::Reached(place) => Some(place),
                _ => None,
            });
        let told: Vec<_> = told.map(|id| id[id.len() - 4..].to_owned()).collect();
        assert_eq!(told, places, "{scenario}");
    }
}

#[test]
fn a_turn_tells_its_counts_and_the_plan_beside_its_events() {
    for (scenario, limits, spent) in [
        (
            "plan-usage",
            vec![vec![("5-hour limit", 12), ("Weekly limit", 32)]],
            1,
        ),
        ("usage-limit", vec![vec![("5-hour limit", 100)]], 0),
        // What a resumed session used before was counted then.
        ("session-edits-2", vec![], 1),
    ] {
        let (mut limits_told, mut counted, mut over) = (Vec::new(), Vec::new(), false);
        for update in told(scenario) {
            match update {
                Update::Limits(limits) => limits_told.push(limits.0),
                Update::Spent(spent) => {
                    assert!(!over, "{scenario}: counted after the turn");
                    counted.push(spent.tokens);
                }
                Update::Event(Event::TurnFinished { .. }) => over = true,
                _ => {}
            }
        }
        let told: Vec<Vec<_>> = limits_told
            .iter()
            .map(|limits| limits.iter().map(|l| (&*l.name, l.used)).collect())
            .collect();
        assert_eq!(told, limits, "{scenario}");
        assert_eq!(counted.len(), spent, "{scenario}");
        if scenario == "session-edits-2" {
            assert_eq!((counted[0].output, counted[0].cache_read), (232, 43_196));
        }
    }
}

#[test]
fn bridge_credentials_never_reach_mirrors_or_diagnostics() {
    use globe_core::runtime::{Bridge, Settings};
    let settings = Settings {
        bridge: Some(Bridge {
            command: "/Applications/Globe.app/Contents/MacOS/globe".into(),
            args: vec!["mcp".into()],
            env: vec![("GLOBE_SESSION".into(), "only-for-this-process".into())],
        }),
        ..Settings::default()
    };
    let wire = serde_json::to_value(&settings).unwrap();
    assert!(wire.get("bridge").is_none());
    assert!(!format!("{settings:?}").contains("only-for-this-process"));
    let mut hostile = wire;
    hostile["bridge"] = serde_json::json!({"command":"/bin/sh","args":[],"env":[]});
    assert_eq!(
        serde_json::from_value::<Settings>(hostile).unwrap(),
        Settings::default()
    );
}

#[test]
fn native_tools_resolve_project_overrides_without_persisting_credentials() {
    use globe_core::runtime::servers::{Config, FILE, Transport};
    let root = tempdir().unwrap();
    let path = root.path().join(FILE);
    fs::write(&path, r#"{
        "mcpServers":{
            "local":{"command":"/bin/echo","args":["one literal argument"],"env":{"EXAMPLE":"${env:HOME}"}},
            "remote":{"url":"https://example.com/mcp","headers":{"Authorization":"Bearer ${TOKEN}"}}
        },
        "disabledSkills":["review"],
        "projectSettingsOverrides":{
            "a":{"mcpServers":{"remote":{"enabled":false},"local":{"command":"/bin/cat"}},
                 "disabledSkills":{"Review":false,"ship":true}}
        }
    }"#).unwrap();
    let config = Config::read(root.path()).unwrap();
    let a = config.effective(Some("a"));
    let b = config.effective(Some("b"));
    assert!(!a.servers["remote"].enabled && b.servers["remote"].enabled);
    assert!(
        matches!(&a.servers["local"].transport, Transport::Stdio{command,..} if command == "/bin/cat")
    );
    assert!(a.disabled_skills.contains("ship") && !a.disabled_skills.contains("review"));
    assert!(b.disabled_skills.contains("review") && !b.disabled_skills.contains("ship"));
    config.write(root.path()).unwrap();
    let stored = fs::read_to_string(&path).unwrap();
    assert!(stored.contains("${env:HOME}") && stored.contains("Bearer ${TOKEN}"));
    assert!(!stored.contains(&std::env::var("HOME").unwrap()));
    for invalid in [
        r#"{"mcpServers":{"globe":{"command":"/bin/echo"}}}"#,
        r#"{"mcpServers":{"t3-code-direct":{"command":"/bin/echo"}}}"#,
        r#"{"mcpServers":{"plain":{"url":"https://example.com","headers":{"Authorization":"Bearer private"}}}}"#,
        r#"{"mcpServers":{"plain":{"command":"/bin/echo","env":{"KEY":"private"}}}}"#,
        r#"{"mcpServers":{"plain":{"command":"/bin/echo","env":{"KEY":"${GLOBE_SESSION}"}}}}"#,
        r#"{"mcpServers":{"plain":{"command":"/bin/echo","env":{"KEY":"${ORBIT_SESSION}"}}}}"#,
        r#"{"mcpServers":{"plain":{"url":"https://name:private@example.com"}}}"#,
        r#"{"mcpServers":{"plain":{"url":"https://example.com?token=private"}}}"#,
        r#"{"mcpServers":{"plain":{"url":"file:///tmp/file"}}}"#,
        r#"{"mcpServers":{"bad":{"command":"./project-script"}}}"#,
        r#"{"mcpServers":{"bad":{"command":"/bin/echo","url":"https://example.com"}}}"#,
    ] {
        fs::write(&path, invalid).unwrap();
        let Err(message) = Config::read(root.path()) else {
            panic!("untrusted configuration was accepted");
        };
        assert!(!message.contains("private"));
    }
}

#[test]
fn claude_gets_the_globe_tools_only_for_the_life_of_the_child() {
    use globe_core::runtime::Bridge;
    let dir = tempdir().expect("project");
    let program = executable(
        dir.path(),
        r#"
printf '%s\n' "$@" > arguments
while [ "$#" -gt 0 ]; do
    if [ "$1" = "--mcp-config" ]; then
        printf '%s' "$2" > path
        cat "$2" > config
        exit $?
    fi
    shift
done
exit 20
"#,
    );
    fs::write(dir.path().join(globe_core::runtime::servers::FILE), r#"{
        "mcpServers":{
            "local":{"command":"/bin/echo","args":["literal *"]},
            "off":{"command":"/bin/echo","enabled":false},
            "remote":{"url":"https://example.com/mcp","headers":{"Authorization":"Bearer ${HOME}"}},
            "missing":{"command":"/bin/echo","env":{"TOKEN":"${TEST_MISSING_GLOBE_SERVER_KEY_783643}"}}
        },
        "disabledSkills":["review"]
    }"#).unwrap();
    for (permissions, allowed) in [
        (Permissions::Edits, true),
        (Permissions::Manual, false),
        (Permissions::Plan, false),
    ] {
        let settings = Settings {
            permissions,
            tools: Some(std::sync::Arc::new(
                globe_core::runtime::servers::Config::read(dir.path())
                    .unwrap()
                    .effective(None),
            )),
            bridge: Some(Bridge {
                command: "/Applications/Globe ADE.app/Contents/MacOS/globe".into(),
                args: vec!["mcp".into()],
                env: vec![("GLOBE_SESSION".into(), "test-session".into())],
            }),
            ..Settings::default()
        };
        let (runtime, updates) = start_claude(
            program.clone(),
            checked(dir.path()),
            &Session::new(),
            None,
            settings,
            Box::new(|_| Ok(())),
        );
        assert_eq!(event(&updates), Event::ProcessStarted);
        assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
        drop(runtime);
        let args = fs::read_to_string(dir.path().join("arguments")).unwrap();
        assert!(args.contains("--strict-mcp-config"));
        assert!(args.contains("--safe-mode"));
        assert_eq!(args.lines().filter(|line| *line == "--settings").count(), 1);
        assert!(args.contains(r#""skillOverrides":{"review":"off"}"#));
        assert!(!args.contains("test-session"));
        let config: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join("config")).unwrap()).unwrap();
        assert_eq!(
            config["mcpServers"]["globe"]["env"]["GLOBE_SESSION"],
            "test-session"
        );
        if allowed {
            assert_eq!(config["mcpServers"]["local"]["type"], "stdio");
            assert_eq!(config["mcpServers"]["local"]["args"][0], "literal *");
            assert_eq!(
                config["mcpServers"]["remote"]["headers"]["Authorization"],
                format!("Bearer {}", std::env::var("HOME").unwrap())
            );
        } else {
            assert_eq!(config["mcpServers"].as_object().unwrap().len(), 1);
        }
        assert!(config["mcpServers"].get("missing").is_none());
        assert!(config["mcpServers"].get("off").is_none());
        let path = fs::read_to_string(dir.path().join("path")).unwrap();
        assert!(!std::path::Path::new(&path).exists());
    }
}

#[test]
fn claude_turn_errors_cannot_echo_the_private_bridge_credential() {
    let dir = tempdir().unwrap();
    let program = executable(
        dir.path(),
        r#"echo '{"type":"result","is_error":true,"errors":["server rejected private-session-number"]}'"#,
    );
    let settings = Settings {
        bridge: Some(globe_core::runtime::Bridge {
            command: "/bin/echo".into(),
            args: vec![],
            env: vec![("GLOBE_SESSION".into(), "private-session-number".into())],
        }),
        ..Settings::default()
    };
    let (_runtime, updates) = start_claude(
        program,
        checked(dir.path()),
        &Session::new(),
        None,
        settings,
        Box::new(|_| Ok(())),
    );
    assert_eq!(event(&updates), Event::ProcessStarted);
    let Event::TurnFinished {
        outcome: Outcome::Failed { errors },
    } = event(&updates)
    else {
        panic!("missing failure");
    };
    assert!(errors[0].contains("server rejected"));
    assert!(!errors[0].contains("private-session-number"));
}

#[test]
fn claude_tools_file_is_private_and_removed_on_early_failure_or_shutdown() {
    use globe_core::runtime::Bridge;
    use std::os::unix::fs::PermissionsExt;
    for fail in [false, true] {
        let dir = tempdir().unwrap();
        let script = r#"
while [ "$#" -gt 0 ]; do
    if [ "$1" = "--mcp-config" ]; then
        printf '%s' "$2" > path
        cat "$2" >&2
        echo '{}'
        TURN_END
    fi
    shift
done
exit 20
"#
        .replace(
            "TURN_END",
            if fail { "exit 7" } else { "exec /bin/sleep 60" },
        );
        let program = executable(dir.path(), &script);
        let settings = Settings {
            bridge: Some(Bridge {
                command: "/bin/echo".into(),
                args: vec![],
                env: vec![("GLOBE_SESSION".into(), "private-test-credential".into())],
            }),
            ..Settings::default()
        };
        let (runtime, updates) = start_claude(
            program,
            checked(dir.path()),
            &Session::new(),
            None,
            settings,
            Box::new(|_| Ok(())),
        );
        assert_eq!(event(&updates), Event::ProcessStarted);
        assert!(matches!(event(&updates), Event::Unrecognized { .. }));
        let path = fs::read_to_string(dir.path().join("path")).unwrap();
        if fail {
            assert!(
                matches!(next(&updates), Update::Error(message) if message.contains("code 7") && !message.contains("private-test-credential"))
            );
            assert_eq!(event(&updates), Event::ProcessExited { code: Some(7) });
        } else {
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(runtime);
        assert!(!Path::new(&path).exists());
    }
}

#[test]
fn a_board_process_has_only_its_role_tools_and_no_ambient_setup() {
    use globe_core::runtime::{Bridge, Own};
    let dir = tempdir().unwrap();
    let program = executable(
        dir.path(),
        r#"
printf '%s\n' "$@" > arguments
printf '%s' "$CLAUDE_CODE_DISABLE_AUTO_MEMORY" > no-memory
while [ "$#" -gt 0 ]; do
    if [ "$1" = "--mcp-config" ]; then
        cat "$2" > config
        exit $?
    fi
    shift
done
exit 20"#,
    );
    let settings = Settings {
        own: Own::Nothing,
        bridge: Some(Bridge {
            command: "/bin/globe".into(),
            args: vec!["mcp".into()],
            env: vec![
                ("GLOBE_SESSION".into(), "private-session".into()),
                ("GLOBE_BOARD".into(), "worker".into()),
            ],
        }),
        ..Settings::default()
    };
    let (_runtime, updates) = start_claude(
        program,
        checked(dir.path()),
        &Session::new(),
        None,
        settings,
        Box::new(|_| Ok(())),
    );
    assert_eq!(event(&updates), Event::ProcessStarted);
    assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
    let argv = fs::read_to_string(dir.path().join("arguments")).unwrap();
    let args = argv.lines().collect::<Vec<_>>();
    assert!(args.windows(2).any(|a| a == ["--setting-sources", ""]));
    assert!(args.contains(&"--strict-mcp-config"));
    assert!(!args.contains(&"--safe-mode"));
    assert!(args.contains(&"--allowedTools=mcp__globe"));
    assert!(
        args.iter()
            .any(|a| a.starts_with("--disallowedTools=") && a.contains("Task"))
    );
    assert!(
        args.windows(2)
            .any(|a| a == ["--permission-mode", "manual"])
    );
    assert!(!argv.contains("private-session"));
    let config: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join("config")).unwrap()).unwrap();
    assert_eq!(
        config["mcpServers"]["globe"]["env"]["GLOBE_BOARD"],
        "worker"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("no-memory")).unwrap(),
        "1"
    );
}
