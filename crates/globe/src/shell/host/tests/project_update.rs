use super::{Served, Settings, close, until, work};
use crate::accounts::Provider;
use globe_core::runtime::Permissions;
use globe_engine::{
    engine::cli::{Command, Reply},
    models::Model,
    thread::{Action, State},
};
use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use std::{fs, os::unix::net::UnixStream, thread};

fn with_tools() -> Served {
    Served::configured(
        |stream, _| stream,
        |worker| worker.with_agent_tools("/bin/false".into()),
    )
}

fn begin<'a>(
    served: &Served,
    cx: &'a mut TestAppContext,
    use_project: bool,
) -> (
    gpui::Entity<crate::shell::Shell>,
    &'a mut VisualTestContext,
    String,
    String,
) {
    let dir = served.dir.path();
    globe_testing::script(
        &dir.join("agent"),
        r#"#!/bin/sh
set -eu
while test "$1" != --mcp-config; do shift; done
cat "$2" > config
IFS= read -r line
echo '{"type":"system","subtype":"init","session_id":"fixture","model":"fixture","cwd":"/"}'
while IFS= read -r line; do
    case "$line" in
        *interrupt*) echo '{"type":"result","subtype":"success","session_id":"fixture","terminal_reason":"aborted_tools"}' ;;
    esac
done
"#,
    );
    let (shell, view) = served.open(cx);
    let caller = view.update(|window, cx| {
        window.activate_window();
        let shell = shell.read(cx);
        shell
            .engine
            .thread(shell.focused_chat(window, cx).read(cx).id())
            .unwrap()
    });
    caller
        .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
        .unwrap();
    if use_project {
        caller
            .desk(Action::SetWorkspace(
                globe_engine::thread::WorkspaceChoice::Project,
            ))
            .unwrap();
    }
    work(served, &shell, view);
    let origin = served.engine.thread(caller.id()).unwrap();
    let project = served.engine.spaces()[0].clone();
    until(view, |_| {
        served.engine.service_ready(&project.id())
            && origin.read(|t| t.state() == State::Running && t.record().session.info().is_some())
    });
    let config: Value =
        serde_json::from_slice(&fs::read(project.root.join("config")).unwrap()).unwrap();
    let key = config["mcpServers"]["globe"]["env"]["GLOBE_SESSION"]
        .as_str()
        .unwrap();
    (shell, view, caller.id().to_owned(), key.to_owned())
}

#[gpui::test]
fn handoff_queues_the_reviewed_job_once_over_the_host_link(cx: &mut TestAppContext) {
    use crate::shell::tests::click;
    use globe_core::runtime::repositories::actions::Approval;
    let served = with_tools();
    let dir = served.dir.path();
    let settings = dir.join("spaces.json");
    let mut saved = Settings::load(&settings).unwrap();
    let project = &mut saved.projects[0];
    let checkout = tempfile::tempdir().unwrap();
    project.root = checkout.path().canonicalize().unwrap();
    globe_core::git::init(&project.root).unwrap();
    let env = &mut project.profile.environment;
    // Opening the log and writing the first bytes are separate events.
    let watch = format!(
        "test -s prepared && {{ {}; printf started; }} >> running && : > written",
        globe_testing::until("continue")
    );
    env.actions = serde_json::from_value(json!([
        {"name":"Prepare","command":"printf ready > prepared","runOnWorktreeCreate":true,"async":false},
        {"name":"Watch","command":watch,"runOnWorktreeCreate":true,"async":true}
    ])).unwrap();
    env.automatic = env
        .actions
        .iter()
        .map(|script| Approval::new(&project.root, script).unwrap())
        .collect();
    saved.save(&settings).unwrap();
    let (shell, view, thread, key) = begin(&served, cx, true);
    let root = dir.join("worktrees").join(&thread);
    let tool=serde_json::from_value(json!({"name":"t3_worktree_handoff","arguments":{"branch":"reviewed","runSetupScript":true}})).unwrap();
    let command = Command::Agent {
        thread: thread.clone(),
        key,
        tool: Box::new(tool),
    };
    let stream = UnixStream::connect(globe_host::socket_path(dir).unwrap()).unwrap();
    let pending = thread::spawn(move || command.request(stream, "test".into()));
    until(view, |w| {
        shell.read_with(w, |s, _| s.peer_handoff.is_some()) || pending.is_finished()
    });
    assert!(!root.exists());
    if !pending.is_finished() {
        view.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        view.simulate_keystrokes("end");
        view.update(|window, cx| window.simulate_next_frame(cx));
        view.run_until_parked();
        click(view, "handoff-approve");
        until(view, |_| pending.is_finished());
    }
    let Reply::Tool(result) = pending.join().unwrap().unwrap() else {
        panic!("missing receipt")
    };
    assert_eq!(result["setupScript"]["status"], "queued", "{result}");
    assert_eq!(result["setupScript"]["background"], 1);
    until(view, |_| root.join("running").exists());
    assert!(fs::read(root.join("running")).unwrap().is_empty());
    fs::write(root.join("continue"), "").unwrap();
    until(view, |_| root.join("written").exists());
    assert_eq!(fs::read_to_string(root.join("running")).unwrap(), "started");
    assert!(!checkout.path().join("running").exists());
    assert!(shell.read_with(view, |s, _| s.approved_setup.is_none()));
    close(&shell, view);
}

