use super::*;

fn launch_request() -> Value {
    json!({
        "clientRequestId":"review", "title":"Review", "message":"Review the work",
        "outputSchema":{
            "type":"object", "properties":{"verdict":{"enum":["accept","revise"]}},
            "required":["verdict"], "additionalProperties":false
        }
    })
}

fn active(f: &Fixture, id: &str) {
    until(|| {
        f.json(&["thread", "show", id])["messages"]
            .as_array()
            .unwrap()
            .last()
            .is_some_and(|last| last.to_string().contains(common::HALF))
    });
}

fn provider_config(path: PathBuf) -> Value {
    let config: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    config["mcpServers"]["globe"].clone()
}

#[test]
fn only_the_asked_agent_can_submit_and_retries_cannot_replace_the_result() {
    let f = Fixture::new();
    let (_host, _window, caller) = batch_session(&f, &["--local", "--share-history"]);
    for schema in [Value::Null, json!({"type":"unknown"})] {
        let mut invalid = launch_request();
        invalid["outputSchema"] = schema;
        assert_eq!(tool(&caller, "t3_thread_launch", invalid)["isError"], true);
    }
    let mut request = launch_request();
    request["interactionMode"] = json!("plan");
    let start = || tool_text(&tool(&caller, "t3_thread_launch", request.clone()));
    let launch = start();
    assert_eq!(start(), launch);
    let id = launch["threadId"].as_str().unwrap();
    let run = &launch["runId"];
    active(&f, id);
    let agent = provider_config(f.project.join("first/config"));
    let mut conflict = request;
    conflict["outputSchema"] = json!({"type":"string"});
    assert_eq!(tool(&caller, "t3_thread_launch", conflict)["isError"], true);

    let args = json!({"json":r#"{"verdict":"accept"}"#});
    let mut wrong_session = agent.clone();
    wrong_session["env"] = caller["env"].clone();
    assert_eq!(
        tool(&wrong_session, "t3_submit_output", args.clone())["isError"],
        true
    );
    assert_eq!(
        tool(&caller, "t3_submit_output", args.clone())["isError"],
        true
    );
    for invalid in ["invalid JSON", "{}", r#"{"verdict":"maybe"}"#] {
        assert_eq!(
            tool(&agent, "t3_submit_output", json!({"json":invalid}))["isError"],
            true
        );
    }
    let submit = || tool_text(&tool(&agent, "t3_submit_output", args.clone()));
    thread::scope(|scope| {
        let retry = scope.spawn(submit);
        assert_eq!(submit(), json!({"runId":run}));
        assert_eq!(retry.join().unwrap(), json!({"runId":run}));
    });
    assert_eq!(
        tool(
            &agent,
            "t3_submit_output",
            json!({"json":r#"{"verdict":"revise"}"#})
        )["isError"],
        true
    );
    let running = tool_text(&tool(
        &caller,
        "t3_thread_wait",
        json!({"threadId":id,"runId":run,"untilOutput":true,"timeoutMs":1}),
    ));
    assert_eq!(running["status"], "running");
    assert_eq!(running["timedOut"], true);
    fs::write(f.project.join("go"), "").unwrap();
    let wait = tool_text(&tool(
        &caller,
        "t3_thread_wait",
        json!({
            "threadId":id, "untilOutput":true, "timeoutMs":10000
        }),
    ));
    assert_eq!(wait["runId"], *run);
    assert_eq!(wait["status"], "completed");
    assert_eq!(wait["timedOut"], false);
    assert_eq!(wait["output"], json!({"verdict":"accept"}));
    let plain = tool_text(&tool(&caller, "t3_thread_wait", json!({"threadId":id})));
    assert_eq!(plain["output"], wait["output"]);
    assert_eq!(plain["messages"][0]["text"], "Review the work");
    assert_eq!(tool(&agent, "t3_submit_output", args)["isError"], true);
}

#[test]
fn pre_schema_launch_receipts_keep_their_original_bytes() {
    use globe_engine::engine::cli::Tool;
    let original = r#"{"name":"t3_thread_launch","arguments":{"title":"Check","message":"Review","projectId":null,"clientRequestId":"once","runtimeMode":null,"interactionMode":"default","workspaceStrategy":null,"modelSelection":null}}"#;
    let launch: Tool = serde_json::from_str(original).unwrap();
    assert_eq!(serde_json::to_string(&launch).unwrap(), original);
}

pub(super) fn reopen(
    f: &Fixture,
    parent: &str,
    round: &str,
) -> (Host, globe_engine::engine::Engine, Value) {
    let dir = f.home.join(round);
    let host = f.host(&format!(
        r#"#!/bin/sh
set -eu
while [ "$1" != --mcp-config ]; do shift; done
if mkdir '{dir}' 2>/dev/null; then
    cat "$2" > '{dir}/config'
    {caller}
else
    cat "$2" > '{dir}/agent'
    # Record each complete request before the worker can reply to it.
    while IFS= read -r line; do
        printf '%s\n' "$line" >&3
        printf '%s\n' "$line"
    done 3> '{dir}/received' | (
        {worker}
    )
fi"#,
        dir = dir.display(),
        caller = common::talker(&dir),
        worker = common::talker(&dir.join("worker")),
    ));
    let archive = globe_engine::archive::Worker::read_only(f.data.clone());
    let window = globe_engine::engine::Engine::linked(Some(archive));
    window.set_spaces(f.live_spaces());
    window.link(f.window()).unwrap();
    window.load(&f.project, Default::default()).unwrap();
    window.sync();
    f.json(&["thread", "send", parent, "Continue"]);
    active(f, parent);
    (host, window, provider_config(dir.join("config")))
}

#[test]
fn a_later_turn_supplies_the_original_runs_output_across_restarts() {
    let f = Fixture::new();
    let (host, window, caller) = batch_session(&f, &["--local", "--share-history"]);
    let rows = f.json(&["thread", "list"]);
    let parent = rows[0]["threadId"].as_str().unwrap();
    let mut request = launch_request();
    request["outputSchema"] = json!({"type":"null", "description":"report-later"});
    let launch = tool_text(&tool(&caller, "t3_thread_launch", request.clone()));
    let id = launch["threadId"].as_str().unwrap();
    let run = &launch["runId"];
    assert_eq!(*run, format!("orbit:{id}:run:0"));
    let wait = |caller: &Value, ms: u64, settle: bool| {
        tool_text(&tool(
            caller,
            "t3_thread_wait",
            json!({
                "threadId":id, "runId":run, "timeoutMs":ms,
                "untilOutput":true, "untilDelegatedWorkSettled":settle
            }),
        ))
    };
    fs::write(f.project.join("go"), "").unwrap();
    let ordinary = tool_text(&tool(
        &caller,
        "t3_thread_wait",
        json!({"threadId":id,"runId":run,"timeoutMs":10000}),
    ));
    assert_eq!(ordinary["status"], "completed");
    assert_eq!(ordinary["timedOut"], false);
    assert!(ordinary.get("output").is_none());
    let pending = wait(&caller, 1, true);
    assert_eq!(pending["timedOut"], true);
    assert_eq!(pending["waitTimedOut"], true);
    assert!(pending.get("resultRun").is_none());
    fs::write(f.home.join("caller/go"), "").unwrap();
    until(|| f.json(&["thread", "show", parent])["thread"]["status"] == "completed");
    drop(window);
    drop(host);

    let (host, window, live) = reopen(&f, parent, "resumed");
    assert_eq!(
        tool_text(&tool(&live, "t3_thread_launch", request.clone())),
        launch
    );
    assert_eq!(wait(&live, 1, false)["timedOut"], true);
    fs::create_dir(f.home.join("resumed/worker")).unwrap();
    let result = thread::scope(|scope| {
        let waiting = scope.spawn(|| wait(&live, 30_000, false));
        let follow = tool_text(&tool(
            &live,
            "t3_thread_send",
            json!({
                "threadId":id,"message":"Return the result","clientRequestId":"wake"
            }),
        ));
        assert_eq!(follow["runId"], format!("orbit:{id}:run:1"));
        active(&f, id);
        let wire = fs::read_to_string(f.home.join("resumed/received")).unwrap();
        assert!(wire.contains("t3_submit_output") && wire.contains("report-later"));
        let agent = provider_config(f.home.join("resumed/agent"));
        let accepted = tool_text(&tool(&agent, "t3_submit_output", json!({"json":"null"})));
        assert_eq!(accepted["runId"], *run);
        waiting.join().unwrap()
    });
    assert_eq!(result.get("output"), Some(&Value::Null));
    assert_eq!(result["timedOut"], false);
    assert_eq!(result["runId"], *run);
    assert_eq!(wait(&live, 1, true)["timedOut"], true);
    fs::write(f.home.join("resumed/worker/go"), "").unwrap();
    let settled = wait(&live, 10000, true);
    assert_eq!(settled["timedOut"], false, "{settled}");
    assert_eq!(settled["resultRun"]["runId"], format!("orbit:{id}:run:1"));
    assert_eq!(settled["resultRun"]["status"], "completed");
    assert_eq!(settled["runId"], *run);
    assert_eq!(settled.get("output"), Some(&Value::Null));
    let latest = tool_text(&tool(
        &live,
        "t3_thread_wait",
        json!({"threadId":id, "untilOutput":true}),
    ));
    assert_eq!(latest["timedOut"], false);
    assert!(latest.get("output").is_none());
    fs::write(f.home.join("resumed/go"), "").unwrap();
    until(|| f.json(&["thread", "show", parent])["thread"]["status"] == "completed");
    window.shutdown();
    drop(window);
    drop(host);

    let (_host, window, live) = reopen(&f, parent, "restored");
    assert_eq!(tool_text(&tool(&live, "t3_thread_launch", request)), launch);
    let restored = wait(&live, 1, false);
    assert_eq!(restored["runId"], *run);
    assert_eq!(restored.get("output"), Some(&Value::Null));
    assert_eq!(restored["timedOut"], false);
    window.shutdown();
}

#[test]
fn a_cancelled_run_owes_nothing_and_another_project_cannot_wait_for_it() {
    let f = Fixture::new();
    let other = f.home.join("second-project");
    fs::create_dir(&other).unwrap();
    let _host = f.host(&format!(
        r#"#!/bin/sh
set -eu
while [ "$1" != --mcp-config ]; do shift; done
if mkdir caller 2>/dev/null; then
    cat "$2" > caller/config
    {caller}
else
    cat "$2" > agent-config
    while IFS= read -r line; do
        case "$line" in
            *'"subtype":"interrupt"'*)
                echo '{{"type":"result","terminal_reason":"aborted_streaming"}}' ;;
            *'"type":"user"'*)
                echo '{{"type":"system","subtype":"init","session_id":"test","model":"mock","cwd":"/"}}'
                printf '%s\n' "$line" >> received ;;
        esac
    done
fi"#,
        caller = common::talker(std::path::Path::new("caller")),
    ));
    let mut spaces = f.live_spaces();
    spaces.push(Space {
        root: other.clone(),
        ..spaces[0].clone()
    });
    let window = globe_engine::engine::Engine::linked(Some(
        globe_engine::archive::Worker::read_only(f.data.clone()),
    ));
    window.set_spaces(spaces.clone());
    window
        .link(greet(globe_host::connect(&f.data).unwrap(), &build(), spaces).unwrap())
        .unwrap();
    for project in [&f.project, &other] {
        window.load(project, Default::default()).unwrap();
    }
    window.sync();
    let start = |project: &std::path::Path| {
        let row = f.json(&[
            "thread",
            "start",
            project.to_str().unwrap(),
            "Caller",
            "--provider",
            "claude",
            "--local",
            "--share-history",
        ]);
        active(&f, row["threadId"].as_str().unwrap());
        provider_config(project.join("caller/config"))
    };
    let owner = start(&f.project);
    let outsider = start(&other);
    let launch = tool_text(&tool(&owner, "t3_thread_launch", launch_request()));
    let id = &launch["threadId"];
    let run = &launch["runId"];
    until(|| {
        fs::read_to_string(f.project.join("received"))
            .is_ok_and(|wire| wire.contains("Review the work"))
    });
    let wire = fs::read_to_string(f.project.join("received")).unwrap();
    assert!(wire.contains("t3_submit_output") && wire.contains("verdict"));
    let agent = provider_config(f.project.join("agent-config"));
    let wait = json!({"threadId":id, "runId":run, "untilOutput":true, "timeoutMs":10000});
    assert_eq!(
        tool(&outsider, "t3_thread_wait", wait.clone())["isError"],
        true
    );
    assert_eq!(
        tool(
            &outsider,
            "t3_submit_output",
            json!({"json":r#"{"verdict":"accept"}"#})
        )["isError"],
        true
    );
    let queued = tool_text(&tool(
        &owner,
        "t3_thread_send",
        json!({
            "threadId":id,"mode":"queue","message":"Do not run","clientRequestId":"queued"
        }),
    ));
    tool_text(&tool(
        &owner,
        "t3_queue",
        json!({
            "threadId":id,"action":"cancel","queuedRunId":queued["runId"]
        }),
    ));
    let cancelled = tool_text(&tool(
        &owner,
        "t3_thread_wait",
        json!({
            "threadId":id,"runId":queued["runId"],"untilOutput":true,
            "untilDelegatedWorkSettled":true,"timeoutMs":10
        }),
    ));
    assert_eq!(cancelled["timedOut"], false);
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["resultRun"]["runId"], queued["runId"]);
    assert!(cancelled.get("output").is_none());
    tool_text(&tool(
        &owner,
        "t3_thread_interrupt",
        json!({"threadId":id,"runId":run}),
    ));
    let stopped = tool_text(&tool(&owner, "t3_thread_wait", wait));
    assert_eq!(stopped["timedOut"], false);
    assert_eq!(stopped["status"], "interrupted");
    assert!(stopped.get("output").is_none());
    assert_eq!(
        tool(
            &agent,
            "t3_submit_output",
            json!({"json":r#"{"verdict":"accept"}"#})
        )["isError"],
        true
    );
    window.shutdown();
}
