// Fixtures write plain files. See `clippy.toml`.
#![allow(clippy::disallowed_methods)]

mod common;

use std::fs;
use std::os::unix::fs::DirBuilderExt;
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
    Kit, Order, PANIC, Permissions, Runtime, Settings, Tools, Update, start_claude, start_codex,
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
        Default::default(),
        Box::new(|_| ()),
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
            Update::Spent(_) | Update::Limits(_) | Update::Reached(_) => {}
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
            Default::default(),
            Box::new(|_| ()),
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
        let rules = rules.filter(|rules| !rules.is_null());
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
    let started = Box::new(|_| ());
    let (runtime, updates) = start_claude(
        program,
        checked(dir),
        &Session::new(),
        None,
        settings,
        Kit::default(),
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
            Update::Spent(_) | Update::Limits(_) | Update::Reached(_) => {}
        }
    };
    assert!(
        error.contains("did not take this project’s instructions"),
        "{error}"
    );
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
    if [ "$1" = '--settings' ]; then
        cp "$2" settings-copy
        ls -l "$2" > settings-mode
    fi
    shift
done
IFS= read -r line
printf '%s' "$line" > first
"#,
    );
    let own = serde_json::json!({
        "env": {"MY_KEY": "own-secret", "CLAUDE_EFFORT": "max"},
        "permissions": {"deny": ["Read(./.env)"], "ask": ["Bash(rm *)"]},
        "hooks": {"Stop": []},
        "outputStyle": "Loud",
    });
    let own_settings = dir.path().join("settings.json");
    fs::write(&own_settings, own.to_string()).expect("the user's settings");
    fs::write(dir.path().join("CLAUDE.md"), "Use tabs").expect("instructions");
    let kit = Kit {
        instructions: "private instructions".into(),
        tools: Some(Tools {
            program: "/bin/globe".into(),
            args: vec!["board".into()],
            env: vec![("GLOBE_BOARD_KEY".into(), "secret-value".into())],
        }),
        delegates: true,
        folder: private(dir.path()),
        own_settings,
    };
    assert!(!format!("{kit:?}").contains("secret-value"));
    assert!(!format!("{kit:?}").contains("private instructions"));
    let (_runtime, updates) = start_claude(
        program,
        checked(dir.path()),
        &Session::new(),
        None,
        Settings {
            instructions: true,
            ..Settings::default()
        },
        kit,
        Box::new(|_| ()),
    );
    assert_eq!(event(&updates), Event::ProcessStarted);
    assert_eq!(event(&updates), Event::ProcessExited { code: Some(0) });
    let args = fs::read_to_string(dir.path().join("args")).expect("arguments");
    assert!(!args.contains("secret-value"));
    assert!(!args.contains("private instructions"));
    // The project's come along in the same line, because only one counts.
    let first = fs::read(dir.path().join("first")).expect("first line");
    let first: serde_json::Value = serde_json::from_slice(&first).expect("a line");
    let told = first["request"]["appendSystemPrompt"].as_str();
    let told = told.expect("instructions");
    assert!(told.starts_with("private instructions\n\n"), "{told}");
    assert!(told.contains("Use tabs"), "{told}");
    assert!(args.contains("--allowedTools=mcp__globe"));
    // The user's own settings count, but for what isn't theirs alone to decide.
    assert!(!args.contains("own-secret"));
    let copy = fs::read(dir.path().join("settings-copy")).expect("settings copy");
    let settings: serde_json::Value = serde_json::from_slice(&copy).expect("settings JSON");
    assert_eq!(settings["env"], serde_json::json!({"MY_KEY": "own-secret"}));
    assert_eq!(settings["permissions"]["deny"][0], "Read(./.env)");
    let asks = settings["permissions"]["ask"].as_array().expect("rules");
    assert_eq!(asks[0], "Bash(rm *)");
    assert!(asks.contains(&"Bash(git push *)".into()));
    assert!(settings.get("hooks").is_none() && settings.get("outputStyle").is_none());
    let mode = fs::read_to_string(dir.path().join("settings-mode")).expect("mode");
    assert!(mode.starts_with("-rw-------"), "{mode}");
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
            own_settings: PathBuf::new(),
        };
        let (runtime, updates) = start_claude(
            program,
            checked(dir.path()),
            &Session::new(),
            None,
            Settings::default(),
            kit,
            Box::new(|_| ()),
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
            "{BURST}printf '%s\\n' '{result}'\n(while :; do echo; sleep 0.05; done) &\necho $! > pid\ntouch done\nexit 17"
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
         while [ ! -e ready ]; do sleep 0.01; done",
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
        file: (*file).into(),
        width: 1,
        height: 1,
    };
    Order {
        command: Command::Prompt("Look".into()),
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
    let answer = common::records("refused-request")
        .into_iter()
        .find(|r| r.dir == "in" && r.msg["type"] == "control_response")
        .expect("the host refused");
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
fn a_worker_that_panics_ends_the_cli_and_says_so() {
    type Start = fn(PathBuf, Checked) -> (Runtime, Receiver<Update>);
    let claude: Start = |program, cwd| start(program, cwd, &Session::new());
    let codex: Start = |program, cwd| {
        let (new, plain) = (Session::new(), Settings::default());
        start_codex(
            program,
            cwd,
            &new,
            None,
            None,
            plain,
            Kit::default(),
            Box::new(|_| ()),
        )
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
        Kit::default(),
        Box::new(|_| ()),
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
