use super::{call, catalog};
use crate::{Access, Shared};
use async_io::block_on;
use globe_engine::{
    engine::{Engine, Space},
    history::{Record, Visibility},
};
use serde_json::{Value, json};

async fn invoke(shared: &Shared, tool: &str, args: Value) -> Value {
    call(shared, tool, args)
        .await
        .unwrap_or_else(|why| panic!("{tool} failed with {why}"))
}

#[test]
fn grants_bound_discovery_and_direct_calls_to_one_visible_project() {
    let profile = tempfile::tempdir().expect("isolated project");
    let space = Space {
        root: profile.path().canonicalize().expect("project path"),
        name: "Sandbox".into(),
        symbol: "S".into(),
        colors: (0, 0),
        model: Default::default(),
        instructions: None,
    };
    let engine = Engine::new(None);
    engine.set_thread_groups_enabled(true);
    engine.set_spaces(vec![space.clone()]);
    let mut record = Record::new(space.root.clone());
    record
        .session
        .import_exchange("First".into(), "A😀B".into());
    record
        .session
        .import_exchange("Next".into(), "Finished".into());
    record.draft = "Private draft".into();
    record.title = "Read /api/hooks/sandbox/secret".into();
    let handle = engine.adopt(record, space.model.clone());
    let mut hidden = Record::new(space.root.clone());
    hidden
        .session
        .import_exchange("Hidden".into(), "Hidden".into());
    hidden.visibility = Visibility::Archived;
    let archived = engine.adopt(hidden, space.model.clone());
    let mut outside = Record::new(space.root.join("elsewhere"));
    outside
        .session
        .import_exchange("Outside".into(), "Outside".into());
    let foreign = engine.adopt(outside, space.model.clone());
    let reader = Shared::new(engine.clone(), space.id(), Access::default(), 0);
    let operator = Shared::new(
        engine.clone(),
        space.id(),
        Access {
            operate: true,
            ..Access::default()
        },
        0,
    );
    let names = |session: &Shared| {
        catalog(session)
            .iter()
            .map(|item| item["name"].as_str().expect("name").to_owned())
            .collect::<Vec<_>>()
    };
    let reader_tools = names(&reader);
    let read = |name: &str, args| block_on(invoke(&reader, name, args));
    let reject = |session: &Shared, name: &str, args| {
        assert!(
            block_on(call(session, name, args)).is_err(),
            "{name} accepted an invalid request"
        )
    };
    let write = names(&operator);

    for name in [
        "t3_thread_launch",
        "t3_thread_send",
        "t3_thread_interrupt",
        "t3_thread_force_stop",
        "t3_thread_update",
        "t3_thread_organize",
        "t3_thread_group",
        "t3_pending_request",
        "t3_queue",
    ] {
        assert!(!reader_tools.iter().any(|n| n == name));
        assert!(write.iter().any(|n| n == name));
        assert_eq!(block_on(call(&reader, name, json!({}))), Err(super::DENIED));
    }
    for name in [
        "delegate_task",
        "create_threads",
        "request_secret",
        "t3_project_create",
        "schedule_task",
        "preview_open",
        "terminal.write",
    ] {
        assert!(!write.iter().any(|n| n == name));
        reject(&operator, name, json!({}));
    }
    reject(&reader, "t3_thread_list", json!({}));
    let force = |args| block_on(call(&operator, "t3_thread_force_stop", args));
    assert_eq!(force(json!({"threadId":handle.id()})), Err(super::INVALID));
    assert_eq!(
        force(json!({"threadId":handle.id(),"runId":crate::ids::run(handle.id(), 1),"pid":1})),
        Err(super::INVALID)
    );
    reject(
        &reader,
        "t3_project_list",
        json!({"environmentId":"elsewhere"}),
    );
    reject(&reader, "t3_project_read", json!({"projectId":"other"}));
    reject(
        &reader,
        "t3_thread_configure",
        json!({"threadId":handle.id(),"modelSelection":{}}),
    );
    let project = read("t3_project_list", json!({}));
    assert_eq!(project["projects"][0]["id"], space.id());
    let models = read("orchestrator_capabilities", json!({"search":"default"}));
    assert_eq!(models["providers"].as_array().expect("providers").len(), 2);
    for provider in models["providers"].as_array().expect("providers") {
        assert_eq!(provider["models"][0]["id"], "default");
        assert_eq!(provider["runtimeModes"], json!([]));
        assert_eq!(provider["canRunChildTask"], false);
    }
    let page = read("t3_thread_list", json!({"allProjects":true}));
    assert_eq!(page["total"], 1);
    assert_eq!(page["threads"][0]["threadId"], handle.id());
    assert!(!page.to_string().contains("/sandbox/secret"));
    let found = read("t3_thread_search", json!({"query":"read","limit":1}));
    assert_eq!(found["matches"][0]["threadId"], handle.id());
    assert!(!found.to_string().contains("/sandbox/secret"));
    let absent = read(
        "t3_thread_list",
        json!({"projectId":space.id(),"titleContains":"other","statuses":[]}),
    );
    assert_eq!(absent["total"], 0);
    for hidden in [archived, foreign] {
        assert_eq!(
            force(json!({"threadId":hidden.id(),"runId":crate::ids::run(hidden.id(), 0)})),
            Err(super::MISSING)
        );
        assert_eq!(
            block_on(call(
                &operator,
                "t3_thread_group",
                json!({"threadId":hidden.id(),"action":"ungroup"})
            )),
            Err(super::MISSING)
        );
        for name in ["t3_thread_read", "t3_thread_wait", "t3_thread_configure"] {
            reject(&reader, name, json!({"threadId":hidden.id()}));
        }
    }
    // A project read grant is independent of sharing history with the local agent.
    assert!(!handle.read(|thread| thread.shares_history()));
    let newest = read("t3_thread_read", json!({"threadId":handle.id(),"limit":2}));
    assert!(!newest.to_string().contains("Private draft"));
    assert_eq!(newest["items"][0]["text"], "Next");
    assert_eq!(newest["earlierPosition"], 2);
    let first = read(
        "t3_thread_read",
        json!({"threadId":handle.id(),"afterPosition":-1,"limit":2}),
    );
    assert_eq!(first["items"][0]["text"], "First");
    assert_eq!(first["hasMore"], true);
    let rest = read(
        "t3_thread_read",
        json!({"threadId":handle.id(),"afterPosition":first["nextPosition"],"limit":2}),
    );
    assert_eq!(rest["items"], newest["items"]);
    assert_eq!(rest["hasMore"], false);
    let older = read(
        "t3_thread_read",
        json!({"threadId":handle.id(),"beforePosition":2,"maxCharsPerItem":2}),
    );
    assert_eq!(older["items"][1]["text"], "A");
    let partial = &older["items"][1];
    let continuation = read(
        "t3_thread_read",
        json!({"threadId":handle.id(),
        "itemId":partial["itemId"],"textOffset":partial["nextTextOffset"],"maxCharsPerItem":1}),
    );
    assert_eq!(continuation["items"][0]["text"], "😀");
    assert_eq!(continuation["items"][0]["nextTextOffset"], 3);
    let wait = read(
        "t3_thread_wait",
        json!({"threadId":handle.id(),"timeoutMs":0}),
    );
    assert_eq!(wait["timedOut"], false);
    assert_eq!(wait["status"], "completed");
    let schema = catalog(&reader)
        .into_iter()
        .find(|entry| entry["name"] == "t3_thread_wait")
        .expect("wait tool");
    let timeout = &schema["inputSchema"]["properties"]["timeoutMs"];
    assert_eq!(timeout["default"], 30_000);
    assert_eq!(timeout["maximum"], 45_000);
    assert_eq!(
        read(
            "t3_thread_wait",
            json!({"threadId":handle.id(),"timeoutMs":45_000})
        ),
        wait
    );
    for timeout in [json!(-1), json!(45_001), json!("30000")] {
        reject(
            &reader,
            "t3_thread_wait",
            json!({"threadId":handle.id(),"timeoutMs":timeout}),
        );
    }
    let settled = read(
        "t3_thread_wait",
        json!({"threadId":handle.id(), "timeoutMs":0, "untilDelegatedWorkSettled":true}),
    );
    assert_eq!(settled["timedOut"], false);
    assert_eq!(settled["resultRun"]["runId"], wait["runId"]);
    assert_eq!(settled["resultRun"]["status"], "completed");
    let target = json!({"threadId":handle.id(),"runId":wait["runId"]});
    assert_eq!(
        block_on(call(&reader, "t3_thread_force_stop", target.clone())),
        Err(super::DENIED)
    );
    assert_eq!(
        force(target).expect("already released"),
        json!({"outcome":"released","sharedWithThreadIds":[]})
    );
    reject(
        &reader,
        "t3_thread_wait",
        json!({"threadId":handle.id(),"runId":"foreign"}),
    );
    reject(
        &operator,
        "t3_thread_launch",
        json!({"projectId":space.id(),"title":"Rejected","runtimeMode":"full-access","message":"Never execute"}),
    );
    reject(
        &operator,
        "t3_thread_send",
        json!({"threadId":handle.id(),"message":"Never execute","mode":"restart"}),
    );
    reject(
        &operator,
        "t3_pending_request",
        json!({"threadId":handle.id(),"action":"respond","decision":"accept"}),
    );
    handle
        .desk(
            globe_engine::thread::Action::ChangePermissionsAtTheComputer(
                globe_core::runtime::Permissions::Bypass,
            ),
        )
        .expect("raise the target above the grant");
    assert_eq!(
        force(json!({"threadId":handle.id(),"runId":wait["runId"]})),
        Err(super::DENIED)
    );
    engine.shutdown();
}

