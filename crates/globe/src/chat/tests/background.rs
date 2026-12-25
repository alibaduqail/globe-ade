//! A reply that ended and left a subagent and a command running.
use super::{Chat, Record, Worker, click, open, wait};
use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::Value;
use std::path::Path;

const STOP: &str = include_str!("../../../../../fixtures/claude-code/background-stop.jsonl");

/// Replays the recording, with the ids that Globe gives its own requests.
fn agent(folder: &Path) -> std::path::PathBuf {
    let mut script = String::from("#!/bin/sh\nset -eu\n");
    for line in STOP.lines() {
        let step: Value = serde_json::from_str(line).unwrap();
        match step["dir"].as_str() {
            Some("in") => script.push_str("IFS= read -r line\n"),
            Some("out") => {
                let message = step["msg"].to_string();
                let message = message
                    .replace("interrupt-1", "globe-1")
                    .replace("stop-task-2", "globe-2")
                    .replace('\'', "'\\''");
                script.push_str(&format!("printf '%s\\n' '{message}'\n"));
            }
            _ => {}
        }
    }
    let path = folder.join("replay");
    globe_testing::script(&path, &(script + "exec sleep 60\n"));
    path
}

fn left_running<'a>(
    dir: &Path,
    worker: &Worker,
    cx: &'a mut TestAppContext,
) -> (Entity<Chat>, &'a mut VisualTestContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let (chat, w) = open(cx, Record::new(dir.into()), worker);
    chat.update(w, |c, _| c.thread.use_program(agent(dir)));
    w.simulate_input("Ask a helper and run the build");
    click(w, "send");
    wait(&chat, w, |c| !c.thread.busy());
    (chat, w)
}

#[gpui::test]
fn what_is_left_running_can_be_seen_answered_and_stopped(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let worker = Worker::start(dir.path().join("support"));
    let (chat, w) = left_running(dir.path(), &worker, cx);
    // The subagent still asks, and the user can write meanwhile.
    for shown in ["allow", "background-bar", "send"] {
        assert!(w.debug_bounds(shown).is_some(), "{shown}");
    }
    assert!(w.debug_bounds("stop").is_none());
    let label = |w: &VisualTestContext| chat.read_with(w, |c, _| c.thread.state().label());
    assert_eq!(label(w), "Waiting");

    click(w, "stop-background");
    wait(&chat, w, |c| !c.thread.read(|thread| thread.at_work()));
    for gone in ["allow", "background-bar", "stop"] {
        assert!(w.debug_bounds(gone).is_none(), "{gone}");
    }
    assert_eq!(label(w), "Done");
}
