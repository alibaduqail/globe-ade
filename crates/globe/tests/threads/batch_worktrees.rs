use super::{Fixture, Value, batch_session, common, fs, json, thread, tool, tool_text, until};
use globe_engine::{archive, engine::Engine, history::WorkspaceChoice, thread::Action};
use std::path::Path;

#[test]
fn create_threads_checks_every_new_base_before_creating_any_thread() {
    let f = Fixture::new();
    let (_host, _window, server) = batch_session(&f, &["--local", "--share-history"]);
    let reject = |strategy| {
        let request = json!({"clientRequestId":"preflight","threads":[
            {"prompt":"Do not start yet"},
            {"title":"Review later","workspaceStrategy":strategy}
        ]});
        assert_eq!(tool(&server, "create_threads", request)["isError"], true);
    };
    let head = json!({"type":"worktree","baseRef":"HEAD"});
    reject(head.clone());
    f.git(&["init", "-b", "main"]);
    reject(head);
    f.git(&["commit", "--allow-empty", "-m", "First"]);
    f.git(&["tag", "tag-only"]);
    for strategy in [
        json!({"type":"worktree"}),
        json!({"type":"worktree","baseRef":"tag-only"}),
        json!({"type":"worktree","baseRef":"HEAD~1"}),
        json!({"type":"worktree","baseRef":"--help"}),
        json!({"type":"worktree","baseRef":"main","startFromOrigin":true}),
        json!({"type":"worktree","baseRef":"main","worktreePath":f.project}),
        json!({"type":"existing_worktree","worktreePath":f.project}),
    ] {
        reject(strategy);
    }
    assert_eq!(
        f.json(&["thread", "list", "--all"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!f.project.join("first").exists());
}

#[test]
fn create_threads_isolates_each_worktree_and_recovers_after_a_base_rename() {
    let f = Fixture::new();
    f.git(&["init", "-b", "main"]);
    let version = f.project.join("version");
    fs::write(&version, "release").unwrap();
    f.git(&["add", "version"]);
    f.git(&["commit", "-m", "Release"]);
    f.git(&["branch", "release/one"]);
    fs::write(&version, "main").unwrap();
    f.git(&["commit", "-am", "Next"]);
    fs::write(&version, "local edit").unwrap();
    let (_host, _window, server) = batch_session(&f, &["--local", "--share-history"]);
    let request = json!({"clientRequestId":"checkouts","threads":[
        {"prompt":"Review release","workspaceStrategy":{"type":"worktree","baseRef":"release/one"}},
        {"prompt":"Review main","workspaceStrategy":{"type":"worktree","baseRef":"HEAD","startFromOrigin":false}},
        {"prompt":"Review local changes"}
    ]});
    let create = || tool_text(&tool(&server, "create_threads", request.clone()));
    let (created, retry) = thread::scope(|scope| {
        let first = scope.spawn(create);
        let retry = create();
        (first.join().unwrap(), retry)
    });
    let rows = created["threads"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    fs::write(f.project.join("go"), "").unwrap();
    for (index, row) in rows.iter().enumerate() {
        let id = row["threadId"].as_str().unwrap();
        assert_eq!(retry["threads"][index]["threadId"], id);
        assert_eq!(retry["threads"][index]["runId"], row["runId"]);
        let result = tool_text(&tool(
            &server,
            "t3_thread_wait",
            json!({"threadId":id, "runId":row["runId"], "timeoutMs":10000}),
        ));
        assert_eq!(result["status"], "completed");
        let read = tool_text(&tool(&server, "t3_thread_read", json!({"threadId":id})));
        assert_eq!(read["thread"]["permissions"], "supervised");
        assert_eq!(read["thread"]["runCount"], 1);
        let path = &read["thread"]["worktreePath"];
        if index == 2 {
            assert!(path.is_null());
            assert!(f.project.join("first/config").is_file());
        } else {
            let tree = Path::new(path.as_str().unwrap());
            assert!(!tree.starts_with(&f.project));
            assert!(tree.join("first/config").is_file());
            assert_eq!(
                fs::read_to_string(tree.join("version")).unwrap(),
                ["release", "main"][index]
            );
        }
    }
    f.git(&["branch", "-m", "release/one", "release/renamed"]);
    let recovered = create();
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(recovered["threads"][index]["threadId"], row["threadId"]);
        assert_eq!(recovered["threads"][index]["runId"], row["runId"]);
    }
    let mut conflict = request;
    conflict["threads"][0]["workspaceStrategy"]["baseRef"] = json!("HEAD");
    assert_eq!(tool(&server, "create_threads", conflict)["isError"], true);
    assert_eq!(
        f.git(&["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        3
    );
    assert_eq!(f.git(&["branch", "--show-current"]), "main\n");
    assert_eq!(fs::read_to_string(version).unwrap(), "local edit");
}

#[test]
fn create_threads_keeps_idle_bases_on_restart_and_refuses_a_redirected_first_send() {
    let f = Fixture::new();
    f.git(&["init", "-b", "main"]);
    f.git(&["commit", "--allow-empty", "-m", "Release"]);
    f.git(&["branch", "release"]);
    f.git(&["commit", "--allow-empty", "-m", "Next"]);
    let (host, window, server) = batch_session(&f, &["--local", "--share-history"]);
    let parent = f.json(&["thread", "list"]);
    let caller = parent[0]["threadId"].as_str().unwrap();
    let request = json!({"clientRequestId":"idle trees","threads":[
        {"title":"New thread","workspaceStrategy":{"type":"worktree","baseRef":"release"}},
        {"title":"Changed locally","workspaceStrategy":{"type":"worktree","baseRef":"HEAD"}}
    ]});
    let created = tool_text(&tool(&server, "create_threads", request.clone()));
    let idle = &created["threads"][0];
    assert_eq!(idle["status"], "idle");
    assert!(idle["runId"].is_null());
    let listed = tool_text(&tool(
        &server,
        "t3_thread_list",
        json!({"clientRequestId":"idle trees"}),
    ));
    assert_eq!(listed["threads"].as_array().unwrap().len(), 2);
    assert_eq!(
        f.git(&["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        1
    );
    fs::write(f.home.join("caller/go"), "").unwrap();
    until(|| f.json(&["thread", "show", caller])["thread"]["status"] == "completed");
    drop(window);
    drop(host);

    fs::rename(f.home.join("caller"), f.home.join("previous")).unwrap();
    let _host = f.host(&fs::read_to_string(f.data.join("provider")).unwrap());
    let window = Engine::linked(Some(archive::Worker::read_only(f.data.clone())));
    window.set_spaces(f.live_spaces());
    window.link(f.window()).unwrap();
    window.load(&f.project, Default::default()).unwrap();
    window.sync();
    f.json(&["thread", "send", caller, "Continue"]);
    until(|| {
        f.json(&["thread", "show", caller])["messages"]
            .as_array()
            .unwrap()
            .last()
            .is_some_and(|last| last.to_string().contains(common::HALF))
    });
    let config: Value =
        serde_json::from_slice(&fs::read(f.home.join("caller/config")).unwrap()).unwrap();
    let live = &config["mcpServers"]["globe"];
    assert_eq!(tool_text(&tool(live, "create_threads", request)), created);
    let changed = created["threads"][1]["threadId"].as_str().unwrap();
    let draft = window.thread(changed).unwrap();
    draft
        .desk(Action::SetWorkspace(WorkspaceChoice::Project))
        .unwrap();
    draft.save_draft("".into()).unwrap();
    assert_eq!(
        tool(
            live,
            "t3_thread_send",
            json!({"threadId":changed,"message":"Do not run at root"})
        )["isError"],
        true
    );

    let id = idle["threadId"].as_str().unwrap();
    let send = json!({"threadId":id,"message":"Start now","clientRequestId":"begin"});
    fs::write(f.project.join("go"), "").unwrap();
    for _ in 0..2 {
        let sent = tool_text(&tool(live, "t3_thread_send", send.clone()));
        assert_eq!(sent["runId"], format!("orbit:{id}:run:0"));
    }
    let result = tool_text(&tool(
        live,
        "t3_thread_wait",
        json!({"threadId":id,"timeoutMs":10000}),
    ));
    assert_eq!(result["status"], "completed");
    let read = tool_text(&tool(live, "t3_thread_read", json!({"threadId":id})));
    assert_eq!(read["thread"]["runCount"], 1);
    let tree = read["thread"]["worktreePath"].as_str().unwrap();
    assert_eq!(
        f.git(&["-C", tree, "rev-parse", "HEAD"]),
        f.git(&["rev-parse", "release"])
    );
    assert!(Path::new(tree).join("first/config").is_file());
    assert!(!f.project.join("first").exists());
    window.shutdown();
}
