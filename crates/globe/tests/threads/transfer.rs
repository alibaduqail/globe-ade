use super::*;

const TOOL: &str = "t3_thread_transfer";

fn reviewed(
    window: &globe_engine::engine::Engine,
    caller: &Value,
    request: Value,
    answer: impl FnOnce(Value) -> Result<Value, String>,
) -> Value {
    use globe_engine::engine::{Feed, cli::DesktopAction};
    let feed = window.feed();
    thread::scope(|scope| {
        let call = scope.spawn(|| {
            let result = std::panic::catch_unwind(|| tool(caller, TOOL, request));
            feed.close();
            result.unwrap()
        });
        while let Ok(event) = feed.recv_blocking() {
            if let Feed::DesktopTool {
                id,
                action: DesktopAction::Confirm(review),
                ..
            } = event
            {
                window.answer_desktop_tool(id, answer(json!(review)));
                return call.join().unwrap();
            }
        }
        panic!("Expected a transfer review, got {}", call.join().unwrap())
    })
}

fn worktree(
    f: &Fixture,
    repository: &std::path::Path,
) -> (Host, globe_engine::engine::Engine, Value, Value) {
    use globe_engine::{archive, engine::Engine};
    f.git(&["-C", repository.to_str().unwrap(), "init", "-b", "main"]);
    // The scripted provider writes its mock MCP configuration to first/config.
    fs::write(f.project.join(".gitignore"), "/first/\n").unwrap();
    f.git(&["add", ".gitignore"]);
    f.git(&["commit", "-m", "Initial"]);
    fs::set_permissions(
        f.data.join("spaces.json"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let (host, greeting, caller) = batch_session(f, &["--local", "--share-history"]);
    let window = Engine::linked(Some(archive::Worker::read_only(f.data.clone())));
    window.set_spaces(f.live_spaces());
    window.link(greeting).unwrap();
    window.load(&f.project, Default::default()).unwrap();
    window.sync();
    fs::write(f.project.join("go"), "").unwrap();
    let launch = tool_text(&tool(
        &caller,
        "t3_thread_launch",
        json!({
            "title":"Private","message":"Review the branch",
            "workspaceStrategy":{"type":"worktree","baseRef":"HEAD"}
        }),
    ));
    let parent = launch["threadId"].as_str().unwrap();
    wait(&caller, parent);
    (host, window, caller, launch)
}

#[test]
fn thread_transfer_worktree_refuses_cancelled_changed_and_replaced_checkouts() {
    let f = Fixture::new();
    let (_host, window, caller, launch) = worktree(&f, &f.project);
    let parent = launch["threadId"].as_str().unwrap();
    let tree = f.data.join("worktrees").join(parent);
    let fork = |id| json!({"action":"fork","threadId":parent,"clientRequestId":id});
    let cancel = reviewed(&window, &caller, fork("cancel"), |_| Err("Declined".into()));
    assert_eq!(cancel["isError"], true);
    let edit = tree.join("new-file");
    let changed = reviewed(&window, &caller, fork("changed"), |review| {
        fs::write(&edit, "keep this edit").unwrap();
        Ok(review)
    });
    assert_eq!(changed["isError"], true);
    assert_eq!(tool(&caller, TOOL, fork("dirty"))["isError"], true);
    assert_eq!(status(&caller, parent), json!([]));
    assert_eq!(fs::read(&edit).unwrap(), b"keep this edit");
    fs::rename(&edit, f.home.join("saved")).unwrap();
    let receipt = tool_text(&reviewed(&window, &caller, fork("valid"), Ok));
    let child = &receipt["targetThreadId"];
    let before = f.git(&["worktree", "list", "--porcelain"]);
    // Preserve the gitfile, admin directory, branch, HEAD and tracked files.
    // Only the checkout directory's identity changes.
    let original = f.home.join("original");
    fs::rename(&tree, &original).unwrap();
    fs::create_dir(&tree).unwrap();
    for name in [".git", ".gitignore"] {
        fs::copy(original.join(name), tree.join(name)).unwrap();
    }
    assert_eq!(before, f.git(&["worktree", "list", "--porcelain"]));
    assert_eq!(tool(&caller, TOOL, fork("replacement"))["isError"], true);
    let send = tool(
        &caller,
        "t3_thread_send",
        json!({"threadId":child,"message":"Do not deliver"}),
    );
    assert_eq!(send["isError"], true, "{send}");
    assert!(!f.project.join("first").exists());
    assert!(original.join("first/config").is_file());
    assert!(tree.join(".git").is_file());
    window.shutdown();
}

#[test]
fn thread_transfer_worktree_forks_portably_and_merges_once_across_restart() {
    let f = Fixture::new();
    let (host, window, caller, launch) = worktree(&f, &f.project);
    let owner = caller["args"]
        .as_array()
        .unwrap()
        .windows(2)
        .find(|args| args[0] == "--thread")
        .unwrap()[1]
        .as_str()
        .unwrap();
    let parent = launch["threadId"].as_str().unwrap();
    let tree = f.data.join("worktrees").join(parent);
    let before = f.git(&["worktree", "list", "--porcelain"]);
    let timeline = tool_text(&tool(&caller, "t3_thread_read", json!({"threadId":parent})));
    let checkpoint = &timeline["messages"][1]["checkpointId"];
    assert_eq!(
        checkpoint,
        &json!(format!("orbit:{parent}:checkpoint-scope:1"))
    );
    let fork = |id| {
        json!({"action":"fork","threadId":parent,"clientRequestId":id,
        "sourcePoint":{"type":"checkpoint","checkpointId":checkpoint}})
    };
    let created = tool_text(&reviewed(&window, &caller, fork("copy"), |review| {
        let details = review["details"].as_str().unwrap();
        assert!(
            details.contains(parent) && details.contains("project folder"),
            "{details}"
        );
        Ok(review)
    }));
    let child = created["targetThreadId"].as_str().unwrap();
    assert_eq!(tool_text(&tool(&caller, TOOL, fork("copy"))), created);
    let read = tool_text(&tool(&caller, "t3_thread_read", json!({"threadId":child})));
    assert_eq!(read["thread"]["permissions"], "supervised");
    assert!(read["thread"]["worktreePath"].is_null());
    assert_eq!(read["messages"][0]["text"], "Review the branch");
    assert_eq!(status(&caller, child)[0]["status"], "resolved_portable");
    assert!(!f.project.join("first").exists());
    let send = |server: &Value, id: &str, message: &str| {
        tool_text(&tool(
            server,
            "t3_thread_send",
            json!({"threadId":id,"message":message}),
        ));
        wait(server, id);
    };
    send(&caller, child, "Only in the fork");
    assert!(f.project.join("first/config").is_file());
    let merge = json!({"action":"merge_back","threadId":child,"targetThreadId":parent,"clientRequestId":"merge"});
    let mut stale = merge.clone();
    stale["clientRequestId"] = json!("changed-before-merge");
    let tracked = tree.join(".gitignore");
    let changed = reviewed(&window, &caller, stale, |review| {
        fs::write(&tracked, "/first/\n/other/\n").unwrap();
        Ok(review)
    });
    assert_eq!(changed["isError"], true);
    assert_eq!(status(&caller, child).as_array().unwrap().len(), 1);
    fs::write(&tracked, "/first/\n").unwrap();
    let merged = tool_text(&reviewed(&window, &caller, merge.clone(), Ok));
    assert_eq!(merged["targetThreadId"], parent);
    assert_eq!(status(&caller, child).as_array().unwrap().len(), 2);
    fs::write(f.home.join("caller/go"), "").unwrap();
    until(|| f.json(&["thread", "show", owner])["thread"]["status"] == "completed");
    window.shutdown();
    drop(window);
    drop(host);
    let (_host, window, caller) = structured::reopen(&f, owner, "consume");
    let state = || {
        status(&caller, parent)
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["sourceThreadId"] == child)
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(state(), "pending");
    fs::create_dir(f.home.join("consume/worker")).unwrap();
    fs::write(f.home.join("consume/worker/go"), "").unwrap();
    fs::write(&tracked, "/first/\n/other/\n").unwrap();
    let stale = tool(
        &caller,
        "t3_thread_send",
        json!({"threadId":parent,"message":"Do not send"}),
    );
    assert_eq!(stale["isError"], true, "{stale}");
    assert!(!f.home.join("consume/received").exists());
    assert_eq!(state(), "pending");
    assert_eq!(fs::read(&tracked).unwrap(), b"/first/\n/other/\n");
    fs::write(&tracked, "/first/\n").unwrap();
    send(&caller, parent, "Continue here");
    assert_eq!(state(), "consumed");
    assert_eq!(tool_text(&tool(&caller, TOOL, merge)), merged);
    let wire = fs::read_to_string(f.home.join("consume/received")).unwrap();
    assert_eq!(wire.matches("Only in the fork").count(), 1, "{wire}");
    assert!(wire.contains("Continue here"));
    assert_eq!(before, f.git(&["worktree", "list", "--porcelain"]));
    assert!(tree.join("first/config").is_file());
    window.shutdown();
}

#[test]
fn thread_transfer_nested_worktree_checks_each_checkout_and_keeps_the_project_folder() {
    use globe_core::git::{NestedWorktree, Stop, linked_target};
    let mut f = Fixture::new();
    let repository = f.project.clone();
    f.project = repository.join("app");
    let source = f.project.join("packages/api");
    fs::create_dir_all(&source).unwrap();
    let spaces = f.data.join("spaces.json");
    let mut settings: Value = serde_json::from_slice(&fs::read(&spaces).unwrap()).unwrap();
    settings["projects"][0]["root"] = json!(f.project);
    settings["projects"][0]["profile"]["trackedRepositories"] = json!([source]);
    fs::write(&spaces, settings.to_string()).unwrap();
    let (_host, window, caller, launch) = worktree(&f, &repository);
    let parent = launch["threadId"].as_str().unwrap();
    let root = f.data.join("worktrees").join(parent);
    let cwd = root.join("app");
    assert!(cwd.join("first/config").is_file());
    assert!(!root.join("first").exists());
    let target = linked_target(&f.project, &cwd, None).unwrap();
    f.git(&["-C", "packages/api", "init", "-b", "main"]);
    fs::write(source.join("page"), "original").unwrap();
    f.git(&["-C", "packages/api", "add", "page"]);
    f.git(&["-C", "packages/api", "commit", "-m", "Initial API"]);
    let nested = NestedWorktree::plan(&target, &source).unwrap();
    nested.create(&Stop::default()).unwrap();
    let checkout = cwd.join("packages/api");
    let file = checkout.join("page");
    let send = |id: &str, message: &str| {
        tool(
            &caller,
            "t3_thread_send",
            json!({"threadId":id,"message":message}),
        )
    };
    let fork = |id| json!({"action":"fork","threadId":parent,"clientRequestId":id});
    assert_eq!(tool(&caller, TOOL, fork("added"))["isError"], true);
    tool_text(&send(parent, "Check both repositories"));
    wait(&caller, parent);
    let mut outside = settings.clone();
    outside["projects"][0]["profile"]["trackedRepositories"] = json!([source, repository]);
    fs::write(&spaces, outside.to_string()).unwrap();
    assert_eq!(tool(&caller, TOOL, fork("outside"))["isError"], true);
    fs::write(&spaces, settings.to_string()).unwrap();
    let changed = reviewed(&window, &caller, fork("changed"), |review| {
        let details = review["details"].as_str().unwrap();
        assert!(details.contains("packages/api"), "{details}");
        assert!(details.contains(cwd.to_str().unwrap()), "{details}");
        fs::write(&file, "keep this edit").unwrap();
        Ok(review)
    });
    assert_eq!(changed["isError"], true);
    assert_eq!(fs::read(&file).unwrap(), b"keep this edit");
    assert_eq!(status(&caller, parent), json!([]));
    fs::write(&file, "original").unwrap();
    let receipt = tool_text(&reviewed(&window, &caller, fork("copy"), Ok));
    let child = receipt["targetThreadId"].as_str().unwrap();
    let read = tool_text(&tool(&caller, "t3_thread_read", json!({"threadId":child})));
    assert_eq!(read["thread"]["permissions"], "supervised");
    assert!(read["thread"]["worktreePath"].is_null());
    let moved = f.home.join("moved");
    fs::rename(&checkout, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &checkout).unwrap();
    assert_eq!(send(child, "Do not send")["isError"], true);
    assert!(!f.project.join("first").exists());
    fs::remove_file(&checkout).unwrap();
    fs::rename(&moved, &checkout).unwrap();
    tool_text(&send(child, "Fork reply"));
    wait(&caller, child);
    assert!(f.project.join("first/config").is_file());
    assert!(!repository.join("first").exists());
    let merge = json!({"action":"merge_back","threadId":child,"targetThreadId":parent});
    tool_text(&reviewed(&window, &caller, merge, Ok));
    let extra = checkout.join("extra");
    fs::write(&extra, "later").unwrap();
    assert_eq!(send(parent, "Hold the merge")["isError"], true);
    assert_eq!(fs::read(&extra).unwrap(), b"later");
    fs::remove_file(extra).unwrap();
    tool_text(&send(parent, "Continue"));
    wait(&caller, parent);
    assert!(
        status(&caller, parent)
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["sourceThreadId"] == child && row["status"] == "consumed")
    );
    assert_eq!(fs::read(source.join("page")).unwrap(), b"original");
    window.shutdown();
}

fn status(server: &Value, id: &str) -> Value {
    tool_text(&tool(
        server,
        TOOL,
        json!({"action":"status","threadId":id}),
    ))["transfers"]
        .clone()
}

fn wait(server: &Value, id: &str) {
    let result = tool_text(&tool(
        server,
        "t3_thread_wait",
        json!({"threadId":id,"timeoutMs":10000}),
    ));
    assert_eq!(result["status"], "completed", "{result}");
}

#[test]
fn thread_transfer_forks_a_stable_run_once_and_keeps_the_caller_in_scope() {
    let f = Fixture::new();
    let unrelated = f.seed(Permissions::Manual);
    let (_host, _window, caller) = batch_session(&f, &["--local", "--share-history"]);
    let tools = mcp_request(&caller, "tools/list", json!({}));
    assert!(
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == TOOL)
    );
    let call = |args| tool(&caller, TOOL, args);
    for invalid in [
        json!({"action":"fork"}),
        json!({"action":"status","threadId":unrelated}),
        json!({"action":"fork","threadId":unrelated}),
        json!({"action":"status","environmentId":"away"}),
        json!({"action":"fork","targetThreadId":unrelated}),
    ] {
        assert_eq!(call(invalid)["isError"], true);
    }
    fs::write(f.project.join("go"), "").unwrap();
    let start = tool_text(&tool(
        &caller,
        "t3_thread_launch",
        json!({"title":"Source","message":"First request"}),
    ));
    let source = start["threadId"].as_str().unwrap();
    wait(&caller, source);
    tool_text(&tool(
        &caller,
        "t3_thread_send",
        json!({"threadId":source,"message":"Later request"}),
    ));
    wait(&caller, source);
    for point in [
        json!({"type":"checkpoint","checkpointId":"unknown"}),
        json!({"type":"run","runId":format!("orbit:{unrelated}:run:0")}),
        json!({"type":"run","runId":format!("orbit:{source}:run:2")}),
    ] {
        assert_eq!(
            call(json!({"action":"fork","threadId":source,"sourcePoint":point}))["isError"],
            true
        );
    }
    let mut request = json!({"action":"fork","threadId":source,"title":"Alternative",
        "sourcePoint":{"type":"run","runId":start["runId"]},"clientRequestId":"fork-once"});
    let fork = thread::scope(|scope| {
        let create = || tool_text(&call(request.clone()));
        let concurrent = scope.spawn(create);
        let fork = create();
        assert_eq!(concurrent.join().unwrap(), fork);
        fork
    });
    let child = fork["targetThreadId"].as_str().unwrap();
    let read = tool_text(&tool(&caller, "t3_thread_read", json!({"threadId":child})));
    assert_eq!(read["thread"]["title"], "Alternative");
    assert_eq!(read["thread"]["permissions"], "supervised");
    assert_eq!(read["thread"]["runCount"], 1);
    assert_eq!(read["messages"][0]["text"], "First request");
    assert!(!read.to_string().contains("Later request"));
    let transfers = status(&caller, source);
    assert_eq!(transfers.as_array().unwrap().len(), 1);
    assert_eq!(transfers[0]["sourceThreadId"], source);
    assert_eq!(transfers[0]["targetThreadId"], child);
    assert_eq!(transfers[0]["sourcePoint"]["runId"], start["runId"]);
    assert_eq!(status(&caller, child), transfers);
    request["sourcePoint"] = json!({"type":"latest_stable"});
    assert_eq!(call(request)["isError"], true);
    assert_eq!(
        call(json!({"action":"merge_back","threadId":child,"targetThreadId":source}))["isError"],
        true
    );
    tool_text(&tool(
        &caller,
        "t3_thread_send",
        json!({"threadId":child,"message":"Fork reply"}),
    ));
    wait(&caller, child);
    fs::remove_file(f.project.join("go")).unwrap();
    tool_text(&tool(
        &caller,
        "t3_thread_send",
        json!({"threadId":source,"message":"Busy parent"}),
    ));
    assert_eq!(
        f.json(&["thread", "send", source, "User queue"])["delivery"],
        "queued"
    );
    assert_eq!(
        call(
            json!({"action":"merge_back","threadId":child,"targetThreadId":source,"clientRequestId":"queued"})
        )["isError"],
        true
    );
    assert_eq!(status(&caller, source), transfers);
    fs::write(f.project.join("go"), "").unwrap();
    let mut stale = caller.clone();
    stale["env"]["GLOBE_SESSION"] = json!(ID);
    assert_eq!(
        tool(&stale, TOOL, json!({"action":"status"}))["isError"],
        true
    );
}

