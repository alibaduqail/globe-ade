//! `scripts/check-on-github.py` against a stand-in for `gh`. Work is called done on its
//! word, so it may never say that a change passed when nothing checked it.

#![allow(clippy::disallowed_methods)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;

const SCRIPT: &str = "scripts/check-on-github.py";
const PASSED: &str =
    r#"{"name":"linux","conclusion":"success","status":"completed","databaseId":1,"steps":[{}]}"#;
const FAILED: &str =
    r#"{"name":"linux","conclusion":"failure","status":"completed","databaseId":1,"steps":[{}]}"#;
const NO_MAC: &str =
    r#"{"name":"check","conclusion":"","status":"queued","databaseId":2,"steps":[]}"#;

/// A repository with one commit that its `origin` has too, on the branch `work`.
struct Project {
    dir: TempDir,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("folder");
        let project = Self { dir };
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        fs::create_dir_all(project.repo().join("scripts")).expect("scripts folder");
        fs::copy(source.join(SCRIPT), project.repo().join(SCRIPT)).expect("copy the script");
        fs::write(project.repo().join(".gitignore"), "target\n").expect("ignore file");
        project.git(&["init", "--quiet", "--initial-branch=work"]);
        project.git(&["init", "--quiet", "--bare", "../origin"]);
        project.git(&["remote", "add", "origin", "../origin"]);
        project.git(&["add", "."]);
        project.commit();
        project.git(&["push", "--quiet", "origin", "work"]);
        // What `gh` is asked goes to `asked`. A run that was started is the one it lists.
        fs::create_dir(project.path("bin")).expect("program folder");
        globe_testing::script(
            &project.path("bin/gh"),
            r#"#!/bin/sh
cd "$(dirname "$0")/.."
echo "$*" >> asked
case "$*" in
  "run list"*) if [ -e started ]; then echo '[{"databaseId":7,"conclusion":"","url":"the-run"}]'; else cat runs; fi ;;
  "pr list"*) echo '[]' ;;
  "workflow run"*) touch started ;;
  "run view"*) cat run ;;
  "api "*) cat log ;;
esac
"#,
        );
        project.write("runs", "[]");
        project
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.path("repo")
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).expect("write");
    }

    fn answer(&self, status: &str, conclusion: &str, jobs: &[&str]) {
        let jobs = jobs.join(",");
        let run = format!(r#"{{"status":"{status}","conclusion":"{conclusion}","jobs":[{jobs}]}}"#);
        self.write("run", &run);
    }

    fn git(&self, args: &[&str]) {
        let who = ["-c", "user.name=Test", "-c", "user.email=test@localhost"];
        let status = Command::new("git")
            .args(who)
            .args(args)
            .current_dir(self.repo())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status();
        assert!(status.expect("run git").success(), "git {args:?}");
    }

    fn commit(&self) {
        self.git(&["commit", "--quiet", "--allow-empty", "-m", "Change"]);
    }

    /// How the script ended, and what it printed.
    fn check(&self) -> (Option<i32>, String) {
        self.check_with(&[])
    }

    fn check_with(&self, args: &[&str]) -> (Option<i32>, String) {
        let path = std::env::var("PATH").expect("PATH");
        let output = Command::new("python3")
            .arg(self.repo().join(SCRIPT))
            .args(args)
            .env("PATH", format!("{}:{path}", self.path("bin").display()))
            .output()
            .expect("run the script");
        let printed = [output.stdout, output.stderr].concat();
        (
            output.status.code(),
            String::from_utf8(printed).expect("text"),
        )
    }

    fn asked(&self) -> String {
        fs::read_to_string(self.path("asked")).unwrap_or_default()
    }
}

#[test]
fn work_that_github_does_not_have_is_neither_checked_nor_pushed() {
    let project = Project::new();
    fs::write(project.repo().join("new.rs"), "").expect("write");
    let (code, printed) = project.check();
    assert_eq!(code, Some(2), "{printed}");
    assert!(printed.contains("new.rs"), "{printed}");

    fs::remove_file(project.repo().join("new.rs")).expect("remove");
    project.commit();
    let (code, printed) = project.check();
    assert_eq!(code, Some(2), "{printed}");
    assert!(
        printed.contains("git push origin HEAD:refs/heads/work"),
        "{printed}"
    );
    assert_eq!(project.asked(), "");
}

#[test]
fn a_branch_without_a_run_gets_one_and_a_missing_mac_is_named() {
    let project = Project::new();
    project.answer("in_progress", "", &[PASSED, NO_MAC]);
    let (code, printed) = project.check();
    assert_eq!(code, Some(0), "{printed}");
    assert!(printed.contains("Passed: linux\n"), "{printed}");
    assert!(
        printed.contains("nothing is known yet from: check"),
        "{printed}"
    );
    assert!(project.asked().contains("workflow run ci.yml --ref work\n"));
}

