#![allow(clippy::unwrap_used)]

use super::*;
use crate::thread::{Action, State};
use std::fs;

fn start(root: &Path, share_history: bool) -> Command {
    Command::Start {
        project: ProjectRef::Path(root.to_owned()),
        workspace: LaunchWorkspace::Local,
        interaction: InteractionMode::Default,
        model: Model::default(),
        title: None,
        prompt: "Review the changes".into(),
        share_history,
        wait: false,
    }
}

#[test]
fn missing_history_grant_is_private_and_cannot_be_set_on_send() {
    let mut request = serde_json::to_value(start(Path::new("/project"), true)).unwrap();
    request["Start"]
        .as_object_mut()
        .unwrap()
        .remove("share_history");
    assert!(matches!(
        serde_json::from_value::<Command>(request).unwrap(),
        Command::Start {
            share_history: false,
            ..
        }
    ));
    let send = serde_json::json!({
        "Send":{"thread":"existing","prompt":"continue","wait":false,"share_history":true}
    });
    assert!(serde_json::from_value::<Command>(send).is_err());
}

#[test]
fn a_local_start_binds_history_to_one_operation_even_after_restart_or_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().canonicalize().unwrap().join("project");
    fs::create_dir(&project).unwrap();
    let provider = dir.path().join("provider");
    globe_testing::script(
        &provider,
        &common::replay(
            include_str!("../../../../../fixtures/claude-code/text.jsonl"),
            &[],
        ),
    );
    let open = || {
        let window = Engine::new(Some(Worker::start(dir.path().join("data"))));
        let host = window.test_owner();
        host.use_program(provider.clone());
        host.set_spaces(vec![Space {
            root: project.clone(),
            name: "Local".into(),
            symbol: "L".into(),
            colors: (0, 0),
            model: Model::default(),
            instructions: Some(false),
        }]);
        host.load(&project, Model::default()).unwrap();
        window
    };
    let launch = |host: &Engine, op: &str, share| {
        let Reply::Changed(reply) = start(&project, share).execute(host, op)? else {
            panic!("Expected a launch receipt")
        };
        Ok::<_, String>(reply.thread_id)
    };
    let window = open();
    let host = window.test_owner();
    let mut started = Vec::new();
    for (op, share) in [("private", false), ("shared", true)] {
        let id = launch(&host, op, share).unwrap();
        let handle = host.thread(&id).unwrap();
        assert_eq!(handle.read(Thread::shares_history), share);
        assert_eq!(launch(&host, op, share).unwrap(), id);
        assert!(launch(&host, op, !share).is_err());
        let watch = handle.watch(None).unwrap();
        block_on(
            async {
                while handle.state() != State::Done {
                    watch.pushes.recv().await.unwrap();
                }
            }
            .or(async {
                Timer::after(Duration::from_secs(10)).await;
                panic!("The fake agent stalled at {:?}", handle.state());
            }),
        );
        started.push((op, share, id));
    }
    window.shutdown();

    let window = open();
    let host = window.test_owner();
    for (op, share, id) in started {
        assert_eq!(launch(&host, op, share).unwrap(), id);
        assert!(launch(&host, op, !share).is_err());
        let handle = host.thread(&id).unwrap();
        let _ = handle.opened().recv_blocking();
        assert_eq!(handle.read(|t| t.record().turn_count()), 1);
        handle
            .desk(Action::SetHistory {
                index: 0,
                enabled: !share,
            })
            .unwrap();
        assert!(launch(&host, op, share).is_err());
        assert!(launch(&host, op, !share).is_err());
        assert_eq!(handle.read(Thread::shares_history), !share);
    }
    assert_eq!(host.slots().len(), 2);
    window.shutdown();
}
