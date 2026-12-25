// Fixtures write plain files. See `clippy.toml`.
#![allow(clippy::disallowed_methods)]

mod common;

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_channel::Receiver;
use async_io::{Timer, block_on};
use common::{Line, recording, replay, transcript};
use futures_lite::future::FutureExt;
use globe_core::claude;
use globe_core::git::{Checked, Workspace};
use globe_core::runtime::{Kit, Permissions, Runtime, Settings, Tools, Update, start_claude};
use globe_core::session::{Command, Diagnostics, Event, Outcome, Session};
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
        resume,
        Settings::default(),
        Default::default(),
    )
}

/// A folder in `parent` that only this user can enter, as a kit needs.
fn private(parent: &Path) -> PathBuf {
    let folder = parent.join("kit");
    let made = fs::DirBuilder::new().mode(0o700).create(&folder);
    made.expect("private folder");
    folder
}

fn checked(project: &Path) -> Checked {
    Workspace::Project(project.into())
        .check()
        .expect("check project")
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
    assert!(args.contains(&"--setting-sources") && args.contains(&"--strict-mcp-config"));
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
        (Permissions::Manual, "manual"),
        (Permissions::Auto, "auto"),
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
            },
            Default::default(),
        );
        assert_eq!(event(&updates), Event::ProcessStarted);
        assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
        let args = fs::read_to_string(dir.path().join("args")).expect("read CLI arguments");
        let args: Vec<_> = args.lines().collect();
        assert!(args.windows(2).any(|a| a == ["--model", "opus"]));
        assert!(args.windows(2).any(|a| a == ["--effort", "xhigh"]));
        assert!(args.windows(2).any(|a| a == ["--permission-mode", mode]));
        let rules = args.windows(2).find(|a| a[0] == "--settings").map(|a| {
            let rules: serde_json::Value = serde_json::from_str(a[1]).expect("settings");
            rules["permissions"]["ask"].clone()
        });
        let ask = serde_json::json!([
            "Bash(git push)",
            "Bash(git push *)",
            "Bash(git -C * push)",
            "Bash(git -C * push *)",
            "Bash(git -c * push)",
            "Bash(git -c * push *)",
            "Bash(gh pr merge *)",
        ]);
        assert_eq!(rules, (permissions != Permissions::Bypass).then_some(ask));
    }
}

#[test]
fn claude_receives_private_board_configuration() {
    let dir = tempdir().expect("project");
    let program = executable(
        dir.path(),
        r#"
printf '%s\n' "$@" > args
printf '%s' "$CLAUDE_CODE_DISABLE_AUTO_MEMORY" > memory
while [ "$#" -gt 0 ]; do
    if [ "$1" = '--mcp-config' ]; then
        printf '%s' "$2" > config-path
        cp "$2" config-copy
        ls -l "$2" > config-mode
    fi
    if [ "$1" = '--append-system-prompt-file' ]; then
        printf '%s' "$2" > instructions-path
        cp "$2" instructions-copy
        ls -l "$2" > instructions-mode
    fi
    shift
done
"#,
    );
    let kit = Kit {
        instructions: "private instructions".into(),
        tools: Some(Tools {
            program: "/bin/globe".into(),
            args: vec!["board".into()],
            env: vec![("GLOBE_BOARD_KEY".into(), "secret-value".into())],
        }),
        delegates: true,
        folder: private(dir.path()),
    };
    assert!(!format!("{kit:?}").contains("secret-value"));
    assert!(!format!("{kit:?}").contains("private instructions"));
    let (_runtime, updates) = start_claude(
        program,
        checked(dir.path()),
        &Session::new(),
        None,
        Settings::default(),
        kit,
    );
    assert_eq!(event(&updates), Event::ProcessStarted);
    assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
    let args = fs::read_to_string(dir.path().join("args")).expect("arguments");
    assert!(!args.contains("secret-value"));
    assert!(!args.contains("private instructions"));
    assert_eq!(
        fs::read_to_string(dir.path().join("instructions-copy")).unwrap(),
        "private instructions"
    );
    assert!(
        fs::read_to_string(dir.path().join("instructions-mode"))
            .unwrap()
            .starts_with("-rw-------")
    );
    let instructions_path = fs::read_to_string(dir.path().join("instructions-path")).unwrap();
    assert!(!Path::new(&instructions_path).exists());
    assert!(args.contains("--allowedTools=mcp__globe"));
    assert!(args.contains("--disallowedTools=Task,SendMessage,ListAgents"));
    assert_eq!(
        fs::read_to_string(dir.path().join("memory")).expect("memory flag"),
        "1"
    );
    let config: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join("config-copy")).expect("config copy"))
            .expect("config JSON");
    assert_eq!(
        config["mcpServers"]["globe"]["env"]["GLOBE_BOARD_KEY"],
        "secret-value"
    );
    let mode = fs::read_to_string(dir.path().join("config-mode")).expect("mode");
    assert!(mode.starts_with("-rw-------"), "{mode}");
    let path = fs::read_to_string(dir.path().join("config-path")).expect("config path");
    assert!(!Path::new(&path).exists());
}

