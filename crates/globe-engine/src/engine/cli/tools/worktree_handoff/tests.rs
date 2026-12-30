use super::{Reply, ThreadHandle, UnixStream};
use crate::{
    archive::Worker,
    engine::{
        Engine, Feed, Space,
        cli::{DesktopAction, Tool},
        window::test_pair,
    },
    history::{History, Record, WorkspaceChoice},
    thread::{Action, State, Thread},
};
use async_io::{Timer, block_on};
use futures_lite::FutureExt;
use globe_core::{
    git,
    process::{Leftovers, Limit, capture},
    runtime::{
        Permissions,
        repositories::actions::{Approval, Script},
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

struct Chat {
    window: Engine,
    parent: ThreadHandle,
    project: PathBuf,
    data: PathBuf,
    key: String,
    _dir: tempfile::TempDir,
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.window.shutdown();
    }
}

fn wait(parent: &ThreadHandle, ready: impl Fn(&Thread) -> bool) {
    let watch = parent.watch(None).unwrap();
    block_on(
        async {
            while !parent.read(&ready) {
                watch.pushes.recv().await.unwrap();
            }
        }
        .or(async {
            Timer::after(Duration::from_secs(10)).await;
            panic!("Scripted handoff stalled at {:?}", parent.state());
        }),
    );
}

impl Chat {
    fn new(permissions: Permissions) -> Self {
        Self::start(permissions, false)
    }

    fn start(permissions: Permissions, linked: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data = root.join("data");
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        git::init(&project).unwrap();
        let program = root.join("provider");
        globe_testing::script(
            &program,
            r#"#!/bin/sh
set -eu
printf '%s\n' "$@" > arguments
while test "$1" != --mcp-config; do shift; done
cat "$2" > config
IFS= read -r line
printf '%s\n' "$line" >> received
printf '%s\n' '{"type":"system","subtype":"init","session_id":"fixture","model":"fixture","cwd":"/"}'
while IFS= read -r line; do
    case "$line" in
        *interrupt*) printf '%s\n' '{"type":"result","subtype":"success","session_id":"fixture","terminal_reason":"aborted_tools"}' ;;
    esac
done
"#,
        );
        let worker = Worker::start(data.clone()).with_agent_tools("/bin/false".into());
        let archive = worker.archive.clone();
        let window = if linked {
            test_pair::open(Some(worker), Some(archive))
        } else {
            Engine::start(Some(worker), Some(archive), None)
        };
        let host = window.test_owner();
        host.set_spaces(vec![Space {
            root: project.clone(),
            name: "Local".into(),
            symbol: "L".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: Some(false),
        }]);
        host.loaded(&project);
        let mut record = Record::new_in_workspace(project.clone(), WorkspaceChoice::Project);
        record.permissions = permissions;
        let parent = host.adopt(record, Default::default());
        parent.use_program(program);
        parent
            .desk(Action::Submit("Move my project".into()))
            .unwrap();
        wait(&parent, |t| t.record().session.info().is_some());
        let config: Value =
            serde_json::from_slice(&fs::read(project.join("config")).unwrap()).unwrap();
        let key = config["mcpServers"]["globe"]["env"]["GLOBE_SESSION"]
            .as_str()
            .unwrap()
            .to_owned();
        Self {
            window,
            parent,
            project,
            data,
            key,
            _dir: dir,
        }
    }

    fn call(&self, args: Value) -> Result<Reply, String> {
        let (peer, _client) = UnixStream::pair().unwrap();
        invoke(&self.parent, &self.key, &peer, args)
    }

    fn save_setup(&self, command: &str) -> Value {
        self.save_setups(&[("Prepare checkout", command)])
    }

    fn save_setups(&self, plan: &[(&str, &str)]) -> Value {
        let scripts: Vec<Script> = plan
            .iter()
            .map(|(name, command)| {
                serde_json::from_value(json!({
                    "name":name, "command":command, "runOnWorktreeCreate":true, "async":false
                }))
                .unwrap()
            })
            .collect();
        // A person may approve the last action first.
        let approvals: Vec<_> = scripts
            .iter()
            .rev()
            .map(|script| Approval::new(&self.project, script).unwrap())
            .collect();
        let config = json!({"projects":[{"root":self.project,"profile":{"environment":{
            "variables":"VALUE=private-value\nT3_WORKTREE_BRANCH=wrong",
            "actions":scripts, "automatic":approvals
        }}}]});
        let profile = self.data.join("spaces.json");
        fs::write(&profile, config.to_string()).unwrap();
        globe_testing::make_private(profile);
        config
    }

    fn git(&self, args: &[&str]) {
        self.git_text(args);
    }

    fn git_text(&self, args: &[&str]) -> String {
        let mut cmd = Command::new("/usr/bin/git");
        cmd.current_dir(&self.project)
            .env_clear()
            .env("HOME", &self.data)
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = capture(
            &mut cmd,
            Duration::from_secs(10),
            Limit::Complete(65536),
            Leftovers::Stop,
            |_| false,
        )
        .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    fn review(
        &self,
        args: Value,
        mut respond: impl FnMut(Value) -> Result<Value, String>,
    ) -> Result<Reply, String> {
        self.reviews(args, 1, |_, request| respond(request))
    }

    fn reviews(
        &self,
        args: Value,
        count: usize,
        mut respond: impl FnMut(usize, Value) -> Result<Value, String>,
    ) -> Result<Reply, String> {
        let feed = self.window.feed();
        let (peer, client) = UnixStream::pair().unwrap();
        std::thread::scope(|scope| {
            let call = scope.spawn(|| invoke(&self.parent, &self.key, &peer, args));
            for i in 0..count {
                let request = block_on(
                    async {
                        while let Ok(event) = feed.recv().await {
                            if let Feed::DesktopTool { id, thread, action } = event {
                                let review = match action {
                                    DesktopAction::Confirm(review) => {
                                        serde_json::to_value(review).unwrap()
                                    }
                                    DesktopAction::WorktreeSetup(review) => {
                                        serde_json::to_value(review).unwrap()
                                    }
                                    DesktopAction::QueueSetup(request, _) => {
                                        serde_json::to_value(request).unwrap()
                                    }
                                    _ => continue,
                                };
                                return Some((id, thread, review));
                            }
                        }
                        None
                    }
                    .or(async {
                        Timer::after(Duration::from_secs(10)).await;
                        None
                    }),
                );
                let Some((id, thread, review)) = request else {
                    drop(client);
                    panic!("Expected a desktop confirmation");
                };
                let answer = respond(i, review);
                self.window.answer_desktop_tool(id, answer);
                assert_eq!(thread, self.parent.id());
            }
            call.join().unwrap()
        })
    }
}

fn invoke(
    parent: &ThreadHandle,
    key: &str,
    peer: &UnixStream,
    args: Value,
) -> Result<Reply, String> {
    let tool: Tool =
        serde_json::from_value(json!({"name":"t3_worktree_handoff","arguments":args})).unwrap();
    tool.run(parent, key, "test", Some(peer))
}

#[test]
fn the_next_send_uses_the_saved_worktree_and_a_fresh_session() {
    let chat = Chat::new(Permissions::Bypass);
    chat.save_setup("touch unrequested");
    let parent = &chat.parent;
    let source = git::discover(&chat.project).unwrap().unwrap();
    let root = chat.data.join("worktrees").join(parent.id());
    fs::write(chat.project.join("local-edit"), "keep").unwrap();
    let Reply::Tool(result) = chat.call(json!({"branch":"topic"})).unwrap() else {
        panic!("Expected a handoff receipt");
    };
    assert_eq!(result["branch"], "topic");
    assert_eq!(result["baseRef"], json!(source.branch));
    assert_eq!(result["worktreePath"], json!(root));
    assert_eq!(result["startedFromOrigin"], false);
    assert_eq!(result["setupScript"]["status"], "skipped");
    assert_eq!(result["continuation"]["status"], "skipped");
    assert_eq!(fs::read(chat.project.join("local-edit")).unwrap(), b"keep");
    assert!(!root.join("local-edit").exists());
    assert!(!root.join("unrequested").exists());
    assert!(!root.join("received").exists());
    assert!(
        parent.read(|t| t.agent().is_none() && !t.at_work() && !t.record().session.turn_open())
    );
    assert!(chat.call(json!({"branch":"second"})).is_err());
    let saved = History::new(chat.data.clone()).load(&chat.project).unwrap();
    let record = saved.iter().find(|r| r.id == parent.id()).unwrap();
    let tree = record.worktree().unwrap();
    assert_eq!(tree.branch, "topic");
    assert_eq!(tree.start, source.head);
    assert_eq!(record.turn_count(), 1);
    assert!(record.resume(record.model.as_ref().unwrap()).is_none());
    assert!(!parent.read(Thread::shares_history));
    parent
        .desk(Action::SetHistory {
            index: 0,
            enabled: true,
        })
        .unwrap();
    parent
        .desk(Action::Submit("Continue in the copy".into()))
        .unwrap();
    wait(parent, |t| {
        t.record().sources.contains_key(&1) && t.state() == State::Running
    });
    let received = fs::read_to_string(root.join("received")).unwrap();
    assert!(received.contains("Continue in the copy"));
    assert!(received.contains("Move my project"));
    assert!(
        !fs::read_to_string(root.join("arguments"))
            .unwrap()
            .contains("--resume")
    );
    assert_eq!(
        fs::read_to_string(chat.project.join("received"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn handoff_queues_background_setup_only_after_saved_blocking_actions_succeed() {
    for outcome in ["queued", "declined", "failed"] {
        let chat = Chat::start(Permissions::Bypass, true);
        let root = chat.data.join("worktrees").join(chat.parent.id());
        let blocking = if outcome == "failed" {
            "exit 1"
        } else {
            "touch prepared"
        };
        let mut plan = chat.save_setups(&[
            ("Watch", "touch must-not-run-on-host"),
            ("Prepare", blocking),
        ]);
        let env = &mut plan["projects"][0]["profile"]["environment"];
        env["actions"][0]["async"] = json!(true);
        let script: Script = serde_json::from_value(env["actions"][0].clone()).unwrap();
        env["automatic"][1] = json!(Approval::new(&chat.project, &script).unwrap());
        let file = chat.data.join("spaces.json");
        fs::write(&file, plan.to_string()).unwrap();
        globe_testing::make_private(file);
        let mut approved = Value::Null;
        let Reply::Tool(result) = chat
            .reviews(
                json!({"branch":"topic","runSetupScript":true}),
                if outcome == "failed" { 1 } else { 2 },
                |i, request| {
                    assert!(!request.to_string().contains("private-value"));
                    if i == 0 {
                        assert_eq!(
                            request["actions"],
                            json!([
                                ["Prepare", blocking],
                                ["Watch", "touch must-not-run-on-host"]
                            ])
                        );
                        assert_eq!(request["background"]["count"], 1);
                        assert!(!root.exists());
                        approved = request["background"].clone();
                        return Ok(request);
                    }
                    assert_eq!(request, approved);
                    assert!(root.join("prepared").exists());
                    assert!(chat.parent.read(|t| t.record().worktree().is_some()));
                    if outcome == "declined" {
                        return Err("Desktop changed.".into());
                    }
                    Ok(json!(1))
                },
            )
            .unwrap()
        else {
            panic!("missing setup receipt")
        };
        assert_eq!(
            result["setupScript"]["status"],
            if outcome == "queued" {
                "queued"
            } else {
                "failed"
            }
        );
        assert!(!root.join("must-not-run-on-host").exists());
        assert!(!result.to_string().contains("private-value"));
        assert!(!result.to_string().contains("stamp"));
    }
}

#[test]
fn handoff_runs_only_the_reviewed_setup_once_in_the_saved_worktree() {
    let chat = Chat::start(Permissions::Bypass, true);
    let parent = &chat.parent;
    let root = chat.data.join("worktrees").join(parent.id());
    let head = git::discover(&chat.project).unwrap().unwrap().head;
    let command = r#"printf '%s\n' "$T3_PROJECT_ROOT $T3_WORKTREE_BRANCH $VALUE" >> prepared"#;
    let plan = [
        ("Prepare checkout", command),
        (
            "Check checkout",
            "test -s prepared || exit 1\nprintf done >> prepared",
        ),
    ];
    chat.save_setups(&plan);
    let args = json!({"branch":"topic","runSetupScript":true});
    let Reply::Tool(result) = chat
        .review(args.clone(), |request| {
            assert_eq!(request["project"], json!(chat.project));
            assert_eq!(request["actions"], json!(plan));
            let details = request["details"].as_str().unwrap();
            for part in ["topic", &head, root.to_str().unwrap()] {
                assert!(details.contains(part), "{details}");
            }
            assert!(!request.to_string().contains("private-value"));
            assert!(!root.exists());
            Ok(request)
        })
        .unwrap()
    else {
        panic!("Expected the setup receipt")
    };
    assert_eq!(result["setupScript"]["status"], "completed");
    assert!(!result.to_string().contains("private-value"));
    assert!(!result.to_string().contains("printf"));
    assert!(!chat.project.join("prepared").exists());
    let expected = format!("{} topic private-value\ndone", chat.project.display());
    let prepared = root.join("prepared");
    assert_eq!(fs::read_to_string(&prepared).unwrap(), expected);
    assert!(!parent.read(Thread::direct_checkout));
    assert!(chat.call(args).is_err());
    parent.desk(Action::Submit("Continue".into())).unwrap();
    wait(parent, |t| {
        t.record().sources.contains_key(&1) && t.state() == State::Running
    });
    assert_eq!(fs::read_to_string(prepared).unwrap(), expected);
}

#[test]
fn setup_review_rejects_substitution_revocation_and_changes_to_the_caller_or_local_base() {
    let chat = Chat::start(Permissions::Bypass, true);
    let root = chat.data.join("worktrees").join(chat.parent.id());
    let profile = chat.data.join("spaces.json");
    let args = json!({"branch":"topic","baseRef":"release","runSetupScript":true});
    chat.git(&["branch", "release"]);
    chat.git(&[
        "commit",
        "--allow-empty",
        "--no-gpg-sign",
        "-m",
        "another base",
    ]);
    for case in [
        "decline",
        "substitute",
        "substitute-command",
        "reorder",
        "replace",
        "revoke",
        "environment",
        "base",
        "permissions",
    ] {
        let mut config =
            chat.save_setups(&[("Prepare", "touch prepared"), ("Check", "test -f prepared")]);
        let result = chat.review(args.clone(), |mut request| {
            let environment = &mut config["projects"][0]["profile"]["environment"];
            match case {
                "decline" => return Err("Declined".into()),
                "substitute" => request["details"] = json!("Run something else"),
                "substitute-command" => request["actions"][1][1] = json!("touch replacement"),
                "reorder" => {
                    environment["actions"].as_array_mut().unwrap().reverse();
                    fs::write(&profile, config.to_string()).unwrap();
                }
                "replace" => {
                    chat.save_setup("touch replacement");
                }
                "revoke" => {
                    environment["automatic"].as_array_mut().unwrap().remove(0);
                    fs::write(&profile, config.to_string()).unwrap();
                }
                "environment" => {
                    environment["variables"] = json!("VALUE=different");
                    fs::write(&profile, config.to_string()).unwrap();
                }
                "base" => chat.git(&["branch", "-f", "release", "HEAD"]),
                "permissions" => {
                    chat.parent
                        .desk(Action::ChangePermissionsAtTheComputer(Permissions::Manual))
                        .unwrap();
                }
                _ => unreachable!(),
            }
            Ok(request)
        });
        assert!(result.is_err(), "{case}");
        assert!(!root.exists(), "{case}");
        assert!(chat.parent.read(Thread::target).is_none());
        assert!(
            !git::discover(&chat.project)
                .unwrap()
                .unwrap()
                .branches
                .contains(&"topic".into())
        );
    }
}

#[test]
fn failed_setup_keeps_the_attached_worktree_and_partial_files_without_replaying_it() {
    let chat = Chat::start(Permissions::Bypass, true);
    let root = chat.data.join("worktrees").join(chat.parent.id());
    chat.save_setups(&[
        ("Prepare", "printf a >> partial"),
        (
            "Build",
            "printf b >> partial; echo private-output >&2; exit 9",
        ),
        ("Check", "printf c >> partial"),
    ]);
    let Reply::Tool(result) = chat
        .review(json!({"branch":"topic","runSetupScript":true}), Ok)
        .unwrap()
    else {
        panic!("Expected a receipt for the saved worktree")
    };
    assert_eq!(result["setupScript"]["status"], "failed");
    assert!(!result.to_string().contains("private-output"));
    assert_eq!(fs::read(root.join("partial")).unwrap(), b"ab");
    assert!(
        chat.parent
            .read(|t| t.error().is_some_and(|why| why.contains("kept")) && !t.busy())
    );
    let saved = History::new(chat.data.clone()).load(&chat.project).unwrap();
    let record = saved.iter().find(|r| r.id == chat.parent.id()).unwrap();
    assert_eq!(record.worktree().unwrap().branch, "topic");
    assert_eq!(chat.parent.read(Thread::target).unwrap().root, root);
    chat.parent
        .desk(Action::Submit("Inspect the files".into()))
        .unwrap();
    wait(&chat.parent, |t| {
        t.record().sources.contains_key(&1) && t.state() == State::Running
    });
    assert_eq!(fs::read(root.join("partial")).unwrap(), b"ab");
    assert!(!chat.project.join("partial").exists());
}

#[test]
fn setup_rechecks_the_whole_plan_and_repository_between_actions() {
    for case in [
        "reordered",
        "revoked",
        "variables",
        "another repository",
        "unrelated",
    ] {
        let chat = Chat::start(Permissions::Bypass, true);
        let root = chat.data.join("worktrees").join(chat.parent.id());
        let mut changed = chat.save_setups(&[
            ("Prepare", r#"printf a >> progress && mv "$T3_PROJECT_ROOT/../changed.json" "$T3_PROJECT_ROOT/../data/spaces.json""#),
            ("Build", "printf b >> progress"),
            ("Check", "printf c >> progress"),
        ]);
        let profile = &mut changed["projects"][0]["profile"];
        let env = &mut profile["environment"];
        match case {
            "reordered" => env["actions"].as_array_mut().unwrap().swap(1, 2),
            "revoked" => {
                env["automatic"].as_array_mut().unwrap().remove(0);
            }
            "variables" => env["variables"] = json!("VALUE=changed"),
            "unrelated" => env["actions"].as_array_mut().unwrap().push(json!({
                "name":"Cleanup", "command":"printf d >> progress", "runOnSettle":true
            })),
            "another repository" => {
                profile["trackedRepositories"] = json!([chat.data.join("other")])
            }
            _ => unreachable!(),
        }
        let replacement = chat.data.parent().unwrap().join("changed.json");
        fs::write(&replacement, changed.to_string()).unwrap();
        globe_testing::make_private(&replacement);
        let Reply::Tool(result) = chat
            .review(json!({"branch":"topic","runSetupScript":true}), Ok)
            .unwrap()
        else {
            panic!("Expected a receipt for {case}")
        };
        let (status, progress) = if case == "unrelated" {
            ("completed", "abc")
        } else {
            ("failed", "a")
        };
        assert_eq!(result["setupScript"]["status"], status, "{case}");
        assert_eq!(
            fs::read_to_string(root.join("progress")).unwrap(),
            progress,
            "{case}"
        );
        assert!(!replacement.exists(), "{case}");
        assert_eq!(chat.parent.read(Thread::target).unwrap().root, root);
    }
}

#[test]
fn setup_never_starts_the_next_action_in_a_replaced_checkout() {
    let chat = Chat::start(Permissions::Bypass, true);
    let root = chat.data.join("worktrees").join(chat.parent.id());
    chat.save_setups(&[
        (
            "Replace folder",
            r#"set -e
mv "$T3_WORKTREE_ROOT" "$T3_WORKTREE_ROOT.old"
mkdir "$T3_WORKTREE_ROOT"
cp .git "$T3_WORKTREE_ROOT/.git"
printf replaced > "$T3_WORKTREE_ROOT/progress""#,
        ),
        ("Build", "printf unexpected >> progress"),
    ]);
    let Reply::Tool(result) = chat
        .review(json!({"branch":"topic","runSetupScript":true}), Ok)
        .unwrap()
    else {
        panic!("Expected a receipt for the saved worktree")
    };
    assert_eq!(result["setupScript"]["status"], "failed");
    assert_eq!(fs::read(root.join("progress")).unwrap(), b"replaced");
}

#[test]
fn remote_handoff_requires_the_exact_desktop_review_and_rechecks_the_tip_and_caller() {
    let chat = Chat::start(Permissions::Bypass, true);
    let project = &chat.project;
    let root = chat.data.join("worktrees").join(chat.parent.id());
    let reference = "refs/remotes/origin/release";
    let fetched = git::discover(project).unwrap().unwrap().head;
    chat.git(&["remote", "add", "origin", "/missing/fixture-only"]);
    chat.git(&["update-ref", reference, &fetched]);
    chat.git(&[
        "commit",
        "--allow-empty",
        "--no-gpg-sign",
        "-m",
        "local only",
    ]);
    let local = git::discover(project).unwrap().unwrap();
    assert_ne!(local.head, fetched);
    let args = json!({"branch":"new-topic","baseRef":"origin/release","startFromOrigin":true});
    for case in [
        "decline",
        "substitute",
        "tip",
        "remote",
        "repository",
        "draft",
    ] {
        let result = chat.review(args.clone(), |mut request| {
            match case {
                "decline" => return Err("Declined".into()),
                "substitute" => request["details"] = json!("some other branch"),
                "tip" => chat.git(&["update-ref", reference, "HEAD"]),
                "remote" => chat.git(&["remote", "set-url", "origin", "/different/fixture-only"]),
                "repository" => {
                    let admin = project.join(".git");
                    let old = chat.data.join("previous");
                    fs::rename(&admin, &old).unwrap();
                    fs::create_dir(&admin).unwrap();
                    for entry in old.read_dir().unwrap() {
                        let entry = entry.unwrap();
                        fs::rename(entry.path(), admin.join(entry.file_name())).unwrap();
                    }
                }
                "draft" => {
                    chat.parent.desk(Action::KeepDraft("wait".into())).unwrap();
                }
                _ => unreachable!(),
            }
            Ok(request)
        });
        assert!(result.is_err(), "{case}");
        assert!(!root.exists());
        assert_eq!(chat.parent.state(), State::Running);
        assert_eq!(git::discover(project).unwrap().unwrap(), local);
        chat.git(&["update-ref", reference, &fetched]);
        chat.git(&["remote", "set-url", "origin", "/missing/fixture-only"]);
        chat.parent.desk(Action::KeepDraft("".into())).unwrap();
    }
    let Reply::Tool(result) = chat
        .review(args, |request| {
            assert_eq!(request["project"], json!(project));
            let details = request["details"].as_str().unwrap();
            for part in [reference, &fetched, "new-topic", root.to_str().unwrap()] {
                assert!(details.contains(part), "{details}");
            }
            assert!(!details.contains("fixture-only"));
            Ok(request)
        })
        .unwrap()
    else {
        panic!("Expected a handoff receipt");
    };
    assert_eq!(result["baseRef"], "origin/release");
    assert_eq!(result["startedFromOrigin"], true);
    assert_eq!(result["branch"], "new-topic");
    assert!(result["note"].as_str().unwrap().contains(&fetched));
    assert_eq!(git::discover(&root).unwrap().unwrap().head, fetched);
    assert_eq!(git::discover(project).unwrap().unwrap().head, local.head);
    let saved = History::new(chat.data.clone()).load(project).unwrap();
    let tree = saved
        .iter()
        .find(|r| r.id == chat.parent.id())
        .unwrap()
        .worktree()
        .unwrap();
    assert_eq!(tree.start, fetched);
    assert_eq!(tree.base, None);
}

#[test]
fn fresh_handoff_does_not_fall_back_to_stale_refs_or_disclose_git_errors() {
    let chat = Chat::start(Permissions::Bypass, true);
    let project = &chat.project;
    let args = json!({"branch":"fresh-topic","baseRef":"origin/gone",
        "startFromOrigin":true,"fetchFromOrigin":true});
    let local = git::discover(project).unwrap().unwrap();
    chat.git(&[
        "remote",
        "add",
        "origin",
        "https://secret@example.invalid/team/repo",
    ]);
    chat.git(&["update-ref", "refs/remotes/origin/gone", "HEAD"]);
    let Err(error) = chat.call(args.clone()) else {
        panic!("accepted credentials")
    };
    assert!(!error.contains("secret"));
    let remote = project.with_file_name("private-fixture");
    let url = remote.to_str().unwrap();
    chat.git(&["init", "--template=", "--bare", url]);
    chat.git(&["remote", "set-url", "origin", url]);
    let Err(error) = chat.review(args, Ok) else {
        panic!("used stale tracking ref")
    };
    assert!(!error.contains("private-fixture"));
    assert_eq!(git::discover(project).unwrap().unwrap(), local);
    assert!(!project.join(".git/FETCH_HEAD").exists());
    assert!(!chat.data.join("worktrees").join(chat.parent.id()).exists());
    assert_eq!(chat.parent.state(), State::Running);
}

#[test]
fn fresh_handoff_reviews_the_remote_then_the_exact_tip_without_refreshing_project_refs() {
    let chat = Chat::start(Permissions::Bypass, true);
    let project = &chat.project;
    let root = chat.data.join("worktrees").join(chat.parent.id());
    let local = git::discover(project).unwrap().unwrap();
    let remote = project.with_file_name("remote");
    let url = remote.to_str().unwrap();
    chat.git(&["init", "--template=", "-b", "release", url]);
    fs::create_dir(remote.join("remote-only")).unwrap();
    let publish = |what: &str| {
        fs::write(remote.join("version"), what).unwrap();
        fs::write(remote.join("remote-only/file"), what).unwrap();
        chat.git(&["-C", url, "add", "version", "remote-only"]);
        chat.git(&["-C", url, "commit", "--no-gpg-sign", "-m", what]);
        git::discover(&remote).unwrap().unwrap().head
    };
    let previous = publish("first");
    chat.git(&["remote", "add", "origin", url]);
    let reference = "refs/remotes/origin/release";
    chat.git(&["update-ref", reference, "HEAD"]);
    chat.git(&["symbolic-ref", "refs/remotes/origin/HEAD", reference]);
    let fetch_head = project.join(".git/FETCH_HEAD");
    fs::write(&fetch_head, "preserve this").unwrap();
    fs::write(project.join("unsaved"), "mine").unwrap();
    let args = json!({"branch":"fresh-topic","baseRef":"origin/release",
        "startFromOrigin":true,"fetchFromOrigin":true});
    let objects = chat.git_text(&["count-objects", "-v"]);
    let preserved = || {
        assert_eq!(fs::read(&fetch_head).unwrap(), b"preserve this");
        assert_eq!(fs::read(project.join("unsaved")).unwrap(), b"mine");
        assert_eq!(chat.git_text(&["rev-parse", reference]), local.head);
        assert_eq!(
            chat.git_text(&["symbolic-ref", "refs/remotes/origin/HEAD"]),
            reference
        );
        assert_eq!(chat.git_text(&["rev-parse", "HEAD"]), local.head);
    };
    for case in [
        "decline contact",
        "change address",
        "decline move",
        "change review",
        "move tip",
    ] {
        let count = if matches!(case, "decline contact" | "change address") {
            1
        } else {
            2
        };
        let result = chat.reviews(args.clone(), count, |step, mut request| {
            let details = request["details"].as_str().unwrap();
            assert!(details.contains("origin/release"), "{details}");
            if step == 0 {
                assert!(!details.contains(&previous));
                match case {
                    "decline contact" => return Err("Declined".into()),
                    "change address" => {
                        chat.git(&["remote", "set-url", "origin", "/missing/private-location"])
                    }
                    _ => {}
                }
            } else {
                assert!(details.contains(&previous), "{details}");
                assert!(details.contains("fresh-topic"));
                match case {
                    "decline move" => return Err("Declined".into()),
                    "change review" => request["details"] = json!("different commit"),
                    "move tip" => {
                        publish("second");
                    }
                    _ => unreachable!(),
                }
            }
            Ok(request)
        });
        assert!(result.is_err(), "{case}");
        assert!(!root.exists());
        assert_eq!(chat.parent.state(), State::Running);
        assert!(chat.parent.read(Thread::target).is_none());
        preserved();
        assert_eq!(git::discover(project).unwrap().unwrap(), local);
        assert_eq!(chat.git_text(&["count-objects", "-v"]), objects);
        chat.git(&["remote", "set-url", "origin", url]);
    }
    let selected = git::discover(&remote).unwrap().unwrap().head;
    assert_ne!(previous, selected);
    chat.git(&["config", "extensions.worktreeConfig", "true"]);
    let mut sparse = args.clone();
    sparse["sparseDirectories"] = json!(["remote-only"]);
    let result = chat.reviews(sparse, 2, |step, request| {
        if step == 1 {
            let details = request["details"].as_str().unwrap();
            assert!(details.contains("remote-only") && details.contains(&selected));
            return Err("Declined".into());
        }
        Ok(request)
    });
    assert!(result.is_err());
    assert_eq!(chat.git_text(&["count-objects", "-v"]), objects);
    assert!(!root.exists());
    preserved();
    let command = "cat version > prepared";
    chat.save_setup(command);
    let mut args = args;
    args["runSetupScript"] = json!(true);
    let result = chat.reviews(args.clone(), 3, |step, request| {
        if step == 2 {
            assert_eq!(request["actions"][0][1], command);
            return Err("Declined".into());
        }
        Ok(request)
    });
    assert!(result.is_err());
    assert!(!root.exists());
    assert_eq!(chat.git_text(&["count-objects", "-v"]), objects);
    preserved();
    let Reply::Tool(result) = chat
        .reviews(args, 3, |step, request| {
            let details = request["details"].as_str().unwrap();
            if step != 0 {
                assert!(details.contains(&selected));
            }
            assert_eq!(request["actions"][0][1] == command, step == 2);
            Ok(request)
        })
        .unwrap()
    else {
        panic!("Expected a handoff receipt")
    };
    assert_eq!(result["startedFromOrigin"], true);
    assert_eq!(result["fetchedFromOrigin"], true);
    assert_eq!(result["baseRef"], "origin/release");
    assert_eq!(result["startCommit"], selected);
    assert_eq!(result["setupScript"]["status"], "completed");
    assert_eq!(git::discover(&root).unwrap().unwrap().head, selected);
    assert_eq!(fs::read(root.join("prepared")).unwrap(), b"second");
    assert_eq!(fs::read(root.join("version")).unwrap(), b"second");
    preserved();
    assert_eq!(
        chat.parent.read(Thread::target).unwrap().tree.start,
        selected
    );
}

#[test]
fn retry_binds_the_interrupted_handoff_once_after_a_disconnected_call() {
    let chat = Chat::new(Permissions::Bypass);
    let parent = &chat.parent;
    let copies = chat.data.join("worktrees");
    fs::create_dir_all(&copies).unwrap();
    let root = copies.join(parent.id());
    // Stop at the crash boundary, after Git succeeds but before any thread save.
    let tree = git::checkout_identity(&chat.project)
        .unwrap()
        .unwrap()
        .create_handoff(&chat.project, &root, "topic", None, None, None)
        .unwrap()
        .target
        .tree;
    let args = json!({"branch":"topic"});
    chat.save_setups(&[("Prepare", "touch rerun"), ("Build", "touch rerun")]);
    let Err(why) = chat.call(json!({"branch":"topic","runSetupScript":true})) else {
        panic!("Recovered a handoff with setup enabled")
    };
    assert!(why.contains("fresh checkout"), "{why}");
    assert!(!root.join("rerun").exists());
    let (peer, client) = UnixStream::pair().unwrap();
    drop(client);
    assert!(invoke(parent, &chat.key, &peer, args.clone()).is_err());
    assert!(chat.call(json!({"branch":"other"})).is_err());
    assert_eq!(parent.state(), State::Running);
    assert!(parent.read(Thread::target).is_none());

    let Reply::Tool(result) = chat.call(args.clone()).unwrap() else {
        panic!("Expected a handoff receipt");
    };
    assert_eq!(result["worktreePath"], json!(root));
    assert_eq!(parent.read(Thread::target).unwrap().tree, tree);
    assert!(!root.join("rerun").exists());
    assert!(chat.call(args).is_err());
    assert!(
        git::checkout_identity(&chat.project)
            .unwrap()
            .unwrap()
            .create_handoff(&chat.project, &root, "topic", None, None, None)
            .is_err()
    );
    let saved = History::new(chat.data.clone()).load(&chat.project).unwrap();
    let record = saved.iter().find(|r| r.id == parent.id()).unwrap();
    assert_eq!(record.worktree(), Some(&tree));
    assert_eq!(record.turn_count(), 1);
    assert_eq!(
        git::discover(&chat.project)
            .unwrap()
            .unwrap()
            .branches
            .len(),
        2
    );
}

#[test]
fn setup_needs_a_local_full_access_turn_and_an_approved_action() {
    let args = json!({"branch":"topic","runSetupScript":true});
    for mode in [Permissions::Manual, Permissions::Plan] {
        let chat = Chat::new(mode);
        chat.save_setup("touch prepared");
        let Err(why) = chat.call(args.clone()) else {
            panic!("Accepted setup without full access")
        };
        let reason = if mode == Permissions::Plan {
            "plan mode"
        } else {
            "Full access"
        };
        assert!(why.contains(reason), "{why}");
        assert!(!chat.data.join("worktrees").join(chat.parent.id()).exists());
    }
    let chat = Chat::new(Permissions::Bypass);
    let profile = chat.data.join("spaces.json");
    let config = chat.save_setup("touch prepared");
    fs::write(chat.project.join("t3.json"), config.to_string()).unwrap();
    fs::remove_file(&profile).unwrap();
    for case in [
        "project-file",
        "unapproved",
        "background-without-approval",
        "missing-approval",
        "duplicate-grant",
        "other-project",
        "oversized",
        "ambiguous",
        "no-window",
    ] {
        let mut saved = config.clone();
        let env = &mut saved["projects"][0]["profile"]["environment"];
        match case {
            "project-file" | "no-window" => {}
            "unapproved" => env["automatic"] = json!([]),
            "other-project" => env["automatic"][0]["project"] = json!(chat.data),
            "background-without-approval" => env["actions"][0]["async"] = json!(true),
            "missing-approval" | "oversized" => {
                let mut script: Script = serde_json::from_value(env["actions"][0].clone()).unwrap();
                script.name = "Build".into();
                if case == "oversized" {
                    script.command = "x".repeat(32 << 10);
                }
                env["actions"].as_array_mut().unwrap().push(json!(script));
                if case != "missing-approval" {
                    let grant = Approval::new(&chat.project, &script).unwrap();
                    env["automatic"].as_array_mut().unwrap().push(json!(grant));
                }
            }
            "duplicate-grant" => {
                let duplicate = env["automatic"][0].clone();
                env["automatic"].as_array_mut().unwrap().push(duplicate);
            }
            "ambiguous" => {
                let script = env["actions"][0].clone();
                env["actions"].as_array_mut().unwrap().push(script);
            }
            _ => unreachable!(),
        }
        if case != "project-file" {
            fs::write(&profile, saved.to_string()).unwrap();
            globe_testing::make_private(&profile);
        }
        let Err(why) = chat.call(args.clone()) else {
            panic!("Accepted {case}")
        };
        let expected = if case == "no-window" {
            "desktop"
        } else {
            "runSetupScript"
        };
        assert!(why.contains(expected), "{case}: {why}");
        assert!(!chat.data.join("worktrees").join(chat.parent.id()).exists());
        assert_eq!(chat.parent.state(), State::Running);
    }
}

#[test]
fn handoff_refuses_stale_or_busy_callers_before_touching_git() {
    let args = json!({"branch":"reserved"});
    let limited = Chat::new(Permissions::Manual);
    assert!(limited.call(args.clone()).is_err());
    assert_eq!(limited.parent.state(), State::Running);

    let chat = Chat::new(Permissions::Bypass);
    let (peer, client) = UnixStream::pair().unwrap();
    assert!(invoke(&chat.parent, "expired", &peer, args.clone()).is_err());
    drop(client);
    assert!(invoke(&chat.parent, &chat.key, &peer, args.clone()).is_err());
    for bad in [
        json!({"branch":"reserved","startFromOrigin":true}),
        json!({"branch":"reserved","fetchFromOrigin":true}),
        json!({"branch":"reserved","runSetupScript":true}),
        json!({"branch":"reserved","baseRef":"does-not-exist"}),
        json!({"branch":"@{-1}"}),
    ] {
        assert!(chat.call(bad).is_err());
    }
    chat.parent
        .desk(Action::KeepDraft("unsent".into()))
        .unwrap();
    assert!(chat.call(args.clone()).is_err());
    chat.parent.desk(Action::Submit("queued".into())).unwrap();
    chat.parent.desk(Action::KeepDraft("".into())).unwrap();
    assert!(chat.call(args).is_err());
    assert_eq!(chat.parent.state(), State::Running);
    assert_eq!(chat.parent.read(|t| t.queue().len()), 1);
    assert!(!chat.data.join("worktrees").join(chat.parent.id()).exists());
    assert!(
        !git::discover(&chat.project)
            .unwrap()
            .unwrap()
            .branches
            .contains(&"reserved".into())
    );
}

#[test]
fn existing_branches_and_managed_paths_are_never_reused_or_removed() {
    let chat = Chat::new(Permissions::Bypass);
    let source = git::discover(&chat.project).unwrap().unwrap();
    assert!(chat.call(json!({"branch":source.branch})).is_err());
    let root = chat.data.join("worktrees").join(chat.parent.id());
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("important"), "mine").unwrap();
    assert!(chat.call(json!({"branch":"topic"})).is_err());
    assert_eq!(fs::read(root.join("important")).unwrap(), b"mine");
    assert_eq!(chat.parent.state(), State::Running);
    assert_eq!(git::discover(&chat.project).unwrap().unwrap(), source);
}

#[test]
fn an_unexpected_branch_blocks_the_first_prompt_even_after_refresh() {
    let chat = Chat::new(Permissions::Bypass);
    chat.call(json!({"branch":"topic"})).unwrap();
    let target = chat.parent.read(Thread::target).unwrap();
    let work = git::Workspace::from(&target);
    git::RepositoryStatus::read(&work)
        .unwrap()
        .switch_branch("other", true)
        .unwrap();
    chat.parent.desk(Action::LookForRepository).unwrap();
    chat.parent
        .desk(Action::Submit("Wrong branch".into()))
        .unwrap();
    wait(&chat.parent, |t| !t.busy());
    assert_eq!(chat.parent.state(), State::Error);
    assert!(!target.root.join("received").exists());
    assert_eq!(
        chat.parent.read(Thread::target).unwrap().tree.branch,
        "topic"
    );
    assert_eq!(chat.parent.read(|t| t.record().turn_count()), 1);
}

#[test]
fn competing_handoffs_can_only_bind_one_checkout() {
    let chat = Chat::new(Permissions::Bypass);
    let gate = std::sync::Barrier::new(2);
    let call = |name: &str| {
        gate.wait();
        chat.call(json!({"branch":name})).is_ok()
    };
    let (first, second) = std::thread::scope(|scope| {
        let other = scope.spawn(|| call("other"));
        (call("first"), other.join().unwrap())
    });
    assert_ne!(first, second);
    let expected = if first { "first" } else { "other" };
    let repo = git::discover(&chat.project).unwrap().unwrap();
    assert_eq!(repo.branches.len(), 2);
    assert_eq!(
        chat.parent.read(Thread::target).unwrap().tree.branch,
        expected
    );
}

#[test]
fn sparse_handoff_reviews_the_layout_before_setup_and_keeps_the_project_intact() {
    let chat = Chat::start(Permissions::Bypass, true);
    let root = chat.data.join("worktrees").join(chat.parent.id());
    let project = &chat.project;
    chat.git(&["config", "extensions.worktreeConfig", "true"]);
    for dir in ["apps/native", "apps/web", "shared"] {
        fs::create_dir_all(project.join(dir)).unwrap();
        fs::write(project.join(dir).join("file"), dir).unwrap();
    }
    fs::write(project.join("README"), "root").unwrap();
    chat.git(&["add", "apps", "shared", "README"]);
    chat.git(&["commit", "--no-gpg-sign", "-m", "project layout"]);
    let head = chat.git_text(&["rev-parse", "HEAD"]);
    fs::write(project.join("apps/web/file"), "my change").unwrap();
    chat.git(&["add", "apps/web/file"]);
    fs::write(project.join("apps/native/file"), "unsaved").unwrap();
    let config = fs::read(project.join(".git/config")).unwrap();
    let index = fs::read(project.join(".git/index")).unwrap();
    let command = "test ! -e apps/web && test ! -e README && test -f shared/file && cat apps/native/file > prepared";
    chat.save_setup(command);
    let args = json!({"branch":"topic", "sparseDirectories":["apps/native", "shared"], "runSetupScript":true});
    let Reply::Tool(result) = chat
        .reviews(args.clone(), 2, |step, review| {
            let details = review["details"].as_str().unwrap();
            for part in [
                "apps/native",
                "shared",
                "topic",
                &head,
                root.to_str().unwrap(),
            ] {
                assert!(details.contains(part), "{details}");
            }
            assert_eq!(review["actions"][0][1] == command, step == 1);
            assert!(!root.exists());
            Ok(review)
        })
        .unwrap()
    else {
        panic!("Expected a sparse handoff receipt")
    };
    assert_eq!(result["sparseDirectories"], args["sparseDirectories"]);
    assert_eq!(result["setupScript"]["status"], "completed");
    assert_eq!(fs::read(root.join("prepared")).unwrap(), b"apps/native");
    assert!(!root.join("apps/web").exists());
    assert!(!root.join("README").exists());
    assert_eq!(
        chat.git_text(&[
            "-C",
            root.to_str().unwrap(),
            "config",
            "--worktree",
            "--get",
            "core.sparseCheckout"
        ]),
        "true"
    );
    assert_eq!(fs::read(project.join(".git/config")).unwrap(), config);
    assert_eq!(fs::read(project.join(".git/index")).unwrap(), index);
    assert!(!project.join(".git/config.worktree").exists());
    assert!(!project.join(".git/info/sparse-checkout").exists());
    assert_eq!(
        fs::read(project.join("apps/native/file")).unwrap(),
        b"unsaved"
    );
    assert_eq!(
        fs::read(project.join("apps/web/file")).unwrap(),
        b"my change"
    );
    assert_eq!(chat.git_text(&["rev-parse", "HEAD"]), head);
    let saved = History::new(chat.data.clone()).load(project).unwrap();
    let record = saved.iter().find(|r| r.id == chat.parent.id()).unwrap();
    assert_eq!(
        serde_json::to_value(record.worktree().unwrap()).unwrap()["sparse"],
        args["sparseDirectories"]
    );
    chat.parent.desk(Action::Submit("Continue".into())).unwrap();
    wait(&chat.parent, |t| {
        t.record().sources.contains_key(&1) && t.state() == State::Running
    });
    assert!(
        fs::read_to_string(root.join("received"))
            .unwrap()
            .contains("Continue")
    );
    assert!(!root.join("apps/web").exists());
}

#[test]
fn sparse_handoff_needs_exact_desktop_approval_and_a_stable_versioned_base() {
    let chat = Chat::start(Permissions::Bypass, true);
    let root = chat.data.join("worktrees").join(chat.parent.id());
    chat.git(&["config", "extensions.worktreeConfig", "true"]);
    chat.git(&["branch", "release"]);
    fs::create_dir(chat.project.join("src")).unwrap();
    fs::write(chat.project.join("src/file"), "local").unwrap();
    chat.git(&["add", "src"]);
    chat.git(&["commit", "--no-gpg-sign", "-m", "new directory"]);
    let args = json!({"branch":"topic", "baseRef":"release", "sparseDirectories":["src"]});
    assert!(chat.call(args.clone()).is_err());
    chat.git(&["branch", "-f", "release", "HEAD"]);
    for case in ["decline", "substitute", "move"] {
        let result = chat.review(args.clone(), |mut request| {
            assert!(request["details"].as_str().unwrap().contains("src"));
            match case {
                "decline" => return Err("Declined".into()),
                "substitute" => request["details"] = json!("all files"),
                _ => chat.git(&["branch", "-f", "release", "HEAD~1"]),
            }
            Ok(request)
        });
        assert!(result.is_err(), "{case}");
        assert!(!root.exists());
        assert!(chat.git_text(&["branch", "--list", "topic"]).is_empty());
        assert_eq!(chat.parent.state(), State::Running);
    }
}
