#![allow(clippy::unwrap_used)]
use super::*;
use crate::{
    archive::Worker,
    engine::{Engine, Space, cli::Tool},
    history::Record,
    links::Edit,
    models::Model,
    thread::{Action, State},
};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::{
    process::{Leftovers, Limit, capture},
    runtime::Permissions,
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

const URL: &str = "https://github.com/acme/app/pull/12";
const PROVIDER: &str = r#"#!/bin/sh
set -eu
while test "$1" != --mcp-config; do shift; done
cat "$2" > config
IFS= read -r line
echo '{"type":"system","subtype":"init","session_id":"test","model":"fixture","cwd":"/"}'
cat >/dev/null
"#;
const FORGE: &str = r#"#!/bin/sh
set -eu
dir=${0%/*}
test "$1" = api
test "$3" = --hostname
test "$4" = github.com
echo "$2" >> "$dir/requests"
case "$2" in
    graphql)
        case "$6" in 'query=query ReadPull('*) ;; *) exit 1 ;; esac
        test "$8" = owner=acme
        test "${10}" = name=app
        test "${12}" = number=12
        cat "$dir/pr"
        if test -p "$dir/meta-ready"; then
            echo ready > "$dir/meta-ready"
            IFS= read -r release < "$dir/meta-release"
        fi ;;
    'repos/acme/app/pulls/12/files?per_page=20&page=1')
        if test -f "$dir/next"; then mv "$dir/next" "$dir/pr"; fi
        if test -p "$dir/files-ready"; then
            echo ready > "$dir/files-ready"
            IFS= read -r release < "$dir/files-release"
        fi
        cat "$dir/files" ;;
    *) exit 1 ;;
esac
"#;

struct Host {
    window: Engine,
    parent: ThreadHandle,
    key: String,
    project: PathBuf,
    folder: tempfile::TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.window.shutdown();
    }
}

fn pull(head: char, base: char) -> String {
    let head = head.to_string().repeat(40);
    json!({"data":{"repository":{"nameWithOwner":"acme/app","pullRequest":{
        "number":12,"headRefOid":head,"baseRefOid":base.to_string().repeat(40),
        "commits":{"nodes":[{"commit":{"oid":head}}]},"changedFiles":2
    }}}})
    .to_string()
}

impl Host {
    fn new(permissions: Permissions) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().canonicalize().unwrap();
        let project = dir.join("project");
        fs::create_dir(&project).unwrap();
        for args in [
            &["init", "--template="][..],
            &["remote", "add", "origin", "git@github.com:acme/app.git"],
        ] {
            let mut cmd = Command::new("/usr/bin/git");
            cmd.args(args)
                .current_dir(&project)
                .env_clear()
                .env("HOME", &dir)
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            assert!(
                capture(
                    &mut cmd,
                    Duration::from_secs(10),
                    Limit::Complete(8192),
                    Leftovers::Stop,
                    |_| false
                )
                .unwrap()
                .status
                .success()
            );
        }
        globe_testing::script(&dir.join("fixture-gh"), FORGE);
        globe_testing::script(&dir.join("provider"), PROVIDER);
        fs::write(dir.join("pr"), pull('a', 'b')).unwrap();
        fs::write(dir.join("files"), json!([
            {"filename":"src/config.rs","status":"modified","additions":1,"deletions":1,"patch":"@@ -7,2 +7,2 @@ pub fn load_config()\n context\n-old\n+new"},
            {"filename":"tests/check.rs","status":"removed","additions":0,"deletions":1,"patch":"@@ -4 +3,0 @@\n-old"}
        ]).to_string()).unwrap();
        let worker = Worker::start(dir.join("data")).with_agent_tools("/bin/false".into());
        let window = Engine::new(Some(worker));
        let engine = window.test_owner();
        engine.set_spaces(vec![Space {
            root: project.clone(),
            name: "Demo".into(),
            symbol: "D".into(),
            colors: (0, 0),
            model: Model::default(),
            instructions: Some(false),
        }]);
        engine.loaded(&project);
        engine.use_program(dir.join("provider"));
        let mut record = Record::new(project.clone());
        record.permissions = permissions;
        let parent = engine.adopt(record, Model::default());
        let watch = parent.watch(None).unwrap();
        parent
            .desk(Action::Submit("Review the linked change".into()))
            .unwrap();
        block_on(
            async {
                while !parent.read(|t| t.record().session.info().is_some()) {
                    assert_ne!(parent.state(), State::Error);
                    watch.pushes.recv().await.unwrap();
                }
            }
            .or(async {
                Timer::after(Duration::from_secs(10)).await;
                panic!("scripted provider did not start")
            }),
        );
        let config: Value =
            serde_json::from_slice(&fs::read(project.join("config")).unwrap()).unwrap();
        let key = config["mcpServers"]["globe"]["env"]["GLOBE_SESSION"]
            .as_str()
            .unwrap()
            .to_owned();
        Self {
            window,
            parent,
            key,
            project,
            folder,
        }
    }

    fn call(&self, name: &str, args: Value) -> Result<Value, String> {
        let tool: Tool = serde_json::from_value(json!({"name":name,"arguments":args})).unwrap();
        let Reply::Tool(result) = tool.run(&self.parent, &self.key, "guide", None)? else {
            panic!("missing result")
        };
        Ok(result)
    }

    fn link(&self) {
        self.parent
            .desk(Action::Links(Box::new(Edit::Link {
                kind: Kind::Pull,
                urls: vec![URL.into()],
            })))
            .unwrap();
    }
}

#[test]
fn linked_guide_survives_archive_reload_and_detects_a_moving_revision() {
    let host = Host::new(Permissions::Manual);
    host.link();
    let read = || {
        host.call("read_pull_request_guide", json!({"number":12}))
            .unwrap()
    };
    assert_eq!(read()["guide"], Value::Null);
    let write = || {
        host.call(
            "write_pull_request_guides",
            json!({"pullRequests":[{"url":URL},{"number":13},{},{"url":"https://github.com/acme/other/pull/12"}]}),
        )
        .unwrap()
    };
    let outcomes = write();
    assert_eq!(outcomes["guides"][0]["outcome"], "started", "{outcomes}");
    assert_eq!(outcomes["guides"][1]["outcome"], "failed");
    assert_eq!(outcomes["guides"][2]["outcome"], "failed");
    assert_eq!(outcomes["guides"][3]["repository"], "acme/other");
    assert_eq!(outcomes["guides"][3]["outcome"], "failed");
    let result = read();
    assert_eq!(result["currentHeadSha"], "a".repeat(40));
    assert_eq!(result["stale"], false);
    assert_eq!(result["run"], Value::Null);
    let guide = &result["guide"];
    assert_eq!(guide["stops"][0]["files"][0]["path"], "src/config.rs");
    assert!(
        guide["stops"][0]["summary"]
            .as_str()
            .unwrap()
            .contains("load_config")
    );
    assert_eq!(guide["stops"][0]["excerpts"][0]["start"], 8);
    assert_eq!(guide["stops"][0]["excerpts"][0]["side"], "new");
    assert_eq!(guide["stops"][1]["excerpts"][0]["side"], "old");
    let saved = host
        .parent
        .engine
        .archive()
        .unwrap()
        .load(host.project.clone(), None)
        .recv_blocking()
        .unwrap()
        .unwrap();
    assert_eq!(
        saved.records[0].links()[0].guide.as_ref().unwrap().head,
        "a".repeat(40)
    );
    let dir = host.folder.path();
    fs::write(dir.join("next"), pull('c', 'b')).unwrap();
    assert_eq!(write()["guides"][0]["outcome"], "failed");
    let stale = read();
    assert_eq!(stale["guide"], *guide);
    assert_eq!(stale["stale"], true);
    assert_eq!(stale["run"]["_tag"], "Failed");
    assert_eq!(write()["guides"][0]["outcome"], "started");
    assert_eq!(read()["guide"]["headSha"], "c".repeat(40));
    fs::write(dir.join("pr"), pull('c', 'd')).unwrap();
    assert_eq!(read()["stale"], true);
}

#[test]
fn a_short_batch_budget_returns_unstarted_targets_without_opening_github() {
    let host = Host::new(Permissions::Manual);
    host.link();
    let request: WriteGuides = serde_json::from_value(json!({
        "pullRequests":[{"url":URL},{"number":13}]
    }))
    .unwrap();
    let session = Session::open(&host.parent, &host.key, true).unwrap();
    let Reply::Tool(result) = request.write(&session, std::time::Instant::now()).unwrap() else {
        panic!("missing batch result")
    };
    assert_eq!(result["guides"][0]["url"], URL);
    assert_eq!(result["guides"][1]["number"], 13);
    for row in result["guides"].as_array().unwrap() {
        assert_eq!(row["outcome"], "failed");
        assert!(row["detail"].as_str().unwrap().contains("smaller batch"));
    }
    assert!(!host.folder.path().join("requests").exists());
}

#[test]
fn plan_can_read_the_linked_branch_but_invalid_callers_and_targets_cannot_start_a_tour() {
    let host = Host::new(Permissions::Plan);
    host.link();
    host.parent
        .desk(Action::NotePull(Some(github::PullRequest {
            number: 12,
            head: "a".repeat(40),
            stage: github::Stage::Open,
            checks: github::Checks::None,
        })))
        .unwrap();
    let read = "read_pull_request_guide";
    let write = "write_pull_request_guides";
    assert!(
        host.call(write, json!({"pullRequests":[{"number":12}]}))
            .is_err()
    );
    let tool: Tool =
        serde_json::from_value(json!({"name":read,"arguments":{"number":12}})).unwrap();
    assert!(tool.run(&host.parent, "wrong", "test", None).is_err());
    for args in [
        json!({"url":URL,"number":13}),
        json!({"url":URL,"repository":"acme/other"}),
        json!({"url":URL,"host":"elsewhere.invalid"}),
        json!({"url":"https://github.com/acme/app/issues/12"}),
        json!({"number":13}),
        json!({"url":"x".repeat(2049)}),
    ] {
        assert!(host.call(read, args).is_err());
    }
    assert!(!host.folder.path().join("requests").exists());
    assert_eq!(host.call(read, json!({})).unwrap()["url"], URL);
}

fn gate(dir: &Path, stage: &str) -> (impl FnOnce(), fs::File) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let ready = dir.join(format!("{stage}-ready"));
    let release = dir.join(format!("{stage}-release"));
    let mut mkfifo = Command::new("/usr/bin/mkfifo");
    mkfifo.arg(&ready).arg(&release);
    assert!(
        capture(
            &mut mkfifo,
            Duration::from_secs(5),
            Limit::Complete(1024),
            Leftovers::Stop,
            |_| false
        )
        .unwrap()
        .status
        .success()
    );
    let pipe = |path: &Path| {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap()
    };
    let signal = pipe(&ready);
    let wait = move || {
        let timeout = Timespec::try_from(Duration::from_secs(10)).unwrap();
        let mut fds = [PollFd::new(&signal, PollFlags::IN)];
        assert_eq!(poll(&mut fds, Some(&timeout)).unwrap(), 1);
        fs::remove_file(ready).unwrap();
    };
    (wait, pipe(&release))
}

#[test]
fn delayed_metadata_cannot_replace_a_newer_guide_run() {
    let host = Host::new(Permissions::Manual);
    host.link();
    let dir = host.folder.path();
    let write = || {
        host.call(
            "write_pull_request_guides",
            json!({"pullRequests":[{"number":12}]}),
        )
        .unwrap()
    };
    let read = || {
        host.call("read_pull_request_guide", json!({"url":URL}))
            .unwrap()
    };
    let (metadata, mut release_old) = gate(dir, "meta");
    let (files, mut release_new) = gate(dir, "files");
    std::thread::scope(|scope| {
        let old = scope.spawn(write);
        metadata();
        fs::write(dir.join("pr"), pull('c', 'b')).unwrap();
        let new = scope.spawn(write);
        files();
        writeln!(release_old, "go").unwrap();
        let old_result = old.join().unwrap();
        let running = read();
        writeln!(release_new, "go").unwrap();
        assert_eq!(old_result["guides"][0]["outcome"], "failed");
        assert_eq!(running["run"]["_tag"], "Running");
        assert_eq!(running["run"]["headSha"], "c".repeat(40));
        assert_eq!(new.join().unwrap()["guides"][0]["outcome"], "started");
    });
    let result = read();
    assert_eq!(result["guide"]["headSha"], "c".repeat(40));
    assert!(result["run"].is_null());
}

#[test]
fn concurrent_writers_join_and_unlinking_discards_an_in_flight_tour() {
    let host = Host::new(Permissions::Manual);
    host.link();
    let dir = host.folder.path();
    let write = || {
        host.call(
            "write_pull_request_guides",
            json!({"pullRequests":[{"number":12}]}),
        )
        .unwrap()
    };
    let read = || {
        host.call("read_pull_request_guide", json!({"url":URL}))
            .unwrap()
    };
    for targets in [vec![], vec![json!({"number":12}); 21]] {
        assert!(
            host.call("write_pull_request_guides", json!({"pullRequests":targets}))
                .is_err()
        );
    }
    let (files, mut release) = gate(dir, "files");
    std::thread::scope(|scope| {
        let first = scope.spawn(write);
        files();
        assert_eq!(read()["run"]["_tag"], "Running");
        let (head, live) = host.parent.read(|t| (json!(t.record()), json!(t.live())));
        let mut copy = Thread::new(
            serde_json::from_value(head.clone()).unwrap(),
            None,
            Model::default(),
        );
        assert!(copy.links()[0].guide_status().is_none());
        copy.set_live(serde_json::from_value(live).unwrap());
        assert!(matches!(
            copy.links()[0].guide_status(),
            Some(crate::links::guide::Status::Running(_))
        ));
        copy.mirror_head(serde_json::from_value(head).unwrap());
        assert!(matches!(
            copy.links()[0].guide_status(),
            Some(crate::links::guide::Status::Running(_))
        ));
        assert_eq!(write()["guides"][0]["outcome"], "running");
        host.parent
            .desk(Action::Links(Box::new(Edit::Unlink {
                kind: Kind::Pull,
                urls: vec![URL.into()],
            })))
            .unwrap();
        host.link();
        writeln!(release, "go").unwrap();
        assert_eq!(first.join().unwrap()["guides"][0]["outcome"], "failed");
        copy.set_live(host.parent.read(Thread::live));
        assert!(copy.links()[0].guide_status().is_none());
    });
    let result = read();
    assert!(result["guide"].is_null() && result["run"].is_null());
}
