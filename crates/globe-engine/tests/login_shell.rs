//! A prompt sent before the user's shell has said where their tools are.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;

use common::{RESULT, replay};
use globe_core::login_shell;
use globe_engine::{
    engine::{Engine, Space},
    history::Record,
    models::Model,
    thread::Action,
};
use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const TEXT: &str = include_str!("../../../fixtures/claude-code/text.jsonl");
const FOLDER: &str = "GLOBE_TEST_SHELL_FOLDER";

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < deadline, "still not: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Not a test by itself. The one below runs it with a slow shell.
#[test]
#[ignore = "run by the test below"]
fn globe() {
    let folder = PathBuf::from(env::var_os(FOLDER).expect("started by the test below"));
    let project = folder.join("project");
    let engine = Engine::new(None);
    engine.set_spaces(vec![Space {
        root: project.clone(),
        name: "project".into(),
        symbol: "P".into(),
        colors: (0, 0),
        model: Model::default(),
        instructions: None,
    }]);
    login_shell::learn();
    let thread = engine.adopt(Record::new(project.clone()), Model::default());
    let _ = thread.desk(Action::Submit("What is a git worktree?".into()));
    assert!(thread.read(|thread| thread.error().is_none() && thread.agent().is_none()));

    fs::write(folder.join("answer"), "").unwrap();
    wait_until("the reply", || {
        thread.read(|thread| {
            let turns = thread.record().session.turns();
            turns.iter().any(|turn| !turn.items.is_empty())
        })
    });
    assert!(project.join("mine").exists());
    engine.shutdown();
}

#[test]
fn a_prompt_waits_for_the_users_shell() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    for folder in ["project/bin", "tools"] {
        fs::create_dir_all(home.join(folder)).unwrap();
    }
    let script = globe_testing::script;
    let reply = replay(TEXT, &[RESULT]).replacen('\n', "\ntouch mine\n", 1);
    script(&home.join("tools/claude"), &reply);
    // A cloned project can't answer in its place.
    script(&home.join("project/bin/claude"), "#!/bin/sh\nexit 1\n");
    let shell = home.join("shell");
    script(
        &shell,
        "#!/bin/sh
        while [ ! -e \"$HOME/answer\" ]; do kill -0 $PPID || exit 1; /bin/sleep 0.02; done
        export PATH=\"$HOME/project/bin:$HOME/tools:$PATH\"
        for last; do :; done
        eval \"$last\"\n",
    );
    let output = Command::new(env::current_exe().unwrap())
        .args(["--ignored", "--exact", "globe"])
        .env(FOLDER, &home)
        .env("HOME", &home)
        .env("SHELL", &shell)
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}
