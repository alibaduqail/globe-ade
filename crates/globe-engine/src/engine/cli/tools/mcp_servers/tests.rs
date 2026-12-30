use super::*;
use crate::{
    archive::Worker,
    engine::{Feed, Space, cli::Tool, window::test_pair},
    history::Record,
    thread::{Action as Desk, State},
};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use serde_json::json;
use std::{fs, net::Shutdown, thread};

#[test]
fn mcp_server_update_commits_only_the_current_review_without_starting_a_server() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let project = project.canonicalize().unwrap();
    let worker = Worker::start(profile.clone()).with_agent_tools("/bin/false".into());
    let archive = worker.archive.clone();
    let window = test_pair::open(Some(worker), Some(archive));
    let host = window.test_owner();
    host.set_spaces(vec![Space {
        root: project.clone(),
        name: "Demo".into(),
        symbol: "D".into(),
        colors: (0, 0),
        model: Default::default(),
        instructions: Some(false),
    }]);
    host.loaded(&project);
    let agent = dir.path().join("agent");
    globe_testing::script(
        &agent,
        r#"#!/bin/sh
set -eu
while test "$1" != --mcp-config; do shift; done
cat "$2" > config
IFS= read -r line
printf '%s\n' '{"type":"system","subtype":"init","session_id":"test","model":"fixture","cwd":"/"}'
cat >/dev/null
"#,
    );
    let mut record = Record::new(project.clone());
    record.permissions = Permissions::Bypass;
    let parent = host.adopt(record, Default::default());
    parent.use_program(agent);
    let watch = parent.watch(None).unwrap();
    parent
        .desk(Desk::Submit("Set up the docs server".into()))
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
            panic!("The scripted provider did not start.");
        }),
    );
    let config: Value = serde_json::from_slice(&fs::read(project.join("config")).unwrap()).unwrap();
    let key = config["mcpServers"]["globe"]["env"]["GLOBE_SESSION"]
        .as_str()
        .unwrap();
    let (peer, provider) = UnixStream::pair().unwrap();
    let feed = window.feed();
    let desktop = window.clone();
    let requester = parent.clone();
    let storage = profile.clone();
    let reviews = thread::spawn(move || {
        let mut count = 0;
        while let Ok(event) = feed.recv_blocking() {
            if let Feed::DesktopTool {
                id,
                action: DesktopAction::McpServers(review),
                ..
            } = event
            {
                count += 1;
                let result = if review.title.contains("denied") {
                    Err("Declined".into())
                } else {
                    if review.title.contains("stale") {
                        let mut concurrent = Config::default();
                        concurrent.hide_skill(None, "other", true).unwrap();
                        concurrent.write(&storage).unwrap();
                    }
                    if review.title.contains("disconnected") {
                        provider.shutdown(Shutdown::Both).unwrap();
                    }
                    if review.title.contains("downgraded") {
                        requester
                            .desk(Desk::ChangePermissionsAtTheComputer(Permissions::Manual))
                            .unwrap();
                    }
                    Ok(Value::Bool(true))
                };
                desktop.answer_desktop_tool(id, result);
            }
        }
        count
    });
    let call = |name: &str, arguments: Value| -> Result<Value, String> {
        let tool: Tool =
            serde_json::from_value(json!({"name":name,"arguments":arguments})).unwrap();
        let Reply::Tool(value) = tool.run(&parent, key, "test", Some(&peer))? else {
            panic!("Unexpected response")
        };
        Ok(value)
    };
    let server = dir.path().join("server");
    let marker = dir.path().join("started");
    globe_testing::script(
        &server,
        &format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    );
    let update = |name: &str| {
        call(
            "t3_mcp_server_update",
            json!({"name":name,"server":{"command":server,"env":{"KEY":"${DOCS_TOKEN}"}}}),
        )
    };
    assert!(call("t3_mcp_servers_read", json!({"projectId":"another"})).is_err());
    assert!(update("denied").is_err());
    assert!(update("downgraded").is_err());
    assert!(update("limited").is_err());
    parent
        .desk(Desk::ChangePermissionsAtTheComputer(Permissions::Bypass))
        .unwrap();
    assert!(Config::read(&profile).unwrap() == Config::default());
    assert!(update("stale").is_err());
    assert!(Config::read(&profile).unwrap().mcp_servers.is_empty());
    let result = update("docs").unwrap();
    assert_eq!(
        result,
        json!({"servers":{"docs":{"enabled":true,"env":{"KEY":{"stored":true}}}}})
    );
    assert_eq!(result, call("t3_mcp_servers_read", json!({})).unwrap());
    assert_eq!(result, update("docs").unwrap());
    assert!(update("disconnected").is_err());
    drop(window.feed());
    assert_eq!(reviews.join().unwrap(), 5);
    let saved = Config::read(&profile).unwrap();
    assert!(saved.disabled_skills.contains("other"));
    assert_eq!(saved.mcp_servers.len(), 1);
    assert!(saved.mcp_servers.contains_key("docs"));
    assert!(!marker.exists());
    window.shutdown();
}