#[test]
fn outside_agents_can_group_only_supervised_threads_and_must_ungroup_before_moving() {
    use globe_core::runtime::Permissions;
    let profile = tempfile::tempdir().expect("isolated project");
    let space = Space {
        root: profile.path().canonicalize().expect("project path"),
        name: "Sandbox".into(),
        symbol: "S".into(),
        colors: (0, 0),
        model: Default::default(),
        instructions: None,
    };
    let engine = Engine::new(None);
    engine.set_spaces(vec![space.clone()]);
    let adopt = |permissions| {
        let mut record = Record::new(space.root.clone());
        record.permissions = permissions;
        record.session.import_exchange("Q".into(), "A".into());
        engine.adopt(record, space.model.clone())
    };
    let target = adopt(Permissions::Manual);
    let other = adopt(Permissions::Bypass);
    let operator = Shared::new(
        engine.clone(),
        space.id(),
        Access {
            operate: true,
            ..Default::default()
        },
        0,
    );
    let reader = Shared::new(engine.clone(), space.id(), Access::default(), 0);
    let change = |args| block_on(call(&operator, "t3_thread_group", args));
    let id = target.id();
    let group = json!({"id":"deploy","name":"Deploy","icon":{"kind":"emoji","emoji":"🚀"}});
    let join = json!({"threadId":id,"action":"group","group":group,"clientRequestId":"join"});
    let advertised = || {
        catalog(&operator)
            .iter()
            .any(|tool| tool["name"] == "t3_thread_group")
    };
    assert!(!advertised());
    assert_eq!(change(join.clone()), Err(super::DENIED));
    engine.set_thread_groups_enabled(true);
    assert!(advertised());
    assert_eq!(
        block_on(call(&reader, "t3_thread_group", join.clone())),
        Err(super::DENIED)
    );
    assert_eq!(
        change(json!({"threadId":other.id(),"action":"group","group":group})),
        Err(super::DENIED)
    );
    assert_eq!(
        change(json!({"threadId":id,"action":"group"})),
        Err(super::INVALID)
    );
    assert_eq!(
        change(json!({"threadId":id,"action":"group","group":{"id":"bad id","name":"Bad"}})),
        Err(super::INVALID)
    );
    assert_eq!(
        change(json!({"action":"group","group":group})),
        Err(super::INVALID)
    );
    let joined = change(join.clone()).expect("join");
    assert!(joined["sequence"].is_u64());
    assert!(joined["commandId"].as_str().unwrap().starts_with("mcp:"));
    assert_eq!(joined["threadId"], id);
    assert_eq!(joined["group"], group);
    assert!(change(json!({"threadId":id,"action":"ungroup","clientRequestId":"join"})).is_err());
    let list = block_on(invoke(
        &reader,
        "t3_thread_list",
        json!({"allProjects":true}),
    ));
    let rows = list["threads"].as_array().expect("threads");
    assert_eq!(
        rows.iter()
            .find(|row| row["threadId"] == id)
            .expect("target")["group"],
        group
    );
    assert!(
        rows.iter()
            .find(|row| row["threadId"] == other.id())
            .expect("other")
            .get("group")
            .is_none()
    );
    let read = || block_on(invoke(&reader, "t3_thread_read", json!({"threadId":id})));
    engine.set_thread_groups_enabled(false);
    assert!(!advertised());
    assert_eq!(change(join.clone()), Err(super::DENIED));
    assert_eq!(
        change(json!({"threadId":id,"action":"ungroup"})),
        Err(super::DENIED)
    );
    assert!(read()["thread"].get("group").is_none());
    let hidden = block_on(invoke(
        &operator,
        "t3_thread_list",
        json!({"allProjects":true}),
    ));
    assert!(
        hidden["threads"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("group").is_none())
    );
    engine.set_thread_groups_enabled(true);
    assert_eq!(read()["thread"]["group"], group);
    let rename = json!({"threadId":id,"action":"group","clientRequestId":"rename",
        "group":{"id":"deploy","name":"Release /api/hooks/sandbox/secret"}});
    let renamed = change(rename.clone()).expect("rename");
    assert_eq!(
        renamed["group"]["name"],
        "Release /api/hooks/sandbox/[withheld]"
    );
    assert_eq!(renamed["group"]["icon"], group["icon"]);
    assert_ne!(renamed["commandId"], joined["commandId"]);
    assert_eq!(change(join).expect("retry"), joined);
    let move_group = json!({"threadId":id,"action":"group","group":{"id":"qa","name":"QA"}});
    assert_eq!(
        change(move_group.clone()),
        Err("Use ungroup before moving this thread to another group.")
    );
    assert_eq!(read()["thread"]["group"], renamed["group"]);
    let left = change(json!({"threadId":id,"action":"ungroup"})).expect("ungroup");
    assert_eq!(left.get("group"), Some(&Value::Null));
    assert_eq!(change(rename).expect("retry after leaving"), renamed);
    assert!(read()["thread"].get("group").is_none());
    change(move_group).expect("move after leaving");
    engine.shutdown();
}

fn scripted_gateway(script: &str) -> (tempfile::TempDir, Space, Shared) {
    scripted_gateway_with_tools(script, false)
}

fn scripted_gateway_with_tools(
    script: &str,
    with_tools: bool,
) -> (tempfile::TempDir, Space, Shared) {
    use globe_engine::archive::Worker;

    let tmp = tempfile::tempdir().expect("temporary profile");
    let root = tmp.path().canonicalize().expect("profile path");
    let project = root.join("project");
    std::fs::create_dir(&project).expect("project");
    let program = root.join("fixture");
    globe_testing::script(&program, script);
    let space = Space {
        root: project,
        name: "Demo".into(),
        symbol: "D".into(),
        colors: (0, 0),
        model: Default::default(),
        instructions: None,
    };
    let mut worker = Worker::start(root.join("profile"));
    if with_tools {
        worker = worker.with_agent_tools(program.clone());
    }
    let engine = Engine::new(Some(worker));
    engine.use_program(program);
    engine.set_spaces(vec![space.clone()]);
    engine
        .load(&space.root, space.model.clone())
        .expect("new profile");
    let access = Access {
        operate: true,
        ..Default::default()
    };
    let shared = Shared::new(engine, space.id(), access, 0);
    (tmp, space, shared)
}

#[test]
fn provider_refresh_requires_an_operator_and_the_shared_environment() {
    let (tmp, space, operator) =
        scripted_gateway("#!/bin/sh\necho unexpected >> \"${0%/*}/probes\"\nexit 1\n");
    let tool = "orchestrator_capabilities";
    let reader = Shared {
        access: Access::default(),
        ..operator.clone()
    };
    let guest = Shared {
        guest: true,
        ..operator.clone()
    };
    let rule = |shared| {
        let entry = catalog(shared)
            .into_iter()
            .find(|t| t["name"] == tool)
            .expect("capabilities");
        entry["inputSchema"]["properties"]["refresh"].clone()
    };
    assert_eq!(rule(&operator)["type"], "boolean");
    assert!(rule(&operator).get("enum").is_none());
    block_on(async {
        for shared in [&reader, &operator] {
            let plain = invoke(shared, tool, json!({})).await;
            assert_eq!(invoke(shared, tool, json!({"refresh":false})).await, plain);
        }
        for restricted in [&reader, &guest] {
            assert_eq!(rule(restricted)["enum"], json!([false]));
            assert_eq!(
                call(restricted, tool, json!({"refresh":true})).await,
                Err(super::DENIED)
            );
        }
        assert_eq!(
            call(
                &operator,
                tool,
                json!({"refresh":true,"environmentId":"other"})
            )
            .await,
            Err(super::MISSING)
        );
        for args in [
            json!({"refresh":"true"}),
            json!({"refresh":true,"cwd":"/"}),
            json!({"refresh":true,"instanceId":"orbitExternal"}),
            json!({"refresh":true,"reloadSecrets":true}),
        ] {
            assert_eq!(call(&operator, tool, args).await, Err(super::INVALID));
        }
        let local = space.root.join("provider");
        std::fs::copy(tmp.path().join("fixture"), &local).expect("project program");
        operator.engine.use_program(local);
        assert_eq!(
            call(&operator, tool, json!({"refresh":true})).await,
            Err(super::error(crate::Fault::Unavailable))
        );
        assert!(!space.root.join("probes").exists());
        operator.engine.set_spaces(Vec::new());
        assert_eq!(
            call(&operator, tool, json!({"refresh":true})).await,
            Err(super::MISSING)
        );
    });
    assert!(!tmp.path().join("probes").exists());
    operator.engine.shutdown();
}

