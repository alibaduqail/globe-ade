#![allow(clippy::unwrap_used)]
use super::*;
use crate::{
    archive::Worker,
    engine::{
        Engine, Feed, Space,
        cli::{DesktopAction, Tool},
        window::test_pair,
    },
    history::Record,
    models::Model,
    thread::{Action, State},
};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::process::{Leftovers, Limit, capture};
use globe_core::runtime::Permissions;
use serde_json::json;
use std::{
    fs,
    process::{Command, Stdio},
    time::Duration,
};
use std::{net::Shutdown, os::unix::net::UnixStream, thread};

pub(super) fn repository(root: &std::path::Path) {
    for args in [
        vec!["init", "--template="],
        vec!["remote", "add", "origin", "git@github.com:acme/app.git"],
    ] {
        let mut cmd = Command::new("/usr/bin/git");
        cmd.args(args)
            .current_dir(root)
            .env_clear()
            .env("HOME", root)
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
}

const PROVIDER: &str = r#"#!/bin/sh
set -eu
while test "$1" != --mcp-config; do shift; done
cat "$2" > config
IFS= read -r line
printf '%s\n' '{"type":"system","subtype":"init","session_id":"test","model":"fixture","cwd":"/"}'
cat >/dev/null
"#;

const FORGE: &str = r#"#!/bin/sh
set -eu
dir=${0%/*}
echo "$6 $2" >> "$dir/requests"
issue='{"id":7,"number":42,"title":"Settings typo","body":"Details","html_url":"https://github.com/acme/app/issues/42","state":"open","created_at":"2026-06-10T08:00:00Z","updated_at":"2026-06-12T14:00:00Z","labels":[{"name":"bug"}],"assignees":[{"login":"ada"}]}'
if test "$6" != GET; then
  cat >> "$dir/writes"
  printf '\n' >> "$dir/writes"
fi
case "$6 $2" in
  'GET user') echo '{"login":"ada","id":11}' ;;
  'GET repos/acme/app') echo '{"id":23,"full_name":"acme/app"}' ;;
  'GET repos/acme/app/issues/42'|'POST repos/acme/app/issues') echo "$issue" ;;
  'POST repos/acme/app/issues/42/comments') echo '{"id":14,"body":"Fixed"}' ;;
  'PATCH repos/acme/app/issues/42') echo "$issue" | sed 's/"state":"open"/"state":"closed"/' ;;
  *) exit 1 ;;
esac
"#;

struct Host {
    window: Engine,
    parent: ThreadHandle,
    key: String,
    _dir: tempfile::TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.window.shutdown();
    }
}

impl Host {
    fn new(permissions: Permissions) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().canonicalize().unwrap().join("project");
        fs::create_dir(&project).unwrap();
        repository(&project);
        globe_testing::script(&project.join("fixture-gh"), FORGE);
        let worker = Worker::start(dir.path().join("data")).with_agent_tools("/bin/false".into());
        let archive = worker.archive.clone();
        let window = test_pair::open(Some(worker), Some(archive));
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
        let program = dir.path().join("provider");
        globe_testing::script(&program, PROVIDER);
        engine.use_program(program);
        let mut record = Record::new(project.clone());
        record.permissions = permissions;
        let parent = engine.adopt(record, Model::default());
        let watch = parent.watch(None).unwrap();
        parent.desk(Action::Submit("Review issues".into())).unwrap();
        block_on(
            async {
                while !parent.read(|t| t.record().session.info().is_some()) {
                    assert_ne!(parent.state(), State::Error);
                    watch.pushes.recv().await.unwrap();
                }
            }
            .or(async {
                Timer::after(Duration::from_secs(10)).await;
                panic!("The scripted provider did not start");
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
            _dir: dir,
        }
    }

    fn call(&self, name: &str, args: Value, peer: &UnixStream) -> Result<Value, String> {
        let tool: Tool = serde_json::from_value(json!({"name":name,"arguments":args})).unwrap();
        match tool.run(&self.parent, &self.key, "call", Some(peer))? {
            Reply::Tool(value) => Ok(value),
            _ => panic!("Expected an issue receipt"),
        }
    }
}

fn changes() -> [(&'static str, Value); 3] {
    [
        (
            "create_issue",
            json!({"scope":"acme/app","title":"Settings typo","body":"Details","labels":["bug"],"assignees":["ada"]}),
        ),
        (
            "comment_on_issue",
            json!({"key":"#42","body":"Fixed","audience":"public"}),
        ),
        (
            "set_issue_state",
            json!({"url":"https://github.com/acme/app/issues/42","state":"closed"}),
        ),
    ]
}

#[test]
fn plan_foreign_private_and_disconnected_writes_never_reach_the_tracker() {
    let (peer, other) = UnixStream::pair().unwrap();
    let plan = Host::new(Permissions::Plan);
    for (name, args) in changes() {
        assert!(
            plan.call(name, args, &peer)
                .unwrap_err()
                .contains("plan mode")
        );
    }
    let host = Host::new(Permissions::Manual);
    let project = host.parent.read(|t| t.record().project.clone());
    for (name, args) in [
        ("create_issue", json!({"projectId":"foreign","title":"No"})),
        (
            "create_issue",
            json!({"scope":"other/project","title":"No"}),
        ),
        (
            "comment_on_issue",
            json!({"key":"42","body":"Private","audience":"internal"}),
        ),
        (
            "comment_on_issue",
            json!({"url":"https://github.com/acme/other/issues/42","body":"No"}),
        ),
        (
            "set_issue_state",
            json!({"url":"https://github.com/acme/app/issues/42","key":"2","state":"closed"}),
        ),
    ] {
        assert!(host.call(name, args, &peer).is_err());
    }
    drop(other);
    for (name, args) in changes() {
        assert!(host.call(name, args, &peer).is_err());
    }
    assert!(!project.join("requests").exists());
}

#[test]
fn issue_writes_require_exact_desktop_consent_and_replay_only_the_receipt() {
    let host = Host::new(Permissions::Manual);
    let project = host.parent.read(|t| t.record().project.clone());
    let (peer, other) = UnixStream::pair().unwrap();
    let feed = host.window.feed();
    let window = host.window.clone();
    let reviews = thread::spawn(move || {
        let mut requests = Vec::new();
        while let Ok(event) = feed.recv_blocking() {
            if let Feed::DesktopTool {
                id,
                action: DesktopAction::Forge(request),
                ..
            } = event
            {
                let mut value = serde_json::to_value(&request).unwrap();
                if request.details.ends_with("Disconnected") {
                    other.shutdown(Shutdown::Both).unwrap();
                }
                let answer = match requests.len() {
                    0..=2 => Err("Declined".into()),
                    3 => {
                        value["details"] = json!("Different comment");
                        Ok(value)
                    }
                    _ => Ok(value),
                };
                requests.push(request);
                window.answer_desktop_tool(id, answer);
            }
        }
        requests
    });
    for (name, mut args) in changes() {
        args["clientRequestId"] = json!(format!("deny-{name}"));
        assert_eq!(
            host.call(name, args.clone(), &peer).unwrap_err(),
            "Declined"
        );
        assert_eq!(host.call(name, args, &peer).unwrap_err(), "Declined");
    }
    let (name, mut tampered) = changes()[1].clone();
    tampered["clientRequestId"] = json!("tampered");
    assert!(
        host.call(name, tampered, &peer)
            .unwrap_err()
            .contains("not approved")
    );
    assert!(!project.join("writes").exists());
    for (name, mut args) in changes() {
        if name != "set_issue_state" {
            args["clientRequestId"] = json!(name);
        }
        let receipt = host.call(name, args.clone(), &peer).unwrap();
        assert_eq!(receipt["url"], "https://github.com/acme/app/issues/42");
        assert_eq!(receipt["projectId"], host.parent.slot.space);
        assert_eq!(receipt["key"], "42");
        assert_eq!(receipt.get("displayKey").is_some(), name == "create_issue");
        assert_eq!(host.call(name, args.clone(), &peer).unwrap(), receipt);
        *crate::engine::lock(&host.parent.engine.0.outcomes) = Default::default();
        assert_eq!(host.call(name, args, &peer).unwrap(), receipt);
    }
    assert!(
        host.call(
            "comment_on_issue",
            json!({"clientRequestId":"comment_on_issue","key":"42","body":"Changed"}),
            &peer
        )
        .is_err()
    );
    let unknown = json!({"clientRequestId":"lost","key":"42","body":"Lost reply"});
    assert!(
        host.call("comment_on_issue", unknown.clone(), &peer)
            .is_err()
    );
    *crate::engine::lock(&host.parent.engine.0.outcomes) = Default::default();
    assert!(
        host.call("comment_on_issue", unknown, &peer)
            .unwrap_err()
            .contains("Check the tracker")
    );
    let saved = host
        .parent
        .engine
        .archive()
        .unwrap()
        .load(project.clone(), None)
        .recv_blocking()
        .unwrap()
        .unwrap();
    assert_eq!(
        saved.records[0].issue_writes,
        host.parent.read(|t| t.record().issue_writes.clone())
    );
    // A retry from a protocol 2 client must still find the original issue receipt.
    let key = json!([host.parent.id(), "create_issue"]).to_string();
    let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, key.as_bytes());
    assert!(
        saved.records[0]
            .issue_writes
            .contains_key(&format!("orbit.issue.{id}"))
    );
    assert!(
        host.call(
            "comment_on_issue",
            json!({"key":"42","body":"Disconnected"}),
            &peer
        )
        .is_err()
    );
    drop(host.window.feed());
    let reviews = reviews.join().unwrap();
    assert_eq!(reviews.len(), 9);
    assert!(
        reviews
            .iter()
            .all(|r| r.project == project && r.viewer == "ada" && r.head.is_none())
    );
    assert_eq!(reviews[4].destination, "github.com/acme/app");
    assert!(reviews[4].details.contains("Settings typo"));
    assert_eq!(reviews[5].destination, "github.com/acme/app #42");
    assert!(reviews[5].details.ends_with("Fixed"));
    assert_eq!(reviews[6].action, "Close issue");
    let writes = fs::read_to_string(project.join("writes")).unwrap();
    let bodies: Vec<Value> = writes
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        bodies,
        vec![
            json!({"title":"Settings typo","body":"Details","labels":["bug"],"assignees":["ada"]}),
            json!({"body":"Fixed"}),
            json!({"state":"closed"}),
            json!({"body":"Lost reply"})
        ]
    );
}