#[test]
fn the_files_of_a_kit_go_however_the_cli_ends() {
    let left = |folder: &Path| fs::read_dir(folder).expect("kit folder").count();
    for ending in ["exit 0", "kill -KILL $$", "stop", "close", "missing"] {
        let dir = tempdir().expect("project");
        let folder = private(dir.path());
        let last = match ending {
            "stop" | "close" => "exec /bin/sleep 30",
            ending => ending,
        };
        let program = executable(dir.path(), &format!("read -r prompt\n{last}"));
        let program = match ending {
            "missing" => dir.path().join("missing"),
            _ => program,
        };
        let kit = Kit {
            instructions: "private instructions".into(),
            tools: Some(Tools {
                program: "/bin/globe".into(),
                args: Vec::new(),
                env: Vec::new(),
            }),
            delegates: false,
            folder: folder.clone(),
        };
        let (runtime, updates) = start_claude(
            program,
            checked(dir.path()),
            &Session::new(),
            None,
            Settings::default(),
            kit,
        );
        if ending != "missing" {
            assert_eq!(event(&updates), Event::ProcessStarted);
            assert_eq!(left(&folder), 2, "{ending}");
            runtime.send(Command::Prompt("go".into())).expect("send");
        }
        if ending == "stop" {
            runtime.send(Command::Interrupt).expect("stop");
        }
        if ending == "close" {
            drop(runtime);
        } else {
            while !matches!(next(&updates), Update::Event(Event::ProcessExited { .. })) {}
        }
        assert_eq!(left(&folder), 0, "{ending}");
    }
}

#[test]
fn a_note_goes_to_claude_once_ahead_of_the_next_prompt() {
    let dir = tempdir().expect("project");
    let program = executable(
        dir.path(),
        "for i in 1 2; do IFS= read -r msg; printf '%s\\n' \"$msg\" >> received; done",
    );
    let mut session = Session::new();
    let (runtime, updates) = start(program, checked(dir.path()), &session);
    runtime.note("old memory".into());
    runtime.note("new memory".into());
    session.apply(event(&updates));
    for text in ["first", "second"] {
        let prompt = Command::Prompt(text.into());
        runtime.send(prompt.clone()).expect("send");
        let sent = event(&updates);
        assert_eq!(sent, Event::Sent(prompt));
        session.apply(sent);
    }
    assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
    let received = fs::read_to_string(dir.path().join("received")).expect("CLI input");
    let content: Vec<_> = received
        .lines()
        .map(|line| {
            let line: serde_json::Value = serde_json::from_str(line).expect("JSON");
            line["message"]["content"].clone()
        })
        .collect();
    assert_eq!(
        content,
        [
            serde_json::json!([{"type":"text","text":"new memory"},{"type":"text","text":"first"}]),
            serde_json::json!("second"),
        ]
    );
    let shown = format!("{session:?}");
    assert!(shown.contains("first") && !shown.contains("memory"));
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
    let program = executable(dir.path(), "exec /bin/sleep 30");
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
    let (runtime, updates) = start(program, checked(dir.path()), &Session::new());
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
    let (runtime, updates) = start(program, checked(dir.path()), &Session::new());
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
    let (_runtime, updates) = start(program, checked(dir.path()), &Session::new());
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
         while [ ! -e ready ]; do sleep 0.01; done",
    );
    let (_runtime, updates) = start(program, checked(dir.path()), &Session::new());
    assert_eq!(event(&updates), Event::ProcessStarted);
    assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
    fs::remove_file(dir.path().join("hold")).unwrap();
    wait_until(3, || dir.path().join("released").exists());
}

#[test]
fn drop_stops_the_group_even_while_the_pipe_is_full() {
    let dir = tempdir().unwrap();
    let program = executable(dir.path(), "/bin/sleep 30 &\necho $$ $! > pids\nwait");
    let (runtime, updates) = start(program, checked(dir.path()), &Session::new());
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
    check_expired_answer(|e| matches!(e, Event::RequestWithdrawn { .. }));
}

#[test]
fn a_turn_ending_without_a_withdrawal_also_expires_the_answer() {
    check_expired_answer(|e| matches!(e, Event::TurnFinished { .. }));
}

fn check_expired_answer(closes: impl Fn(&Event) -> bool) {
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
    wait_until(3, || {
        updates.is_full() && dir.path().join("expired").exists()
    });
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

#[test]
fn malformed_output_cannot_leave_an_agent_waiting_for_permission() {
    let dir = tempdir().unwrap();
    let program = executable(dir.path(), "echo 'not a JSON line'\nexec /bin/sleep 30");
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
    wait_until(3, || updates.is_full());
    drop(runtime);
    assert!(updates.is_closed());
}