#[test]
fn provider_refresh_publishes_only_builtin_models_for_search_and_selection() {
    use globe_core::runtime::Own;
    use globe_engine::{accounts::Provider, models::Catalog};

    let (tmp, space, shared) = scripted_gateway(
        r#"#!/bin/sh
set -eu
test "$PWD" = /
root=${0%/*}
case "$*" in
  *--safe-mode*--strict-mcp-config*--no-session-persistence*) ;;
  'app-server --listen stdio://') ;;
  *) exit 1 ;;
esac
echo started >> "$root/probes"
while IFS= read -r line; do
    case "$line" in
        *'"request_id":"models"'*) echo '{"response":{"subtype":"success","request_id":"models","response":{"models":[{"value":"fixture-one","displayName":"Alpha"}],"commands":[{"name":"private-command"}]}}}' ;;
        *'"request_id":"settings"'*) echo '{"response":{"subtype":"success","request_id":"settings","response":{"applied":{"model":"private-choice"}}}}' ;;
        *'"method":"initialize"'*) echo '{"id":1,"result":{}}' ;;
        *'"method":"initialized"'*) ;;
        *'"method":"model/list"'*) echo '{"id":2,"result":{"data":[{"model":"fixture-two","displayName":"Beta"},{"model":"hidden","hidden":true}]}}' ;;
        *) echo unexpected >> "$root/probes"; exit 1 ;;
    esac
done
"#,
    );
    let mut before = Catalog::sample();
    before.set_own(Own::All);
    let mut groups: Vec<_> = before
        .groups()
        .iter()
        .filter(|group| group.provider == Provider::Codex)
        .cloned()
        .collect();
    let mut private = groups[0].clone();
    private.backend = Some("private-backend".into());
    private.entries[0].id = "private-model".into();
    groups.push(private.clone());
    before.accept(Provider::Codex, Ok(groups));
    shared.engine.set_models(before.clone());
    let tool = "orchestrator_capabilities";
    block_on(async {
        let result = invoke(
            &shared,
            tool,
            json!({"environmentId":shared.environment,"refresh":true,"search":"bETa"}),
        )
        .await;
        assert_eq!(result["providers"][0]["models"], json!([]));
        assert_eq!(
            result["providers"][1]["models"],
            json!([{"id":"fixture-two","label":"Beta"}])
        );
        let read = invoke(&shared, tool, json!({})).await;
        assert_eq!(read["providers"][0]["models"][1]["id"], "fixture-one");
        assert_eq!(
            read["providers"][1]["models"]
                .as_array()
                .expect("models")
                .len(),
            2
        );
        assert!(!read.to_string().contains("private"));
        let updated = shared.engine.models();
        assert!(updated.groups().contains(&private));
        assert_eq!(updated.own(), before.own());
        assert_eq!(
            updated.commands(&space.model),
            before.commands(&space.model)
        );
        assert_eq!(updated.settle(&space.model), before.settle(&space.model));
        let choice = json!({"instanceId":"codex","model":"fixture-two"});
        let idle = invoke(
            &shared,
            "t3_thread_launch",
            json!({
                "title":"Use the refreshed model","projectId":space.id(),"modelSelection":choice
            }),
        )
        .await;
        assert_eq!(idle["modelSelection"], choice);
    });
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("probes")).expect("probe log"),
        "started\nstarted\n"
    );
    shared.engine.shutdown();
}

#[test]
fn provider_refresh_keeps_the_last_catalog_if_an_installed_provider_fails() {
    let (_tmp, _, shared) = scripted_gateway(
        r#"#!/bin/sh
set -eu
if test "$1" = app-server; then
    echo "private diagnostic" >&2
    exit 1
fi
while IFS= read -r line; do
    case "$line" in
        *'"request_id":"models"'*) echo '{"response":{"request_id":"models","response":{"models":[{"value":"partial"}]}}}' ;;
        *'"request_id":"settings"'*) echo '{"response":{"request_id":"settings","response":{"applied":{}}}}' ;;
        *) exit 1 ;;
    esac
done
"#,
    );
    let tool = "orchestrator_capabilities";
    shared
        .engine
        .set_models(globe_engine::models::Catalog::sample());
    block_on(async {
        let before = invoke(&shared, tool, json!({})).await;
        assert_eq!(
            call(&shared, tool, json!({"refresh":true})).await,
            Err(super::error(crate::Fault::Unavailable))
        );
        assert_eq!(invoke(&shared, tool, json!({})).await, before);
    });
    shared.engine.shutdown();
}

#[test]
fn outside_theme_catalog_and_calls_require_a_loaded_project_and_never_allow_writes() {
    let (profile, space, operator) = scripted_gateway("#!/bin/sh\nexit 1\n");
    rustix::fs::chmod(profile.path().join("profile"), rustix::fs::Mode::RWXU).unwrap();
    let mut reader = operator.clone();
    reader.access = Access::default();
    let tool = "t3_theme_read";
    let themes = |session: &Shared| {
        catalog(session)
            .into_iter()
            .filter(|entry| entry["name"].as_str().unwrap().starts_with("t3_theme_"))
            .collect::<Vec<_>>()
    };
    for session in [&reader, &operator] {
        let entries = themes(session);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["name"], tool);
        assert_eq!(
            entries[0]["annotations"],
            json!({
                "readOnlyHint":true, "destructiveHint":false, "openWorldHint":false, "idempotentHint":true
            })
        );
        assert_eq!(
            entries[0]["inputSchema"],
            json!({
                "type":"object","additionalProperties":false,"required":[],
                "properties":{
                    "environmentId":{"type":"string","minLength":1,"maxLength":256},
                    "themeId":{"type":"string","maxLength":48,"pattern":"^[a-z0-9][a-z0-9-]{0,47}$"}
                }
            })
        );
        let read = |args| block_on(call(session, tool, args));
        let standard =
            read(json!({"environmentId":session.environment,"themeId":"ocean"})).unwrap();
        assert_eq!(standard["current"], "t3-code");
        assert_eq!(standard["appearance"], "dark");
        assert_eq!(standard["sidebarRowLayout"]["middle"], json!(["title"]));
        assert_eq!(standard["usesDefaultSidebarRows"], true);
        assert_eq!(standard["theme"]["colors"]["canvas"], "#f5f7f8");
        assert_eq!(standard["theme"]["variants"]["dark"]["accent"], "#70b9ee");
        assert_eq!(read(json!({"themeId":"unknown"})), Err(super::MISSING));
        assert_eq!(read(json!({"environmentId":"other"})), Err(super::MISSING));
        for args in [
            json!({"themeId":"../other"}),
            json!({"themeId":"system"}),
            json!({"themeId":null}),
            json!({"path":"appearance.json"}),
            json!({"appearance":"light"}),
            json!({"sidebarRowLayout":{}}),
            json!({"projectId":space.id()}),
        ] {
            assert_eq!(read(args), Err(super::INVALID));
        }
        assert_eq!(
            block_on(call(session, "t3_theme_set", json!({"appearance":"light"}))),
            Err(super::DENIED)
        );
    }
    let mut guest = reader.clone();
    guest.guest = true;
    assert!(themes(&guest).is_empty());
    assert_eq!(block_on(call(&guest, tool, json!({}))), Err(super::DENIED));
    reader.engine.set_spaces(vec![]);
    assert!(themes(&reader).is_empty());
    assert_eq!(block_on(call(&reader, tool, json!({}))), Err(super::DENIED));
    reader.engine.shutdown();
}

fn local_workflow(
    engine: &Engine,
    action: globe_engine::engine::cli::workflows::Action,
) -> Box<globe_engine::engine::cli::workflows::Snapshot> {
    use globe_engine::engine::cli::{Command, Reply};
    let (client, host) = std::os::unix::net::UnixStream::pair().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| engine.serve(host, "test").unwrap());
        let Reply::Workflows(snapshot) = Command::Workflows(Box::new(action))
            .request(client, "test".into())
            .unwrap()
        else {
            panic!("workflow reply")
        };
        snapshot
    })
}

#[test]
fn outside_workflow_cancel_requires_the_host_ceiling_and_keeps_the_first_outcome() {
    use globe_core::policy::Policy;
    use globe_engine::engine::cli::workflows::Action;

    let (profile, space, operator) = scripted_gateway("#!/bin/sh\nexit 1\n");
    let policy = tempfile::NamedTempFile::new_in(profile.path()).unwrap();
    serde_json::to_writer(policy.as_file(), &json!({
        "schemaVersion":1, "organization":"Test", "limits":{"maxRuntimeMode":"approval-required"}
    })).unwrap();
    operator
        .engine
        .enable_workflows_with_policy(&Policy::check_file(policy.path()).unwrap());
    let local = |action| local_workflow(&operator.engine, action);
    local(Action::Define {
        source: json!({"name":"review","version":1,"steps":[
            {"kind":"wait","name":"go"},
            {"kind":"agent","name":"check","provider":"claude","brief":"Inspect {{steps.go}}"}
        ]})
        .to_string(),
    });
    let run_id = local(Action::Start {
        workflow: "review".into(),
        version: None,
        project: Some(space.id()),
        input: json!({}),
        key: None,
        subject: None,
    })
    .detail
    .unwrap()
    .run
    .run_id;
    let tool = "t3_workflow";
    let cancel = json!({"action":"cancel","runId":run_id,"reason":"private explanation"});
    let mut reader = operator.clone();
    reader.access.operate = false;
    let mut linked = operator.clone();
    linked.gateway = Default::default();
    std::sync::Arc::get_mut(&mut linked.gateway)
        .unwrap()
        .import_from = Some("other".into());
    for denied in [&reader, &linked] {
        let schema = catalog(denied)
            .into_iter()
            .find(|item| item["name"] == tool)
            .unwrap();
        assert_eq!(schema["annotations"]["readOnlyHint"], true);
        assert!(schema["inputSchema"]["properties"].get("reason").is_none());
        assert_eq!(
            block_on(call(denied, tool, cancel.clone())),
            Err(super::DENIED)
        );
    }
    let change = |args| block_on(call(&operator, tool, args));
    for invalid in [
        json!({"action":"cancel","runId":run_id,"wait":"go"}),
        json!({"action":"cancel","runId":run_id,"reason":"é".repeat(2049)}),
        json!({"action":"cancel","runId":run_id,"environmentId":"other"}),
        json!({"action":"cancel","runId":run_id,"projectId":space.id()}),
        json!({"action":"signal","runId":run_id,"wait":"go","value":"must not launch"}),
        json!({"action":"start","workflow":"review","idempotencyKey":"new"}),
    ] {
        assert!(change(invalid.clone()).is_err(), "accepted {invalid}");
    }
    assert_eq!(local(Action::List).runs[0].revision, 1);
    let cancelled = change(cancel.clone()).unwrap();
    assert_eq!(cancelled["run"]["runId"], run_id);
    assert_eq!(cancelled["run"]["status"], "cancelled");
    assert!(!cancelled.to_string().contains("private"));
    assert_eq!(change(cancel).unwrap(), cancelled);
    assert_eq!(
        change(json!({"action":"read","runId":run_id})).unwrap(),
        cancelled
    );
    let snapshot = local(Action::List);
    assert_eq!(snapshot.runs.len(), 1);
    assert_eq!(snapshot.runs[0].revision, 2);
    assert_eq!(
        snapshot.runs[0].detail.as_deref(),
        Some("private explanation")
    );
    assert!(!operator.engine.poll_workflows());
    operator.engine.shutdown();
}

#[test]
fn outside_workflow_reads_only_share_project_status_and_never_enable_dispatch() {
    use globe_engine::{archive::Worker, engine::cli::workflows::Action};

    let (profile, space, owner) = scripted_gateway("#!/bin/sh\nexit 1\n");
    owner.engine.enable_workflows();
    let local = |action| local_workflow(&owner.engine, action);
    local(Action::Define {
        source: json!({
            "name":"review","version":2,"title":"Review {{input.data}}","tags":["private tag"],
            "steps":[
                {"kind":"step","name":"api_key","value":"{{input.data}}"},
                {"kind":"agent","name":"check","provider":"claude","brief":"Inspect {{steps.api_key}}"}
            ]
        })
        .to_string(),
    });
    let run = local(Action::Start {
        workflow: "review".into(),
        version: None,
        project: Some(space.id()),
        input: json!({"data":"private /api/hooks/review/key"}),
        key: Some("private retry".into()),
        subject: Some("private subject".into()),
    })
    .detail
    .unwrap()
    .run;
    assert!(run.title.contains("private"));
    let read = json!({"action":"read","runId":run.run_id});
    let live = block_on(invoke(&owner, "t3_workflow", read.clone()));
    assert_eq!(
        block_on(call(
            &owner,
            "t3_workflow",
            json!({"action":"cancel","runId":run.run_id})
        )),
        Err(super::DENIED)
    );
    assert_eq!(live["run"]["title"], "review");
    assert_eq!(live["run"]["version"], 2);
    assert_eq!(live["steps"][0]["status"], "completed");
    assert_eq!(live["steps"][0]["name"], "[withheld]");
    assert_eq!(live["steps"][0]["result"], Value::Null);
    assert_eq!(live["steps"][1]["kind"], "agent");
    assert_eq!(live["steps"][1]["status"], "running");
    assert!(!live.to_string().contains("private"));
    assert!(!live.to_string().contains("/api/hooks/"));
    owner.engine.shutdown();

    let root = profile.path().join("profile");
    let saved = std::fs::read(root.join("workflows.json")).unwrap();
    let engine = Engine::new(Some(Worker::start(root.clone())));
    engine.use_program(profile.path().join("fixture"));
    engine.set_spaces(vec![space.clone()]);
    engine.load(&space.root, space.model.clone()).unwrap();
    let reader = Shared::new(engine.clone(), space.id(), Access::default(), 0);
    let mut operator = reader.clone();
    operator.access.operate = true;
    for session in [&reader, &operator] {
        let tool = catalog(session)
            .into_iter()
            .find(|t| t["name"] == "t3_workflow")
            .unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(
            tool["inputSchema"]["properties"]["action"]["enum"],
            json!(["list", "read"])
        );
        let query = |args| block_on(call(session, "t3_workflow", args));
        let list = query(json!({"action":"list","environmentId":session.environment})).unwrap();
        assert_eq!(list["runs"][0]["runId"], run.run_id);
        assert_eq!(list["runs"][0]["progress"]["done"], 1);
        assert_eq!(list["runs"][0]["progress"]["step"]["name"], "check");
        assert!(!list.to_string().contains("private"));
        assert_eq!(query(read.clone()).unwrap(), live);
        for args in [
            json!({"action":"hooks"}),
            json!({"action":"questions"}),
            json!({"action":"store"}),
            json!({"action":"start","workflow":"review","idempotencyKey":"new"}),
            json!({"action":"cancel","runId":run.run_id}),
            json!({"action":"list","projectId":"another"}),
            json!({"action":"read","runId":run.run_id,"environmentId":"another"}),
            json!({"action":"list","path":"workflows.json"}),
            json!({"action":"list","limit":501}),
            json!({"action":"list","before":"../workflows.json"}),
            json!({"action":"list","runId":run.run_id}),
            json!({"action":"read"}),
            json!({"action":"read","runId":run.run_id,"status":"running"}),
        ] {
            assert!(query(args.clone()).is_err(), "accepted {args}");
        }
    }
    let mut guest = reader.clone();
    guest.guest = true;
    assert!(!catalog(&guest).iter().any(|t| t["name"] == "t3_workflow"));
    assert_eq!(
        block_on(call(&guest, "t3_workflow", read.clone())),
        Err(super::DENIED)
    );
    assert!(!engine.poll_workflows());
    assert_eq!(std::fs::read(root.join("workflows.json")).unwrap(), saved);
    engine.set_spaces(vec![]);
    assert_eq!(
        block_on(call(&reader, "t3_workflow", read)),
        Err(super::MISSING)
    );
    engine.shutdown();
}

fn unresponsive_gateway() -> (tempfile::TempDir, Space, Shared) {
    scripted_gateway(
        r#"#!/bin/sh
set -eu
echo started >> starts
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      echo '{"type":"system","subtype":"init","session_id":"fixture","model":"mock","cwd":"/"}'
      echo '{"type":"assistant","message":{"id":"partial","content":[{"type":"text","text":"work so far"}]}}'
      echo '{"type":"control_request","request_id":"waiting","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"choice","input":{"questions":[{"question":"Which?","options":[{"label":"A"},{"label":"B"}]}]}}}'
      ;;
  esac
done
"#,
    )
}

#[test]
fn force_stop_rejects_a_rewound_run_and_releases_its_replacement() {
    use globe_engine::{engine::Rejection, history::WorkspaceChoice, thread::Action};

    let (_tmp, space, shared) = unresponsive_gateway();
    let mut record = Record::new_in_workspace(space.root.clone(), WorkspaceChoice::Project);
    record.session.import_exchange("keep".into(), "kept".into());
    record
        .session
        .import_exchange("repeat".into(), "old reply".into());
    let handle = shared.engine.adopt(record, space.model.clone());
    handle.desk(Action::Save).unwrap();
    handle.drain_saves();
    let id = handle.id();
    block_on(async {
        let read = json!({"threadId":id,"runLimit":2});
        let before = invoke(&shared, "t3_thread_read", read.clone()).await;
        let old = &before["recentRuns"][0]["runId"];
        let stale = json!({"threadId":id,"runId":old});
        let review = handle.read(|t| t.review_rewind(1)).unwrap();
        handle
            .desk(Action::KeepDraft(review.prompt().clone()))
            .unwrap();
        handle.rewind(review.keep_files()).unwrap();
        handle.desk(Action::KeepDraft(Default::default())).unwrap();

        let send = json!({"threadId":id,"message":"repeat","clientRequestId":"replacement"});
        let sent = invoke(&shared, "t3_thread_send", send.clone()).await;
        assert_eq!(invoke(&shared, "t3_thread_send", send).await, sent);
        let current = json!({"threadId":id,"runId":sent["runId"]});
        let waiting = invoke(&shared, "t3_thread_wait", current.clone()).await;
        assert_eq!(waiting["status"], "waiting");
        let after = invoke(&shared, "t3_thread_read", read).await;
        assert_eq!(
            after["recentRuns"][1]["runId"],
            before["recentRuns"][1]["runId"]
        );
        assert_eq!(after["recentRuns"][0]["runId"], sent["runId"]);
        assert_eq!(after["thread"]["activeRunId"], sent["runId"]);
        assert!(waiting["pendingQuestionRequestIds"][0].is_string());
        assert_eq!(
            after["thread"]["pendingQuestionRequestIds"],
            waiting["pendingQuestionRequestIds"]
        );
        invoke(&shared, "t3_thread_interrupt", current.clone()).await;
        assert_eq!(
            call(&shared, "t3_thread_force_stop", stale.clone()).await,
            Err(super::MISSING)
        );
        assert_eq!(
            call(&shared, "t3_thread_interrupt", stale.clone()).await,
            Err(super::MISSING)
        );
        assert_eq!(
            handle.force_stop_supervised(&space, old.as_str().unwrap()),
            Err(Rejection::TurnEnded)
        );
        assert_eq!(
            call(&shared, "t3_thread_wait", stale).await,
            Err(super::MISSING)
        );
        assert_ne!(sent["runId"], *old);
        let probe = json!({"threadId":id,"runId":sent["runId"],"timeoutMs":0});
        assert_eq!(
            invoke(&shared, "t3_thread_wait", probe).await["timedOut"],
            true
        );
        assert_eq!(
            invoke(&shared, "t3_thread_force_stop", current.clone()).await["outcome"],
            "released"
        );
        assert_eq!(
            invoke(&shared, "t3_thread_wait", current).await["status"],
            "interrupted"
        );
    });
    shared.engine.shutdown();
}

#[test]
fn force_stop_releases_only_the_requested_unresponsive_run_and_preserves_the_queue() {
    let (_tmp, space, shared) = unresponsive_gateway();
    block_on(async {
        let first = invoke(
            &shared,
            "t3_thread_launch",
            json!({"projectId":space.id(),"title":"Stuck","message":"first",
                "modelSelection":{"instanceId":"claudeAgent","model":"default"}}),
        )
        .await;
        let thread = &first["threadId"];
        let target = json!({"threadId":thread,"runId":first["runId"]});
        let wait = invoke(&shared, "t3_thread_wait", target.clone()).await;
        assert_eq!(wait["status"], "waiting");
        assert!(
            call(&shared, "t3_thread_force_stop", target.clone())
                .await
                .is_err()
        );
        let queued = invoke(
            &shared,
            "t3_thread_send",
            json!({"threadId":thread,"message":"keep me","mode":"queue"}),
        )
        .await;
        invoke(&shared, "t3_thread_interrupt", target.clone()).await;
        let later = json!({"threadId":thread,"runId":queued["runId"]});
        assert!(call(&shared, "t3_thread_force_stop", later).await.is_err());
        let stopped = invoke(&shared, "t3_thread_force_stop", target.clone()).await;
        assert_eq!(
            stopped,
            json!({"outcome":"released","sharedWithThreadIds":[]})
        );
        assert_eq!(
            invoke(&shared, "t3_thread_force_stop", target.clone()).await,
            stopped
        );
        let done = invoke(&shared, "t3_thread_wait", target.clone()).await;
        assert_eq!(done["status"], "interrupted");
        let read = invoke(&shared, "t3_thread_read", json!({"threadId":thread})).await;
        assert!(read.to_string().contains("work so far"));
        let queue = invoke(
            &shared,
            "t3_queue",
            json!({"threadId":thread,"action":"list"}),
        )
        .await;
        assert_eq!(queue["items"][0]["queuedRunId"], queued["runId"]);
        invoke(
            &shared,
            "t3_queue",
            json!({"threadId":thread,"action":"cancel","queuedRunId":queued["runId"]}),
        )
        .await;
        let next = invoke(
            &shared,
            "t3_thread_send",
            json!({"threadId":thread,"message":"next"}),
        )
        .await;
        let current = json!({"threadId":thread,"runId":next["runId"]});
        assert_eq!(
            invoke(&shared, "t3_thread_wait", current.clone()).await["status"],
            "waiting"
        );
        invoke(&shared, "t3_thread_interrupt", current.clone()).await;
        assert!(call(&shared, "t3_thread_force_stop", target).await.is_err());
        let ongoing = invoke(
            &shared,
            "t3_thread_wait",
            json!({"threadId":thread,"runId":next["runId"],"timeoutMs":0}),
        )
        .await;
        assert_eq!(ongoing["timedOut"], true);
        assert_eq!(
            invoke(&shared, "t3_thread_force_stop", current).await,
            stopped
        );
        let starts = std::fs::read_to_string(space.root.join("starts")).expect("fixture log");
        assert_eq!(starts, "started\nstarted\n");
    });
    shared.engine.shutdown();
}

#[test]
fn force_stop_releases_background_work_without_rewriting_the_finished_run() {
    let (_tmp, space, shared) = scripted_gateway(
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      echo '{"type":"system","subtype":"init","session_id":"fixture","model":"mock","cwd":"/"}'
      echo '{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"flow","task_type":"local_workflow"}]}'
      echo '{"type":"result","result":"done"}'
      ;;
  esac
done
"#,
    );
    block_on(async {
        let started = invoke(
            &shared,
            "t3_thread_launch",
            json!({"projectId":space.id(),"title":"Background","message":"work",
                "modelSelection":{"instanceId":"claudeAgent","model":"default"}}),
        )
        .await;
        let target = json!({"threadId":started["threadId"],"runId":started["runId"]});
        let done = invoke(&shared, "t3_thread_wait", target.clone()).await;
        assert_eq!(done["status"], "completed");
        let mut settle = target.clone();
        settle["untilDelegatedWorkSettled"] = json!(true);
        settle["timeoutMs"] = json!(0);
        assert_eq!(
            invoke(&shared, "t3_thread_wait", settle.clone()).await["timedOut"],
            true
        );
        let stopped = invoke(&shared, "t3_thread_interrupt", target.clone()).await;
        assert_eq!(stopped["status"], "completed");
        assert_eq!(stopped["runId"], target["runId"]);
        invoke(&shared, "t3_thread_force_stop", target).await;
        let final_state = invoke(&shared, "t3_thread_wait", settle).await;
        assert_eq!(final_state["timedOut"], false);
        assert_eq!(final_state["status"], "completed");
    });
    shared.engine.shutdown();
}

#[test]
fn outside_idle_launch_is_durable_and_only_its_grant_can_start_it() {
    use globe_engine::{accounts::Provider, archive::Worker};
    let script = include_str!("../../tests/fixtures/provider.sh").replacen(
        "n=0",
        "n=0\necho started >> starts",
        1,
    );
    let (tmp, mut space, shared) = scripted_gateway(&script);
    space.model.provider = Provider::Claude;
    space.model.id = Some("fixture-claude".into());
    shared.engine.set_spaces(vec![space.clone()]);
    let launch = json!({"projectId":space.id(),"title":"Review later","clientRequestId":"idle"});
    let idle = block_on(async {
        let (first, retry) = futures_lite::future::zip(
            invoke(&shared, "t3_thread_launch", launch.clone()),
            invoke(&shared, "t3_thread_launch", launch.clone()),
        )
        .await;
        assert_eq!(first, retry);
        assert_eq!(first.get("runId"), Some(&Value::Null));
        assert_eq!(first.get("status"), Some(&Value::Null));
        assert_eq!(
            first["modelSelection"],
            json!({"instanceId":"claudeAgent","model":"fixture-claude"})
        );
        assert_eq!(first["projectId"], space.id());
        assert!(
            first["link"]
                .as_str()
                .expect("link")
                .contains(first["threadId"].as_str().expect("thread"))
        );
        let mut changed = launch.clone();
        changed["message"] = json!("Start instead");
        assert!(call(&shared, "t3_thread_launch", changed).await.is_err());
        let listed = invoke(
            &shared,
            "t3_thread_list",
            json!({"allProjects":true,
            "clientRequestId":"idle","statuses":["idle"]}),
        )
        .await;
        assert_eq!(listed["total"], 1);
        assert_eq!(listed["threads"][0]["threadId"], first["threadId"]);
        first
    });
    assert!(!space.root.join("starts").exists());
    shared.engine.shutdown();

    // Reload the archive with the same in-memory grant. A new listener's
    // grants do not inherit a previous listener's authority.
    let root = tmp.path().canonicalize().expect("profile path");
    let engine = Engine::new(Some(Worker::start(root.join("profile"))));
    engine.use_program(root.join("fixture"));
    space.model.id = None;
    engine.set_spaces(vec![space.clone()]);
    engine
        .load(&space.root, space.model.clone())
        .expect("reload idle thread");
    let shared = Shared { engine, ..shared };
    let another = Shared {
        gateway: Default::default(),
        ..shared.clone()
    };
    let reader = Shared {
        access: Access::default(),
        ..shared.clone()
    };
    block_on(async {
        let id = idle["threadId"].as_str().expect("thread id");
        let target = json!({"threadId":id});
        let send = json!({"threadId":id,"message":"Start now","clientRequestId":"first"});
        let listed = json!({"projectId":space.id()});
        for other in [&reader, &another] {
            assert_eq!(
                invoke(other, "t3_thread_list", listed.clone()).await["total"],
                0
            );
            assert!(call(other, "t3_thread_read", target.clone()).await.is_err());
            assert!(call(other, "t3_thread_wait", target.clone()).await.is_err());
            assert!(call(other, "t3_thread_send", send.clone()).await.is_err());
        }
        let separate = invoke(&another, "t3_thread_launch", launch.clone()).await;
        assert_ne!(separate["threadId"], idle["threadId"]);
        assert_eq!(
            invoke(&another, "t3_thread_list", listed.clone()).await["threads"][0]["threadId"],
            separate["threadId"]
        );
        assert!(
            call(&another, "t3_thread_read", target.clone())
                .await
                .is_err()
        );
        assert!(
            call(
                &another,
                "t3_thread_send",
                json!({"threadId":id,"message":"Wrong grant"})
            )
            .await
            .is_err()
        );
        let read = invoke(&shared, "t3_thread_read", target.clone()).await;
        assert_eq!(read["thread"]["title"], "Review later");
        assert_eq!(read["thread"]["status"], "idle");
        assert_eq!(read["thread"]["runtimeMode"], "approval-required");
        assert_eq!(read["thread"]["creationSource"], "mcp");
        assert_eq!(read["thread"]["runCount"], 0);
        assert_eq!(read["items"], json!([]));
        assert_eq!(read["recentRuns"], json!([]));
        assert_eq!(
            invoke(&shared, "t3_thread_configure", target.clone()).await["modelSelection"],
            idle["modelSelection"]
        );
        assert_eq!(
            invoke(&shared, "t3_thread_wait", target.clone()).await,
            json!({"threadId":id,"runId":null,"status":"idle","timedOut":false})
        );
        assert!(
            call(
                &shared,
                "t3_thread_wait",
                json!({"threadId":id,"runId":crate::ids::run(id,0)})
            )
            .await
            .is_err()
        );
        assert!(!space.root.join("starts").exists());
        let started = invoke(&shared, "t3_thread_send", send.clone()).await;
        assert_eq!(started["delivery"], "started");
        assert_eq!(started["runId"], crate::ids::run(id, 0));
        assert_eq!(invoke(&shared, "t3_thread_send", send).await, started);
        let done = invoke(
            &shared,
            "t3_thread_wait",
            json!({"threadId":id,"runId":started["runId"],"timeoutMs":5000}),
        )
        .await;
        assert_eq!(done["status"], "completed");
        assert_eq!(done["timedOut"], false);
        assert_eq!(invoke(&shared, "t3_thread_launch", launch).await, idle);
        let after = invoke(&shared, "t3_thread_read", target).await;
        assert_eq!(after["thread"]["creationSource"], "mcp");
        assert_eq!(after["thread"]["runCount"], 1);
        assert_eq!(after["items"][0]["text"], "Start now");
        assert_eq!(invoke(&shared, "t3_thread_list", listed).await["total"], 1);
        assert_eq!(
            std::fs::read_to_string(space.root.join("deliveries")).expect("provider log"),
            "1\n"
        );
    });
    shared.engine.shutdown();
}

#[test]
fn outside_idle_launch_rejects_invalid_input_and_protects_local_drafts() {
    use globe_engine::thread::Action;
    let (_tmp, space, shared) = scripted_gateway(include_str!("../../tests/fixtures/provider.sh"));
    let reader = Shared {
        access: Access::default(),
        ..shared.clone()
    };
    let tool = "t3_thread_launch";
    let args = json!({"projectId":space.id(),"title":"Check later"});
    let schema = catalog(&shared)
        .into_iter()
        .find(|item| item["name"] == tool)
        .expect("launch");
    assert_eq!(
        schema["inputSchema"]["required"],
        json!(["projectId", "title"])
    );
    block_on(async {
        assert_eq!(call(&reader, tool, args.clone()).await, Err(super::DENIED));
        for (key, value) in [
            ("message", json!(" \t\n")),
            ("message", Value::Null),
            ("outputSchema", json!({"type":"object"})),
            ("projectId", json!("other")),
            ("runtimeMode", json!("full-access")),
            (
                "workspaceStrategy",
                json!({"type":"worktree","startFromOrigin":true}),
            ),
            (
                "modelSelection",
                json!({"instanceId":"codex","model":"not-in-catalog"}),
            ),
        ] {
            let needs_message = key == "outputSchema" || (key == "message" && value.is_string());
            let mut invalid = args.clone();
            invalid[key] = value;
            let error = call(&shared, tool, invalid)
                .await
                .expect_err("invalid launch");
            if needs_message {
                assert!(error.contains("message"));
            }
        }
        let paired = json!({"projectId":space.id(),"threadId":uuid::Uuid::new_v4().to_string(),
            "commandId":"paired","title":"Missing prompt","runtimeMode":"approval-required",
            "interactionMode":"default","workspaceStrategy":{"type":"root"},
            "modelSelection":{"instanceId":"codex","model":"default"}});
        assert_eq!(
            crate::operations::launch(&shared, &space, paired).await,
            Err(crate::Fault::Invalid)
        );
        assert!(shared.engine.project_threads(&space).is_empty());
        let mut launch = args;
        launch["workspaceStrategy"] = json!({"type":"worktree","baseRef":"HEAD"});
        launch["modelSelection"] = json!({"instanceId":"codex","model":"default"});
        launch["interactionMode"] = json!("plan");
        let idle = invoke(&shared, tool, launch).await;
        let id = idle["threadId"].as_str().expect("thread");
        let target = json!({"threadId":id});
        let read = invoke(&shared, "t3_thread_read", target.clone()).await;
        assert_eq!(read["thread"]["interactionMode"], "plan");
        assert_eq!(read["thread"]["providerInstanceId"], "codex");
        assert!(read["thread"]["worktreePath"].is_null());
        let handle = shared.engine.thread(id).expect("saved thread");
        assert!(crate::projection::shell(&handle, &space).is_none());
        handle
            .desk(Action::KeepDraft("local notes".into()))
            .expect("private draft");
        assert!(call(&shared, "t3_thread_read", target).await.is_err());
        assert!(
            call(
                &shared,
                "t3_thread_send",
                json!({"threadId":id,"message":"Skip the draft"})
            )
            .await
            .is_err()
        );
        assert_eq!(
            handle.read(|thread| thread.record().draft.clone()),
            "local notes"
        );
        assert!(!space.root.join("received").exists());
    });
    shared.engine.shutdown();
}

#[test]
fn retries_are_per_grant_and_wait_tracks_the_requested_turn() {
    use futures_lite::FutureExt;
    use std::time::Duration;

    let (_tmp, space, shared) = scripted_gateway(include_str!("../../tests/fixtures/provider.sh"));
    let reconnect = shared.clone();
    let another = Shared {
        gateway: Default::default(),
        ..shared.clone()
    };
    let scenario = async {
        let launch = json!({"projectId":space.id(),"title":"First","message":"question",
            "modelSelection":{"instanceId":"claudeAgent","model":"default"},"clientRequestId":"launch"});
        let (started, repeated) = futures_lite::future::zip(
            call(&reconnect, "t3_thread_launch", launch.clone()),
            call(&shared, "t3_thread_launch", launch.clone()),
        )
        .await;
        let started = started.expect("started");
        assert_eq!(repeated.expect("concurrent retry"), started);
        assert_eq!(
            invoke(&shared, "t3_thread_launch", launch.clone()).await,
            started
        );
        let mut legacy = launch.clone();
        legacy["clientRequestId"] = json!(" launch ");
        legacy["modelSelection"] =
            json!({"provider":"claudeAgent","model":"default","options":null});
        assert_eq!(invoke(&shared, "t3_thread_launch", legacy).await, started);
        let mut conflict = launch;
        conflict["message"] = json!("Different prompt");
        assert!(call(&shared, "t3_thread_launch", conflict).await.is_err());
        let find = json!({"allProjects":true,"clientRequestId":" launch "});
        let listed = invoke(&shared, "t3_thread_list", find.clone()).await;
        assert_eq!(listed["threads"][0]["threadId"], started["threadId"]);
        assert_eq!(invoke(&another, "t3_thread_list", find).await["total"], 0);
        let thread = &started["threadId"];
        let waiting = invoke(&shared, "t3_thread_wait", json!({"threadId":thread})).await;
        assert_eq!(waiting["status"], "waiting");
        let request = &waiting["pendingQuestionRequestIds"][0];
        let reader = Shared {
            access: Access::default(),
            ..shared.clone()
        };
        let read_only = invoke(&reader, "t3_thread_wait", json!({"threadId":thread})).await;
        assert_eq!(read_only["status"], "waiting");
        assert!(read_only.get("pendingQuestionRequestIds").is_none());
        for mode in ["restart", "steer"] {
            assert!(
                call(
                    &shared,
                    "t3_thread_send",
                    json!({"threadId":thread,"mode":mode,"message":"Never skip a question",
                    "clientRequestId":mode})
                )
                .await
                .is_err()
            );
        }
        let activity = invoke(
            &shared,
            "t3_thread_read",
            json!({"threadId":thread,"view":"activity","limit":1}),
        )
        .await;
        assert_eq!(activity["items"][0]["type"], "user_input_request");
        assert!(
            activity["items"][0]["text"]
                .as_str()
                .expect("question text")
                .contains("Which?")
        );
        let question = invoke(
            &shared,
            "t3_pending_request",
            json!({"action":"read","threadId":thread,"requestId":request}),
        )
        .await;
        assert_eq!(question["questions"][0]["question"], "Which?");
        let follow =
            json!({"threadId":thread,"message":"blocked","mode":"queue","clientRequestId":"send"});
        let queued = invoke(&shared, "t3_thread_send", follow.clone()).await;
        assert_eq!(queued["delivery"], "queued");
        assert_eq!(invoke(&shared, "t3_thread_send", follow).await, queued);
        let queue = json!({"threadId":thread,"action":"list"});
        let pending = invoke(&shared, "t3_queue", queue.clone()).await;
        assert_eq!(pending["items"].as_array().expect("items").len(), 1);
        assert_eq!(pending["items"][0]["queuedRunId"], queued["runId"]);
        let peek = json!({"threadId":thread,"action":"read","queuedRunId":queued["runId"]});
        assert_eq!(
            invoke(&shared, "t3_queue", peek.clone()).await["text"],
            "blocked"
        );
        let extra=invoke(&shared,"t3_thread_send",
            json!({"threadId":thread,"message":"temporary","mode":"queue","clientRequestId":"after"})).await;
        let other = &extra["runId"];
        let bad_edit =
            json!({"threadId":thread,"action":"edit","queuedRunId":other,"text":" /logout"});
        assert!(call(&shared, "t3_queue", bad_edit).await.is_err());
        let edit = json!({"threadId":thread,"action":"edit","queuedRunId":other,"text":"revised"});
        invoke(&shared, "t3_queue", edit).await;
        let reorder = json!({"threadId":thread,"action":"reorder","queuedRunId":other});
        assert!(call(&shared, "t3_queue", reorder.clone()).await.is_err());
        let mut before = reorder.clone();
        before["beforeRunId"] = queued["runId"].clone();
        invoke(&shared, "t3_queue", before).await;
        assert_eq!(
            invoke(&shared, "t3_queue", queue.clone()).await["items"][0]["text"],
            "revised"
        );
        let mut end = reorder;
        end["beforeRunId"] = Value::Null;
        invoke(&shared, "t3_queue", end).await;
        assert_eq!(
            invoke(&shared, "t3_queue", queue.clone()).await["items"][1]["queuedRunId"],
            *other
        );
        let cancel = json!({"threadId":thread,"action":"cancel","queuedRunId":other});
        invoke(&shared, "t3_queue", cancel.clone()).await;
        assert!(call(&shared, "t3_queue", cancel).await.is_err());
        assert!(
            call(
                &shared,
                "t3_queue",
                json!({"threadId":thread,"action":"promote_to_steer",
            "queuedRunId":queued["runId"],"targetRunId":"wrong"})
            )
            .await
            .is_err()
        );
        let settling = json!({"threadId":thread,"runId":queued["runId"],
            "timeoutMs":0, "untilDelegatedWorkSettled":true});
        let behind = invoke(&shared, "t3_thread_wait", settling.clone()).await;
        assert_eq!(behind["status"], "queued");
        assert_eq!(behind["timedOut"], false);
        assert_eq!(behind["pendingQuestionRequestIds"][0], *request);
        let removed = invoke(
            &shared,
            "t3_thread_wait",
            json!({"threadId":thread,"runId":other,"timeoutMs":0,"untilDelegatedWorkSettled":true}),
        )
        .await;
        assert_eq!(removed["status"], "cancelled");
        assert_eq!(removed["timedOut"], false);
        assert_eq!(removed["resultRun"]["runId"], *other);
        let probe = json!({"threadId":thread,"runId":queued["runId"],"timeoutMs":0});
        assert_eq!(
            call(&reader, "t3_thread_wait", probe.clone()).await,
            Err(super::MISSING)
        );
        assert_eq!(
            invoke(&shared, "t3_thread_wait", probe).await["status"],
            "queued"
        );
        invoke(
            &shared,
            "t3_pending_request",
            json!({"action":"respond","threadId":thread,"requestId":request,
            "answers":{"0":"A","1":["C"]}}),
        )
        .await;
        let handle = shared
            .engine
            .thread(thread.as_str().expect("id"))
            .expect("thread");
        let updates = handle.watch(None).expect("watch").pushes;
        while handle.read(|t| t.record().turn_count()) < 2 {
            updates.recv().await.expect("follow-up");
        }
        let previous = invoke(
            &shared,
            "t3_thread_wait",
            json!({"threadId":thread,"runId":started["runId"]}),
        )
        .await;
        assert_eq!(previous["status"], "completed");
        let follow = json!({"threadId":thread, "runId":started["runId"],
            "untilDelegatedWorkSettled":true, "timeoutMs":0});
        let ongoing = invoke(&shared, "t3_thread_wait", follow.clone()).await;
        assert_eq!(ongoing["runId"], started["runId"]);
        assert_eq!(ongoing["timedOut"], true);
        assert!(ongoing.get("resultRun").is_none());
        let active = invoke(
            &shared,
            "t3_thread_wait",
            json!({"threadId":thread,"runId":queued["runId"],"timeoutMs":1}),
        )
        .await;
        assert_eq!(active["timedOut"], true);
        assert_eq!(active["runId"], queued["runId"]);
        let mut wait = std::pin::pin!(invoke(
            &shared,
            "t3_thread_wait",
            json!({"threadId":thread,"runId":queued["runId"],"timeoutMs":45_000})
        ));
        assert!(futures_lite::future::poll_once(&mut wait).await.is_none());
        assert_eq!(invoke(&shared, "t3_queue", queue).await["items"], json!([]));
        assert!(call(&shared, "t3_queue", peek).await.is_err());
        let past = invoke(
            &shared,
            "t3_thread_interrupt",
            json!({"threadId":thread,"runId":started["runId"]}),
        )
        .await;
        assert_eq!(past["status"], "completed");
        let stop = json!({"threadId":thread,"runId":queued["runId"],"clientRequestId":"interrupt"});
        let stopped = invoke(&shared, "t3_thread_interrupt", stop.clone()).await;
        assert_eq!(stopped["status"], "interrupt_requested");
        assert_eq!(invoke(&shared, "t3_thread_interrupt", stop).await, stopped);
        let interrupted = wait.await;
        assert_eq!(interrupted["timedOut"], false);
        assert_eq!(interrupted["runId"], queued["runId"]);
        assert_eq!(interrupted["status"], "interrupted");
        let done = invoke(&shared, "t3_thread_wait", json!({"threadId":thread})).await;
        assert_eq!(done["status"], "interrupted");
        let mut settled = follow.clone();
        settled["timeoutMs"] = json!(5000);
        let result = invoke(&shared, "t3_thread_wait", settled).await;
        assert_eq!(result["timedOut"], false);
        assert_eq!(result["runId"], started["runId"]);
        assert_eq!(
            result["resultRun"],
            json!({"runId":done["runId"],"status":"interrupted"})
        );
        let delivered = invoke(&shared, "t3_thread_wait", settling).await;
        assert_eq!(delivered["runId"], queued["runId"]);
        assert_eq!(delivered["resultRun"]["runId"], done["runId"]);
        let result = invoke(&shared, "t3_thread_read", json!({"threadId":thread})).await;
        assert_eq!(result["thread"]["runCount"], 2);
        assert_eq!(result["items"][0]["creationSource"], "mcp");
        assert_eq!(result["items"][0]["createdBy"], "agent");

        let next = json!({"threadId":thread,"message":"approval","clientRequestId":"send"});
        assert!(call(&shared, "t3_thread_send", next.clone()).await.is_err());
        let fresh = invoke(&another, "t3_thread_send", next).await;
        assert_eq!(fresh["delivery"], "started");
        let forged = format!(
            "orbit:{}:queued:{}",
            thread.as_str().expect("thread id"),
            fresh["messageId"].as_str().expect("message id"),
        );
        assert_eq!(
            call(
                &another,
                "t3_thread_wait",
                json!({"threadId":thread,"runId":forged,"timeoutMs":0})
            )
            .await,
            Err(super::MISSING)
        );
        let waiting = invoke(
            &another,
            "t3_thread_wait",
            json!({"threadId":thread,"runId":fresh["runId"]}),
        )
        .await;
        assert_eq!(waiting["status"], "waiting");
        assert!(waiting.get("pendingQuestionRequestIds").is_none());
        let blocked = invoke(&another, "t3_thread_wait", follow).await;
        assert_eq!(blocked["timedOut"], false);
        assert!(blocked.get("resultRun").is_none());
        assert!(blocked.get("pendingQuestionRequestIds").is_none());
        let questions = invoke(
            &another,
            "t3_pending_request",
            json!({"action":"list","threadId":thread}),
        )
        .await;
        assert_eq!(questions["requestIds"], json!([]));
        let pending = invoke(
            &another,
            "t3_thread_read",
            json!({"threadId":thread,"view":"activity","limit":1}),
        )
        .await;
        assert_eq!(pending["items"][0]["type"], "approval_request");
        let permission = pending["items"][0]["itemId"]
            .as_str()
            .expect("item id")
            .strip_suffix(":item")
            .expect("request id");
        assert!(
            call(
                &another,
                "t3_pending_request",
                json!({"threadId":thread,"action":"respond","requestId":permission,
            "answers":{"0":"accept"}})
            )
            .await
            .is_err()
        );
        invoke(
            &another,
            "t3_thread_interrupt",
            json!({"threadId":thread,"runId":fresh["runId"]}),
        )
        .await;
    };
    block_on(scenario.or(async {
        async_io::Timer::after(Duration::from_secs(20)).await;
        panic!("gateway never reached the expected state");
    }));
    shared.engine.shutdown();
}

#[test]
fn configuration_changes_only_supervised_idle_threads_for_operators() {
    use globe_core::runtime::Permissions;

    let (_tmp, space, operator) = scripted_gateway("exit 1");
    let reader = Shared::new(operator.engine.clone(), space.id(), Access::default(), 0);
    let adopt = |permissions| {
        let mut record = Record::new(space.root.clone());
        record.permissions = permissions;
        record
            .session
            .import_exchange("First".into(), "Done".into());
        operator.engine.adopt(record, space.model.clone())
    };
    let target = adopt(Permissions::Manual);
    let other = adopt(Permissions::Bypass);
    let tool = "t3_thread_configure";
    let configure = |args| block_on(call(&operator, tool, args));
    let read = || block_on(invoke(&reader, tool, json!({"threadId":target.id()})));
    let original = read();
    let codex = json!({"instanceId":"codex","model":"default"});
    let request = json!({"threadId":target.id(),"modelSelection":codex,"clientRequestId":"choose"});
    assert!(block_on(call(&reader, tool, request.clone())).is_err());
    assert!(configure(json!({"threadId":other.id(),"modelSelection":codex})).is_err());
    for selection in [
        json!({"instanceId":"codex","model":"missing-model"}),
        json!({"instanceId":"orbitExternal","model":"default"}),
        json!({"instanceId":"codex","model":"default","extra":true}),
    ] {
        assert!(configure(json!({"threadId":target.id(),"modelSelection":selection})).is_err());
    }
    assert_eq!(read(), original);
    let result = configure(request.clone()).expect("operator can change the next model");
    assert_eq!(result["modelSelection"], codex);
    assert_eq!(read(), result);
    assert_eq!(result["runtimeMode"], original["runtimeMode"]);
    let reset = json!({"threadId":target.id(),"modelSelection":original["modelSelection"]});
    assert_eq!(configure(reset).expect("restore original"), original);
    assert_eq!(configure(request).expect("retry"), result);
    assert_eq!(read(), original);
    operator.engine.shutdown();
}

#[test]
fn outside_output_waits_belong_to_the_requesting_grant_and_launch_turn() {
    use globe_engine::engine::cli::{Command, Tool};
    use std::os::unix::net::UnixStream;
    let script = include_str!("../../tests/fixtures/provider.sh").replacen(
        "n=0",
        r#"n=0
while [ "$#" -gt 1 ] && [ "$1" != --mcp-config ]; do shift; done
cat "$2" >config"#,
        1,
    );
    let (_tmp, space, shared) = scripted_gateway_with_tools(&script, true);
    let other = Shared {
        gateway: Default::default(),
        ..shared.clone()
    };
    block_on(async {
        let mut launch = json!({"projectId":space.id(),"title":"Report","message":"inspect",
            "clientRequestId":"structured","outputSchema":{"type":"oops"}});
        assert!(
            call(&shared, "t3_thread_launch", launch.clone())
                .await
                .is_err()
        );
        launch["clientRequestId"] = json!("structured-valid");
        launch["outputSchema"] = json!({"type":"null"});
        let started = invoke(&shared, "t3_thread_launch", launch.clone()).await;
        let thread = shared
            .engine
            .thread(started["threadId"].as_str().unwrap())
            .unwrap();
        assert!(!thread.read(|t| t.shares_history()));
        assert_eq!(
            invoke(&shared, "t3_thread_launch", launch.clone()).await,
            started
        );
        launch["outputSchema"] = json!({"type":"number"});
        assert!(call(&shared, "t3_thread_launch", launch).await.is_err());
        let mut wait =
            json!({"threadId":started["threadId"],"runId":started["runId"],"timeoutMs":5_000});
        let finished = invoke(&shared, "t3_thread_wait", wait.clone()).await;
        assert_eq!(finished["status"], "completed");
        assert_eq!(finished["timedOut"], false);
        wait["untilOutput"] = json!(true);
        wait["timeoutMs"] = json!(0);
        let pending = invoke(&shared, "t3_thread_wait", wait.clone()).await;
        assert_eq!(pending["timedOut"], true);
        assert!(pending.get("output").is_none());
        assert_eq!(
            invoke(&other, "t3_thread_wait", wait.clone()).await,
            finished
        );
        let later = invoke(
            &shared,
            "t3_thread_send",
            json!({"threadId":started["threadId"],"message":"wait-for-release"}),
        )
        .await;
        let bridge: Value =
            serde_json::from_slice(&std::fs::read(space.root.join("config")).unwrap()).unwrap();
        let key = bridge["mcpServers"]["globe"]["env"]["GLOBE_SESSION"]
            .as_str()
            .unwrap();
        let submit = |data: &str| {
            std::thread::scope(|scope| {
                let (host, client) = UnixStream::pair().unwrap();
                let engine = &shared.engine;
                scope.spawn(move || {
                    engine.serve(host, "fixture").unwrap();
                });
                Command::Agent {
                    thread: started["threadId"].as_str().unwrap().into(),
                    key: key.into(),
                    tool: Box::new(Tool::T3SubmitOutput { json: data.into() }),
                }
                .request(client, "fixture".into())
            })
        };
        assert!(submit("42").is_err());
        submit("null").expect("submit a null result on the second turn");
        std::fs::create_dir(space.root.join("release")).unwrap();
        let later_wait = json!({"threadId":started["threadId"],"runId":later["runId"],"untilOutput":true,"timeoutMs":5000});
        assert_eq!(
            invoke(&shared, "t3_thread_wait", later_wait).await["timedOut"],
            false
        );
        let result = invoke(&shared, "t3_thread_wait", wait.clone()).await;
        assert_eq!(result["timedOut"], false);
        assert_eq!(result.get("output"), Some(&Value::Null));
        wait.as_object_mut().unwrap().remove("untilOutput");
        let ordinary = invoke(&shared, "t3_thread_wait", wait.clone()).await;
        assert_eq!(ordinary.get("output"), Some(&Value::Null));
        assert!(
            invoke(&other, "t3_thread_wait", wait)
                .await
                .get("output")
                .is_none()
        );
    });
    shared.engine.shutdown();
}

#[test]
fn linked_import_binds_a_reviewed_source_to_one_idle_copy() {
    let (profile, space, mut receiver) =
        scripted_gateway("#!/bin/sh\necho ran >> \"${0%/*}/started\"\nexit 1\n");
    let from = format!("orbit-{}", uuid::Uuid::new_v4());
    let mut input = json!({
        "source":{"environmentId":from, "threadId":uuid::Uuid::new_v4().to_string(), "handoffId":uuid::Uuid::new_v4().to_string()},
        "environmentId":receiver.environment,"projectId":space.id(),"title":"Build review",
        "continuationPrompt":"Review the release checklist.\nLeave a note.",
        "messages":[
            {"role":"user","text":"Have tests passed?","createdAt":"2026-01-03T01:00:00Z"},
            {"role":"assistant","text":"The desktop tests passed.","createdAt":"2026-01-03T01:01:00Z"}
        ]
    });
    let tool = "t3_thread_import";
    let offered = |s: &Shared| catalog(s).iter().any(|entry| entry["name"] == tool);
    assert!(!offered(&receiver));
    assert_eq!(
        block_on(call(&receiver, tool, input.clone())),
        Err(super::DENIED)
    );
    let session = std::sync::Arc::get_mut(&mut receiver.gateway).unwrap();
    session.import_from = Some(from.clone());
    assert!(offered(&receiver));
    assert!(
        catalog(&receiver)
            .iter()
            .any(|entry| entry["name"] == "t3_thread_send")
    );
    let mut patched = input.clone();
    let base = "123456abcdef";
    let diff = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n";
    patched["source"]["handoffId"] = json!(uuid::Uuid::new_v4());
    patched["gitPatch"] = json!({"base":base,"diff":diff});
    assert!(block_on(call(&receiver, tool, patched.clone())).is_err());
    let mut multiple = input.clone();
    let second = diff.replace("a.txt", "lib.txt").replace("new", "fixed");
    multiple["source"]["handoffId"] = json!(uuid::Uuid::new_v4());
    multiple["gitPatch"] = json!({"repositories":[
        {"repository":"primary","base":base,"diff":diff},
        {"repository":"lib.ui-2","base":"abcdef123456","diff":second}
    ]});
    assert_eq!(
        block_on(call(&receiver, tool, multiple.clone())),
        Err(super::DENIED)
    );
    let ordinary = catalog(&receiver);
    let import = ordinary.iter().find(|v| v["name"] == tool).unwrap();
    assert!(
        import["inputSchema"]["properties"]
            .get("gitPatch")
            .is_none()
    );
    let mut patches = Shared {
        gateway: Default::default(),
        ..receiver.clone()
    };
    let session = std::sync::Arc::get_mut(&mut patches.gateway).unwrap();
    session.import_from = Some(from.clone());
    session.receive_patches = true;
    let entries = catalog(&patches);
    assert!(!entries.iter().any(|e| matches!(
        e["name"].as_str(),
        Some("t3_thread_send" | "t3_thread_launch" | "t3_queue" | "t3_thread_force_stop")
    )));
    assert!(
        block_on(call(
            &patches,
            "orchestrator_capabilities",
            json!({"refresh":true})
        ))
        .is_err()
    );
    assert!(
        block_on(call(
            &patches,
            "t3_thread_launch",
            json!({"projectId":space.id(),"message":"must not run"})
        ))
        .is_err()
    );
    block_on(async {
        let describe = invoke(&patches, "t3_environment_read", json!({})).await;
        assert_eq!(describe["handoffPatch"], "draft");
        assert_eq!(describe["handoffRepositories"], "draft");
        let catalog = catalog(&patches);
        let definition = catalog.iter().find(|v| v["name"] == tool).unwrap();
        let shapes = &definition["inputSchema"]["properties"]["gitPatch"]["oneOf"];
        assert_eq!(shapes[0]["required"], json!(["base", "diff"]));
        let repositories = &shapes[1]["properties"]["repositories"];
        assert_eq!(repositories["minItems"], 2);
        assert_eq!(repositories["maxItems"], 4);
        for invalid in [
            Value::Null,
            json!({"base":"HEAD","diff":diff}),
            json!({"base":base,"diff":diff,"apply":true}),
            json!({"base":base,"diff":format!("{diff}+Bearer private")}),
            json!({"base":base,"diff":"unrelated"}),
        ] {
            let mut bad = patched.clone();
            bad["gitPatch"] = invalid;
            assert!(call(&patches, tool, bad).await.is_err());
        }
        let accepted = invoke(&patches, tool, patched.clone()).await;
        assert_eq!(accepted["created"], true);
        assert_eq!(
            invoke(&patches, tool, patched.clone()).await["created"],
            false
        );
        patched["gitPatch"]["diff"] = json!(diff.replace("new", "changed"));
        assert!(call(&patches, tool, patched).await.is_err());
        let handle = patches
            .engine
            .thread(accepted["threadId"].as_str().unwrap())
            .unwrap();
        handle.read(|thread|{
            assert_eq!(thread.record().draft, format!("Review the release checklist.\nLeave a note.\n\nProposed Git patch against {base} (not applied)\n\n{diff}"));
            assert!(thread.queue().is_empty() && thread.agent().is_none());
        });
        assert!(!space.root.join("a.txt").exists());
    });
    block_on(async {
        for (path, change) in [
            ("/repositories/0/repository", json!("other")),
            ("/repositories/1/repository", json!("/tmp/lib")),
            ("/repositories/1/repository", json!("primary")),
            ("/repositories/1/base", json!("HEAD")),
            (
                "/repositories/1",
                json!(["lib.ui-2", "abcdef123456", second]),
            ),
            ("/repositories/1/diff", json!("unrelated")),
            (
                "/repositories/1/diff",
                json!(format!("{second}+Bearer private\n")),
            ),
            (
                "/repositories/1/diff",
                json!(format!(
                    "{second}+{}\n",
                    "a".repeat(49_152 - second.len() - 2)
                )),
            ),
            (
                "/repositories/1",
                json!({"repository":"api","base":base,"diff":second,"apply":true}),
            ),
            (
                "/repositories",
                json!([{"repository":"primary","base":base,"diff":diff}]),
            ),
            (
                "",
                json!({"base":base,"diff":diff,"repositories":multiple["gitPatch"]["repositories"]}),
            ),
        ] {
            let mut bad = multiple.clone();
            *bad["gitPatch"].pointer_mut(path).unwrap() = change;
            assert_eq!(
                call(&patches, tool, bad).await,
                Err(super::INVALID),
                "{path}"
            );
        }
        let accepted = invoke(&patches, tool, multiple.clone()).await;
        assert_eq!(accepted["created"], true);
        assert_eq!(accepted.get("runId"), Some(&Value::Null));
        let retry = invoke(&patches, tool, multiple.clone()).await;
        assert_eq!(retry["threadId"], accepted["threadId"]);
        assert_eq!(retry["created"], false);
        multiple["gitPatch"]["repositories"][1]["diff"] = json!(second.replace("fixed", "changed"));
        assert!(call(&patches, tool, multiple).await.is_err());
        let handle = patches
            .engine
            .thread(accepted["threadId"].as_str().unwrap())
            .unwrap();
        handle.read(|thread| {
            assert_eq!(thread.record().draft, format!(
                "Review the release checklist.\nLeave a note.\n\n\
                 === Repository primary ===\nProposed Git patch against {base} (not applied)\n\n{diff}\n\
                 === Repository lib.ui-2 ===\nProposed Git patch against abcdef123456 (not applied)\n\n{second}"
            ));
            assert!(thread.queue().is_empty() && thread.agent().is_none());
        });
        assert!(!space.root.join("a.txt").exists());
        assert!(!space.root.join("lib.txt").exists());
        assert!(!space.root.join("lib.ui-2").exists());
    });
    for unlinked in [
        Shared {
            access: Access::default(),
            ..receiver.clone()
        },
        Shared {
            guest: true,
            ..receiver.clone()
        },
    ] {
        assert!(!offered(&unlinked));
        assert_eq!(
            block_on(call(&unlinked, tool, input.clone())),
            Err(super::DENIED)
        );
    }
    block_on(async {
        let descriptor = invoke(&receiver, "t3_environment_read", json!({})).await;
        assert_eq!(descriptor["handoffContinuation"], "draft");
        assert!(descriptor.get("handoffRepositories").is_none());
        assert_eq!(
            descriptor["handoff"],
            json!({"sourceEnvironmentId":from,"projectId":space.id()})
        );
        for (path, change) in [
            ("/source/environmentId", json!(receiver.environment)),
            ("/source/threadId", json!("wrong")),
            ("/projectId", json!("elsewhere")),
            ("/environmentId", json!(from)),
            ("/messages/1/role", json!("user")),
            ("/messages/0/createdAt", json!("today")),
            ("/messages/1/text", json!("Bearer private")),
            ("/messages/0/text", json!("Check /api/hooks/daily/private")),
            ("/messages", json!([])),
            ("/continuationPrompt", Value::Null),
            ("/continuationPrompt", json!("  ")),
            ("/continuationPrompt", json!("Bearer private")),
            (
                "/continuationPrompt",
                json!("Review /api/hooks/daily/private"),
            ),
            ("/continuationPrompt", json!({"text":"extra"})),
        ] {
            let mut wrong = input.clone();
            *wrong.pointer_mut(path).unwrap() = change;
            assert!(
                call(&receiver, tool, wrong).await.is_err(),
                "accepted {path}"
            );
        }
        for field in ["runtimeMode", "worktreePath", "modelSelection", "bundle"] {
            let mut wrong = input.clone();
            wrong[field] = json!("extra");
            assert!(call(&receiver, tool, wrong).await.is_err());
        }
        let accepted = invoke(&receiver, tool, input.clone()).await;
        assert_eq!(accepted["created"], true);
        assert_eq!(accepted["projectId"], space.id());
        assert_eq!(accepted.get("runId"), Some(&Value::Null));
        let again = invoke(&receiver, tool, input.clone()).await;
        assert_eq!(again["created"], false);
        assert_eq!(again["threadId"], accepted["threadId"]);
        let mut changed = input.clone();
        changed["continuationPrompt"] = json!("Send it now.");
        assert!(call(&receiver, tool, changed.clone()).await.is_err());
        changed
            .as_object_mut()
            .unwrap()
            .remove("continuationPrompt");
        assert!(call(&receiver, tool, changed).await.is_err());
        input["messages"][0]["text"] = json!("changed");
        assert!(call(&receiver, tool, input).await.is_err());
        let opened = invoke(
            &receiver,
            "t3_thread_read",
            json!({"threadId":accepted["threadId"]}),
        )
        .await;
        assert!(opened.to_string().contains("The desktop tests passed."));
        assert!(!opened.to_string().contains("Review the release checklist."));
        let handle = receiver
            .engine
            .thread(accepted["threadId"].as_str().unwrap())
            .unwrap();
        handle.read(|thread| {
            assert_eq!(
                thread.record().draft,
                "Review the release checklist.\nLeave a note."
            );
            assert!(thread.queue().is_empty() && thread.agent().is_none());
        });
    });
    receiver.engine.shutdown();
    assert!(!profile.path().join("started").exists());
}