#[test]
fn thread_transfer_merges_only_fork_excerpts_once_on_the_next_prompt_across_restart() {
    use globe_engine::thread::Action;
    let f = Fixture::new();
    let (host, window, caller) = batch_session(&f, &["--local", "--share-history"]);
    let rows = f.json(&["thread", "list"]);
    let owner = rows[0]["threadId"].as_str().unwrap();
    fs::write(f.project.join("go"), "").unwrap();
    let launch = tool_text(&tool(
        &caller,
        "t3_thread_launch",
        json!({"title":"Source","message":"Before fork"}),
    ));
    let parent = launch["threadId"].as_str().unwrap();
    wait(&caller, parent);
    let request = json!({"action":"fork","threadId":parent,"clientRequestId":"fork"});
    let fork = tool_text(&tool(&caller, TOOL, request.clone()));
    let child = fork["targetThreadId"].as_str().unwrap();
    let send = |server: &Value, id: &str, message: &str| {
        tool_text(&tool(
            server,
            "t3_thread_send",
            json!({"threadId":id,"message":message}),
        ));
        wait(server, id);
    };
    send(&caller, child, "Only in the fork");
    let merge = json!({"action":"merge_back","threadId":child,"targetThreadId":parent,"clientRequestId":"merge"});
    let end_turn = |dir: &str| {
        fs::write(f.home.join(dir).join("go"), "").unwrap();
        until(|| f.json(&["thread", "show", owner])["thread"]["status"] == "completed");
    };
    end_turn("caller");
    drop(window);
    drop(host);

    let (host, window, live) = structured::reopen(&f, owner, "review");
    assert_eq!(tool_text(&tool(&live, TOOL, request.clone())), fork);
    let own = tool_text(&tool(&live, TOOL, json!({"action":"fork"})));
    let own_history = tool_text(&tool(
        &live,
        "t3_thread_read",
        json!({"threadId":own["targetThreadId"]}),
    ));
    assert_eq!(own_history["thread"]["runCount"], 1);
    assert_eq!(
        own_history["messages"][0]["text"],
        "Private caller instructions"
    );
    assert_eq!(
        tool(
            &live,
            TOOL,
            json!({"action":"merge_back","threadId":child,
        "targetThreadId":own["targetThreadId"]})
        )["isError"],
        true
    );
    let handle = window.thread(parent).unwrap();
    handle.desk(Action::OpenTranscript).unwrap();
    until(|| handle.read(|thread| thread.record().opened()));
    handle
        .desk(Action::SetHistory {
            index: 0,
            enabled: false,
        })
        .unwrap();
    assert_eq!(
        tool(&live, TOOL, json!({"action":"fork","threadId":parent}))["isError"],
        true
    );
    assert_eq!(tool(&live, TOOL, request.clone())["isError"], true);
    assert_eq!(tool(&live, TOOL, merge.clone())["isError"], true);
    handle
        .desk(Action::SetHistory {
            index: 0,
            enabled: true,
        })
        .unwrap();
    handle.desk(Action::KeepDraft("My draft".into())).unwrap();
    handle.save_draft("My draft".into()).unwrap();
    let mut blocked = merge.clone();
    blocked["clientRequestId"] = json!("draft");
    assert_eq!(tool(&live, TOOL, blocked)["isError"], true);
    assert_eq!(handle.read(|t| t.record().draft.clone()), "My draft");
    handle.desk(Action::KeepDraft("".into())).unwrap();
    handle.save_draft("".into()).unwrap();
    let merged = tool_text(&tool(&live, TOOL, merge.clone()));
    assert_eq!(merged["targetThreadId"], parent);
    assert_eq!(tool_text(&tool(&live, TOOL, merge.clone())), merged);
    let state = |server: &Value| {
        let transfers = status(server, parent);
        let rows = transfers.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        rows.iter()
            .find(|row| row["sourceThreadId"] == child)
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(state(&live), "pending");
    let mut duplicate = merge.clone();
    duplicate["clientRequestId"] = json!("another");
    assert_eq!(tool(&live, TOOL, duplicate)["isError"], true);
    assert_eq!(state(&live), "pending");
    assert!(!f.home.join("review/received").exists());
    end_turn("review");
    window.shutdown();
    drop(handle);
    drop(window);
    drop(host);

    let (_host, window, live) = structured::reopen(&f, owner, "consume");
    assert_eq!(state(&live), "pending");
    fs::create_dir(f.home.join("consume/worker")).unwrap();
    fs::write(f.home.join("consume/worker/go"), "").unwrap();
    send(&live, parent, "Follow up");
    assert_eq!(state(&live), "consumed");
    let received = f.home.join("consume/received");
    let first = fs::read_to_string(&received).unwrap();
    assert_eq!(first.matches("Only in the fork").count(), 1, "{first}");
    assert!(first.contains("Follow up"));
    assert_eq!(tool_text(&tool(&live, TOOL, merge)), merged);
    assert_eq!(tool_text(&tool(&live, TOOL, request)), fork);
    send(&live, parent, "Once more");
    let wire = fs::read_to_string(received).unwrap();
    let second = wire.strip_prefix(&first).unwrap_or(&wire);
    assert!(
        second.contains("Once more") && !second.contains("Only in the fork"),
        "{wire}"
    );
    let read = tool_text(&tool(&live, "t3_thread_read", json!({"threadId":parent})));
    assert_eq!(read["thread"]["runCount"], 3);
    assert!(!read.to_string().contains("Only in the fork"));
    window.shutdown();
}

#[test]
fn thread_transfer_plan_sessions_can_only_read_status() {
    let f = Fixture::new();
    let (_host, _window, caller) = batch_session(&f, &["--local", "--plan", "--share-history"]);
    let status = tool_text(&tool(&caller, TOOL, json!({"action":"status"})));
    assert_eq!(status, json!({"transfers":[]}));
    for action in ["fork", "merge_back"] {
        let result = tool(&caller, TOOL, json!({"action":action}));
        assert_eq!(result["isError"], true);
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("plan mode")
        );
    }
}

