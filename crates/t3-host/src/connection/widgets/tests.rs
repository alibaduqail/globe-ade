use crate::{
    Access, Shared,
    auth::{Grant, Store},
    connection,
    transport::Socket,
};
use async_io::{Async, Timer, block_on};
use async_tungstenite::tungstenite::{Message, protocol::Role};
use futures_lite::{FutureExt, StreamExt};
use globe_engine::{
    archive::Worker,
    engine::{Engine, Space, ThreadHandle},
    history::{Record, Visibility},
};
use serde_json::{Value, json};
use std::{fs, os::unix::net::UnixStream, sync::Arc, time::Duration};

struct Fixture {
    window: Engine,
    shared: Shared,
    writer: ThreadHandle,
    _dir: tempfile::TempDir,
}

fn operator() -> Access {
    Access {
        operate: true,
        ..Access::default()
    }
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let project = |name: &str| {
            let root = base.join(name);
            fs::create_dir(&root).unwrap();
            Space {
                root,
                name: name.into(),
                symbol: String::new(),
                colors: (0, 0),
                model: Default::default(),
                instructions: None,
            }
        };
        let shown = project("selected");
        let other = project("other");
        let window = Engine::new(Some(Worker::start(base.join("profile"))));
        window.set_spaces(vec![shown.clone(), other.clone()]);
        let writer = |space: &Space| {
            window.load(&space.root, space.model.clone()).unwrap();
            let mut record = Record::new(space.root.clone());
            record
                .session
                .import_exchange("Question".into(), "Answer".into());
            window.adopt(record, space.model.clone())
        };
        let hidden = writer(&other);
        let writer = writer(&shown);
        let engine = window.test_owner();
        engine
            .set_home_widget(&other.id(), hidden.id(), content("Private"))
            .unwrap();
        let shared = Shared::new(engine, shown.id(), operator(), 0);
        Self {
            window,
            shared,
            writer,
            _dir: dir,
        }
    }

    fn seed(&self) -> Value {
        self.shared
            .engine
            .set_home_widget(&self.shared.project, self.writer.id(), content("Today"))
            .unwrap()
    }

    fn session(&self, grant: Grant, test: impl AsyncFnOnce(&mut Client)) {
        let auth = Store::new([1; 32], operator());
        let code = auth.pairing_code(grant).unwrap();
        let token = auth.exchange(&code, None).ok().unwrap();
        let session = auth
            .authenticate(token["access_token"].as_str().unwrap())
            .unwrap();
        let ticket = auth.issue(session, None).unwrap();
        let session = auth
            .redeem(ticket["ticket"].as_str().unwrap(), None)
            .unwrap();
        let shared = Arc::new(self.shared.for_session(session));
        let (server, client) = UnixStream::pair().unwrap();
        block_on(async {
            let server =
                Socket::from_raw_socket(Box::new(Async::new(server).unwrap()), Role::Server, None)
                    .await;
            let socket =
                Socket::from_raw_socket(Box::new(Async::new(client).unwrap()), Role::Client, None)
                    .await;
            let mut client = Client(socket);
            test(&mut client)
                .or(async {
                    connection::run(shared, server).await;
                    panic!("widget RPC socket closed")
                })
                .or(async {
                    Timer::after(Duration::from_secs(10)).await;
                    panic!("widget RPC timed out")
                })
                .await;
        });
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.shared.reads.finish();
        self.window.shutdown();
    }
}

fn content(title: &str) -> Value {
    json!({"title":title,"elements":[
        {"type":"list","toggleable":true,"items":[{"text":"Ship","done":false}]},
        {"type":"counter","label":"Bugs","value":3}
    ]})
}

struct Client(Socket);

impl Client {
    async fn send(&mut self, frame: Value) {
        self.0.send(Message::text(frame.to_string())).await.unwrap();
    }

    async fn receive(&mut self) -> Value {
        let reply = self.0.next().await.unwrap().unwrap();
        serde_json::from_slice(&reply.into_data()).unwrap()
    }

    async fn exchange(&mut self, id: u32, frame: Value) -> Value {
        self.send(frame).await;
        let value = self.receive().await;
        assert_eq!(value["requestId"], id, "{value}");
        value
    }

    async fn call(&mut self, id: u32, tag: &str, payload: Value) -> Value {
        self.exchange(
            id,
            json!({"_tag":"Request","id":id,"tag":tag,"payload":payload}),
        )
        .await
    }

