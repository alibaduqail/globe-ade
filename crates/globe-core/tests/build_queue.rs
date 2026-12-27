//! `scripts/build-queue` between real Cargos and a compiler that waits when told to.

#![allow(clippy::disallowed_methods)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

/// A queue of its own, which no other build on this computer knows.
struct Queue {
    dir: TempDir,
}

impl Queue {
    fn new() -> Self {
        let queue = Self {
            dir: tempfile::tempdir().expect("folder"),
        };
        fs::create_dir(queue.path("queue")).expect("folder of the queue");
        fs::copy(script(), queue.path("queue/queue")).expect("copy the queue");
        // It says which crate it was asked for, and compiles it once it may.
        globe_testing::script(
            &queue.path("rustc"),
            r#"#!/bin/sh
case "$*" in
  *"--crate-name build_"*)
    name=${CARGO_PKG_NAME}
    touch "$HERE/$name-started"
    while ! test -e "$HERE/$name-may-end"; do kill -0 $PPID || exit 1; sleep 0.02; done ;;
esac
exec rustc "$@"
"#,
        );
        queue
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn build(&self, name: &str) -> Child {
        let project = self.path(name);
        fs::create_dir_all(project.join("src")).expect("project");
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n"
        );
        fs::write(project.join("Cargo.toml"), manifest).expect("manifest");
        fs::write(project.join("src/main.rs"), "fn main() {}\n").expect("source");
        Command::new(env!("CARGO"))
            .args(["build", "--quiet", "--offline"])
            .current_dir(&project)
            .env("HERE", self.dir.path())
            .env("RUSTC", self.path("rustc"))
            .env("RUSTC_WRAPPER", self.path("queue/queue"))
            .env("CARGO_TARGET_DIR", project.join("target"))
            .env_remove("BUILD_QUEUE")
            .stdin(Stdio::null())
            .spawn()
            .expect("start Cargo")
    }

    fn started(&self, name: &str) -> bool {
        self.path(&format!("{name}-started")).exists()
    }

    fn until_started(&self, name: &str) {
        self.until(name, || self.started(name));
    }

    fn until(&self, what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "{what}: {}",
                self.list()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn let_end(&self, name: &str) {
        fs::write(self.path(&format!("{name}-may-end")), "").expect("write");
    }

    fn list(&self) -> String {
        let output = Command::new(self.path("queue/queue")).output();
        String::from_utf8(output.expect("list the builds").stdout).expect("text")
    }
}

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/build-queue")
}

#[test]
fn a_third_build_waits_until_one_ends_or_is_stopped() {
    let queue = Queue::new();
    let mut first = queue.build("build_a");
    queue.until_started("build_a");
    let mut second = queue.build("build_b");
    queue.until_started("build_b");
    let mut third = queue.build("build_c");
    queue.until("wait", || queue.list().contains("Waiting: 1\n"));
    let mut fourth = queue.build("build_d");
    queue.until("wait", || queue.list().contains("Waiting: 2\n"));
    // Two looks for a free turn, once a second.
    thread::sleep(Duration::from_millis(2500));
    assert!(queue.list().starts_with("Building: 2 of 2\n"));
    assert!(!queue.started("build_c") && !queue.started("build_d"));

    queue.let_end("build_a");
    assert!(first.wait().expect("Cargo").success());
    queue.until_started("build_c");
    assert!(!queue.started("build_d"));

    // Nobody gives back the turn of a build that was killed.
    second.kill().expect("kill");
    second.wait().expect("Cargo");
    queue.until_started("build_d");
    for name in ["build_c", "build_d"] {
        queue.let_end(name);
    }
    assert!(third.wait().expect("Cargo").success());
    assert!(fourth.wait().expect("Cargo").success());
}

#[test]
fn a_queue_that_can_not_work_holds_nothing_up() {
    let queue = Queue::new();
    fs::write(queue.path("queue/building"), "not a folder").expect("write");
    let mut build = queue.build("build_a");
    queue.until_started("build_a");
    queue.let_end("build_a");
    assert!(build.wait().expect("Cargo").success());
}

#[test]
fn installing_changes_one_line_and_uninstalling_takes_it_back() {
    for (before, expected) in [
        ("", "[build]\n@"),
        (
            "[net]\noffline = true\n",
            "[net]\noffline = true\n\n[build]\n@",
        ),
        ("[build]\njobs = 4\n", "[build]\n@jobs = 4\n"),
    ] {
        let home = tempfile::tempdir().expect("folder");
        let config = home.path().join("config.toml");
        if !before.is_empty() {
            fs::write(&config, before).expect("write");
        }
        let run = |task: &str| {
            let status = Command::new(script())
                .arg(task)
                .env("CARGO_HOME", home.path())
                .stdout(Stdio::null())
                .status();
            assert!(status.expect("run").success());
            fs::read_to_string(&config).unwrap_or_default()
        };
        let queue = home.path().join("build-queue/queue");
        let line = format!("rustc-wrapper = '{}'\n", queue.display());
        let expected = expected.replace('@', &line);
        assert_eq!(run("install"), expected);
        assert_eq!(run("install"), expected);
        assert_eq!(fs::read(&queue).ok(), fs::read(script()).ok());
        assert_eq!(run("uninstall").trim_end(), before.trim_end());
        // A build that is still running starts its compilers through it.
        assert!(queue.exists());
    }
}

#[test]
fn another_wrapper_stays() {
    let home = tempfile::tempdir().expect("folder");
    let config = home.path().join("config.toml");
    let theirs = "[build]\nrustc-wrapper = \"sccache\"\n";
    fs::write(&config, theirs).expect("write");
    let status = Command::new(script())
        .arg("install")
        .env("CARGO_HOME", home.path())
        .stderr(Stdio::null())
        .status();
    assert!(!status.expect("run").success());
    assert_eq!(fs::read_to_string(&config).expect("config"), theirs);
}
