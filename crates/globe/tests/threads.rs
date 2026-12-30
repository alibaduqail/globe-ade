//! Exercise the native command line and host without a display, a real provider or user data.
#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

#[path = "threads/attachments.rs"]
mod attachments;
#[path = "threads/batch_worktrees.rs"]
mod batch_worktrees;
#[path = "../../globe-engine/tests/common/mod.rs"]
mod common;
#[path = "threads/structured.rs"]
mod structured;
#[path = "threads/transfer.rs"]
mod transfer;

use globe_core::{
    process::{Leftovers, Limit, capture},
    runtime::Permissions,
};
use globe_engine::{
    engine::{Greeted, LinkError, Space, cli::Command as Request, end, greet},
    history::{History, Record},
};
use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
    process::{Child, Command, ExitCode, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_globe");
const TEST_DATA: &str = "GLOBE_CLI_TEST_DATA";
const TITLE: &str = "Saved project #1";
const ID: &str = "11111111-2222-4333-8444-555555555555";

struct Fixture {
    _dir: tempfile::TempDir,
    home: PathBuf,
    data: PathBuf,
    project: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let config = if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".config"
        };
        let data = home.join(config).join("Globe ADE");
        let project = home.join("project #1 中文");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir(&project).unwrap();
        let settings = json!({"projects": [{
            "root": project,
            "profile": {"name": TITLE, "permissions": "bypass"},
            "theme": {"top":"Rose", "bottom":"Iris", "grain":50}
        }]});
        fs::write(data.join("spaces.json"), settings.to_string()).unwrap();
        Self {
            _dir: dir,
            home,
            data,
            project,
        }
    }

    fn enable_topics(&self) {
        let path = self.data.join("spaces.json");
        let mut settings: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        settings["threadGroupsEnabled"] = json!(true);
        fs::write(&path, settings.to_string()).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn seed(&self, permissions: Permissions) -> String {
        let mut record = Record::new(self.project.clone());
        record.permissions = permissions;
        record.title = "Saved thread".into();
        record
            .session
            .import_exchange("First".into(), "Answer #1".into());
        record
            .session
            .import_exchange("Second".into(), "Answer #2".into());
        record.draft = "Keep this unsent".into();
        History::new(self.data.clone()).save(&record).unwrap();
        record.id
    }

    #[track_caller]
    fn git(&self, args: &[&str]) -> String {
        let mut command = Command::new("/usr/bin/git");
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(&self.project)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args([
                "-c",
                "user.name=Globe",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args);
        let output = capture(
            &mut command,
            Duration::from_secs(15),
            Limit::Complete(1 << 20),
            Leftovers::Stop,
            |_| false,
        )
        .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn invoke(&self, args: &[&str]) -> Output {
        self.invoke_with(args, Stdio::null())
    }

    fn invoke_with(&self, args: &[&str], input: Stdio) -> Output {
        self.invoke_as(args, input, None)
    }

    fn invoke_as(&self, args: &[&str], input: Stdio, session: Option<&str>) -> Output {
        let mut command = Command::new(BIN);
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&self.project)
            .stdin(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args(args);
        if let Some(key) = session {
            command.env("GLOBE_SESSION", key);
        }
        capture(
            &mut command,
            Duration::from_secs(30),
            Limit::Complete(1 << 20),
            Leftovers::Stop,
            |_| false,
        )
        .unwrap()
    }

    #[track_caller]
    fn json(&self, args: &[&str]) -> Value {
        let output = self.invoke(&[args, &["--json"]].concat());
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    #[track_caller]
    fn rejects(&self, args: &[&str]) {
        let output = self.invoke(&[args, &["--json"]].concat());
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let failure: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert!(failure["error"].as_str().is_some_and(|s| !s.is_empty()));
    }

    fn host(&self, script: &str) -> Host {
        globe_testing::script(&self.data.join("provider"), script);
        let child = Command::new(env::current_exe().unwrap())
            .args(["--exact", "local_test_host"])
            .env_clear()
            .env(TEST_DATA, &self.data)
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let mut host = Host {
            child,
            data: self.data.clone(),
        };
        until(|| {
            assert!(host.child.try_wait().unwrap().is_none());
            globe_host::connect(&host.data).is_ok()
        });
        host
    }

    fn live_spaces(&self) -> Vec<Space> {
        vec![Space {
            root: self.project.clone(),
            name: "Live project".into(),
            symbol: "P".into(),
            model: Default::default(),
            colors: (0, 0),
            instructions: Some(false),
        }]
    }

    fn window(&self) -> Greeted {
        greet(
            globe_host::connect(&self.data).unwrap(),
            &build(),
            self.live_spaces(),
        )
        .unwrap()
    }
}

fn build() -> String {
    let binary = fs::metadata(BIN).unwrap();
    format!(
        "{} {} {} {}",
        env!("CARGO_PKG_VERSION"),
        binary.len(),
        binary.mtime(),
        binary.mtime_nsec()
    )
}

#[test]
fn local_test_host() -> ExitCode {
    let Some(path) = env::var_os(TEST_DATA) else {
        return ExitCode::SUCCESS;
    };
    let data = PathBuf::from(path);
    globe_host::run(globe_host::Options {
        program: Some(data.join("provider")),
        shown: Some(data.join("shown")),
        tailscale: data.join("absent"),
        data,
        build: build(),
        idle: Duration::from_secs(30),
    })
}

struct Host {
    child: Child,
    data: PathBuf,
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Ok(stream) = globe_host::connect(&self.data) {
            let _ = end(stream, true);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().is_ok_and(|state| state.is_none()) {
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.wait();
    }
}

#[track_caller]
fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "host did not reach expected state"
        );
        thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn saved_reads_preserve_paths_titles_and_only_show_the_requested_messages() {
    let fixture = Fixture::new();
    let id = fixture.seed(Permissions::Manual);
    let projects = fixture.json(&["project", "list"]);
    assert_eq!(projects[0]["title"], TITLE);
    assert_eq!(projects[0]["workspaceRoot"], json!(fixture.project));
    let rows = fixture.json(&["thread", "list", "--project", "."]);
    assert_eq!(rows[0]["projectId"], projects[0]["id"]);
    assert_eq!(rows[0]["threadId"], id);
    assert_eq!(rows[0]["title"], "Saved thread");
    assert_eq!(rows[0]["status"], "completed");
    assert_eq!(
        rows,
        fixture.json(&[
            "thread",
            "list",
            "--project",
            projects[0]["id"].as_str().unwrap()
        ])
    );
    let show = fixture.json(&["thread", "show", &id, "--messages", "2"]);
    assert_eq!(show["thread"], rows[0]);
    assert_eq!(
        show["messages"],
        json!([
            {"role":"user","text":"Second","runId":null},
            {"role":"assistant","text":"Answer #2","runId":null}
        ])
    );
    assert_eq!(
        fixture.json(&["thread", "show", &id, "--messages", "0"])["messages"],
        json!([])
    );
    assert!(!show.to_string().contains("Keep this unsent"));
    let offline = fixture.invoke(&["thread", "settle", &id]);
    assert!(!offline.status.success());
    assert!(String::from_utf8_lossy(&offline.stderr).contains("Open the project in Globe ADE"));
    assert_eq!(fixture.json(&["thread", "list"]), rows);
    assert!(!fixture.data.join("lock").exists());
    assert!(!fixture.data.join("window.lock").exists());
}

#[test]
fn invalid_requests_fail_before_launch_or_profile_changes() {
    let f = Fixture::new();
    for args in [
        &["thread", "show", "../bad"][..],
        &["thread", "show", ID, "--messages", "-1"],
        &["thread", "send", ID, "  "],
        &["thread", "start", ".", "Hi", "--provider", "claude"],
        &["thread", "start", ".", "Hi", "--local"],
        &[
            "thread",
            "start",
            ".",
            "Hi",
            "--local",
            "--provider",
            "other",
        ],
        &[
            "thread",
            "start",
            ".",
            "Hi",
            "--local",
            "--provider",
            "codex",
            "--model",
            "two words",
        ],
        &[
            "thread",
            "start",
            ".",
            "Hi",
            "--local",
            "--provider",
            "claude",
            "--full-access",
        ],
        &["thread", "send", ID, "Hi", "--fresh"],
        &["thread", "send", ID, "Hi", "--plan"],
        &["thread", "list", "--project", ".", "--project", "."],
        &["thread", "interrupt"],
        &["project", "delete", ID],
    ] {
        f.rejects(args);
    }
    let profile = f.data.join("spaces.json");
    fs::write(&profile, "{broken").unwrap();
    f.rejects(&["project", "list"]);
    assert_eq!(fs::read_to_string(profile).unwrap(), "{broken");
    assert_eq!(fs::read_dir(&f.data).unwrap().count(), 1);
}

#[test]
fn starting_requires_exactly_one_workspace_and_a_worktree_base() {
    let f = Fixture::new();
    let _host = f.host(&common::offering());
    let _window = f.window();
    let start = &["thread", "start", ".", "Hi", "--provider", "claude"][..];
    for flags in [
        &[][..],
        &["--local", "--worktree", "HEAD"],
        &["--worktree"],
        &["--worktree", ""],
        &["--worktree", "--plan"],
        &["--worktree", "two words"],
        &["--worktree", "main", "--worktree", "HEAD"],
        &["--local", "--plan", "--plan"],
        &["--local", "--share-history", "--share-history"],
    ] {
        f.rejects(&[start, flags].concat());
    }
    assert_eq!(f.json(&["thread", "list", "--all"]), json!([]));
    assert!(!f.project.join("launches").exists());
}

#[test]
fn worktrees_run_in_the_requested_checkout_and_plan_mode_stays_supervised() {
    let f = Fixture::new();
    f.git(&["init", "-b", "main"]);
    let file = f.project.join("version");
    fs::write(&file, "base commit").unwrap();
    f.git(&["add", "version"]);
    f.git(&["commit", "-m", "First"]);
    f.git(&["branch", "release/one"]);
    fs::write(&file, "latest commit").unwrap();
    f.git(&["commit", "-am", "Second"]);
    fs::write(&file, "uncommitted edit").unwrap();
    let recording = include_str!("../../../fixtures/claude-code/text.jsonl");
    let script = common::replay(recording, &[]).replacen(
        "#!/bin/sh\n",
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > arguments\n",
        1,
    );
    let host = f.host(&script);
    let window = f.window();
    let mut ids = Vec::new();
    for (base, contents, mode, permission) in [
        ("release/one", "base commit", "plan", "plan"),
        ("HEAD", "latest commit", "default", "manual"),
    ] {
        let mut args = vec![
            "thread",
            "start",
            ".",
            "Check the version",
            "--provider",
            "claude",
            "--worktree",
            base,
            "--wait",
        ];
        if mode == "plan" {
            args.extend(["--plan", "--share-history"]);
        }
        let result = f.json(&args);
        assert_eq!(result["status"], "completed");
        let id = result["threadId"].as_str().unwrap();
        let detail = f.json(&["thread", "show", id]);
        assert_eq!(detail["messages"][0]["runId"], result["runId"]);
        assert!(uuid::Uuid::try_parse(result["runId"].as_str().unwrap()).is_ok());
        let row = &detail["thread"];
        assert_eq!(row["workspaceRoot"], json!(f.project));
        assert_eq!(row["permissions"], "supervised");
        assert_eq!(row["interactionMode"], mode);
        let tree = PathBuf::from(row["worktreePath"].as_str().unwrap());
        assert!(tree.join(".git").is_file());
        assert!(!tree.starts_with(&f.project));
        assert_eq!(fs::read_to_string(tree.join("version")).unwrap(), contents);
        assert!(
            fs::read_to_string(tree.join("received"))
                .unwrap()
                .contains("Check the version")
        );
        let args = fs::read_to_string(tree.join("arguments")).unwrap();
        assert!(
            args.contains(&format!("--permission-mode\n{permission}\n")),
            "{args}"
        );
        assert_eq!(f.git(&["branch", "--show-current"]), "main\n");
        assert_eq!(f.git(&["status", "--porcelain"]), " M version\n");
        assert_eq!(fs::read_to_string(&file).unwrap(), "uncommitted edit");
        ids.push((id.to_owned(), tree, mode));
    }
    drop(window);
    drop(host);
    for (id, tree, mode) in ids {
        let saved = f.json(&["thread", "show", &id]);
        assert_eq!(saved["thread"]["worktreePath"], json!(tree));
        assert_eq!(saved["thread"]["interactionMode"], mode);
    }
}

#[test]
fn failed_worktrees_never_launch_in_the_project_even_after_a_restart() {
    let f = Fixture::new();
    let script = "#!/bin/sh\nprintf '%s\\n' \"$PWD\" >> \"$HOME/launches\"\nexit 1\n";
    let request = |base: &str, why: &str| {
        let output = f.invoke(&[
            "thread",
            "start",
            ".",
            "Check the version",
            "--provider",
            "claude",
            "--worktree",
            base,
            "--title",
            base,
            "--wait",
        ]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(why), "{error}");
        assert!(!f.home.join("launches").exists());
    };
    let host = f.host(script);
    let window = f.window();
    request("HEAD", "Git");
    f.git(&["init", "-b", "main"]);
    request("HEAD", "commit");
    f.git(&["commit", "--allow-empty", "-m", "First"]);
    request("absent", "base branch");
    fs::write(f.data.join("worktrees"), "occupied").unwrap();
    request("main", "Thread ");
    drop(window);
    drop(host);
    fs::remove_file(f.data.join("worktrees")).unwrap();
    let saved = f.json(&["thread", "list", "--all"]);
    let draft = saved
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["title"] == "absent")
        .unwrap();
    let id = draft["threadId"].as_str().unwrap();
    let _host = f.host(script);
    let _window = f.window();
    let output = f.invoke(&["thread", "send", id, "Retry", "--wait"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("base branch"),
        "{output:?}"
    );
    assert!(!f.home.join("launches").exists());
}

#[test]
fn live_commands_share_the_host_and_never_take_the_window() {
    let f = Fixture::new();
    let unsafe_id = f.seed(Permissions::Bypass);
    let host = f.host(&common::talker(&f.project));
    let window = f.window();
    let projects = f.json(&["project", "list"]);
    assert_eq!(projects[0]["title"], "Live project");
    assert!(
        Request::Projects
            .request(globe_host::connect(&f.data).unwrap(), "other build".into())
            .is_err()
    );
    f.rejects(&["thread", "send", &unsafe_id, "No"]);
    f.rejects(&["thread", "interrupt", &unsafe_id]);
    f.rejects(&[
        "thread",
        "start",
        "..",
        "Wrong project",
        "--provider",
        "claude",
        "--local",
    ]);
    let title = "Issue #3 中文";
    let start = f.json(&[
        "thread",
        "start",
        ".",
        "First message",
        "--local",
        "--provider",
        "claude",
        "--model",
        "claude-haiku-5-5",
        "--title",
        title,
    ]);
    let id = start["threadId"].as_str().unwrap();
    assert_eq!(start["delivery"], "started");
    let show = || f.json(&["thread", "show", id]);
    until(|| show()["messages"].to_string().contains(common::HALF));
    let running = show();
    assert_eq!(running["thread"]["title"], title);
    assert_eq!(running["thread"]["status"], "running");
    assert_eq!(running["thread"]["permissions"], "supervised");
    assert_eq!(running["thread"]["provider"], "claude");
    assert_eq!(running["thread"]["workspaceRoot"], json!(f.project));
    assert!(running["thread"]["worktreePath"].is_null());
    f.rejects(&["thread", "settle", id]);
    assert_eq!(
        f.json(&["thread", "send", id, "Second message"])["delivery"],
        "queued"
    );
    fs::write(f.project.join("go"), "").unwrap();
    until(|| {
        let result = show();
        result["thread"]["status"] == "completed"
            && result["messages"].to_string().contains("Second message")
    });
    for _ in 0..2 {
        f.json(&["thread", "settle", id]);
    }
    assert_eq!(show()["thread"]["settled"], true);
    assert!(!f.json(&["thread", "list"]).to_string().contains(id));
    assert!(
        f.json(&["thread", "list", "--all"])
            .to_string()
            .contains(id)
    );
    f.json(&["thread", "unsettle", id]);
    assert_eq!(show()["thread"]["settled"], false);
    assert!(matches!(
        greet(globe_host::connect(&f.data).unwrap(), &build(), vec![]),
        Err(LinkError::Taken)
    ));
    drop(window);
    drop(host);
    let saved = show();
    assert_eq!(saved["thread"]["title"], title);
    assert_eq!(saved["thread"]["settled"], false);
    assert_eq!(saved["messages"][0]["text"], "First message");
}

#[test]
fn a_waiting_thread_can_be_interrupted_but_a_send_never_answers_an_approval() {
    let f = Fixture::new();
    let _host = f.host(&common::offering());
    let _window = f.window();
    let started = f.invoke(&[
        "thread",
        "start",
        ".",
        "plain",
        "--local",
        "--provider",
        "claude",
        "--wait",
        "--json",
    ]);
    assert_eq!(started.status.code(), Some(2), "{started:?}");
    let result: Value = serde_json::from_slice(&started.stdout).unwrap();
    assert_eq!(result["status"], "waiting");
    assert!(result["reply"].is_null());
    let id = result["threadId"].as_str().unwrap();
    assert_eq!(
        f.json(&["thread", "show", id])["thread"]["waitingForInput"],
        true
    );
    f.rejects(&["thread", "send", id, "ok"]);
    assert_eq!(
        f.json(&["thread", "interrupt", id])["delivery"],
        "interruptRequested"
    );
}

#[test]
fn waiting_on_a_queued_message_ignores_the_previous_reply() {
    let f = Fixture::new();
    // Distinct provider message IDs and reply text make it observable whether
    // --wait follows the queued turn or returns the first prompt's result.
    let recording = include_str!("../../../fixtures/claude-code/two-turns.jsonl");
    let _host = f.host(&common::replay(
        recording,
        &[(r#""type":"result""#, "go0"), (r#""type":"result""#, "go1")],
    ));
    let _window = f.window();
    let start = f.invoke(&[
        "thread",
        "start",
        ".",
        "First",
        "--local",
        "--provider",
        "claude",
    ]);
    assert!(start.status.success(), "{start:?}");
    let id = String::from_utf8(start.stdout).unwrap();
    let id = id.trim();
    thread::scope(|scope| {
        let follow = scope.spawn(|| f.json(&["thread", "send", id, "Second", "--wait"]));
        let show = || f.json(&["thread", "show", id]);
        until(|| show()["thread"]["queued"] == 1);
        fs::write(f.project.join("go0"), "").unwrap();
        until(|| {
            let messages = show();
            messages["messages"][1]["text"] == "one"
                && messages["messages"][2]["text"] == "Second"
                && messages["messages"][3]["text"] == "two"
        });
        assert!(!follow.is_finished());
        fs::write(f.project.join("go1"), "").unwrap();
        let result = follow.join().unwrap();
        assert_eq!(result["threadId"], id);
        assert_eq!(result["status"], "completed");
        assert_eq!(result["reply"], "two");
        let delivery = show();
        assert_eq!(delivery["messages"][2]["runId"], result["runId"]);
        assert_eq!(delivery["messages"][3]["runId"], result["runId"]);
        assert_ne!(delivery["messages"][0]["runId"], result["runId"]);
    });
}

#[test]
fn interrupted_wait_exits_one_and_the_next_send_returns_its_own_reply() {
    let f = Fixture::new();
    let recording = include_str!("../../../fixtures/claude-code/interrupt-then-continue.jsonl");
    let _host = f.host(&common::replay(recording, &[]));
    let _window = f.window();
    thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            f.invoke(&[
                "thread",
                "start",
                ".",
                "Count",
                "--local",
                "--provider",
                "claude",
                "--wait",
                "--json",
            ])
        });
        until(|| f.json(&["thread", "list"])[0]["status"] == "running");
        let rows = f.json(&["thread", "list"]);
        let id = rows[0]["threadId"].as_str().unwrap();
        f.json(&["thread", "interrupt", id]);
        let interrupted = waiting.join().unwrap();
        assert_eq!(interrupted.status.code(), Some(1), "{interrupted:?}");
        let stopped: Value = serde_json::from_slice(&interrupted.stdout).unwrap();
        assert_eq!(stopped["threadId"], id);
        assert_eq!(stopped["status"], "stopped");
        assert!(stopped["reply"].is_null());
        let complete = f.json(&["thread", "send", id, "Continue", "--wait"]);
        assert_eq!(complete["status"], "completed");
        assert_eq!(complete["reply"], "resumed");
        assert_ne!(complete["runId"], stopped["runId"]);
    });
}

#[test]
fn a_failed_turn_reports_the_provider_error_and_preserves_the_stdin_prompt() {
    let f = Fixture::new();
    let recording = include_str!("../../../fixtures/claude-code/api-error.jsonl");
    let _host = f.host(&common::replay(recording, &[]));
    let _window = f.window();
    let path = f.home.join("input");
    let prompt = "--literal\nSecond line 中文";
    fs::write(&path, prompt).unwrap();
    let output = f.invoke_with(
        &[
            "thread",
            "start",
            ".",
            "-",
            "--local",
            "--provider",
            "claude",
            "--wait",
            "--json",
        ],
        fs::File::open(path).unwrap().into(),
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["status"], "failed");
    assert_eq!(result["error"], "API Error: 400 The request is not valid.");
    assert!(result["reply"].is_null());
    let id = result["threadId"].as_str().unwrap();
    let detail = f.json(&["thread", "show", id]);
    assert_eq!(detail["messages"][0]["text"], prompt);
    assert_eq!(detail["messages"][0]["runId"], result["runId"]);
}

/// Read the MCP launch spec just as a provider does. No reachable service or
/// user credentials are needed, and the child speaks to the actual host.
fn tool(config: &Value, name: &str, arguments: Value) -> Value {
    mcp_request(
        config,
        "tools/call",
        json!({"name":name,"arguments":arguments}),
    )
}

fn offers_topics(config: &Value) -> bool {
    mcp_request(config, "tools/list", json!({}))["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "t3_thread_group")
}

fn mcp_request(config: &Value, method: &str, params: Value) -> Value {
    use std::io::{Seek, Write};
    let mut input = tempfile::tempfile().unwrap();
    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":method,"params":params}),
    ];
    for request in requests {
        writeln!(input, "{request}").unwrap();
    }
    input.rewind().unwrap();
    let mut command = Command::new(BIN);
    command
        .env_clear()
        .env(
            "GLOBE_SESSION",
            config["env"]["GLOBE_SESSION"].as_str().unwrap(),
        )
        .args(
            config["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap()),
        )
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let result = capture(
        &mut command,
        Duration::from_secs(20),
        Limit::Complete(1 << 20),
        Leftovers::Stop,
        |_| false,
    )
    .unwrap();
    assert!(result.status.success());
    assert!(result.stderr.is_empty());
    let messages: Vec<Value> = serde_json::Deserializer::from_slice(&result.stdout)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1]["id"], 2);
    assert!(messages[1]["error"].is_null(), "{:?}", messages[1]["error"]);
    messages[1]["result"].clone()
}

