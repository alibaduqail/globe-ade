use super::*;
use crate::{
    engine::{
        Feed,
        cli::{DesktopAction, Reply, Tool},
    },
    history::Record,
};
use serde_json::{Value, json};
use std::os::unix::net::UnixStream;

impl Host {
    fn caller(&self, permissions: Permissions) -> (ThreadHandle, String) {
        let mut record = Record::new(self.engine.spaces()[0].root.clone());
        record.history_off = false;
        record.permissions = permissions;
        let thread = self.engine.adopt(record, Model::default());
        let key = self.start_caller(&thread);
        (thread, key)
    }

    fn start_caller(&self, thread: &ThreadHandle) -> String {
        let config = thread.read(|t| t.record().project.join("config"));
        if config.exists() {
            fs::remove_file(&config).unwrap();
        }
        let program = self.dir.path().join("caller");
        globe_testing::script(
            &program,
            r#"#!/bin/sh
set -eu
while [ "$#" -gt 1 ]; do
    if [ "$1" = --mcp-config ]; then
        cp "$2" config.temp
        mv config.temp config
        break
    fi
    shift
done
IFS= read -r line
printf '%s\n' '{"type":"system","subtype":"init","session_id":"test","model":"fixture","cwd":"/"}'
cat >/dev/null"#,
        );
        thread.use_program(program);
        let watch = thread.watch(None).unwrap();
        thread
            .desk(Desktop::Submit("Review my schedules".into()))
            .unwrap();
        block_on(
            async {
                while !config.exists()
                    || !thread.read(|t| {
                        t.record().session.info().is_some() && t.state() == ThreadState::Running
                    })
                {
                    watch.pushes.recv().await.unwrap();
                }
            }
            .or(async {
                Timer::after(Duration::from_secs(10)).await;
                panic!("caller stalled at {:?}", thread.state());
            }),
        );
        let config: Value = serde_json::from_slice(&fs::read(config).unwrap()).unwrap();
        config["mcpServers"]["globe"]["env"]["GLOBE_SESSION"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

fn call(thread: &ThreadHandle, key: &str, name: &str, args: Value) -> Result<Value, String> {
    let tool: Tool = serde_json::from_value(json!({"name":name,"arguments":args})).unwrap();
    let (peer, _provider) = UnixStream::pair().unwrap();
    let Reply::Tool(reply) = tool.run(thread, key, &Uuid::new_v4().to_string(), Some(&peer))?
    else {
        panic!("missing schedule tool reply")
    };
    Ok(reply)
}

fn review(
    host: &Host,
    perform: impl FnOnce() -> Result<Value, String> + Send,
    reply: impl FnOnce(&Engine, Value) -> Result<Value, String>,
) -> Result<Value, String> {
    let window = Engine::linked(None);
    window.set_spaces(host.engine.spaces());
    let feed = window.feed();
    let (near, far) = UnixStream::pair().unwrap();
    thread::scope(|scope| {
        let serving = scope.spawn(|| host.engine.serve(far, "test"));
        window.connect(near, "test").unwrap();
        let call = scope.spawn(perform);
        let request = block_on(
            async {
                while let Ok(event) = feed.recv().await {
                    if let Feed::DesktopTool {
                        id,
                        action: DesktopAction::Confirm(request),
                        ..
                    } = event
                    {
                        return Some((id, serde_json::to_value(request).unwrap()));
                    }
                }
                None
            }
            .or(async {
                Timer::after(Duration::from_secs(10)).await;
                None
            }),
        );
        if let Some((id, request)) = request {
            window.answer_desktop_tool(id, reply(&window, request));
        } else {
            window.shutdown();
            panic!("expected desktop review, got {:?}", call.join().unwrap());
        }
        let result = call.join().unwrap();
        window.shutdown();
        serving.join().unwrap().unwrap();
        result
    })
}

#[test]
fn list_scheduled_tasks_is_scoped_to_the_live_project_and_omits_prompts_by_default() {
    let host = Host::new(TEXT);
    let (thread, key) = host.caller(Permissions::Plan);
    let task = host.add(host.spec());
    let mut spaces = host.engine.spaces();
    let mut other = spaces[0].clone();
    fs::create_dir(host.dir.path().join("elsewhere")).unwrap();
    other.root = host.dir.path().join("elsewhere").canonicalize().unwrap();
    spaces.push(other.clone());
    host.engine.set_spaces(spaces);
    host.engine.load(&other.root, Model::default()).unwrap();
    let foreign = host.add(Spec {
        project: other.id(),
        title: "Other project".into(),
        ..host.spec()
    });
    let list = |args| call(&thread, &key, "list_scheduled_tasks", args);
    assert!(call(&thread, "stale", "list_scheduled_tasks", json!({})).is_err());
    assert!(list(json!({"projectId":other.id()})).is_err());
    assert_eq!(
        list(json!({"scheduledTaskId":foreign.id})).unwrap(),
        json!({"tasks":[]})
    );
    let first = list(json!({})).unwrap();
    assert_eq!(
        first,
        list(json!({"projectId": task.spec.project,"environmentId":"local"})).unwrap()
    );
    let rows = first["tasks"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["scheduledTaskId"], task.id);
    assert_eq!(
        rows[0]["schedule"],
        json!({"type":"once","runAt":"1970-01-01T00:00:00.01Z"})
    );
    assert!(rows[0].get("prompt").is_none());
    assert_eq!(
        list(json!({"scheduledTaskId":task.id})).unwrap()["tasks"][0]["prompt"],
        task.spec.prompt
    );
    host.engine.set_spaces(vec![other]);
    assert!(list(json!({})).is_err());
}

#[test]
fn widget_task_buttons_use_the_live_threads_project_and_never_run_on_save() {
    let host = Host::new(TEXT);
    let mut other = host.engine.spaces()[0].clone();
    other.root = host.dir.path().canonicalize().unwrap().join("other");
    fs::create_dir(&other.root).unwrap();
    let mut spaces = host.engine.spaces();
    spaces.push(other.clone());
    host.engine.set_spaces(spaces);
    host.engine.load(&other.root, Model::default()).unwrap();
    let local = host.add(host.spec());
    let foreign = host.add(Spec {
        project: other.id(),
        ..host.spec()
    });
    let (writer, key) = host.caller(Permissions::Manual);
    let set = |task: &Task| {
        call(
            &writer,
            &key,
            "t3_widget_set",
            json!({
                "title":"Checks","elements":[{"type":"row","items":[{
                    "type":"button","label":"Check","action":{"type":"runTask","scheduledTaskId":task.id}
                }]}]
            }),
        )
    };
    assert!(set(&foreign).is_err());
    let saved = set(&local).unwrap();
    assert_eq!(saved["widget"]["threadId"], writer.id());
    assert!(saved["placement"].as_str().unwrap().contains("sync"));
    assert!(host.list().iter().all(|task| task.history.is_empty()));
    let id = &saved["widget"]["id"];
    let mut record = Record::new(other.root.clone());
    record.permissions = Permissions::Manual;
    let guest = host.engine.adopt(record, Model::default());
    let other_key = host.start_caller(&guest);
    assert_eq!(
        call(&guest, &other_key, "t3_widget_list", json!({})).unwrap(),
        json!({"widgets":[]})
    );
    let replacement = json!({"id":id,"title":"Checks","elements":[{"type":"text","text":"Done"}]});
    let delete = json!({"id":id});
    for (tool, args) in [
        ("t3_widget_set", &replacement),
        ("t3_widget_delete", &delete),
    ] {
        assert!(call(&guest, &other_key, tool, args.clone()).is_err());
        assert!(call(&writer, &other_key, tool, args.clone()).is_err());
    }
    assert_eq!(
        call(&writer, &key, "t3_widget_list", json!({})).unwrap(),
        json!({"widgets":[saved["widget"]]})
    );
    let updated = call(&writer, &key, "t3_widget_set", replacement).unwrap();
    assert_eq!(updated["widget"]["id"], *id);
    assert_eq!(updated["widget"]["elements"][0]["text"], "Done");
    assert_eq!(
        call(&writer, &key, "t3_widget_delete", delete.clone()).unwrap(),
        delete
    );
    assert_eq!(
        call(&writer, &key, "t3_widget_list", json!({})).unwrap(),
        json!({"widgets":[]})
    );
    host.engine.set_spaces(vec![other]);
    assert!(set(&local).is_err());
}

#[test]
fn widget_writes_require_a_connected_caller_and_unchanged_modes_outside_plan() {
    let host = Host::new(TEXT);
    let (writer, key) = host.caller(Permissions::Manual);
    let input = json!({"title":"Ready","elements":[{"type":"text","text":"Yes"}]});
    let write: Tool = serde_json::from_value(json!({
        "name":"t3_widget_set","arguments":input
    }))
    .unwrap();
    let (peer, provider) = UnixStream::pair().unwrap();
    drop(provider);
    assert!(write.run(&writer, &key, "closed", Some(&peer)).is_err());
    let saved = call(&writer, &key, "t3_widget_set", input.clone()).unwrap();
    let delete = json!({"id":saved["widget"]["id"]});
    let side = writer.start_side_chat(Default::default()).unwrap();
    let side_key = host.start_caller(&side);
    assert!(call(&side, &side_key, "t3_widget_list", json!({})).is_err());
    assert!(call(&side, &side_key, "t3_widget_set", input.clone()).is_err());
    assert!(call(&side, &side_key, "t3_widget_delete", delete.clone()).is_err());
    let (planner, plan_key) = host.caller(Permissions::Plan);
    writer
        .desk(Desktop::ChangePermissionsAtTheComputer(Permissions::Bypass))
        .unwrap();
    for (thread, key) in [(&planner, &plan_key), (&writer, &key)] {
        assert!(call(thread, key, "t3_widget_set", input.clone()).is_err());
        assert!(call(thread, key, "t3_widget_delete", delete.clone()).is_err());
        assert_eq!(
            call(thread, key, "t3_widget_list", json!({})).unwrap(),
            json!({"widgets":[saved["widget"]]})
        );
    }
}

#[test]
fn delete_scheduled_task_needs_exact_review_and_replays_the_receipt_after_removal() {
    let host = Host::new(TEXT);
    let task = host.add(host.spec());
    let (thread, key) = host.caller(Permissions::Manual);
    let delete = |request: &str| {
        call(
            &thread,
            &key,
            "delete_scheduled_task",
            json!({"scheduledTaskId":task.id, "clientRequestId":request}),
        )
    };
    assert!(review(&host, || delete("declined"), |_, _| Err("Declined".into())).is_err());
    assert!(
        review(
            &host,
            || delete("wrong"),
            |_, _| Ok(json!({"approved":true}))
        )
        .is_err()
    );
    assert_eq!(host.list(), std::slice::from_ref(&task));
    assert!(
        review(
            &host,
            || delete("stale"),
            |_, request| {
                host.engine.schedule(task.change(Change::Pause)).unwrap();
                Ok(request)
            }
        )
        .is_err()
    );
    assert_eq!(host.list()[0].state, State::Paused);
    let spaces = host.engine.spaces();
    assert!(
        review(
            &host,
            || delete("project-closed"),
            |window, request| {
                window.set_spaces(Vec::new());
                Ok(request)
            }
        )
        .is_err()
    );
    host.engine.set_spaces(spaces);
    host.engine
        .load(&host.engine.spaces()[0].root, Model::default())
        .unwrap();
    assert_eq!(host.list()[0].state, State::Paused);
    let remove = || {
        call(
            &thread,
            &key,
            "delete_scheduled_task",
            json!({"scheduledTaskId":task.id}),
        )
    };
    let mut reviewed = Value::Null;
    let result = review(&host, remove, |_, request| {
        reviewed = request.clone();
        Ok(request)
    })
    .unwrap();
    assert_eq!(reviewed["action"], "Delete scheduled task");
    assert!(
        reviewed["details"]
            .as_str()
            .unwrap()
            .contains(&task.spec.title)
    );
    assert_eq!(result, json!({"scheduledTaskId":task.id,"deleted":true}));
    assert_eq!(remove().unwrap(), result);
    assert!(host.list().is_empty());
}

#[test]
fn run_scheduled_task_now_rechecks_authority_and_a_retry_delivers_one_extra_run() {
    let mut host = Host::new(TEXT);
    let task = host.add(Spec {
        schedule: Schedule::Interval { minutes: 30 },
        ..host.spec()
    });
    let args = json!({"taskId":task.id,"clientRequestId":"extra"});
    let run = |thread: &ThreadHandle, key: &str| {
        call(thread, key, "run_scheduled_task_now", args.clone())
    };
    for permission in [Permissions::Manual, Permissions::Plan] {
        let (thread, key) = host.caller(permission);
        let denied = run(&thread, &key).unwrap_err();
        if permission == Permissions::Manual {
            assert!(denied.contains("full access"));
        }
        if permission == Permissions::Plan {
            assert!(denied.contains("plan mode"));
            assert!(
                call(
                    &thread,
                    &key,
                    "delete_scheduled_task",
                    json!({"scheduledTaskId":task.id})
                )
                .unwrap_err()
                .contains("plan mode")
            );
        }
    }
    let (thread, key) = host.caller(Permissions::Bypass);
    assert!(
        review(
            &host,
            || run(&thread, &key),
            |_, request| {
                thread
                    .desk(Desktop::ChangePermissionsAtTheComputer(Permissions::Manual))
                    .unwrap();
                Ok(request)
            }
        )
        .is_err()
    );
    assert!(host.list()[0].history.is_empty());
    let (thread, key) = host.caller(Permissions::Bypass);
    let mut reviewed = Value::Null;
    let result = review(
        &host,
        || run(&thread, &key),
        |_, request| {
            reviewed = request.clone();
            Ok(request)
        },
    )
    .unwrap();
    assert_eq!(reviewed["action"], "Run scheduled task now");
    let details = reviewed["details"].as_str().unwrap();
    let model = host.engine.catalog().name(&task.spec.model);
    assert!(details.contains(&format!("Model: {model}\n")));
    assert!(details.contains(&task.spec.prompt));
    let extra = host.list().pop().unwrap();
    let started = host.wait_for(&extra, ThreadState::Done);
    assert_eq!(extra.state, task.state);
    assert_eq!(extra.history[0].due_ms, None);
    assert_eq!(result["threadId"], started.id());
    assert_eq!(result["taskId"], task.id);
    assert_eq!(result["runCount"], 1);
    assert_eq!(result["nextRunAt"], "1970-01-01T00:30:00Z");
    assert_eq!(host.run(1).history[0].status, Status::Completed);
    assert_eq!(run(&thread, &key).unwrap(), result);
    assert!(
        call(
            &thread,
            &key,
            "delete_scheduled_task",
            json!({"scheduledTaskId":task.id,"clientRequestId":"extra"})
        )
        .is_err()
    );
    host.restart();
    let resumed = host.engine.thread(thread.id()).unwrap();
    let _ = resumed.opened().recv_blocking();
    let key = host.start_caller(&resumed);
    assert_eq!(run(&resumed, &key).unwrap(), result);
    assert_eq!(host.list()[0].history.len(), 1);
    let sent = fs::read_to_string(host.dir.path().join("project/received")).unwrap();
    assert_eq!(sent.matches(&task.spec.prompt).count(), 1);
}