    async fn next_widgets(&mut self) -> Value {
        let reply = self.exchange(1, json!({"_tag":"Ack","requestId":1})).await;
        assert_eq!(reply["_tag"], "Chunk", "{reply}");
        reply["values"][0]["widgets"].clone()
    }
}

#[test]
fn a_read_only_pairing_sees_the_shared_project_but_a_guest_cannot_subscribe() {
    let fixture = Fixture::new();
    let widget = fixture.seed();
    fixture.session(Grant::Paired(Access::default()), async |client| {
        let reply = client.call(1, "homeWidgets.subscribe", json!({})).await;
        assert_eq!(
            reply,
            json!({"_tag":"Chunk","requestId":1,"values":[{"widgets":[widget]}]})
        );
    });
    fixture.session(Grant::Guest, async |client| {
        let reply = client.call(1, "homeWidgets.subscribe", json!({})).await;
        let error = &reply["exit"]["cause"][0]["error"];
        assert_eq!(error["_tag"], "EnvironmentAuthorizationError");
        assert_eq!(error["requiredScope"], "orchestration:read");
    });
}

#[test]
fn archiving_and_reopening_the_writer_refreshes_an_existing_subscription() {
    let fixture = Fixture::new();
    fixture.session(Grant::Paired(operator()), async |client| {
        let first = client.call(1, "homeWidgets.subscribe", json!({})).await;
        assert_eq!(first["values"], json!([{"widgets":[]}]));
        let widget = fixture.seed();
        assert_eq!(client.next_widgets().await, json!([widget]));
        fixture
            .writer
            .desk_with(|thread| thread.record_mut().visibility = Visibility::Archived);
        assert_eq!(client.next_widgets().await, json!([]));
        let hidden = client
            .call(2, "homeWidgets.applyEdits", edits(&widget))
            .await;
        assert_eq!(hidden["exit"]["value"], json!({"applied":0}));
        let denied = client
            .call(3, "homeWidgets.delete", json!({"id":widget["id"]}))
            .await;
        assert_eq!(
            denied["exit"]["cause"][0]["error"]["_tag"],
            "HomeWidgetError"
        );
        fixture
            .writer
            .desk_with(|thread| thread.record_mut().visibility = Visibility::Visible);
        assert_eq!(client.next_widgets().await, json!([widget]));
    });
}

#[test]
fn a_rewound_writer_only_reappears_once_it_has_a_turn_again() {
    let fixture = Fixture::new();
    let widget = fixture.seed();
    fixture.writer.desk_with(|thread| {
        let record = thread.record_mut();
        record.session = record.session.rewound_before(0);
        record.draft = "Retry".into();
        thread.saved(Err("Save failed before sending".into()));
    });
    fixture.session(Grant::Paired(Access::default()), async |client| {
        let first = client.call(1, "homeWidgets.subscribe", json!({})).await;
        assert_eq!(first["values"], json!([{"widgets":[]}]));
        fixture.writer.desk_with(|thread| {
            thread.saved(Ok(()));
            thread
                .record_mut()
                .session
                .import_exchange("Retry".into(), "Reply".into());
        });
        assert_eq!(client.next_widgets().await, json!([widget]));
    });
}

#[test]
fn concurrent_subscribers_get_the_latest_list_once_they_ack() {
    let fixture = Fixture::new();
    fixture.session(Grant::Paired(Access::default()), async |client| {
        let ids = 1_u64..=6;
        client.send(Value::Array(ids.clone().map(|id| {
            json!({"_tag":"Request","id":id,"tag":"homeWidgets.subscribe","payload":{}})
        }).collect())).await;
        let snapshots = async |client: &mut Client, expected: Value| {
            let mut pending: std::collections::HashSet<_> = ids.clone().collect();
            for _ in ids.clone() {
                let reply = client.receive().await;
                assert!(pending.remove(&reply["requestId"].as_u64().unwrap()));
                assert_eq!(reply["values"], json!([{"widgets":expected}]), "{reply}");
            }
        };
        snapshots(client, json!([])).await;
        let first = fixture.seed();
        let second = fixture.seed();
        client
            .send(Value::Array(
                ids.clone()
                    .map(|id| json!({"_tag":"Ack","requestId":id}))
                    .collect(),
            ))
            .await;
        snapshots(client, json!([second, first])).await;
    });
}