#[test]
fn the_iphone_check_is_requested_in_the_same_run_and_reused() {
    let project = Project::new();
    let ios = PASSED.replace("linux", "ios");
    project.answer("completed", "success", &[PASSED, &ios]);
    for _ in 0..2 {
        let (code, printed) = project.check_with(&["--ios-simulator"]);
        assert_eq!(code, Some(0), "{printed}");
        assert!(printed.contains("Passed: linux, ios"), "{printed}");
    }
    let asked = project.asked();
    assert_eq!(asked.matches("workflow run").count(), 1, "{asked}");
    assert!(asked.contains("workflow run ci.yml --ref work -f ios_simulator=true\n"));
}

#[test]
fn a_run_without_the_requested_iphone_result_is_kept_but_cannot_pass() {
    let skipped = PASSED.replace("linux", "ios").replace("success", "skipped");
    for jobs in [vec![PASSED], vec![PASSED, skipped.as_str()]] {
        let project = Project::new();
        project.write(
            "runs",
            r#"[{"databaseId":7,"conclusion":"success","url":"the-run"}]"#,
        );
        project.answer("completed", "success", &jobs);
        let (code, printed) = project.check_with(&["--ios-simulator"]);
        assert_eq!(code, Some(2), "{printed}");
        assert!(printed.contains("iOS simulator"), "{printed}");
        assert!(!printed.contains("Passed:"), "{printed}");
        assert!(!project.asked().contains("workflow run"));
        assert_eq!(project.check().0, Some(0));
    }
}

#[test]
fn a_manual_platform_check_cannot_stand_in_for_the_workspace() {
    let project = Project::new();
    project.write(
        "runs",
        r#"[{"databaseId":6,"conclusion":"success","url":"helpers","event":"workflow_dispatch","displayTitle":"Windows and WebKit only"}]"#,
    );
    project.answer("completed", "success", &[PASSED]);
    let (code, printed) = project.check();
    assert_eq!(code, Some(0), "{printed}");
    assert!(project.asked().contains("workflow run ci.yml --ref work\n"));
    assert!(printed.contains("the-run"), "{printed}");
}

#[test]
fn a_run_that_exists_is_used_and_only_its_failures_are_printed() {
    let project = Project::new();
    project.write(
        "runs",
        r#"[{"databaseId":7,"conclusion":"failure","url":"the-run"}]"#,
    );
    project.answer("completed", "failure", &[FAILED, NO_MAC]);
    project.write(
        "log",
        "2026-12-26T10:58:11.1234567Z test good ... ok\n\
         2026-12-26T10:58:11.1234567Z test bad ... \u{1b}[31mFAILED\u{1b}[0m\n\
         2026-12-26T10:58:11.1234567Z thread 'bad' panicked at src/lib.rs:1:1:\n\
         2026-12-26T10:58:11.1234567Z left is not right\n",
    );
    let (code, printed) = project.check();
    assert_eq!(code, Some(1), "{printed}");
    assert!(
        printed.contains("linux failed.\ntest bad ... FAILED\nthread 'bad' panicked at src/lib.rs:1:1:\nleft is not right\n"),
        "{printed}"
    );
    assert!(!printed.contains("test good"), "{printed}");
    assert!(!project.asked().contains("workflow run"));
}

#[test]
fn a_cancelled_windows_job_is_not_a_passing_run() {
    let project = Project::new();
    let windows = PASSED
        .replace("linux", "windows")
        .replace("success", "cancelled");
    project.answer("completed", "cancelled", &[PASSED, &windows]);
    let (code, printed) = project.check();
    assert_eq!(code, Some(2), "{printed}");
    assert!(!printed.contains("Passed"), "{printed}");
}

#[test]
fn a_run_without_a_result_for_linux_never_passes() {
    let mac = NO_MAC
        .replace("queued", "completed")
        .replace(r#""conclusion":"""#, r#""conclusion":"success""#);
    let ended = PASSED.replace("success", "cancelled");
    for (conclusion, jobs) in [
        ("cancelled", vec![ended.as_str(), &mac]),
        ("success", vec![mac.as_str()]),
        ("success", vec![]),
    ] {
        let project = Project::new();
        project.answer("completed", conclusion, &jobs);
        let (code, printed) = project.check();
        assert_eq!(code, Some(2), "{jobs:?}: {printed}");
        assert!(!printed.contains("Passed"), "{printed}");
    }
}