#[gpui::test]
fn project_model_changes_need_live_approval_and_reach_new_threads(cx: &mut TestAppContext) {
    let served = with_tools();
    let (shell, view, caller_id, key) = begin(&served, cx, false);
    let origin = served.engine.thread(&caller_id).unwrap();
    let project = served.engine.spaces()[0].clone();
    let dir = served.dir.path();
    let file = dir.join("spaces.json");
    let saved = || Settings::load(&file).unwrap().projects.remove(0);
    let update = |view: &mut VisualTestContext,
                  selection: Value,
                  title: Option<&str>,
                  answer: Option<&str>,
                  revoke: bool| {
        let mut arguments = json!({"projectId":project.id(),"defaultModelSelection":selection});
        if let Some(title) = title {
            arguments["title"] = json!(title);
        }
        let tool =
            serde_json::from_value(json!({"name":"t3_project_update","arguments":arguments}))
                .unwrap();
        let command = Command::Agent {
            thread: caller_id.as_str().into(),
            key: key.clone(),
            tool: Box::new(tool),
        };
        let stream = UnixStream::connect(globe_host::socket_path(dir).unwrap()).unwrap();
        let pending = thread::spawn(move || command.request(stream, "test".into()));
        until(view, |view| {
            view.has_pending_prompt() || pending.is_finished()
        });
        if let Some(answer) = answer {
            if !view.has_pending_prompt() {
                panic!(
                    "Expected desktop review, got {:?}",
                    pending.join().unwrap().err()
                );
            }
            if revoke {
                origin
                    .desk(Action::ChangePermissionsAtTheComputer(Permissions::Manual))
                    .unwrap();
            }
            view.simulate_prompt_answer(answer);
            until(view, |_| pending.is_finished());
        } else {
            assert!(!view.has_pending_prompt());
        }
        pending.join().unwrap().map(|reply| match reply {
            Reply::Tool(value) => value,
            _ => panic!("Expected project details"),
        })
    };
    let selection = json!({"instanceId":"codex","model":"gpt-6.3-astra"});
    let unsupported = json!({"instanceId":"codex","model":"not-in-catalog"});
    assert!(update(view, unsupported, Some("Invalid"), None, false).is_err());
    assert!(
        update(
            view,
            selection.clone(),
            Some("Denied"),
            Some("Cancel"),
            false
        )
        .is_err()
    );
    assert_eq!(saved().name(), project.name);
    assert_eq!(saved().profile.model, project.model);
    let result = update(
        view,
        selection.clone(),
        Some("Reviewed"),
        Some("Save changes"),
        false,
    )
    .unwrap();
    assert_eq!(result["title"], "Reviewed");
    assert_eq!(result["defaultModelSelection"], selection);
    assert_eq!(
        update(view, selection.clone(), None, None, false).unwrap(),
        result
    );
    let selected = Model {
        provider: Provider::Codex,
        id: Some("gpt-6.3-astra".into()),
        backend: None,
    };
    let check = |view: &mut VisualTestContext, expected: &Model| {
        let disk = saved();
        assert_eq!(disk.name(), "Reviewed");
        assert_eq!(disk.profile.permissions, Permissions::Manual);
        assert_eq!(&disk.profile.model, expected);
        assert_eq!(&served.engine.spaces()[0].model, expected);
        shell.read_with(view, |shell, _| {
            assert_eq!(&shell.spaces[0].project.profile.model, expected);
            assert_eq!(&shell.engine.spaces()[0].model, expected);
        });
        assert_eq!(origin.read(|t| t.choice().provider), Provider::Claude);
    };
    check(view, &selected);
    let reset = update(view, Value::Null, None, Some("Save changes"), false).unwrap();
    assert_eq!(
        reset["defaultModelSelection"],
        json!({"instanceId":"claudeAgent","model":"default"})
    );
    check(view, &Model::default());
    update(view, selection, None, Some("Save changes"), false).unwrap();
    assert!(
        update(
            view,
            Value::Null,
            Some("Revoked"),
            Some("Save changes"),
            true
        )
        .is_err()
    );
    check(view, &selected);
    view.update(|window, cx| shell.update(cx, |s, cx| s.new_in_project(window, cx)));
    view.update(|window, cx| {
        let shell = shell.read(cx);
        let chat = shell.focused_chat(window, cx);
        let next = chat.read(cx);
        assert_ne!(next.id(), caller_id.as_str());
        assert_eq!(next.model(cx), selected);
        let thread = shell.engine.thread(next.id()).unwrap();
        assert_eq!(thread.record().permissions, Permissions::Manual);
    });
    close(&shell, view);
}