fn edits(widget: &Value) -> Value {
    json!({
        "id":widget["id"],
        "items":[{"element":0,"item":0,"text":"Ship","done":true}],
        "counters":[{"element":1,"label":"Bugs","value":2}]
    })
}

#[test]
fn widget_task_reply_distinguishes_creation_from_the_latest_run() {
    use globe_engine::engine::cli::schedules::{
        Destination, Run, Schedule, Spec, State, Status, Task,
    };

    let task = Task {
        id: uuid::Uuid::new_v4().to_string(),
        created_ms: Some(1_700_000_000_123),
        revision: 2,
        spec: Spec {
            title: "Review".into(),
            prompt: "Local instructions".into(),
            project: uuid::Uuid::new_v4().to_string(),
            model: Default::default(),
            destination: Destination::New {
                worktree: false,
                plan: false,
            },
            schedule: Schedule::Interval { minutes: 15 },
        },
        state: State::Paused,
        history: vec![Run {
            id: uuid::Uuid::new_v4().to_string(),
            started_ms: 1_700_000_060_456,
            due_ms: None,
            thread: None,
            status: Status::Running,
        }],
    };
    let reply = super::task_result(&task).unwrap();
    let row = &reply["task"];
    assert_eq!(row["createdAt"], "2023-11-14T22:13:20.123Z");
    assert_eq!(row["lastRunAt"], "2023-11-14T22:14:20.456Z");
    assert_eq!(row["updatedAt"], row["lastRunAt"]);
    assert_eq!(row["prompt"], "Private prompt");
}

#[test]
fn widget_changes_require_operate_even_when_the_listener_grants_it() {
    let fixture = Fixture::new();
    let widget = fixture.seed();
    for grant in [Grant::Paired(Access::default()), Grant::Guest] {
        fixture.session(grant, async |client| {
            for (tag, input) in [
                ("homeWidgets.applyEdits", edits(&widget)),
                ("homeWidgets.delete", json!({"id":widget["id"]})),
                (
                    "scheduledTasks.runNow",
                    json!({"id":"5cfca285-8dea-458c-8650-0488d3f64cf3"}),
                ),
            ] {
                let reply = client.call(2, tag, input).await;
                let error = &reply["exit"]["cause"][0]["error"];
                assert_eq!(error["_tag"], "EnvironmentAuthorizationError");
                assert_eq!(error["requiredScope"], "orchestration:operate");
            }
        });
    }
    fixture.session(Grant::Paired(operator()), async |client| {
        let reply = client.call(1, "homeWidgets.subscribe", json!({})).await;
        assert_eq!(reply["values"], json!([{"widgets":[widget]}]));
    });
}

#[test]
fn an_operator_receives_the_edited_version_and_deletion_after_ack() {
    let fixture = Fixture::new();
    let widget = fixture.seed();
    fixture.session(Grant::Paired(operator()), async |client| {
        let first = client.call(1, "homeWidgets.subscribe", json!({})).await;
        assert_eq!(first["values"], json!([{"widgets":[widget]}]));
        let reply = client
            .call(2, "homeWidgets.applyEdits", edits(&widget))
            .await;
        let edited = &reply["exit"]["value"];
        assert_eq!(edited["applied"], 2, "{reply}");
        assert!(edited["updatedAt"].as_str().unwrap() > widget["updatedAt"].as_str().unwrap());
        let changed = client.next_widgets().await;
        assert_eq!(changed[0]["updatedAt"], edited["updatedAt"]);
        assert_eq!(changed[0]["elements"][0]["items"][0]["done"], true);
        assert_eq!(changed[0]["elements"][1]["value"], 2);

        let id = json!({"id":widget["id"]});
        let deleted = client.call(3, "homeWidgets.delete", id.clone()).await;
        assert_eq!(deleted["exit"], json!({"_tag":"Success","value":id}));
        assert_eq!(client.next_widgets().await, json!([]));
        let stale = client
            .call(4, "homeWidgets.applyEdits", edits(&widget))
            .await;
        assert_eq!(stale["exit"]["value"], json!({"applied":0}));
        let missing = client.call(5, "homeWidgets.delete", id).await;
        assert_eq!(
            missing["exit"]["cause"][0]["error"]["_tag"],
            "HomeWidgetError"
        );
    });
}