fn tool_text(result: &Value) -> Value {
    assert!(result["isError"].is_null(), "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn verify_queue(f: &Fixture, server: &Value, id: &str, unrelated: &str) {
    for text in ["first", "second"] {
        assert_eq!(f.json(&["thread", "send", id, text])["delivery"], "queued");
    }
    let current = tool_text(&tool(server, "t3_thread_read", json!({"threadId":id})));
    assert_eq!(current["runId"], format!("orbit:{id}:run:0"));
    assert!(!current.to_string().contains("supervised.v1:"));
    assert!(!current["messages"].to_string().contains("second"));
    let requests = tool_text(&tool(
        server,
        "t3_pending_request",
        json!({"action":"list"}),
    ));
    assert_eq!(requests["requestIds"], json!([]));
    assert_eq!(current["thread"]["pendingRequestCount"], 0);
    assert!(current["thread"].get("pendingQuestionRequestIds").is_none());
    let call = |args| tool(server, "t3_queue", args);
    let ok = |args| tool_text(&call(args));
    let denied = |args| assert_eq!(call(args)["isError"], true);
    denied(json!({"action":"list","threadId":unrelated}));
    let page = ok(json!({"action":"list","limit":1}));
    assert_eq!(page["nextCursor"], 1);
    assert_eq!(page["items"][0]["text"], "first");
    let first = &page["items"][0]["queuedRunId"];
    let next = ok(json!({"action":"list","cursor":1,"threadId":id}));
    assert!(next["nextCursor"].is_null());
    let second = &next["items"][0]["queuedRunId"];
    assert_ne!(first, second);
    for text in ["/logout", "  "] {
        denied(json!({"action":"edit","queuedRunId":first,"text":text}));
    }
    let long = "💬".repeat(1_200);
    ok(json!({"action":"edit","queuedRunId":first,"text":long}));
    let entry = ok(json!({"action":"read","queuedRunId":first}));
    assert_eq!(entry["text"], long);
    assert_eq!(entry["truncated"], false);
    let list = || ok(json!({"action":"list"}));
    assert_eq!(list()["items"][0]["text"], "💬".repeat(1_000));
    assert_eq!(list()["items"][0]["truncated"], true);
    denied(json!({"action":"reorder","queuedRunId":second}));
    ok(json!({"action":"reorder","queuedRunId":second,"beforeRunId":first}));
    assert_eq!(list()["items"][0]["queuedRunId"], *second);
    ok(json!({"action":"reorder","queuedRunId":second,"beforeRunId":null}));
    assert_eq!(list()["items"][0]["queuedRunId"], *first);
    denied(json!({"action":"promote_to_steer","queuedRunId":first,"targetRunId":"stale"}));
    for run in [first, second] {
        let cancel = json!({"action":"cancel","queuedRunId":run});
        ok(cancel.clone());
        denied(cancel);
    }
    assert_eq!(list()["items"], json!([]));
}

fn verify_controls(server: &Value, id: &str, unrelated: &str) {
    let configure = |args| tool(server, "t3_thread_configure", args);
    let update = |args| tool(server, "t3_thread_update", args);
    let interrupt = |args| tool(server, "t3_thread_interrupt", args);
    assert_eq!(configure(json!({"threadId":unrelated}))["isError"], true);
    assert_eq!(interrupt(json!({"threadId":unrelated}))["isError"], true);
    assert_eq!(
        update(json!({"threadId":unrelated,"action":"rename","title":"No"}))["isError"],
        true
    );
    let previous = tool_text(&configure(json!({"threadId":id})));
    assert_eq!(previous["runtimeMode"], "approval-required");
    let selection = &previous["modelSelection"];
    let changed = tool_text(&configure(
        json!({"threadId":id,"modelSelection":selection}),
    ));
    assert_eq!(changed, previous);
    for invalid in [
        json!({"instanceId":"unexpected","model":"a"}),
        json!({"instanceId":"codex","model":"--exec"}),
        json!({"instanceId":"codex","model":"default","options":{"effort":"invalid"}}),
    ] {
        assert_eq!(
            configure(json!({"threadId":id,"modelSelection":invalid}))["isError"],
            true
        );
    }
    assert_eq!(
        configure(json!({"threadId":id,"environmentId":"elsewhere"}))["isError"],
        true
    );
    assert_eq!(
        update(json!({"action":"rename","threadId":id}))["isError"],
        true
    );
    assert_eq!(
        update(json!({"action":"regenerate_title","title":"No","threadId":id}))["isError"],
        true
    );
    let rename =
        json!({"threadId":id,"action":"rename","title":" Review ","clientRequestId":"title-1"});
    let result = tool_text(&update(rename.clone()));
    assert_eq!(result["title"], "Review");
    assert_eq!(
        tool_text(&update(rename.clone()))["commandId"],
        result["commandId"]
    );
    let generated = tool_text(&update(json!({"threadId":id,"action":"regenerate_title"})));
    assert_eq!(generated["title"], "Independent work");
    assert_eq!(tool_text(&update(rename.clone())), result);
    let mut conflict = rename;
    conflict["title"] = json!("Do not rename on conflicting retry");
    assert_eq!(update(conflict)["isError"], true);
    let idle = json!({"threadId":id,"clientRequestId":"idle"});
    assert_eq!(
        tool_text(&interrupt(idle.clone())),
        tool_text(&interrupt(idle))
    );
    assert_eq!(
        tool_text(&interrupt(json!({"threadId":id})))["status"],
        "no_active_run"
    );
    let run = format!("orbit:{id}:run:0");
    for invalid in [
        json!({"threadId":id,"message":"No active turn","mode":"restart"}),
        json!({"threadId":id,"message":"Wrong host","mode":"queue","environmentId":"elsewhere"}),
        json!({"threadId":unrelated,"message":"Unrelated","mode":"steer"}),
    ] {
        assert_eq!(tool(server, "t3_thread_send", invalid)["isError"], true);
    }
    assert_eq!(
        tool_text(&interrupt(json!({"threadId":id,"runId":run})))["status"],
        "completed"
    );
    assert_eq!(
        interrupt(json!({"threadId":id,"runId":"unknown"}))["isError"],
        true
    );
    let read = tool_text(&tool(server, "t3_thread_read", json!({"threadId":id})));
    assert_eq!(read["thread"]["title"], generated["title"]);
    assert_eq!(
        read["thread"]["providerInstanceId"],
        selection["instanceId"]
    );
    assert_eq!(
        read["recentRuns"][0]["providerInstanceId"],
        selection["instanceId"]
    );
}

fn verify_independent_thread(server: &Value, unrelated: &str) {
    let launch = json!({"title":"Audit", "message":"Independent work", "clientRequestId":"one"});
    let start = || tool_text(&tool(server, "t3_thread_launch", launch.clone()));
    let (created, retry) = thread::scope(|scope| {
        let first = scope.spawn(start);
        let other = start();
        (first.join().unwrap(), other)
    });
    let id = created["threadId"].as_str().unwrap();
    assert_eq!(retry["threadId"], id);
    assert!(created["link"].as_str().unwrap().contains(id));
    assert_eq!(created["runId"], format!("orbit:{id}:run:0"));
    assert_eq!(retry["runId"], created["runId"]);
    let mut conflict = launch.clone();
    conflict["message"] = json!("Different work");
    assert_eq!(tool(server, "t3_thread_launch", conflict)["isError"], true);
    for other in [unrelated, "missing"] {
        assert_eq!(
            tool(server, "t3_thread_read", json!({"threadId":other}))["isError"],
            true
        );
        assert_eq!(
            tool(
                server,
                "t3_thread_send",
                json!({"threadId":other, "message":"No"})
            )["isError"],
            true
        );
        assert_eq!(
            tool(
                server,
                "t3_thread_organize",
                json!({"threadId":other, "action":"settle"})
            )["isError"],
            true
        );
    }
    let wait = || {
        tool_text(&tool(
            server,
            "t3_thread_wait",
            json!({"threadId":id, "timeoutMs":10000}),
        ))
    };
    let finished = wait();
    assert_eq!(finished["status"], "completed", "{finished}");
    assert!(finished["thread"]["parentThreadId"].is_null());
    assert_eq!(finished["thread"]["permissions"], "supervised");
    assert_eq!(finished["messages"][0]["text"], "Independent work");
    assert!(!finished.to_string().contains("Private parent instructions"));
    let search = tool_text(&tool(
        server,
        "t3_thread_search",
        json!({"query":"Independent work","environmentId":"local"}),
    ));
    assert_eq!(search["matches"][0]["threadId"], id);
    assert_eq!(search["matches"][0]["turn"], 1);
    assert!(
        search["matches"][0]["link"]
            .as_str()
            .unwrap()
            .contains(&format!("/{id}?turn=1"))
    );
    assert!(!search.to_string().contains(unrelated));
    let list = || tool_text(&tool(server, "t3_thread_list", json!({})));
    let rows = list();
    assert!(!rows.to_string().contains(unrelated));
    assert!(
        rows["threads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["threadId"] == id)
    );
    assert_eq!(
        tool(server, "task_status", json!({"taskId":id}))["isError"],
        true
    );
    verify_controls(server, id, unrelated);
    let send = json!({"threadId":id,"message":"Follow through","clientRequestId":"two","mode":"steer","environmentId":"local"});
    for _ in 0..2 {
        let sent = tool_text(&tool(server, "t3_thread_send", send.clone()));
        assert_eq!(sent["threadId"], id);
        assert_eq!(sent["delivery"], "started");
        assert!(sent["messageId"].is_string());
        assert_eq!(sent["status"], "running");
        assert_eq!(sent["runId"], format!("orbit:{id}:run:1"));
    }
    let mut changed_mode = send;
    changed_mode["mode"] = json!("restart");
    assert_eq!(
        tool(server, "t3_thread_send", changed_mode)["isError"],
        true
    );
    let result = wait();
    assert_eq!(result["status"], "completed", "{result}");
    assert_eq!(result["timedOut"], false);
    let previous = tool_text(&tool(
        server,
        "t3_thread_wait",
        json!({
            "threadId":id,"runId":created["runId"],"timeoutMs":10
        }),
    ));
    assert_eq!(previous["status"], "completed");
    assert_eq!(previous["runId"], created["runId"]);
    assert_eq!(previous["timedOut"], false);
    assert!(!previous.to_string().contains("Follow through"));
    assert_eq!(
        tool(
            server,
            "t3_thread_wait",
            json!({
                "threadId":id,"runId":format!("orbit:{unrelated}:run:0"),"timeoutMs":10
            })
        )["isError"],
        true
    );
    let read = tool_text(&tool(server, "t3_thread_read", json!({"threadId":id})));
    assert_eq!(read["runId"], format!("orbit:{id}:run:1"));
    assert!(!read.to_string().contains("supervised.v1:"));
    assert_eq!(read["messages"][0]["runId"], created["runId"]);
    let page = |args: Value| {
        let mut args = args;
        args["threadId"] = json!(id);
        tool_text(&tool(server, "t3_thread_read", args))
    };
    let first = page(json!({"afterPosition":-1,"limit":1,"maxCharsPerItem":5}));
    assert_eq!(first["items"][0]["text"], "Indep");
    assert_eq!(first["items"][0]["nextTextOffset"], 5);
    assert_eq!(first["hasMore"], true);
    assert_eq!(first["items"][0]["runId"], created["runId"]);
    let rest = page(json!({"itemId":first["items"][0]["itemId"],"textOffset":5}));
    assert_eq!(rest["items"][0]["text"], "endent work");
    let second = page(json!({"afterPosition":first["nextPosition"],"limit":1}));
    assert_eq!(second["items"][0]["type"], "assistant_message");
    let last = page(json!({"limit":1,"view":"activity","runLimit":1}));
    assert_eq!(last["recentRuns"].as_array().unwrap().len(), 1);
    assert_eq!(last["recentRuns"][0]["runId"], read["runId"]);
    let earlier =
        page(json!({"beforePosition":last["earlierPosition"],"limit":1,"view":"activity"}));
    assert_eq!(earlier["items"][0]["text"], "Follow through");
    assert_eq!(
        tool(
            server,
            "t3_thread_read",
            json!({"threadId":id,"afterPosition":-1,"beforePosition":2})
        )["isError"],
        true
    );
    assert_eq!(
        tool(
            server,
            "t3_thread_read",
            json!({"threadId":id,"itemId":"missing"})
        )["isError"],
        true
    );
    assert_eq!(
        read["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["text"] == "Follow through")
            .count(),
        1
    );
    for mode in ["queue", "auto"] {
        let request = json!({
            "threadId":id, "message":"Continue", "mode":mode, "clientRequestId":format!("idle-{mode}")
        });
        let result = tool_text(&tool(server, "t3_thread_send", request.clone()));
        assert_eq!(result["delivery"], "started");
        assert_eq!(wait()["status"], "completed");
        assert_eq!(tool_text(&tool(server, "t3_thread_send", request)), result);
    }
    let organize = |action| {
        tool_text(&tool(
            server,
            "t3_thread_organize",
            json!({"threadId":id,"action":action}),
        ))
    };
    for (action, key, expected) in [
        ("pin", "pinned", true),
        ("unpin", "pinned", false),
        ("markRead", "unread", false),
        ("mark_unread", "unread", true),
        ("snooze", "snoozed", true),
        ("unsnooze", "snoozed", false),
    ] {
        assert_eq!(organize(action)["threadId"], id);
        assert_eq!(wait()["thread"][key], expected);
    }
    assert_eq!(organize("archive")["threadId"], id);
    assert!(list()["threads"].as_array().unwrap().is_empty());
    assert_eq!(
        tool(server, "t3_thread_read", json!({"threadId":id}))["isError"],
        true
    );
    assert_eq!(organize("unarchive")["threadId"], id);
    for (action, settled) in [("settle", true), ("reopen", false)] {
        let changed = tool_text(&tool(
            server,
            "t3_thread_organize",
            json!({"threadId":id,"action":action}),
        ));
        assert_eq!(changed["threadId"], id);
        assert_eq!(wait()["thread"]["settled"], settled);
    }
}

fn verify_live_sends(
    f: &Fixture,
    server: &Value,
    window: &globe_engine::engine::Engine,
    mode: &str,
) {
    let target = tool_text(&tool(
        server,
        "t3_thread_launch",
        json!({"title":"Steering","message":"Start","modelSelection":{"instanceId":"codex","model":"default"}}),
    ));
    let id = target["threadId"].as_str().unwrap();
    until(|| {
        window.sync();
        window
            .thread(id)
            .is_some_and(|t| t.read(|t| t.queue().live_turn().is_some()))
    });
    let call = |args| tool_text(&tool(server, "t3_thread_send", args));
    let queue = json!({"threadId":id,"message":"Later","mode":"queue","clientRequestId":format!("later-{mode}")});
    let queued = call(queue.clone());
    assert_eq!(queued["delivery"], "queued");
    assert_eq!(call(queue), queued);
    let queued_status = || {
        tool_text(&tool(
            server,
            "t3_thread_wait",
            json!({
                "threadId":id, "runId":queued["runId"],"timeoutMs":10
            }),
        ))
    };
    let pending = queued_status();
    assert_eq!(pending["status"], "queued");
    assert_eq!(pending["timedOut"], true);
    let list = tool_text(&tool(
        server,
        "t3_queue",
        json!({"threadId":id,"action":"list"}),
    ));
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert_eq!(queued["runId"], list["items"][0]["queuedRunId"]);
    tool_text(&tool(
        server,
        "t3_queue",
        json!({"threadId":id,"action":"cancel","queuedRunId":queued["runId"]}),
    ));
    assert_eq!(queued_status()["status"], "cancelled");
    let cancelled = tool_text(&tool(
        server,
        "t3_thread_wait",
        json!({"threadId":id,"runId":queued["runId"],"timeoutMs":10,"untilDelegatedWorkSettled":true}),
    ));
    assert_eq!(cancelled["timedOut"], false);
    assert_eq!(
        cancelled["resultRun"],
        json!({"runId":queued["runId"],"status":"cancelled"})
    );
    let steer = json!({"threadId":id,"message":"Focus on tests","mode":mode,"clientRequestId":format!("guidance-{mode}")});
    let accepted = call(steer.clone());
    assert_eq!(accepted["delivery"], "steered");
    assert_eq!(accepted["runId"], target["runId"]);
    assert_eq!(accepted["read"], true);
    let finished = tool_text(&tool(
        server,
        "t3_thread_wait",
        json!({"threadId":id,"runId":target["runId"]}),
    ));
    assert_eq!(finished["status"], "completed");
    assert_eq!(call(steer), accepted);
    let received = fs::read_to_string(f.project.join("received")).unwrap();
    assert_eq!(received.matches("turn/steer").count(), 1);
    assert_eq!(received.matches("turn/start").count(), 1);
    fs::remove_file(f.project.join("received")).unwrap();
}

#[test]
fn background_wait_marks_only_live_shells_and_ends_with_the_task() {
    use globe_engine::thread::State;
    let f = Fixture::new();
    let _host = f.host(&format!(
        r#"#!/bin/sh
set -eu
while [ "$1" != --mcp-config ]; do shift; done
cat "$2" > config
while IFS= read -r line; do
    case "$line" in *'"type":"user"'*) break ;; esac
done
echo '{{"type":"system","subtype":"init","session_id":"demo","model":"mock","cwd":"/"}}'
echo '{{"type":"system","subtype":"background_tasks_changed","tasks":[{{"task_id":"shell","task_type":"local_bash","description":"Build"}},{{"task_id":"other","task_type":"local_agent"}}]}}'
{finish}
echo '{{"type":"system","subtype":"background_tasks_changed","tasks":[{{"task_id":"shell","description":"Still building"}}]}}'
echo '{{"type":"result","result":"Started"}}'
{completed}
echo '{{"type":"system","subtype":"background_tasks_changed","tasks":[]}}'
cat >/dev/null
"#,
        finish = globe_testing::until("finish"),
        completed = globe_testing::until("completed"),
    ));
    let window = globe_engine::engine::Engine::linked(None);
    window.set_spaces(f.live_spaces());
    window.link(f.window()).unwrap();
    window.sync();
    let parent = f.json(&[
        "thread",
        "start",
        ".",
        "Build",
        "--provider",
        "claude",
        "--local",
    ]);
    let id = parent["threadId"].as_str().unwrap();
    until(|| {
        window.sync();
        window
            .thread(id)
            .is_some_and(|t| t.read(|t| t.record().session.background().len() == 2))
    });
    let config: Value =
        serde_json::from_slice(&fs::read(f.project.join("config")).unwrap()).unwrap();
    let wait = |args| tool(&config["mcpServers"]["globe"], "t3_background_wait", args);
    assert_eq!(wait(json!({"taskIds":["other"]}))["isError"], true);
    let start = json!({"taskIds":["shell","other","shell"]});
    let matched = tool_text(&wait(start.clone()));
    assert_eq!(matched, json!({"matched":["shell"],"unmatched":["other"]}));
    assert_eq!(tool_text(&wait(start)), matched);
    let clear = tool_text(&wait(json!({"taskIds":["shell"],"waiting":false})));
    assert_eq!(clear["matched"], json!(["shell"]));
    let _ = tool_text(&wait(json!({"taskIds":["shell"],"needsUserAction":true})));
    fs::write(f.project.join("finish"), "").unwrap();
    until(|| {
        window.sync();
        window.thread(id).unwrap().read(|t| {
            t.summary().state == State::Waiting
                && t.summary().needs_attention
                && !t.busy()
                && t.state() == State::Background
        })
    });
    assert_eq!(wait(json!({"taskIds":["shell"]}))["isError"], true);
    fs::write(f.project.join("completed"), "").unwrap();
    until(|| {
        window.sync();
        window
            .thread(id)
            .unwrap()
            .read(|t| t.summary().state == State::Done && !t.summary().needs_attention)
    });
    window.shutdown();
}

#[test]
fn agent_tasks_are_supervised_linked_and_scoped_to_the_live_parent() {
    let f = Fixture::new();
    let other = f.seed(Permissions::Manual);
    let child = common::replay(
        include_str!("../../../fixtures/claude-code/text.jsonl"),
        &[],
    );
    let script = format!(
        r#"#!/bin/sh
set -eu
if [ "$1" = app-server ]; then
    {codex}
    exit 0
fi
while [ "$#" -gt 0 ]; do
    if [ "$1" = --mcp-config ]; then
        if mkdir parent 2>/dev/null; then
            cat "$2" > parent/config
            {parent}
        else
            cat "$2" > child-config
            {child}
        fi
        exit 0
    fi
    shift
done
exit 11"#,
        parent = common::talker(&f.project),
        codex = include_str!("../../../fixtures/codex/steering.sh"),
    );
    let host = f.host(&script);
    let window = globe_engine::engine::Engine::linked(None);
    let feed = window.feed();
    window.set_spaces(f.live_spaces());
    window.link(f.window()).unwrap();
    window.sync();
    let parent = f.json(&[
        "thread",
        "start",
        ".",
        "Private parent instructions",
        "--provider",
        "claude",
        "--local",
        "--share-history",
    ]);
    let id = parent["threadId"].as_str().unwrap();
    until(|| {
        f.json(&["thread", "show", id])["messages"]
            .to_string()
            .contains(common::HALF)
    });
    let config: Value =
        serde_json::from_slice(&fs::read(f.project.join("parent/config")).unwrap()).unwrap();
    let server = &config["mcpServers"]["globe"];
    let projects = tool_text(&tool(server, "t3_project_list", json!({})));
    let project = &projects["projects"][0];
    assert_eq!(project["title"], "Live project");
    assert_eq!(projects["projects"].as_array().unwrap().len(), 1);
    assert_eq!(
        tool_text(&tool(
            server,
            "t3_project_read",
            json!({"projectId":project["id"]})
        ))["title"],
        project["title"]
    );
    assert_eq!(
        tool(server, "t3_project_read", json!({"projectId":"elsewhere"}))["isError"],
        true
    );
    assert_eq!(
        tool_text(&tool(server, "t3_worktree_status", json!({})))["projectWorkspaceRoot"],
        project["workspaceRoot"]
    );
    let pr = "https://github.com/example/project/pull/45";
    let issue = "https://github.com/example/project/issues/37";
    assert_eq!(
        tool_text(&tool(server, "link_pull_requests", json!({"urls":[pr,pr]})))["linkedCount"],
        1
    );
    assert_eq!(
        tool_text(&tool(server, "link_issue", json!({"url":issue})))["alreadyLinked"],
        false
    );
    assert_eq!(
        tool_text(&tool(server, "list_thread_issues", json!({})))["issues"][0]["key"],
        "37"
    );
    assert_eq!(
        tool(
            server,
            "link_pull_request",
            json!({"url":pr,"threadId":other})
        )["isError"],
        true
    );
    assert_eq!(
        tool(server, "watch_pull_request", json!({"url":pr}))["isError"],
        true
    );
    assert_eq!(
        tool_text(&tool(server, "list_thread_pull_requests", json!({})))["pullRequests"][0]["watching"],
        false
    );
    assert_eq!(
        f.json(&["thread", "links", id])["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        tool_text(&tool(server, "unlink_issue", json!({"url":issue})))["wasLinked"],
        true
    );
    let mut wrong = server.clone();
    wrong["env"]["GLOBE_SESSION"] = json!(ID);
    assert_eq!(tool(&wrong, "task_list", json!({}))["isError"], true);
    assert_eq!(
        tool(server, "task_status", json!({"taskId":other}))["isError"],
        true
    );
    use globe_engine::engine::{Feed, cli::DesktopAction};
    let next_request = || {
        let mut found = None;
        until(|| {
            while let Ok(event) = feed.try_recv() {
                if let Feed::DesktopTool {
                    id: request,
                    thread,
                    action,
                } = event
                {
                    assert_eq!(thread, id);
                    found = Some((request, action));
                    return true;
                }
                assert!(!matches!(event, Feed::Lost));
            }
            false
        });
        found.unwrap()
    };
    let reference = uuid::Uuid::new_v4().to_string();
    thread::scope(|scope| {
        let call = scope.spawn(|| {
            tool(
                server,
                "request_secret",
                json!({
                    "label":"Pairing code", "reason":"Connect a device", "delivery":"secretRef"
                }),
            )
        });
        let (request, action) = next_request();
        assert!(matches!(action, DesktopAction::Secret(s) if s.label == "Pairing code"));
        window.answer_desktop_tool(request, Ok(json!({"status":"saved","secretRef":reference})));
        assert_eq!(tool_text(&call.join().unwrap())["secretRef"], reference);
    });
    let page = "<html><body>Quarterly chart</body></html>";
    let visual = tool_text(&tool(
        server,
        "html_render",
        json!({"html":page,"height":330,"title":"Results"}),
    ));
    let attachment = visual["htmlRender"]["attachmentId"].as_str().unwrap();
    let view = f.json(&["thread", "visuals", id]);
    assert_eq!(view[0]["id"], attachment);
    assert!(view[0].get("html").is_none());
    assert_eq!(
        f.json(&["thread", "visuals", id, attachment])[0]["html"],
        page
    );
    f.rejects(&["thread", "visuals", &other, attachment]);
    assert_eq!(
        tool(
            server,
            "html_render",
            json!({"path":"/outside.html","height":120,"title":"Outside"})
        )["isError"],
        true
    );
    let started = tool_text(&tool(
        server,
        "delegate_task",
        json!({"task":"Only child instructions","mode":"wait","timeoutMs":10000}),
    ));
    let child_id = started["taskId"].as_str().unwrap();
    assert_eq!(started["status"], "completed", "{started}");
    assert_eq!(started["thread"]["parentThreadId"], id);
    assert_eq!(started["thread"]["permissions"], "supervised");
    assert_eq!(started["messages"][0]["text"], "Only child instructions");
    assert!(!started.to_string().contains("Private parent instructions"));
    verify_independent_thread(server, &other);
    for mode in ["auto", "steer"] {
        verify_live_sends(&f, server, &window, mode);
    }
    verify_queue(&f, server, id, &other);
    let here = |action| {
        tool_text(&tool(
            server,
            "t3_thread_organize",
            json!({"action":action}),
        ))
    };
    assert_eq!(here("archive")["archivesWhenTurnEnds"], true);
    here("unarchive");
    assert_eq!(here("settle")["settlesWhenTurnEnds"], true);
    assert_eq!(f.json(&["thread", "show", id])["thread"]["settled"], false);
    let tasks = tool_text(&tool(server, "task_list", json!({})));
    assert_eq!(tasks["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(tasks["tasks"][0]["threadId"], child_id);
    f.rejects(&["thread", "delegate", child_id, "Nested"]);
    thread::scope(|scope| {
        let call = scope.spawn(|| tool(server, "device_pair", json!({"secretRef":reference})));
        let (request, action) = next_request();
        assert!(matches!(action, DesktopAction::DevicePair{secret_ref} if secret_ref == reference));
        fs::write(f.project.join("go"), "").unwrap();
        let (cancel, action) = next_request();
        assert_eq!(request, cancel);
        assert!(matches!(action, DesktopAction::Cancel));
        window.answer_desktop_tool(request, Ok(json!({"status":"late"})));
        assert_eq!(call.join().unwrap()["isError"], true);
    });
    until(|| f.json(&["thread", "show", id])["thread"]["status"] == "completed");
    assert_eq!(tool(server, "task_list", json!({}))["isError"], true);
    window.shutdown();
    drop(host);
    assert_eq!(
        f.json(&["thread", "visuals", id, attachment])[0]["html"],
        page
    );
    let saved = f.json(&["thread", "show", child_id]);
    assert_eq!(saved["thread"]["parentThreadId"], id);
    assert_eq!(saved["messages"][0]["text"], "Only child instructions");
    assert_eq!(f.json(&["thread", "show", id])["thread"]["settled"], true);
    let archived =
        serde_json::to_string(&History::new(f.data.clone()).load(&f.project).unwrap()).unwrap();
    assert!(!archived.contains(server["env"]["GLOBE_SESSION"].as_str().unwrap()));
    assert!(!archived.contains(&reference));
}

fn batch_session(f: &Fixture, flags: &[&str]) -> (Host, Greeted, Value) {
    let caller = f.home.join("caller");
    let host = f.host(&format!(
        r#"#!/bin/sh
set -eu
while [ "$#" -gt 1 ] && [ "$1" != --mcp-config ]; do shift; done
[ "$#" -gt 1 ] || exit 11
if mkdir '{dir}' 2>/dev/null; then
    cat "$2" > '{dir}/config'
    {parent}
else
    if mkdir first 2>/dev/null; then cat "$2" > first/config; fi
    {child}
fi"#,
        dir = caller.display(),
        parent = common::talker(&caller),
        child = common::talker(&f.project),
    ));
    let window = f.window();
    let args = [
        "thread",
        "start",
        ".",
        "Private caller instructions",
        "--provider",
        "claude",
    ];
    let parent = f.json(&[&args[..], flags].concat());
    let id = parent["threadId"].as_str().unwrap();
    until(|| {
        f.json(&["thread", "show", id])["messages"]
            .to_string()
            .contains(common::HALF)
    });
    let config: Value = serde_json::from_slice(&fs::read(caller.join("config")).unwrap()).unwrap();
    (host, window, config["mcpServers"]["globe"].clone())
}

#[test]
fn history_is_private_unless_the_local_user_opts_in_for_this_start() {
    let f = Fixture::new();
    let (host, window, private) = batch_session(&f, &["--local"]);
    let private_row = tool_text(&tool(&private, "t3_thread_configure", json!({})));
    let id = private_row["threadId"].as_str().unwrap();
    assert_eq!(private_row["runtimeMode"], "approval-required");
    let capabilities = |server| tool_text(&tool(server, "orchestrator_capabilities", json!({})));
    let disabled = capabilities(&private);
    assert_eq!(disabled["canDelegate"], false);
    assert_eq!(disabled["canLaunch"], false);
    for (name, args) in [
        ("t3_thread_read", json!({"threadId":id})),
        ("t3_thread_search", json!({"query":"Private caller"})),
        ("t3_thread_transfer", json!({"action":"status"})),
        ("t3_thread_update", json!({"action":"regenerate_title"})),
        ("delegate_task", json!({"task":"Review"})),
        (
            "t3_thread_launch",
            json!({"title":"Review","message":"Review"}),
        ),
        ("create_threads", json!({"threads":[{"title":"Review"}]})),
    ] {
        let denied = tool(&private, name, args);
        assert_eq!(denied["isError"], true, "{name}: {denied}");
        assert!(!denied.to_string().contains("Private caller instructions"));
    }
    for args in [
        &["thread", "send", id, "Continue", "--share-history"][..],
        &["thread", "delegate", id, "Review", "--share-history"],
        &["thread", "show", id, "--share-history"],
    ] {
        f.rejects(args);
    }
    let start = [
        "thread",
        "start",
        ".",
        "Shared instructions",
        "--provider",
        "claude",
        "--local",
        "--share-history",
    ];
    let session = private["env"]["GLOBE_SESSION"].as_str().unwrap();
    assert!(
        !f.invoke_as(&start, Stdio::null(), Some(session))
            .status
            .success()
    );
    assert_eq!(
        f.json(&["thread", "list", "--all"])
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let shared = f.json(&start);
    let shared_id = shared["threadId"].as_str().unwrap();
    until(|| {
        f.json(&["thread", "show", shared_id])["messages"]
            .to_string()
            .contains(common::HALF)
    });
    let config: Value =
        serde_json::from_slice(&fs::read(f.project.join("first/config")).unwrap()).unwrap();
    let caller = &config["mcpServers"]["globe"];
    let enabled = capabilities(caller);
    assert_eq!(enabled["canDelegate"], true);
    assert_eq!(enabled["canLaunch"], true);
    let read = |server, target: &str| tool(server, "t3_thread_read", json!({"threadId":target}));
    assert_eq!(
        tool_text(&read(caller, shared_id))["messages"][0]["text"],
        "Shared instructions"
    );
    assert_eq!(read(caller, id)["isError"], true);
    assert_eq!(read(&private, id)["isError"], true);
    assert_eq!(read(&private, shared_id)["isError"], true);
    assert_eq!(
        f.json(&["thread", "show", id])["messages"][0]["text"],
        "Private caller instructions"
    );
    drop(window);
    drop(host);
    let records = History::new(f.data.clone()).load(&f.project).unwrap();
    assert_eq!(records.len(), 2);
    for record in records {
        let expected = record.id == shared_id;
        let thread = globe_engine::thread::Thread::new(record, None, Default::default());
        assert_eq!(thread.shares_history(), expected);
    }
}

#[test]
fn agent_requests_cannot_supply_history_consent() {
    use globe_engine::engine::cli::Tool;
    for (name, arguments) in [
        ("delegate_task", json!({"task":"Review"})),
        (
            "t3_thread_launch",
            json!({"title":"Review","message":"Review"}),
        ),
        ("t3_thread_configure", json!({"threadId":ID})),
        ("t3_thread_send", json!({"threadId":ID,"message":"Review"})),
        ("create_threads", json!({"threads":[{"title":"Review"}]})),
    ] {
        let mut request = json!({"name":name,"arguments":arguments});
        assert!(
            serde_json::from_value::<Tool>(request.clone()).is_ok(),
            "{name}"
        );
        request["arguments"]["shareHistory"] = json!(true);
        assert!(serde_json::from_value::<Tool>(request).is_err(), "{name}");
    }
}

#[test]
fn concurrent_thread_launches_share_one_topic_and_leave_is_final_for_retries() {
    let f = Fixture::new();
    f.enable_topics();
    let (_host, _window, server) = batch_session(&f, &["--local", "--share-history"]);
    let parent = f.json(&["thread", "list", "--all"])[0]["threadId"]
        .as_str()
        .unwrap()
        .to_owned();
    let topic = |id: &str| {
        tool_text(&tool(
            &server,
            "t3_thread_read",
            json!({"threadId":id,"limit":0}),
        ))["thread"]["group"]
            .clone()
    };
    let leave = |id: &str| {
        tool_text(&tool(
            &server,
            "t3_thread_group",
            json!({"threadId":id,"action":"ungroup"}),
        ));
    };
    assert_eq!(
        tool(
            &server,
            "create_threads",
            json!({"threads":[{"title":"Draft"},{"prompt":" "}]})
        )["isError"],
        true
    );
    assert!(topic(&parent).is_null());
    let launch = || {
        tool_text(&tool(
            &server,
            "t3_thread_launch",
            json!({"message":"Review","title":"Live","clientRequestId":"reviews-live"}),
        ))
    };
    let drafts = || {
        tool_text(&tool(
            &server,
            "create_threads",
            json!({"clientRequestId":"reviews-idle","threads":[{"title":"First"},{"title":"Second"}]}),
        ))
    };
    let (live, idle) = thread::scope(|scope| {
        let concurrent = scope.spawn(launch);
        let idle = drafts();
        (concurrent.join().unwrap(), idle)
    });
    let group = topic(&parent);
    assert!(group["id"].is_string(), "{group}");
    let active = live["threadId"].as_str().unwrap();
    let first = idle["threads"][0]["threadId"].as_str().unwrap();
    let second = idle["threads"][1]["threadId"].as_str().unwrap();
    for id in [active, first, second] {
        assert_eq!(topic(id), group);
    }
    leave(&parent);
    leave(first);
    assert_eq!(launch()["threadId"], active);
    assert_eq!(drafts()["threads"][0]["threadId"], first);
    assert!(topic(&parent).is_null());
    assert!(topic(first).is_null());
    assert_eq!(topic(second), group);
    let later = tool_text(&tool(
        &server,
        "create_threads",
        json!({"clientRequestId":"later","threads":[{"title":"Later"}]}),
    ));
    let new = topic(&parent);
    assert!(new["id"].is_string());
    assert_ne!(new["id"], group["id"]);
    assert_eq!(
        topic(later["threads"][0]["threadId"].as_str().unwrap()),
        new
    );
    assert_eq!(topic(active), group);
}

#[test]
fn named_thread_groups_keep_membership_independent_and_scoped_across_restarts() {
    let f = Fixture::new();
    f.enable_topics();
    let group = json!({"id":"release-1","name":"Release","icon":{"kind":"lucide","name":"rocket","color":"blue"}});
    let mut outsider = Record::new(f.project.clone());
    outsider.permissions = Permissions::Manual;
    outsider.group = Some(serde_json::from_value(group.clone()).unwrap());
    outsider
        .session
        .import_exchange("Other".into(), "Unrelated".into());
    History::new(f.data.clone()).save(&outsider).unwrap();
    let unrelated = outsider.id;
    let (host, window, server) = batch_session(&f, &["--local", "--share-history"]);
    assert!(offers_topics(&server));
    let change = |args| tool(&server, "t3_thread_group", args);
    let parent = tool_text(&change(json!({"action":"group","group":group})));
    let parent_id = parent["threadId"].as_str().unwrap();
    let created = tool_text(&tool(
        &server,
        "create_threads",
        json!({"clientRequestId":"group-test","threads":[{"title":"Draft"}]}),
    ));
    let id = created["threads"][0]["threadId"].as_str().unwrap();
    let list =
        || tool_text(&tool(&server, "t3_thread_list", json!({})))["threads"][0]["group"].clone();
    assert_eq!(
        list(),
        group,
        "a fresh draft joins the caller's topic, icon included"
    );
    let snooze =
        json!({"action":"snooze","clientRequestId":"sleep","snoozedUntil":"2099-01-01T12:00:00Z"});
    let snoozed = |thread: &str| f.json(&["thread", "show", thread])["thread"]["snoozed"].clone();
    for invalid in [
        json!({"action":"snooze","threadId":unrelated}),
        json!({"action":"snooze","snoozedUntil":"2001-01-01T00:00:00Z"}),
        json!({"action":"unsnooze","snoozedUntil":"2099-01-01T12:00:00Z"}),
        json!({"action":"snooze","group":group}),
    ] {
        assert_eq!(change(invalid)["isError"], true);
    }
    assert_eq!(snoozed(parent_id), false);
    let slept = tool_text(&change(snooze.clone()));
    assert_eq!(slept["group"], group);
    assert_eq!(snoozed(parent_id), true);
    assert_eq!(snoozed(id), true);
    assert_eq!(snoozed(&unrelated), false);
    tool_text(&change(json!({"action":"unsnooze","threadId":id})));
    assert_eq!(snoozed(parent_id), false);
    assert_eq!(snoozed(id), false);
    assert_eq!(tool_text(&change(snooze.clone())), slept);
    assert_eq!(snoozed(parent_id), false);
    assert_eq!(
        tool_text(&change(json!({"threadId":id,"action":"ungroup"})))["group"],
        Value::Null
    );
    for invalid in [
        json!({"threadId":unrelated,"action":"group","group":group}),
        json!({"threadId":id,"action":"group","group":group,"environmentId":"other"}),
        json!({"threadId":id,"action":"group"}),
        json!({"threadId":id,"action":"group","group":{"id":"../release","name":"unsafe"}}),
        json!({"threadId":id,"action":"group","group":{"id":"safe","name":"line\nbreak"}}),
        json!({"threadId":id,"action":"group","group":{"id":"safe","name":"test","icon":{"kind":"lucide","name":"../x","color":"blue"}}}),
    ] {
        assert_eq!(change(invalid)["isError"], true);
    }
    let join =
        json!({"threadId":id,"action":"group","group":group,"clientRequestId":"first-group"});
    let original = tool_text(&change(join.clone()));
    assert_eq!(original["group"], group);
    assert_eq!(list(), group);
    assert_eq!(
        change(json!({"threadId":id,"action":"group","group":{"id":"new","name":"Release"}}))["isError"],
        true
    );
    let rename = json!({"threadId":id,"action":"group","group":{"id":"release-1","name":"QA"}});
    let mut updated = group.clone();
    updated["name"] = json!("QA");
    assert_eq!(tool_text(&change(rename))["group"], updated);
    assert_eq!(list(), updated);
    assert_eq!(
        tool_text(&change(json!({"threadId":id,"action":"ungroup"})))["group"],
        Value::Null
    );
    assert_eq!(list(), Value::Null);
    assert_eq!(tool_text(&change(join.clone())), original);
    assert_eq!(
        list(),
        Value::Null,
        "retry must not undo an intervening ungroup"
    );
    assert_eq!(
        f.json(&["thread", "show", parent_id])["thread"]["group"],
        group
    );
    assert_eq!(
        f.json(&["thread", "show", &unrelated])["thread"]["group"],
        group
    );
    fs::write(f.home.join("caller/go"), "").unwrap();
    until(|| f.json(&["thread", "show", parent_id])["thread"]["status"] == "completed");
    drop(window);
    drop(host);
    fs::rename(f.home.join("caller"), f.home.join("previous")).unwrap();
    let _host = f.host(&fs::read_to_string(f.data.join("provider")).unwrap());
    let _window = f.window();
    assert_eq!(
        f.json(&["thread", "show", parent_id])["thread"]["group"],
        group
    );
    f.json(&["thread", "send", parent_id, "Continue"]);
    until(|| {
        f.json(&["thread", "show", parent_id])["messages"]
            .as_array()
            .unwrap()
            .last()
            .is_some_and(|last| last.to_string().contains(common::HALF))
    });
    let config: Value =
        serde_json::from_slice(&fs::read(f.home.join("caller/config")).unwrap()).unwrap();
    let live = &config["mcpServers"]["globe"];
    let replay = tool_text(&tool(
        live,
        "create_threads",
        json!({"clientRequestId":"group-test","threads":[{"title":"Draft"}]}),
    ));
    assert_eq!(replay["threads"][0]["threadId"], id);
    assert_eq!(tool_text(&tool(live, "t3_thread_group", snooze)), slept);
    assert_eq!(snoozed(parent_id), false, "a retry must not undo the wake");
    assert_eq!(tool_text(&tool(live, "t3_thread_group", join)), original);
    assert_eq!(
        f.json(&["thread", "show", id])["thread"]["group"],
        Value::Null
    );
    let conflict = json!({"threadId":id,"action":"ungroup","clientRequestId":"first-group"});
    assert_eq!(tool(live, "t3_thread_group", conflict)["isError"], true);
    fs::write(f.home.join("caller/go"), "").unwrap();
    until(|| f.json(&["thread", "show", parent_id])["thread"]["status"] == "completed");
}

#[test]
fn create_threads_replays_independent_supervised_runs_in_request_order() {
    let f = Fixture::new();
    let (_host, _window, server) = batch_session(&f, &["--local", "--share-history"]);
    let capabilities = tool_text(&tool(&server, "orchestrator_capabilities", json!({})));
    assert!(!offers_topics(&server));
    assert_eq!(capabilities["features"]["threadGroups"], false);
    assert_eq!(
        tool(
            &server,
            "t3_thread_group",
            json!({"action":"group","group":{"id":"off","name":"Hidden"}})
        )["isError"],
        true
    );
    assert_eq!(capabilities["features"]["batchThreadCreation"], true);
    assert_eq!(capabilities["features"]["maxBatchThreads"], 20);
    for feature in [
        "appOwnedSubagents",
        "asyncPolling",
        "cancellation",
        "threadManagement",
        "incrementalThreadRead",
        "scheduledTasks",
    ] {
        assert_eq!(capabilities["features"][feature], true, "{feature}");
    }
    let key = "b".repeat(256);
    let request = json!({"clientRequestId":key,"threads":[
        {"prompt":"First task\nMore detail","runtimeMode":"inherit"},
        {"prompt":"Second task","title":"Review","interactionMode":"plan",
         "target":{"providerInstanceId":"claudeAgent","model":"default"}}
    ]});
    let create = || tool_text(&tool(&server, "create_threads", request.clone()));
    let (created, retry) = thread::scope(|scope| {
        let first = scope.spawn(create);
        let other = create();
        (first.join().unwrap(), other)
    });
    let rows = created["threads"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_ne!(rows[0]["threadId"], rows[1]["threadId"]);
    assert_eq!(rows[0]["title"], "First task");
    assert_eq!(rows[1]["title"], "Review");
    for (i, row) in rows.iter().enumerate() {
        let id = row["threadId"].as_str().unwrap();
        assert_eq!(retry["threads"][i]["threadId"], id);
        assert_eq!(retry["threads"][i]["runId"], row["runId"]);
        assert_eq!(row["runId"], format!("orbit:{id}:run:0"));
        assert_eq!(row["createdBy"], "agent");
        assert_eq!(row["creationSource"], "mcp");
        assert_eq!(row["providerInstanceId"], "claudeAgent");
        assert!(row["model"].is_string());
        assert!(row["link"].as_str().unwrap().contains(id));
        let read = tool_text(&tool(&server, "t3_thread_read", json!({"threadId":id})));
        assert_eq!(read["thread"]["permissions"], "supervised");
        assert_eq!(read["thread"]["projectId"], capabilities["projectId"]);
        assert_eq!(read["thread"]["interactionMode"], ["default", "plan"][i]);
        assert!(read["thread"]["parentThreadId"].is_null());
        assert_eq!(read["thread"]["runCount"], 1);
        assert_eq!(read["messages"][0]["text"], request["threads"][i]["prompt"]);
        assert!(!read.to_string().contains("Private caller instructions"));
    }
    let listed = tool_text(&tool(
        &server,
        "t3_thread_list",
        json!({"clientRequestId":key}),
    ));
    assert_eq!(listed["threads"].as_array().unwrap().len(), 2);
    assert_eq!(
        tool_text(&tool(&server, "task_list", json!({})))["tasks"],
        json!([])
    );
    fs::write(f.project.join("go"), "").unwrap();
    for row in rows {
        let result = tool_text(&tool(
            &server,
            "t3_thread_wait",
            json!({
                "threadId":row["threadId"],"runId":row["runId"],"timeoutMs":10000
            }),
        ));
        assert_eq!(result["status"], "completed");
    }
    assert_eq!(create()["threads"][0]["runId"], rows[0]["runId"]);
    assert_eq!(
        f.json(&["thread", "list", "--all"])
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn create_threads_restores_idle_receipts_and_starts_only_on_an_owned_send() {
    let f = Fixture::new();
    let (host, window, server) = batch_session(&f, &["--local", "--share-history"]);
    let parent = f.json(&["thread", "list"]);
    let caller_id = parent[0]["threadId"].as_str().unwrap();
    let request = json!({"clientRequestId":"drafts","threads":[{"title":"Save for later"},{}]});
    let created = tool_text(&tool(&server, "create_threads", request.clone()));
    let idle = &created["threads"][0];
    let id = idle["threadId"].as_str().unwrap();
    assert_eq!(idle["status"], "idle");
    assert_eq!(idle["runId"], Value::Null);
    assert_eq!(idle["title"], "Save for later");
    assert_ne!(created["threads"][1]["threadId"], id);
    assert!(!f.project.join("first").exists());
    fs::write(f.home.join("caller/go"), "").unwrap();
    until(|| f.json(&["thread", "show", caller_id])["thread"]["status"] == "completed");
    assert_eq!(
        tool(&server, "create_threads", request.clone())["isError"],
        true
    );
    drop(window);
    drop(host);

    fs::rename(f.home.join("caller"), f.home.join("previous")).unwrap();
    let _host = f.host(&fs::read_to_string(f.data.join("provider")).unwrap());
    let archive = globe_engine::archive::Worker::read_only(f.data.clone());
    let window = globe_engine::engine::Engine::linked(Some(archive));
    window.set_spaces(f.live_spaces());
    window.link(f.window()).unwrap();
    window.load(&f.project, Default::default()).unwrap();
    window.sync();
    f.json(&["thread", "send", caller_id, "Continue"]);
    until(|| {
        f.json(&["thread", "show", caller_id])["messages"]
            .as_array()
            .unwrap()
            .last()
            .is_some_and(|last| last.to_string().contains(common::HALF))
    });
    let config: Value =
        serde_json::from_slice(&fs::read(f.home.join("caller/config")).unwrap()).unwrap();
    let live = &config["mcpServers"]["globe"];
    assert_eq!(
        tool_text(&tool(live, "create_threads", request.clone())),
        created
    );
    let mut conflict = request;
    conflict["threads"][1]["prompt"] = json!("Unexpected start");
    assert_eq!(tool(live, "create_threads", conflict)["isError"], true);
    let spare = created["threads"][1]["threadId"].as_str().unwrap();
    let draft = window.thread(spare).unwrap();
    draft
        .desk(globe_engine::thread::Action::KeepDraft(
            "Unsent work".into(),
        ))
        .unwrap();
    draft.save_draft("Unsent work".into()).unwrap();
    assert_eq!(
        tool(
            live,
            "t3_thread_send",
            json!({"threadId":spare,"message":"Start"})
        )["isError"],
        true
    );
    assert!(!f.project.join("first").exists());
    let send = json!({"threadId":id,"message":"Start now","clientRequestId":"first prompt"});
    for _ in 0..2 {
        let sent = tool_text(&tool(live, "t3_thread_send", send.clone()));
        assert_eq!(sent["runId"], format!("orbit:{id}:run:0"));
    }
    let read = tool_text(&tool(live, "t3_thread_read", json!({"threadId":id})));
    assert_eq!(read["thread"]["runCount"], 1);
    assert_eq!(read["messages"][0]["text"], "Start now");
    assert_eq!(read["thread"]["permissions"], "supervised");
    window.shutdown();
}

#[test]
fn create_threads_retries_only_the_original_batch_after_a_failed_save() {
    let f = Fixture::new();
    let (_host, _window, server) = batch_session(&f, &["--local", "--share-history"]);
    let create = |title: &str| {
        tool(
            &server,
            "create_threads",
            json!({"clientRequestId":"recover","threads":[{"title":title}]}),
        )
    };
    let storage = f.data.join("threads");
    let parked = f.data.join("parked");
    fs::rename(&storage, &parked).unwrap();
    fs::write(&storage, "temporarily unavailable").unwrap();
    let failed = create("Draft");
    fs::rename(&storage, f.data.join("obstruction")).unwrap();
    fs::rename(&parked, &storage).unwrap();
    assert_eq!(failed["isError"], true, "{failed}");
    assert!(failed.to_string().contains("could not save"), "{failed}");
    assert_eq!(create("Changed")["isError"], true);

    let retry = || tool_text(&create("Draft"));
    let created = thread::scope(|scope| {
        let other = scope.spawn(retry);
        let created = retry();
        assert_eq!(other.join().unwrap(), created);
        created
    });
    assert_eq!(created["threads"][0]["status"], "idle");
    assert_eq!(retry(), created);
    let list = tool_text(&tool(
        &server,
        "t3_thread_list",
        json!({"clientRequestId":"recover"}),
    ));
    assert_eq!(list["threads"].as_array().unwrap().len(), 1);
    assert_eq!(
        list["threads"][0]["threadId"],
        created["threads"][0]["threadId"]
    );
}

#[test]
fn create_threads_resumes_a_partial_batch_and_refuses_a_changed_suffix() {
    let f = Fixture::new();
    f.enable_topics();
    let (_host, _window, server) = batch_session(&f, &["--local", "--share-history"]);
    let idle = tool_text(&tool(
        &server,
        "create_threads",
        json!({"clientRequestId":"earlier","threads":[{"title":"Earlier"}]}),
    ));
    let id = &idle["threads"][0]["threadId"];
    let send = |request: &str| {
        tool(
            &server,
            "t3_thread_send",
            json!({"threadId":id,"clientRequestId":request,"message":request}),
        )
    };
    let wait = |id: &Value| {
        let finished = tool_text(&tool(
            &server,
            "t3_thread_wait",
            json!({"threadId":id,"timeoutMs":10000}),
        ));
        assert_eq!(finished["status"], "completed", "{finished}");
    };
    let gate = f.project.join("go");
    fs::write(&gate, "").unwrap();
    let first = tool_text(&send("Start"));
    wait(id);
    fs::rename(&gate, f.project.join("first-done")).unwrap();

    let items: Vec<_> = (1..=9)
        .map(|i| json!({"prompt":format!("Review {i}")}))
        .collect();
    let request = json!({"clientRequestId":"reviews","threads":items});
    let list = || {
        tool_text(&tool(
            &server,
            "t3_thread_list",
            json!({"clientRequestId":"reviews"}),
        ))
    };
    let partial = tool(&server, "create_threads", request.clone());
    assert_eq!(partial["isError"], true, "{partial}");
    let before = list();
    let running = before["threads"].as_array().unwrap();
    assert_eq!(running.len(), 8, "{partial}");
    let group = &running[0]["group"];
    assert!(group["id"].is_string());
    assert!(running.iter().all(|row| &row["group"] == group));
    assert_eq!(tool_text(&send("Start")), first);
    let blocked = send("Follow up");
    assert_eq!(blocked["isError"], true, "{blocked}");
    let queued = tool_text(&tool(
        &server,
        "t3_thread_send",
        json!({
            "threadId":running[1]["threadId"],"message":"Queue this","mode":"queue"
        }),
    ));
    assert_eq!(queued["delivery"], "queued");
    fs::write(&gate, "").unwrap();
    wait(&running[0]["threadId"]);
    let resumed = tool_text(&send("Follow up"));
    assert_eq!(resumed["delivery"], "started");
    assert_eq!(
        resumed["runId"],
        format!("orbit:{}:run:1", id.as_str().unwrap())
    );
    wait(id);

    let mut conflict = request.clone();
    conflict["threads"][8]["prompt"] = json!("Other work");
    assert_eq!(tool(&server, "create_threads", conflict)["isError"], true);
    assert_eq!(list()["threads"].as_array().unwrap().len(), 8);
    let retried = tool_text(&tool(&server, "create_threads", request.clone()));
    let rows = retried["threads"].as_array().unwrap();
    assert_eq!(rows.len(), 9);
    for row in running {
        assert!(rows[..8].iter().any(|t| t["threadId"] == row["threadId"]));
    }
    assert_eq!(rows[8]["title"], "Review 9");
    let mut extended = request;
    extended["threads"]
        .as_array_mut()
        .unwrap()
        .push(json!({"prompt":"Extra work"}));
    assert_eq!(tool(&server, "create_threads", extended)["isError"], true);
    let final_list = list();
    let all = final_list["threads"].as_array().unwrap();
    assert_eq!(all.len(), 9);
    assert!(all.iter().all(|row| &row["group"] == group));
}

#[test]
fn create_threads_checks_the_whole_batch_and_the_live_caller_before_launch() {
    let f = Fixture::new();
    let (_host, _window, server) = batch_session(&f, &["--local", "--share-history"]);
    let create = |threads| {
        tool(
            &server,
            "create_threads",
            json!({"clientRequestId":"check","threads":threads}),
        )
    };
    let first = json!({"prompt":"Allowed"});
    for invalid in [
        json!({"prompt":"No","runtimeMode":"full-access"}),
        json!({"prompt":"No","target":{"projectId":"another"}}),
        json!({"prompt":"No","target":{"environmentId":"remote"}}),
        json!({"prompt":"No","target":{"model":"invalid model"}}),
        json!({"prompt":"No","target":{"driverKind":"codex","providerInstanceId":"claudeAgent"}}),
        json!({"prompt":"No","workspaceStrategy":{"type":"worktree"}}),
        json!({"prompt":" /unsafe"}),
    ] {
        assert_eq!(create(json!([first, invalid]))["isError"], true);
    }
    assert_eq!(create(json!([]))["isError"], true);
    assert_eq!(create(json!(vec![first.clone(); 21]))["isError"], true);
    let mut stale = server.clone();
    stale["env"]["GLOBE_SESSION"] = json!(ID);
    let request = json!({"threads":[first],"clientRequestId":"check"});
    assert_eq!(
        tool(&stale, "create_threads", request.clone())["isError"],
        true
    );
    assert_eq!(
        f.json(&["thread", "list", "--all"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let started = tool_text(&create(json!([first])));
    let id = started["threads"][0]["threadId"].as_str().unwrap();
    until(|| {
        f.json(&["thread", "show", id])["messages"]
            .to_string()
            .contains(common::HALF)
    });
    let config: Value =
        serde_json::from_slice(&fs::read(f.project.join("first/config")).unwrap()).unwrap();
    let child = &config["mcpServers"]["globe"];
    assert_eq!(tool(child, "create_threads", request)["isError"], true);
    assert_eq!(
        f.json(&["thread", "list", "--all"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn create_threads_never_substitutes_the_project_root_for_a_private_worktree() {
    let f = Fixture::new();
    f.git(&["init", "-b", "main"]);
    f.git(&["commit", "--allow-empty", "-m", "Initial"]);
    let (_host, _window, server) = batch_session(&f, &["--worktree", "HEAD", "--share-history"]);
    let capabilities = tool_text(&tool(&server, "orchestrator_capabilities", json!({})));
    assert_eq!(capabilities["features"]["batchThreadCreation"], false);
    let blocked = tool(
        &server,
        "create_threads",
        json!({"threads":[{"prompt":"No fallback"}]}),
    );
    assert_eq!(blocked["isError"], true);
    assert!(
        blocked["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("worktree")
    );
    assert_eq!(
        f.json(&["thread", "list", "--all"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn restart_replaces_one_active_delegate_turn_and_retry_keeps_its_receipt() {
    let f = Fixture::new();
    let child = r#"
while IFS= read -r line; do
    case "$line" in
        *'"subtype":"interrupt"'*)
            echo '{"type":"result","terminal_reason":"aborted_streaming"}' ;;
        *'"type":"user"'*)
            echo '{"type":"system","subtype":"init","session_id":"test","model":"mock","cwd":"/"}'
            case "$line" in
                *original*) touch blocked ;;
                *) echo '{"type":"result","result":"finished"}' ;;
            esac ;;
    esac
done"#;
    let _host = f.host(&format!(
        r#"#!/bin/sh
set -eu
if mkdir parent 2>/dev/null; then
    while [ "$1" != --mcp-config ]; do shift; done
    cat "$2" > parent/config
    {parent}
else
    {child}
fi"#,
        parent = common::talker(&f.project),
    ));
    let _window = f.window();
    let parent = f.json(&[
        "thread",
        "start",
        ".",
        "Manage task",
        "--provider",
        "claude",
        "--local",
        "--share-history",
    ]);
    let id = parent["threadId"].as_str().unwrap();
    let show = |id: &str| f.json(&["thread", "show", id]);
    until(|| show(id)["messages"].to_string().contains(common::HALF));
    let config: Value =
        serde_json::from_slice(&fs::read(f.project.join("parent/config")).unwrap()).unwrap();
    let server = &config["mcpServers"]["globe"];
    let child = tool_text(&tool(server, "delegate_task", json!({"task":"original"})));
    let task = child["taskId"].as_str().unwrap();
    until(|| f.project.join("blocked").exists());
    let send = |mode: &str| {
        tool_text(&tool(
            server,
            "t3_thread_send",
            json!({
                "threadId":task,"message":"replacement","mode":mode,"clientRequestId":mode
            }),
        ))
    };
    let queued = send("auto");
    assert_eq!(queued["delivery"], "queued");
    tool_text(&tool(
        server,
        "t3_queue",
        json!({"threadId":task,"action":"cancel","queuedRunId":queued["runId"]}),
    ));
    let restarted = send("restart");
    assert_eq!(restarted["delivery"], "restarted");
    assert_eq!(restarted["taskId"], task);
    until(|| show(task)["thread"]["status"] == "completed");
    assert_eq!(send("restart"), restarted);
    let finished = tool_text(&tool(
        server,
        "t3_thread_wait",
        json!({"threadId":task,"runId":restarted["runId"]}),
    ));
    assert_eq!(finished["runId"], restarted["runId"]);
    assert_eq!(finished["status"], "completed");
    assert_eq!(finished["timedOut"], false);
    let read = tool_text(&tool(server, "t3_thread_read", json!({"threadId":task})));
    assert_eq!(read["thread"]["runCount"], 2);
    assert_eq!(read["recentRuns"][1]["status"], "interrupted");
    fs::write(f.project.join("go"), "").unwrap();
}

#[test]
fn a_wait_can_follow_an_independent_thread_through_its_delegates_and_completion_turn() {
    let f = Fixture::new();
    let script = format!(
        r#"#!/bin/sh
set -eu
while [ "$1" != --mcp-config ]; do shift; done
if mkdir caller 2>/dev/null; then
    cat "$2" > caller/config
    {caller}
elif mkdir lead 2>/dev/null; then
    cat "$2" > lead/config
    {lead}
else
    mkdir worker
    {worker}
fi"#,
        caller = common::talker(&f.project.join("caller")),
        lead = common::talker(&f.project.join("lead")),
        worker = common::talker(&f.project.join("worker")),
    );
    let _host = f.host(&script);
    let _window = f.window();
    let active = |id: &str| {
        until(|| {
            f.json(&["thread", "show", id])["messages"]
                .to_string()
                .contains(common::HALF)
        });
    };
    let server = |dir: &str| {
        let config: Value =
            serde_json::from_slice(&fs::read(f.project.join(dir).join("config")).unwrap()).unwrap();
        config["mcpServers"]["globe"].clone()
    };
    let parent = f.json(&[
        "thread",
        "start",
        ".",
        "Caller",
        "--provider",
        "claude",
        "--local",
        "--share-history",
    ]);
    active(parent["threadId"].as_str().unwrap());
    let caller = server("caller");
    let lead = tool_text(&tool(
        &caller,
        "t3_thread_launch",
        json!({"title":"Lead","message":"Coordinate"}),
    ));
    let id = lead["threadId"].as_str().unwrap();
    active(id);
    let worker = tool_text(&tool(
        &server("lead"),
        "delegate_task",
        json!({"task":"Check the work"}),
    ));
    let task = worker["taskId"].as_str().unwrap();
    active(task);
    let request = |target: &str, run: &Value, ms: u64| {
        let mut args = json!({"threadId":target,"timeoutMs":ms,"untilDelegatedWorkSettled":true});
        if !run.is_null() {
            args["runId"] = run.clone();
        }
        tool(&caller, "t3_thread_wait", args)
    };
    assert_eq!(request(task, &Value::Null, 1)["isError"], true);
    fs::write(f.project.join("lead/go0"), "").unwrap();
    let first = tool_text(&tool(
        &caller,
        "t3_thread_wait",
        json!({
            "threadId":id,"runId":lead["runId"],"timeoutMs":10000
        }),
    ));
    assert_eq!(first["status"], "completed");
    assert_eq!(first["timedOut"], false);
    assert!(first.get("resultRun").is_none());
    let waiting = || tool_text(&request(id, &lead["runId"], 10));
    let pending = waiting();
    assert_eq!(pending["timedOut"], true, "{pending}");
    assert!(pending.get("resultRun").is_none());
    assert!(!pending.to_string().contains(task));
    fs::write(f.project.join("worker/go"), "").unwrap();
    until(|| {
        f.json(&["thread", "show", id])["messages"]
            .to_string()
            .contains(task)
    });
    assert_eq!(waiting()["timedOut"], true);
    fs::write(f.project.join("lead/go1"), "").unwrap();
    let finished = tool_text(&request(id, &lead["runId"], 10000));
    assert_eq!(finished["timedOut"], false, "{finished}");
    assert_eq!(finished["runId"], lead["runId"]);
    assert_eq!(
        finished["resultRun"],
        json!({"runId":format!("orbit:{id}:run:1"), "status":"completed"})
    );
    assert_eq!(
        tool_text(&request(id, &Value::Null, 10000))["resultRun"],
        finished["resultRun"]
    );
}

#[test]
fn async_delegates_hold_the_parent_open_and_deliver_only_their_ids() {
    delegation_lifecycle(false);
}

#[test]
fn interrupting_an_idle_parent_stops_delegates_and_discards_late_results() {
    delegation_lifecycle(true);
}

fn delegation_lifecycle(cancel: bool) {
    let f = Fixture::new();
    let child_dir = f.project.join("children");
    fs::create_dir(&child_dir).unwrap();
    let script = format!(
        r#"#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
    if [ "$1" = --mcp-config ]; then
        if mkdir parent 2>/dev/null; then
            cat "$2" > parent/config
            {parent}
        else
            {child}
        fi
        exit 0
    fi
    shift
done
exit 11"#,
        parent = common::talker(&f.project),
        child = common::talker(&child_dir)
    );
    let _host = f.host(&script);
    let _window = f.window();
    let parent = f.json(&[
        "thread",
        "start",
        ".",
        "Parent only",
        "--provider",
        "claude",
        "--local",
        "--share-history",
    ]);
    let id = parent["threadId"].as_str().unwrap();
    let show = |id: &str| f.json(&["thread", "show", id]);
    until(|| show(id)["messages"].to_string().contains(common::HALF));
    let config: Value =
        serde_json::from_slice(&fs::read(f.project.join("parent/config")).unwrap()).unwrap();
    let server = &config["mcpServers"]["globe"];
    let spawn = |text: &str| {
        let result = tool_text(&tool(
            server,
            "delegate_task",
            json!({"task":text, "clientRequestId":text}),
        ));
        result["taskId"].as_str().unwrap().to_owned()
    };
    let (first, second) = thread::scope(|scope| {
        let a = scope.spawn(|| spawn("private first child prompt"));
        let retry = scope.spawn(|| spawn("private first child prompt"));
        let b = scope.spawn(|| {
            let result = tool_text(&tool(
                server,
                "delegate_task",
                json!({"task":"private second child prompt","mode":"wait","timeoutMs":10}),
            ));
            assert_eq!(result["waitTimedOut"], true, "{result}");
            assert!(result["next"].is_string());
            result["taskId"].as_str().unwrap().to_owned()
        });
        let first = a.join().unwrap();
        assert_eq!(first, retry.join().unwrap());
        (first, b.join().unwrap())
    });
    assert_ne!(first, second);
    assert_eq!(
        tool_text(&tool(server, "task_list", json!({})))["tasks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        tool(
            server,
            "delegate_task",
            json!({"task":"another request","clientRequestId":"private first child prompt"})
        )["isError"],
        true
    );
    for task in [&first, &second] {
        until(|| show(task)["messages"].to_string().contains(common::HALF));
    }
    fs::write(f.project.join("go"), "").unwrap();
    until(|| show(id)["thread"]["status"] != "running");
    assert_eq!(show(id)["thread"]["status"], "background");
    f.rejects(&["thread", "settle", id]);
    if cancel {
        f.json(&["thread", "interrupt", id]);
        for task in [&first, &second] {
            until(|| {
                matches!(
                    show(task)["thread"]["status"].as_str(),
                    Some("stopping" | "stopped" | "cutOff")
                )
            });
        }
        fs::write(child_dir.join("go"), "").unwrap();
        for task in [&first, &second] {
            until(|| {
                !matches!(
                    show(task)["thread"]["status"].as_str(),
                    Some("stopping" | "running")
                )
            });
        }
        let row = show(id);
        assert_eq!(row["thread"]["status"], "completed");
        assert!(!row["messages"].to_string().contains(&first));
        assert!(!row["messages"].to_string().contains(&second));
        return;
    }
    fs::write(child_dir.join("go"), "").unwrap();
    until(|| {
        let row = show(id);
        row["thread"]["status"] == "completed" && row["messages"].to_string().contains(&second)
    });
    let row = show(id);
    let transcript = row["messages"].to_string();
    for task in [&first, &second] {
        assert_eq!(transcript.matches(task.as_str()).count(), 1, "{row}");
    }
    assert!(!transcript.contains("child prompt"));
}

#[test]
fn link_changes_persist_and_offline_listing_never_opens_a_session() {
    let f = Fixture::new();
    let id = f.seed(Permissions::Manual);
    let pr = "https://github.com/org/repo/pull/27";
    let issue = "https://gitlab.com/group/demo/-/issues/12";
    let host = f.host(&common::talker(&f.project));
    let window = f.window();
    let first = f.json(&["thread", "link", &id, pr, pr]);
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["items"][0]["watching"], false);
    f.rejects(&["thread", "watch", &id, pr, "--until", "forever"]);
    f.rejects(&["thread", "watch", &id, pr]);
    f.rejects(&["thread", "link", &id, "file:///org/repo/pull/123"]);
    f.json(&["thread", "link", &id, issue]);
    f.json(&["thread", "unlink", &id, pr]);
    drop(window);
    drop(host);
    let saved = f.json(&["thread", "links", &id]);
    assert_eq!(saved["items"].as_array().unwrap().len(), 1);
    assert_eq!(saved["items"][0]["url"], issue);
    assert!(globe_host::connect(&f.data).is_err());
}