fn repository_session(f: &Fixture) -> (Host, globe_engine::engine::Engine, Value, String, PathBuf) {
    use globe_core::{git::Workspace, runtime::repositories::Approval};
    use globe_engine::{archive, engine::Engine};

    let repo = f.home.join("independent repository");
    fs::create_dir(&repo).unwrap();
    f.git(&["-C", repo.to_str().unwrap(), "init", "-b", "main"]);
    f.git(&[
        "-C",
        repo.to_str().unwrap(),
        "commit",
        "--allow-empty",
        "-m",
        "Initial",
    ]);
    let grant = Approval::new(&f.project, &Workspace::repository(&repo).unwrap()).unwrap();
    let path = f.data.join("spaces.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let profile = &mut config["projects"][0]["profile"];
    profile["trackedRepositories"] = json!([repo]);
    profile["agentRepositories"] = json!([grant]);
    fs::write(&path, config.to_string()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    let (host, greeting, caller) = batch_session(f, &["--local", "--share-history"]);
    let window = Engine::linked(Some(archive::Worker::read_only(f.data.clone())));
    window.set_spaces(f.live_spaces());
    window.link(greeting).unwrap();
    window.load(&f.project, Default::default()).unwrap();
    window.sync();
    fs::write(f.project.join("go"), "").unwrap();
    let launch = tool_text(&tool(
        &caller,
        "t3_thread_launch",
        json!({"title":"Source","message":"Review the API contract"}),
    ));
    let source = launch["threadId"].as_str().unwrap().to_owned();
    wait(&caller, &source);
    (host, window, caller, source, repo)
}

#[test]
fn thread_transfer_repository_reviews_only_portable_text_and_keeps_the_destination_on_restart() {
    let f = Fixture::new();
    let (host, window, caller, source, repo) = repository_session(&f);
    let send = |id: &str, text: &str| {
        tool_text(&tool(
            &caller,
            "t3_thread_send",
            json!({"threadId":id,"message":text}),
        ));
        wait(&caller, id);
    };
    send(&source, "password = never-copy-this");
    let unsafe_point = tool(
        &caller,
        TOOL,
        json!({"action":"fork","threadId":source,
        "targetRepositoryPath":repo, "clientRequestId":"unsafe-selection"}),
    );
    assert_eq!(unsafe_point["isError"], true);
    send(&source, "Keep the API stable");
    let selected = tool_text(&tool(&caller, "t3_thread_read", json!({"threadId":source})));
    let run = selected["runId"].as_str().unwrap();
    send(&source, "Leave this later exchange behind");
    let request = json!({"action":"fork","threadId":source,"targetRepositoryPath":repo,
        "sourcePoint":{"type":"run","runId":run},
        "clientRequestId":"repo-copy","title":"API changes"});
    let receipt = tool_text(&reviewed(&window, &caller, request.clone(), |review| {
        let text = review["details"].as_str().unwrap();
        assert!(text.contains(repo.to_str().unwrap()) && text.contains("Review the API contract"));
        assert!(text.contains("Keep the API stable") && !text.contains("never-copy-this"));
        assert!(!text.contains("Leave this later exchange behind"));
        Ok(review)
    }));
    let child = receipt["targetThreadId"].as_str().unwrap();
    assert_eq!(receipt["targetRepositoryPath"], json!(repo));
    assert_eq!(tool_text(&tool(&caller, TOOL, request.clone())), receipt);
    let read = tool_text(&tool(&caller, "t3_thread_read", json!({"threadId":child})));
    assert_eq!(read["thread"]["workspaceRoot"], json!(f.project));
    assert_eq!(read["thread"]["repositoryPath"], json!(repo));
    assert_eq!(read["thread"]["permissions"], "supervised");
    assert_eq!(read["thread"]["runCount"], 2);
    assert!(!read.to_string().contains("never-copy-this"));
    let transfer = &status(&caller, child)[0];
    assert_eq!(transfer["status"], "resolved_portable");
    assert_eq!(transfer["targetRepositoryPath"], json!(repo));
    assert_eq!(transfer["sourcePoint"]["runId"], run);
    assert!(!repo.join("first").exists());
    let mut changed = request.clone();
    changed["targetRepositoryPath"] = json!(f.project);
    assert_eq!(tool(&caller, TOOL, changed)["isError"], true);
    let args = caller["args"].as_array().unwrap();
    let owner = args.windows(2).find(|pair| pair[0] == "--thread").unwrap()[1]
        .as_str()
        .unwrap();
    fs::write(f.home.join("caller/go"), "").unwrap();
    until(|| f.json(&["thread", "show", owner])["thread"]["status"] == "completed");
    window.shutdown();
    drop(window);
    drop(host);
    let (_host, window, live) = structured::reopen(&f, owner, "repository");
    assert_eq!(tool_text(&tool(&live, TOOL, request)), receipt);
    assert_eq!(status(&live, &source).as_array().unwrap().len(), 1);
    let handle = window.thread(child).unwrap();
    let space = &f.live_spaces()[0];
    assert_eq!(handle.read(|t| t.working_directory()), repo);
    assert!(!handle.read(|t| t.visible_in(space)));
    fs::create_dir(f.home.join("repository/worker")).unwrap();
    fs::write(f.home.join("repository/worker/go"), "").unwrap();
    tool_text(&tool(
        &live,
        "t3_thread_send",
        json!({"threadId":child,"message":"Continue in the API repository"}),
    ));
    wait(&live, child);
    let wire = fs::read_to_string(f.home.join("repository/received")).unwrap();
    assert!(wire.contains("Review the API contract") && wire.contains("Keep the API stable"));
    assert!(wire.contains("Continue in the API repository") && !wire.contains("never-copy-this"));
    assert!(!wire.contains("Leave this later exchange behind"));
    let merge = json!({"action":"merge_back","threadId":child,"targetThreadId":source,
        "clientRequestId":"return-excerpts"});
    let cancelled = reviewed(&window, &live, merge.clone(), |review| {
        let exact = review["details"].as_str().unwrap();
        assert!(exact.contains(repo.to_str().unwrap()));
        assert!(exact.contains("Continue in the API repository"));
        assert!(!exact.contains("Keep the API stable"));
        assert!(!exact.contains("never-copy-this"));
        Err("Declined".into())
    });
    assert_eq!(cancelled["isError"], true);
    let mut stale = merge.clone();
    stale["clientRequestId"] = json!("stale");
    let git = |name| f.git(&["-C", repo.to_str().unwrap(), "switch", name]);
    let drift = reviewed(&window, &live, stale, |review| {
        f.git(&["-C", repo.to_str().unwrap(), "switch", "-c", "different"]);
        Ok(review)
    });
    assert_eq!(drift["isError"], true);
    git("main");
    // A commit in the selected repository is fine if the user reviews it.
    f.git(&[
        "-C",
        repo.to_str().unwrap(),
        "commit",
        "--allow-empty",
        "-m",
        "Change the API",
    ]);
    let head = f.git(&["-C", repo.to_str().unwrap(), "rev-parse", "HEAD"]);
    let mut accepted = merge;
    accepted["clientRequestId"] = json!("return-to-parent");
    let receipt = tool_text(&reviewed(&window, &live, accepted.clone(), |review| {
        assert!(
            review["details"]
                .as_str()
                .unwrap()
                .contains(&head.trim()[..12])
        );
        Ok(review)
    }));
    assert_eq!(receipt["targetThreadId"], source);
    assert_eq!(tool_text(&tool(&live, TOOL, accepted)), receipt);
    let previous = fs::read_to_string(f.home.join("repository/received")).unwrap();
    tool_text(&tool(
        &live,
        "t3_thread_send",
        json!({"threadId":source,"message":"Read the update"}),
    ));
    wait(&live, &source);
    let last = fs::read_to_string(f.home.join("repository/received")).unwrap();
    let last = last.strip_prefix(&previous).unwrap_or(&last);
    assert_eq!(
        last.matches("Continue in the API repository").count(),
        1,
        "{last}"
    );
    assert!(last.contains("Read the update"));
    window.shutdown();
}

#[test]
fn thread_transfer_repository_refuses_unapproved_replaced_and_stale_destinations() {
    use globe_core::{git::Workspace, runtime::repositories::Approval};
    let f = Fixture::new();
    let (_host, window, caller, source, repo) = repository_session(&f);
    let history = History::new(f.data.clone());
    let before = history.list(&f.project).unwrap().records.len();
    let path = f.data.join("spaces.json");
    let saved = fs::read(&path).unwrap();
    let mut config: Value = serde_json::from_slice(&saved).unwrap();
    let request = |id: &str| {
        json!({"action":"fork","threadId":source,"targetRepositoryPath":repo,
        "clientRequestId":id})
    };
    let refused = |input| {
        let response = tool(&caller, TOOL, input);
        assert_eq!(response["isError"], true, "{response}");
    };
    for target in [json!(f.project), json!(f.data), json!(f.home)] {
        refused(json!({"action":"fork","threadId":source,"targetRepositoryPath":target}));
    }
    refused(json!({"action":"status","targetRepositoryPath":repo}));
    config["projects"][0]["profile"]["agentRepositories"] = json!([]);
    fs::write(&path, config.to_string()).unwrap();
    refused(request("tracked-only"));
    fs::write(&path, &saved).unwrap();
    let cancelled = reviewed(&window, &caller, request("cancel"), |_| {
        Err("Declined".into())
    });
    assert_eq!(cancelled["isError"], true);
    let stale = reviewed(&window, &caller, request("revoke"), |review| {
        fs::write(&path, config.to_string()).unwrap();
        Ok(review)
    });
    assert_eq!(stale["isError"], true);
    fs::write(&path, &saved).unwrap();
    let original = f.home.join("original");
    let changed = reviewed(&window, &caller, request("replace"), |review| {
        fs::rename(&repo, &original).unwrap();
        fs::create_dir(&repo).unwrap();
        fs::rename(original.join(".git"), repo.join(".git")).unwrap();
        let replacement =
            Approval::new(&f.project, &Workspace::repository(&repo).unwrap()).unwrap();
        config["projects"][0]["profile"]["agentRepositories"] = json!([replacement]);
        fs::write(&path, config.to_string()).unwrap();
        Ok(review)
    });
    assert_eq!(changed["isError"], true);
    assert_eq!(status(&caller, &source), json!([]));
    assert_eq!(history.list(&f.project).unwrap().records.len(), before);
    fs::rename(repo.join(".git"), original.join(".git")).unwrap();
    fs::rename(&repo, f.home.join("replacement")).unwrap();
    fs::rename(&original, &repo).unwrap();
    fs::write(&path, &saved).unwrap();
    let receipt = tool_text(&reviewed(&window, &caller, request("copy"), Ok));
    let child = &receipt["targetThreadId"];
    refused(json!({"action":"fork","threadId":child}));
    refused(json!({"action":"merge_back","threadId":child,"targetThreadId":source}));
    let send = |text| {
        tool(
            &caller,
            "t3_thread_send",
            json!({"threadId":child,"message":text}),
        )
    };
    f.git(&["-C", repo.to_str().unwrap(), "switch", "-c", "new-branch"]);
    assert_eq!(send("Wrong branch")["isError"], true);
    f.git(&["-C", repo.to_str().unwrap(), "switch", "main"]);
    fs::rename(&repo, &original).unwrap();
    std::os::unix::fs::symlink(&original, &repo).unwrap();
    assert_eq!(send("Wrong folder")["isError"], true);
    fs::remove_file(&repo).unwrap();
    fs::rename(&original, &repo).unwrap();
    assert!(!repo.join("first").exists());
    tool_text(&send("Use the reviewed folder"));
    wait(&caller, child.as_str().unwrap());
    assert!(repo.join("first/config").is_file());
    config["projects"][0]["profile"]["agentRepositories"] = json!([]);
    fs::write(&path, config.to_string()).unwrap();
    assert_eq!(send("Revoked during a session")["isError"], true);
    assert_eq!(status(&caller, &source).as_array().unwrap().len(), 1);
    window.shutdown();
}
