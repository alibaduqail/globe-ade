//! Temporary profiles and scripted providers only.
use crate::{Access, Fault, Shared, ids, uploads};
use async_io::{Timer, block_on};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use futures_lite::future::{FutureExt, poll_once, zip};
use globe_core::{
    runtime::{InteractionMode, Permissions},
    session::RequestId,
};
use globe_engine::{
    accounts::Provider,
    archive::Worker,
    engine::{Engine, Space, ThreadHandle},
    history::Record,
    models::Model,
    thread::{Action, State},
};
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use serde_json::{Value, json};
use std::{collections::HashMap, fs, future::Future, path::Path, time::Duration};
use uuid::Uuid;

const SCRIPT: &str = include_str!("../../tests/fixtures/provider.sh");

mod queue;
mod steering;

fn lease(engine: &Engine, space: &Space) -> Shared {
    Shared::new(
        engine.clone(),
        space.id(),
        Access {
            operate: true,
            ..Default::default()
        },
        0,
    )
}

async fn launch(engine: &Engine, space: &Space, payload: Value) -> Result<String, Fault> {
    super::launch(&lease(engine, space), space, payload).await
}

#[test]
fn shared_acp_only_allows_a_trusted_program_in_the_granted_project() {
    use globe_engine::models::LocalAgent;
    let host = Host::new();
    let path = host.dir.path().join("installed");
    globe_testing::script(&path, SCRIPT);
    let mut agent = LocalAgent::new(
        "Local".into(),
        path.clone(),
        vec!["host-only".into()],
        vec![],
    )
    .unwrap();
    agent.set_shared(true);
    let mut catalog = host.engine.models();
    catalog.set_local_agents(vec![agent]);
    host.engine.set_models(catalog);
    let mut shared = lease(&host.engine, &host.space);
    let listed = shared.providers().checked();
    let entry = listed
        .iter()
        .find(|p| p["driver"] == "acpRegistry")
        .unwrap();
    let wire = entry.to_string();
    assert!(!wire.contains("host-only") && !wire.contains(path.to_str().unwrap()));
    assert_eq!(entry["models"][0]["slug"], "default");
    let selection = json!({"instanceId":entry["instanceId"],"model":"default"});
    let mut payload = host.payload("do not send");
    payload["modelSelection"] = selection.clone();
    let submit = |shared: &Shared, body| block_on(super::launch(shared, &host.space, body));
    shared.access.operate = false;
    assert_eq!(submit(&shared, payload.clone()), Err(Fault::Denied));
    shared.access.operate = true;
    let mut forged = payload.clone();
    forged["projectId"] = json!("another");
    assert_eq!(submit(&shared, forged), Err(Fault::Missing));
    let mut forged = payload.clone();
    forged["modelSelection"]["command"] = json!("/bin/false");
    assert_eq!(submit(&shared, forged), Err(Fault::Unsupported));
    let mut forged = payload.clone();
    forged["runtimeMode"] = json!("full-access");
    assert_eq!(submit(&shared, forged), Err(Fault::Denied));
    let request = json!({"instanceId":entry["instanceId"],"cwd":host.space.root});
    let denied = |input: &Value| {
        shared.runtime_limits(&host.space, input)["limits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|limit| limit["mode"] == "approval-required")
    };
    assert!(!denied(&request));
    assert!(denied(
        &json!({"instanceId":entry["instanceId"],"cwd":host.dir.path()})
    ));
    fs::remove_file(&path).unwrap();
    let local = host.space.root.join("untrusted");
    globe_testing::script(&local, SCRIPT);
    std::os::unix::fs::symlink(local, &path).unwrap();
    assert!(denied(&request));
    assert_eq!(submit(&shared, payload), Err(Fault::Unsupported));
    assert!(host.engine.project_threads(&host.space).is_empty());
}

fn message_ids(record: &Record) -> HashMap<usize, String> {
    super::sent_messages(record)
        .into_iter()
        .filter_map(|((turn, followup), sent)| followup.is_none().then_some((turn, sent.id)))
        .collect()
}

async fn upload(shared: &Shared, thread: &str, message: &str) -> Value {
    upload_batch(shared, thread, message, None).await
}

async fn upload_batch(shared: &Shared, thread: &str, message: &str, file: Option<&[u8]>) -> Value {
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&[0; 4], 1, 1, ExtendedColorType::Rgba8)
        .unwrap();
    let mut request = json!({
        "threadId":thread,"messageId":message,
        "attachments":[{
            "type":"image","name":"view.png","mimeType":"image/png","sizeBytes":png.len(),
            "dataUrl":format!("data:image/png;base64,{}", BASE64_STANDARD.encode(png))
        }]
    });
    if let Some(bytes) = file {
        request["attachments"].as_array_mut().unwrap().push(json!({
            "type":"file","name":"prices.csv","mimeType":"application/octet-stream",
            "sizeBytes":bytes.len(),
            "dataUrl":format!("data:application/octet-stream;base64,{}", BASE64_STANDARD.encode(bytes))
        }));
    }
    let request = uploads::parse(&serde_json::to_vec(&request).unwrap()).unwrap();
    uploads::persist(shared, request).await.unwrap()["attachments"].take()
}

struct Host {
    engine: Engine,
    space: Space,
    dir: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        globe_testing::script(&dir.path().join("provider"), SCRIPT);
        let space = Space {
            root: root.canonicalize().unwrap(),
            name: "Test".into(),
            symbol: "T".into(),
            colors: (0, 0),
            model: Model::default(),
            instructions: None,
        };
        let engine = Self::open(dir.path(), &space);
        Self { engine, space, dir }
    }

    fn open(dir: &Path, space: &Space) -> Engine {
        let engine = Engine::new(Some(Worker::start(dir.join("profile"))));
        engine.use_program(dir.join("provider"));
        engine.set_spaces(vec![space.clone()]);
        engine.load(&space.root, space.model.clone()).unwrap();
        engine
    }

    fn restart(&mut self) {
        self.engine.shutdown();
        self.engine = Self::open(self.dir.path(), &self.space);
    }

    fn payload(&self, text: &str) -> Value {
        json!({
            "commandId":"new", "projectId":self.space.id(), "title":"First",
            "modelSelection":{"instanceId":"claudeAgent","model":"default"},
            "runtimeMode":"approval-required", "interactionMode":"default",
            "workspaceStrategy":{"type":"root"}, "creationSource":"web",
            "initialMessage":{"messageId":"first","text":text,"attachments":[]}
        })
    }

    async fn start(&self, text: &str) -> ThreadHandle {
        let id = launch(&self.engine, &self.space, self.payload(text))
            .await
            .unwrap();
        self.engine.thread(&id).unwrap()
    }

    async fn dispatch(&self, payload: Value) -> Result<(), Fault> {
        super::dispatch(&lease(&self.engine, &self.space), &self.space, payload).await
    }

    fn received(&self) -> Vec<Value> {
        fs::read_to_string(self.space.root.join("received"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

#[test]
fn a_copy_requires_its_exact_project_and_a_durable_receipt() {
    use globe_core::portable::{Exchange, ThreadCopy};
    let host = Host::new();
    let mut listener = lease(&host.engine, &host.space);
    let copy = ThreadCopy::select(
        "source",
        1,
        [Exchange {
            user: "Review this".into(),
            assistant: "Looks good".into(),
        }]
        .into_iter(),
    )
    .unwrap();
    let request =
        json!({"environmentId":listener.environment,"projectId":host.space.id(),"copy":copy});
    let send =
        |listener: &Shared, body| block_on(super::copy::import(listener, host.space.clone(), body));
    listener.access.operate = false;
    assert_eq!(send(&listener, request.clone()), Err(Fault::Denied));
    listener.access.operate = true;
    for key in ["projectId", "environmentId"] {
        let mut wrong = request.clone();
        wrong[key] = json!("another");
        assert_eq!(send(&listener, wrong), Err(Fault::Denied));
    }
    let mut hostile = request.clone();
    hostile["copy"]["turns"][0]["assistant"] = json!("Authorization: Bearer credential");
    assert_eq!(send(&listener, hostile), Err(Fault::Invalid));
    let mut injected = request.clone();
    injected["copy"]["turns"][0]["toolCall"] = json!("shell");
    assert_eq!(send(&listener, injected), Err(Fault::Invalid));
    let history = globe_engine::history::History::new(host.dir.path().join("profile"));
    let listing = history.list(&host.space.root).unwrap();
    assert!(listing.records.is_empty());
    globe_engine::saved_file::prepare(listing.folder.parent().unwrap(), |_| Ok(()))
        .unwrap()
        .persist_noclobber(&listing.folder)
        .unwrap();
    assert_eq!(send(&listener, request.clone()), Err(Fault::Unavailable));
    fs::remove_file(&listing.folder).unwrap();
    let saved = send(&listener, request.clone()).unwrap();
    assert_eq!(send(&listener, request).unwrap(), saved);
    assert_eq!(history.load(&host.space.root).unwrap().len(), 1);
    assert!(host.received().is_empty());
}

#[test]
fn copy_review_never_exports_another_project_or_an_opted_out_thread() {
    let host = Host::new();
    let mut listener = lease(&host.engine, &host.space);
    let seed = |project: &Path| {
        let mut record = Record::new(project.to_owned());
        record
            .session
            .import_exchange("Public question".into(), "Visible answer".into());
        record.sources.insert(0, Default::default());
        record
            .session
            .import_exchange("password=private-value".into(), "private-reply".into());
        record.sources.insert(1, Default::default());
        record.draft = "private-draft".into();
        host.engine.adopt(record, Default::default())
    };
    let good = seed(&host.space.root);
    let hidden = seed(host.dir.path());
    let read = |listener: &Shared, thread: &ThreadHandle| {
        let request = json!({"environmentId":listener.environment,"projectId":host.space.id(),"threadId":thread.id()});
        block_on(super::copy::review(listener, host.space.clone(), request))
    };
    assert_eq!(read(&listener, &good), Err(Fault::Denied));
    good.desk(Action::SetHistory {
        index: 1,
        enabled: true,
    })
    .unwrap();
    listener.access.operate = false;
    assert_eq!(read(&listener, &good), Err(Fault::Denied));
    listener.access.operate = true;
    assert_eq!(read(&listener, &hidden), Err(Fault::Missing));
    let review = read(&listener, &good).unwrap();
    assert_eq!(review["copy"]["turns"][0]["assistant"], "Visible answer");
    assert!(!review.to_string().contains("private-"));
    good.desk(Action::SetHistory {
        index: 1,
        enabled: false,
    })
    .unwrap();
    assert_eq!(read(&listener, &good), Err(Fault::Denied));
}

fn send(thread: &ThreadHandle, command: &str, text: &str) -> Value {
    json!({"type":"message.dispatch","threadId":thread.id(),"commandId":command,
        "messageId":format!("msg-{command}"),"text":text,"attachments":[],
        "createdBy":"user","creationSource":"web","deliveryIntent":"auto",
        "dispatchMode":{"type":"start_immediately"}})
}

fn queue(thread: &ThreadHandle, command: &str, text: &str) -> Value {
    let mut payload = send(thread, command, text);
    payload.as_object_mut().unwrap().remove("deliveryIntent");
    payload["dispatchMode"] = json!({"type":"queue_after_active"});
    payload
}

#[test]
fn a_restart_is_scoped_to_one_running_turn_and_one_durable_message() {
    run(async {
        let mut host = Host::new();
        let thread = host.start("blocked").await;
        let wake = thread.wake();
        while thread.read(|current| current.record().session.info().is_none()) {
            wake.recv().await.unwrap();
        }
        let restart = |command: &str, turn: usize| {
            let mut payload = send(&thread, command, "instead");
            payload["dispatchMode"] =
                json!({"type":"restart_active","targetRunId":ids::run(thread.id(), turn)});
            payload["deliveryIntent"] = json!("restart");
            payload
        };
        let request = restart("replace", 0);
        let mut denied = lease(&host.engine, &host.space);
        denied.access.operate = false;
        assert_eq!(
            super::dispatch(&denied, &host.space, request.clone()).await,
            Err(Fault::Denied)
        );
        assert_eq!(
            host.dispatch(restart("wrong-run", 1)).await,
            Err(Fault::Stale)
        );
        let mut wrong = restart("wrong-mode", 0);
        wrong["deliveryIntent"] = json!("steer");
        assert_eq!(host.dispatch(wrong).await, Err(Fault::Unsupported));
        assert_eq!(host.received().len(), 1);
        let (first, retry) = zip(
            host.dispatch(request.clone()),
            host.dispatch(request.clone()),
        )
        .await;
        assert_eq!((first, retry), (Ok(()), Ok(())));
        until(&thread, State::Done).await;
        assert_eq!(message_ids(&thread.record())[&1], "msg-replace");
        assert_eq!(host.dispatch(restart("late", 0)).await, Err(Fault::Stale));
        host.restart();
        assert_eq!(host.dispatch(request.clone()).await, Ok(()));
        assert_eq!(
            super::dispatch(&denied, &host.space, request.clone()).await,
            Err(Fault::Denied)
        );
        let mut changed = request.clone();
        changed["text"] = json!("another message");
        assert_eq!(host.dispatch(changed).await, Err(Fault::Stale));
        assert_eq!(
            host.dispatch(restart("new-command", 0)).await,
            Err(Fault::Stale)
        );
        let received = host.received();
        assert_eq!(received.len(), 3);
        assert_eq!(received[1]["request"]["subtype"], "interrupt");
        assert!(received[2].to_string().contains("instead"));
    });
}

async fn reject_conflicts(host: &Host, queued: &Value) {
    for (field, value) in [
        ("text", json!("replacement")),
        ("commandId", json!("different-command")),
        ("messageId", json!("different-message")),
        ("dispatchMode", json!({"type":"start_immediately"})),
    ] {
        let mut conflict = queued.clone();
        conflict[field] = value;
        assert_eq!(host.dispatch(conflict).await, Err(Fault::Stale), "{field}");
    }
}

fn respond(thread: &ThreadHandle, turn: usize, command: &str) -> Value {
    let run = ids::run(thread.id(), turn);
    let request = thread.read(|current| {
        current.record().session.requests().first().map_or_else(
            || ids::request(&run, &RequestId::new("offered")),
            |request| ids::live_request(&run, request),
        )
    });
    json!({"type":"runtime-request.respond","threadId":thread.id(),"commandId":command,
           "requestId":request})
}

fn run(test: impl Future<Output = ()>) {
    block_on(test.or(async {
        Timer::after(Duration::from_secs(15)).await;
        panic!("scripted provider failed to reach the expected state")
    }));
}

async fn until(thread: &ThreadHandle, state: State) {
    let wake = thread.wake();
    while thread.state() != state {
        wake.recv().await.unwrap();
    }
}

#[test]
fn invalid_launch_cannot_create_a_thread_or_change_the_project() {
    run(async {
        let host = Host::new();
        host.engine.set_thread_groups_enabled(true);
        for (field, value) in [
            ("group", Value::Null),
            ("group", json!(["qa", "QA"])),
            ("group", json!({"id":"bad id","name":"QA"})),
            ("group", json!({"id":"qa","name":"QA","icon":null})),
            (
                "group",
                json!({"id":"qa","name":"QA","icon":{"kind":"lucide","name":"bug","color":"navy"}}),
            ),
            ("runtimeMode", json!("full-access")),
            ("runtimeMode", json!("auto-accept-edits")),
            ("interactionMode", json!("auto")),
            (
                "workspaceStrategy",
                json!({"type":"worktree","baseRef":"next"}),
            ),
            ("workspaceStrategy", json!({"type":"root","branch":"main"})),
            (
                "workspaceStrategy",
                json!({"type":"worktree","baseRef":"--help"}),
            ),
            (
                "workspaceStrategy",
                json!({"type":"worktree","baseRef":"HEAD~1"}),
            ),
            (
                "workspaceStrategy",
                json!({"type":"worktree","baseRef":"../main"}),
            ),
            (
                "workspaceStrategy",
                json!({"type":"worktree","baseRef":null}),
            ),
            (
                "workspaceStrategy",
                json!({"type":"worktree","baseRef":"HEAD","startFromOrigin":true}),
            ),
            ("workspaceStrategy", json!({"type":"root","path":"/other"})),
            ("projectId", json!("another")),
            ("threadId", json!("existing")),
            (
                "modelSelection",
                json!({"instanceId":"codex","model":"default","options":{"effort":"high"}}),
            ),
            (
                "initialMessage",
                json!({"text":" \n/logout","attachments":[]}),
            ),
            (
                "initialMessage",
                json!({"text":"hi","attachments":[{"type":"image"}]}),
            ),
            (
                "initialMessage",
                json!({"text":"hi","attachments":[],"messageId":"orbit:internal"}),
            ),
            ("initialMessage", json!({"text":" ","attachments":[]})),
        ] {
            let mut request = host.payload("hello");
            request[field] = value;
            assert!(
                launch(&host.engine, &host.space, request).await.is_err(),
                "{field}"
            );
        }
        assert!(host.engine.watch_threads().threads.is_empty());
        assert!(host.received().is_empty());
    });
}

#[test]
fn image_receipts_survive_a_restart_without_reusing_the_upload() {
    run(async {
        let mut host = Host::new();
        let shared = lease(&host.engine, &host.space);
        let correlation = Uuid::new_v4().to_string();
        let mut request = host.payload("");
        request["threadId"] = json!(correlation);
        request["initialMessage"]["attachments"] = upload(&shared, &correlation, "first").await;
        let mut invalid = request.clone();
        invalid["group"] = json!({"id":"qa","name":"QA"});
        assert_eq!(
            super::launch(&shared, &host.space, invalid).await,
            Err(Fault::Stale)
        );
        let mut invalid = request.clone();
        invalid["initialMessage"]["attachments"][0]["name"] = json!("substitute.png");
        assert!(super::launch(&shared, &host.space, invalid).await.is_err());
        let mut invalid = request.clone();
        invalid["initialMessage"]["text"] = json!(" /logout");
        assert_eq!(
            super::launch(&shared, &host.space, invalid).await,
            Err(Fault::Denied)
        );
        assert!(host.engine.watch_threads().threads.is_empty());
        let id = super::launch(&shared, &host.space, request.clone())
            .await
            .unwrap();
        assert_eq!(id, correlation);
        let thread = host.engine.thread(&id).unwrap();
        until(&thread, State::Done).await;
        let mut follow = send(&thread, "next", "Compare");
        let data = b"product,price\nshoe,22";
        follow["attachments"] = upload_batch(&shared, &id, "msg-next", Some(data)).await;
        super::dispatch(&shared, &host.space, follow.clone())
            .await
            .unwrap();
        until(&thread, State::Done).await;
        shared.reads.finish();
        drop(shared);
        host.restart();
        assert_eq!(
            launch(&host.engine, &host.space, request.clone()).await,
            Ok(id.clone())
        );
        assert_eq!(host.dispatch(follow.clone()).await, Ok(()));
        request["threadId"] = json!(Uuid::new_v4().to_string());
        assert!(launch(&host.engine, &host.space, request).await.is_err());
        follow["attachments"][0]["sizeBytes"] = json!(1);
        assert!(host.dispatch(follow).await.is_err());
        assert_eq!(host.received().len(), 2);
        let turns = host.engine.thread(&id).unwrap().record();
        assert_eq!(turns.session.turns().len(), 2);
        let [first, second] = turns.session.turns() else {
            unreachable!()
        };
        assert_eq!(first.pictures.len(), 1);
        assert_eq!(second.pictures.len(), 2);
        assert_eq!(second.prompt.as_deref(), Some("Compare"));
        let folder = host
            .engine
            .thread(&id)
            .unwrap()
            .read(|thread| thread.pictures_folder().unwrap());
        assert_eq!(second.pictures[1].document_bytes(&folder).unwrap(), data);
        assert!(
            host.received()[1]
                .to_string()
                .contains(&second.pictures[1].file)
        );
    });
}

#[test]
fn a_registered_followup_cannot_launch_or_queue_after_a_permission_change() {
    run(async {
        let host = Host::new();
        let thread = host.start("approval").await;
        until(&thread, State::Waiting).await;
        let shared = lease(&host.engine, &host.space);
        let mut queued = queue(&thread, "next", "");
        queued["attachments"] = upload(&shared, thread.id(), "msg-next").await;
        let mut launch = host.payload("");
        launch["commandId"] = json!("other");
        launch["threadId"] = json!(thread.id());
        launch["initialMessage"]["messageId"] = json!("msg-next");
        launch["initialMessage"]["attachments"] = queued["attachments"].clone();
        assert_eq!(
            super::launch(&shared, &host.space, launch).await,
            Err(Fault::Invalid)
        );
        thread
            .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
            .unwrap();
        assert_eq!(
            super::dispatch(&shared, &host.space, queued).await,
            Err(Fault::Stale)
        );
        shared.reads.finish();
        assert!(thread.queue().is_empty());
        assert_eq!(host.engine.watch_threads().threads.len(), 1);
        assert_eq!(host.received().len(), 1);
    });
}

#[test]
fn a_grouped_launch_is_refused_when_the_host_has_turned_topics_off() {
    run(async {
        let host = Host::new();
        let mut request = host.payload("do not start");
        request["group"] = json!({"id":"qa","name":"QA"});
        assert_eq!(
            launch(&host.engine, &host.space, request).await,
            Err(Fault::Stale)
        );
        assert!(host.engine.project_threads(&host.space).is_empty());
    });
}

#[test]
fn a_grouped_launch_survives_restart_and_retries_respect_leaving() {
    run(async {
        let mut host = Host::new();
        let root = host.space.root.clone();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("/usr/bin/git")
                .current_dir(&root)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        git(&["init", "--quiet", "--template=", "-b", "original"]);
        git(&["commit", "--allow-empty", "-qm", "base"]);
        let submit = async |host: &Host, payload: Value| {
            let mut shared = lease(&host.engine, &host.space);
            shared.access.files = true;
            super::launch(&shared, &host.space, payload).await
        };
        let id = Uuid::new_v4().to_string();
        let group =
            json!({"id":"qa","name":"QA","icon":{"kind":"lucide","name":"bug","color":"blue"}});
        let mut request = host.payload("first prompt");
        request["threadId"] = json!(id);
        request["generateTitle"] = json!(true);
        request["group"] = group.clone();
        request["workspaceStrategy"]["branch"] = json!("original");
        host.engine.set_thread_groups_enabled(true);
        let membership = |host: &Host| {
            let handle = host.engine.thread(&id).unwrap();
            crate::projection::shell(&handle, &host.space).unwrap()["group"].clone()
        };

        assert_eq!(submit(&host, request.clone()).await.unwrap(), id);
        until(&host.engine.thread(&id).unwrap(), State::Done).await;
        assert_eq!(membership(&host), group);
        host.restart();
        assert_eq!(membership(&host), Value::Null);
        host.engine.set_thread_groups_enabled(true);
        assert_eq!(membership(&host), group);

        host.dispatch(json!({
            "type":"thread.group.set","commandId":"leave","threadId":id,
            "group":null,"expectedGroup":group
        }))
        .await
        .unwrap();
        git(&["branch", "-m", "renamed"]);
        host.restart();
        assert_eq!(submit(&host, request.clone()).await, Ok(id.clone()));
        host.engine.set_thread_groups_enabled(true);
        assert_eq!(submit(&host, request.clone()).await.unwrap(), id);
        assert_eq!(membership(&host), Value::Null);
        git(&["branch", "-m", "original"]);
        request["group"]["name"] = json!("Renamed");
        assert_eq!(submit(&host, request).await, Err(Fault::Stale));
        assert_eq!(host.received().len(), 1);
    });
}

#[test]
fn durable_launch_and_send_reject_conflicts_even_after_restarting() {
    run(async {
        let mut host = Host::new();
        let mut request = host.payload("first prompt");
        request["interactionMode"] = json!("plan");
        let (first, second) = zip(
            launch(&host.engine, &host.space, request.clone()),
            launch(&host.engine, &host.space, request.clone()),
        )
        .await;
        let id = first.unwrap();
        assert_eq!(second.unwrap(), id);
        let handle = host.engine.thread(&id).unwrap();
        until(&handle, State::Done).await;
        assert_eq!(handle.record().interaction, InteractionMode::Plan);
        assert_eq!(handle.record().permissions, Permissions::Manual);
        let follow = send(&handle, "send", "next prompt");
        let (a, b) = zip(host.dispatch(follow.clone()), host.dispatch(follow.clone())).await;
        assert_eq!((a, b), (Ok(()), Ok(())));
        until(&handle, State::Done).await;
        host.restart();
        assert_eq!(
            launch(&host.engine, &host.space, request.clone())
                .await
                .unwrap(),
            id
        );
        assert_eq!(host.dispatch(follow.clone()).await, Ok(()));
        request["initialMessage"]["text"] = json!("changed");
        assert_eq!(
            launch(&host.engine, &host.space, request).await,
            Err(Fault::Stale)
        );
        for (field, value) in [
            ("text", "replacement"),
            ("commandId", "new command"),
            ("messageId", "new message"),
        ] {
            let mut conflict = follow.clone();
            conflict[field] = json!(value);
            assert_eq!(host.dispatch(conflict).await, Err(Fault::Stale));
        }
        let record = host.engine.thread(&id).unwrap().record();
        assert_eq!(record.session.turns().len(), 2);
        let messages = message_ids(&record);
        assert_eq!(messages[&0], "first");
        assert_eq!(messages[&1], "msg-send");
        assert_eq!(host.received().len(), 2);
        assert_eq!(host.engine.watch_threads().threads.len(), 1);
    });
}

#[test]
fn immediate_send_cannot_queue_switch_models_or_use_elevated_permissions() {
    run(async {
        let host = Host::new();
        let thread = host.start("blocked").await;
        assert_eq!(
            host.dispatch(send(&thread, "active", "later")).await,
            Err(Fault::Busy)
        );
        let mut steer = send(&thread, "steer", "later");
        steer["dispatchMode"] = json!({"type":"steer_active"});
        assert_eq!(host.dispatch(steer).await, Err(Fault::Unsupported));
        let mut interrupt = json!({"type":"run.interrupt","commandId":"stale","threadId":thread.id(),
            "runId":ids::run(thread.id(),1),"holdQueue":true});
        assert_eq!(host.dispatch(interrupt.clone()).await, Err(Fault::Stale));
        interrupt["runId"] = json!(ids::run(thread.id(), 0));
        interrupt["commandId"] = json!("interrupt");
        host.dispatch(interrupt).await.unwrap();
        until(&thread, State::Stopped).await;
        assert_eq!(
            host.dispatch(send(&thread, "slash", " /logout")).await,
            Err(Fault::Denied)
        );
        let mut switched = send(&thread, "switch", "later");
        switched["modelSelection"] = json!({"instanceId":"codex","model":"default"});
        assert_eq!(host.dispatch(switched).await, Err(Fault::Stale));
        thread
            .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
            .unwrap();
        assert_eq!(
            host.dispatch(send(&thread, "elevated", "later")).await,
            Err(Fault::Stale)
        );
        thread
            .desk(Action::ChangePermissionsAtTheComputer(Permissions::Manual))
            .unwrap();
        host.engine.set_spaces(vec![]);
        assert_eq!(
            host.dispatch(send(&thread, "removed", "later")).await,
            Err(Fault::Missing)
        );
        assert!(thread.queue().is_empty());
        assert_eq!(host.received().len(), 2);
    });
}

#[test]
fn an_immediate_followup_does_not_consume_matching_local_draft_text() {
    run(async {
        let mut host = Host::new();
        let thread = host.start("First").await;
        until(&thread, State::Done).await;
        assert!(thread.record().draft.is_empty());
        thread.desk(Action::KeepDraft("Same text".into())).unwrap();
        host.dispatch(send(&thread, "follow", "Same text"))
            .await
            .unwrap();
        until(&thread, State::Done).await;
        assert_eq!(thread.record().draft, "Same text");
        host.restart();
        assert_eq!(
            host.engine.thread(thread.id()).unwrap().record().draft,
            "Same text"
        );
    });
}

#[test]
fn explicit_queue_drains_once_in_order_and_preserves_the_desktop_draft() {
    run(async {
        let mut host = Host::new();
        let thread = host.start("approval").await;
        until(&thread, State::Waiting).await;
        thread
            .desk(Action::Enqueue("first in line".into()))
            .unwrap();
        thread.desk(Action::KeepDraft("same words".into())).unwrap();
        let mut queued = queue(&thread, "next", "same words");
        queued["modelSelection"] = json!({"instanceId":"claudeAgent","model":"default"});
        let (first, retry) =
            zip(host.dispatch(queued.clone()), host.dispatch(queued.clone())).await;
        assert_eq!((first, retry), (Ok(()), Ok(())));
        reject_conflicts(&host, &queued).await;
        let mut last = queue(&thread, "last", "final message");
        last["explicitQueue"] = json!(true);
        last["deliveryIntent"] = json!("auto");
        host.dispatch(last.clone()).await.unwrap();
        assert_eq!(thread.queue().len(), 3);
        assert_eq!(thread.record().draft, "same words");
        assert_eq!(message_ids(&thread.record()).len(), 1);
        assert_eq!(host.received().len(), 1);

        let mut finish = respond(&thread, 0, "finish");
        finish["decision"] = json!("accept");
        host.dispatch(finish).await.unwrap();
        until(&thread, State::Done).await;
        assert!(thread.queue().is_empty());
        let record = thread.record();
        assert_eq!(record.draft, "same words");
        let messages = message_ids(&record);
        assert!(!messages.contains_key(&1));
        assert_eq!(messages[&2], "msg-next");
        assert_eq!(messages[&3], "msg-last");
        assert_eq!(host.dispatch(queued.clone()).await, Ok(()));
        host.restart();
        assert_eq!(host.dispatch(queued.clone()).await, Ok(()));
        assert_eq!(host.dispatch(last).await, Ok(()));
        reject_conflicts(&host, &queued).await;
        let saved = host.engine.thread(thread.id()).unwrap().record();
        assert_eq!(message_ids(&saved), messages);
        assert_eq!(saved.draft, "same words");
        let received = host.received();
        assert_eq!(received.len(), 5);
        assert_eq!(received[2]["message"]["content"], "first in line");
        assert_eq!(received[3]["message"]["content"], "same words");
        assert_eq!(received[4]["message"]["content"], "final message");
    });
}

#[test]
fn refused_commands_and_local_cancellation_cannot_release_a_queued_identity() {
    run(async {
        let mut host = Host::new();
        let thread = host.start("approval").await;
        until(&thread, State::Waiting).await;
        let queued = queue(&thread, "next", "cancel me");
        host.dispatch(queued.clone()).await.unwrap();
        // Refused commands rotate out of the engine's recent receipts.
        for number in 0..257 {
            let immediate = send(&thread, &format!("busy-{number}"), "busy");
            assert_eq!(host.dispatch(immediate).await, Err(Fault::Busy));
        }
        host.dispatch(queued.clone()).await.unwrap();
        assert_eq!(thread.queue().len(), 1);
        let number = thread.queue().previews().next().unwrap().0;
        thread.desk(Action::RemoveQueued(number)).unwrap();
        host.restart();
        host.dispatch(queued.clone()).await.unwrap();
        reject_conflicts(&host, &queued).await;
        let reopened = host.engine.thread(thread.id()).unwrap();
        assert!(reopened.queue().is_empty());
        assert_eq!(reopened.record().session.turns().len(), 1);
        assert_eq!(message_ids(&reopened.record()).len(), 1);
    });
}

#[test]
fn reconciliation_without_a_receipt_never_submits_a_prompt() {
    use super::Attempt::Reconcile;

    run(async {
        let host = Host::new();
        let shared = lease(&host.engine, &host.space);
        let initial = host.payload("first");
        assert_eq!(
            super::launch_request(&shared, &host.space, initial, Reconcile).await,
            Err(Fault::Unknown)
        );
        assert!(host.engine.watch_threads().threads.is_empty());
        let thread = host.start("first").await;
        until(&thread, State::Done).await;
        let follow = send(&thread, "next", "do not send");
        assert_eq!(
            super::dispatch_request(&shared, &host.space, follow, Reconcile).await,
            Err(Fault::Unknown)
        );
        assert_eq!(thread.record().session.turns().len(), 1);
        assert_eq!(host.received().len(), 1);
    });
}

#[test]
fn interrupted_socket_retry_confirms_the_queued_message_once() {
    use crate::transport::Socket;
    use async_io::Async;
    use async_tungstenite::tungstenite::{Message, protocol::Role};
    use futures_lite::StreamExt;
    use std::{os::unix::net::UnixStream, sync::Arc};

    run(async {
        let host = Host::new();
        let thread = host.start("approval").await;
        until(&thread, State::Waiting).await;
        let saving = host.engine.hold_steps();
        let shared = Arc::new(lease(&host.engine, &host.space));
        let (server, client) = UnixStream::pair().unwrap();
        let server =
            Socket::from_raw_socket(Box::new(Async::new(server).unwrap()), Role::Server, None)
                .await;
        let mut client =
            Socket::from_raw_socket(Box::new(Async::new(client).unwrap()), Role::Client, None)
                .await;
        let queued = queue(&thread, "next", "send this once");
        let request = |id, payload: &Value| {
            json!({
                "_tag":"Request","id":id,"tag":"orchestration.dispatchCommand","payload":payload
            })
        };
        client
            .send(Message::text(request(1, &queued).to_string()))
            .await
            .unwrap();
        async {
            let mut exchange = async |frame: Value| -> Value {
                client.send(Message::text(frame.to_string())).await.unwrap();
                let reply = client.next().await.unwrap().unwrap();
                serde_json::from_slice(&reply.into_data()).unwrap()
            };
            let cancelled = exchange(json!({"_tag":"Interrupt","requestId":1})).await;
            assert_eq!(cancelled["exit"]["cause"][0]["_tag"], "Interrupt");
            assert_eq!(thread.queue().len(), 1);
            let mut changed = queued.clone();
            changed["text"] = json!("replacement");
            let conflict = exchange(request(2, &changed)).await;
            assert_eq!(conflict["exit"]["_tag"], "Failure");
            drop(saving);
            let recovered = exchange(request(3, &queued)).await;
            assert_eq!(recovered["exit"]["_tag"], "Success", "{recovered}");
            assert!(recovered["exit"]["value"]["sequence"].is_u64());
            let repeated = exchange(request(4, &queued)).await;
            assert_eq!(repeated["exit"], recovered["exit"]);
            assert_eq!(thread.queue().len(), 1);
        }
        .or(async {
            crate::connection::run(shared, server).await;
            panic!("socket closed before the retry")
        })
        .await;
        let mut finish = respond(&thread, 0, "finish");
        finish["decision"] = json!("accept");
        host.dispatch(finish).await.unwrap();
        until(&thread, State::Done).await;
        let received = host.received();
        assert_eq!(received.len(), 3);
        assert_eq!(received[2]["message"]["content"], "send this once");
        assert_eq!(message_ids(&thread.record())[&1], "msg-next");
    });
}

#[test]
fn queued_receipt_and_drain_wait_for_the_archive_even_if_the_turn_finishes() {
    run(async {
        let host = Host::new();
        let thread = host.start("approval").await;
        until(&thread, State::Waiting).await;
        let saving = host.engine.hold_steps();
        let queued = queue(&thread, "next", "after the save");
        let mut receipt = std::pin::pin!(host.dispatch(queued));
        assert!(poll_once(&mut receipt).await.is_none());
        assert_eq!(thread.queue().len(), 1);
        let mut finish = respond(&thread, 0, "finish");
        finish["decision"] = json!("accept");
        host.dispatch(finish).await.unwrap();
        until(&thread, State::Done).await;
        assert_eq!(host.received().len(), 2);
        assert!(poll_once(&mut receipt).await.is_none());
        drop(saving);
        receipt.await.unwrap();
        until(&thread, State::Done).await;
        assert_eq!(host.received().len(), 3);
        assert_eq!(message_ids(&thread.record())[&1], "msg-next");
    });
}

#[test]
fn a_failed_queue_save_never_acknowledges_or_sends_the_message() {
    run(async {
        let host = Host::new();
        let thread = host.start("approval").await;
        until(&thread, State::Waiting).await;
        host.engine.finish_saving();
        let queued = queue(&thread, "lost", "cannot be saved");
        assert_eq!(host.dispatch(queued).await, Err(Fault::Unavailable));
        assert!(thread.queue().is_empty());
        assert_eq!(host.received().len(), 1);
    });
}

#[test]
fn interrupt_and_restart_keep_the_queue_paused_and_reserve_both_ids() {
    run(async {
        let mut host = Host::new();
        let thread = host.start("blocked").await;
        let queued = queue(&thread, "next", "after restart");
        host.dispatch(queued.clone()).await.unwrap();
        host.dispatch(json!({"type":"run.interrupt","commandId":"interrupt",
            "threadId":thread.id(),"runId":ids::run(thread.id(),0),"holdQueue":true}))
            .await
            .unwrap();
        until(&thread, State::Stopped).await;
        assert!(thread.queue().paused());
        host.restart();
        let thread = host.engine.thread(thread.id()).unwrap();
        assert_eq!(host.dispatch(queued.clone()).await, Ok(()));
        reject_conflicts(&host, &queued).await;
        assert_eq!(
            host.dispatch(queue(&thread, "idle", "stale")).await,
            Err(Fault::Stale)
        );
        assert!(thread.queue().paused());
        assert_eq!(thread.queue().len(), 1);
        assert_eq!(host.received().len(), 2);
        thread.desk(Action::ResumeQueue).unwrap();
        until(&thread, State::Done).await;
        assert_eq!(host.dispatch(queued).await, Ok(()));
        assert_eq!(message_ids(&thread.record())[&1], "msg-next");
        assert_eq!(host.received().len(), 3);
    });
}

#[test]
fn a_queued_send_is_never_an_immediate_send_or_a_settings_change() {
    run(async {
        let host = Host::new();
        let thread = host.start("initial turn").await;
        until(&thread, State::Done).await;
        assert_eq!(
            host.dispatch(queue(&thread, "idle", "late")).await,
            Err(Fault::Stale)
        );
        host.dispatch(send(&thread, "start", "approval"))
            .await
            .unwrap();
        until(&thread, State::Waiting).await;
        for (field, value, expected) in [
            ("text", json!("  /logout"), Fault::Denied),
            ("createdBy", json!("agent"), Fault::Denied),
            ("attachments", json!([{"type":"image"}]), Fault::Unsupported),
            ("deliveryIntent", json!("steer"), Fault::Unsupported),
            ("deliveryIntent", json!("restart"), Fault::Unsupported),
            ("explicitQueue", json!(false), Fault::Invalid),
            (
                "modelSelection",
                json!({"instanceId":"codex","model":"default"}),
                Fault::Stale,
            ),
            (
                "dispatchMode",
                json!({"type":"queue_after_active","targetRunId":"old"}),
                Fault::Invalid,
            ),
        ] {
            let mut invalid = queue(&thread, field, "no");
            invalid[field] = value;
            assert_eq!(host.dispatch(invalid).await, Err(expected), "{field}");
        }
        thread.desk(Action::Hold(true)).unwrap();
        assert_eq!(
            host.dispatch(queue(&thread, "held", "no")).await,
            Err(Fault::Busy)
        );
        thread.desk(Action::Hold(false)).unwrap();
        assert!(thread.queue().is_empty());
        assert_eq!(host.received().len(), 2);
    });
}

#[test]
fn a_permission_change_or_a_new_session_grant_holds_supervised_followups() {
    run(async {
        for grant in [false, true] {
            let host = Host::new();
            let thread = host.start("approval").await;
            until(&thread, State::Waiting).await;
            host.dispatch(queue(&thread, "next", "must wait"))
                .await
                .unwrap();
            if grant {
                thread
                    .desk(Action::AllowForSessionAtTheComputer {
                        request: thread.request_id().unwrap(),
                    })
                    .unwrap();
            } else {
                thread
                    .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
                    .unwrap();
                assert_eq!(
                    host.dispatch(queue(&thread, "bypass", "no")).await,
                    Err(Fault::Stale)
                );
                thread
                    .desk(Action::ChangePermissionsAtTheComputer(Permissions::Manual))
                    .unwrap();
                assert_eq!(
                    host.dispatch(queue(&thread, "paused", "no")).await,
                    Err(Fault::Busy)
                );
                let mut finish = respond(&thread, 0, "finish");
                finish["decision"] = json!("accept");
                host.dispatch(finish).await.unwrap();
            }
            until(&thread, State::Done).await;
            assert_eq!(thread.queue().len(), 1);
            assert!(thread.queue().paused());
            assert_eq!(host.received().len(), 2);
        }
    });
}

#[test]
fn a_decline_can_explain_why_without_granting_access_or_queueing_a_prompt() {
    run(async {
        let host = Host::new();
        let thread = host.start("approval").await;
        until(&thread, State::Waiting).await;
        let detail = crate::projection::detail(
            &thread,
            &host.space,
            Access {
                operate: true,
                ..Default::default()
            },
        )
        .unwrap();
        let live = &detail["runtimeRequests"][0];
        assert_eq!(live["responseCapability"]["supportsFeedback"], true);
        let mut decline = respond(&thread, 0, "no-with-reason");
        assert_eq!(live["id"], decline["requestId"]);
        decline["decision"] = json!("decline");
        for (n, reason) in ["  ", "bad\0value", &"é".repeat(2049)]
            .into_iter()
            .enumerate()
        {
            let mut bad = decline.clone();
            bad["commandId"] = json!(format!("bad-{n}"));
            bad["feedback"] = json!(reason);
            assert_eq!(host.dispatch(bad).await, Err(Fault::Invalid));
        }
        decline["feedback"] = json!("Read the copy instead");
        let mut wrong = decline.clone();
        wrong["commandId"] = json!("allow-with-comment");
        wrong["decision"] = json!("accept");
        assert_eq!(host.dispatch(wrong).await, Err(Fault::Invalid));
        assert_eq!(thread.state(), State::Waiting);
        host.dispatch(decline.clone()).await.unwrap();
        until(&thread, State::Done).await;
        host.dispatch(decline).await.unwrap();
        let received = host.received();
        assert_eq!(received.len(), 2);
        let reply = &received[1]["response"]["response"];
        assert_eq!(reply["behavior"], "deny");
        assert!(
            reply["message"]
                .as_str()
                .unwrap()
                .ends_with("Read the copy instead")
        );
        assert!(thread.queue().is_empty());
    });
}

#[test]
fn approval_is_for_one_request_and_reused_provider_ids_are_bound_to_their_turn() {
    run(async {
        let host = Host::new();
        let thread = host.start("approval").await;
        until(&thread, State::Waiting).await;
        for decision in ["acceptForSession", "acceptAlways", "cancel"] {
            let mut invalid = respond(&thread, 0, decision);
            invalid["decision"] = json!(decision);
            assert_eq!(host.dispatch(invalid).await, Err(Fault::Denied));
        }
        let mut accept = respond(&thread, 0, "once");
        accept["decision"] = json!("accept");
        host.dispatch(accept).await.unwrap();
        until(&thread, State::Done).await;
        assert!(thread.read(|t| t.allowed().is_empty()));
        let received = host.received();
        let response = &received[1]["response"]["response"];
        assert_eq!(response["behavior"], "allow");
        assert!(response.get("updatedPermissions").is_none());

        host.dispatch(send(&thread, "second", "approval"))
            .await
            .unwrap();
        until(&thread, State::Waiting).await;
        let mut stale = respond(&thread, 0, "old");
        stale["decision"] = json!("accept");
        assert_eq!(host.dispatch(stale).await, Err(Fault::Stale));
        assert_eq!(thread.state(), State::Waiting);
        let mut decline = respond(&thread, 1, "no");
        decline["decision"] = json!("decline");
        host.dispatch(decline).await.unwrap();
        until(&thread, State::Done).await;
        assert_eq!(
            host.received()[3]["response"]["response"]["behavior"],
            "deny"
        );
    });
}

#[test]
fn question_uploads_are_single_use_private_and_bound_to_the_open_form() {
    run(async {
        let host = Host::new();
        let thread = host.start("question").await;
        until(&thread, State::Waiting).await;
        let shared = lease(&host.engine, &host.space);
        let mut answer = respond(&thread, 0, "answer-1");
        answer["answers"] = json!({"0":"A","1":""});
        let mut request = json!({
            "threadId":thread.id(), "messageId":"answer-1", "requestId":answer["requestId"],
            "attachments":[{"type":"file","name":"notes.txt","sizeBytes":4,"questionId":"0",
                "mimeType":"application/octet-stream","dataUrl":"data:application/octet-stream;base64,dGVzdA=="}]
        });
        let parse = |value: &Value| uploads::parse(&serde_json::to_vec(value).unwrap()).unwrap();
        assert!(uploads::persist(&shared, parse(&request)).await.is_err());
        request["attachments"][0]["questionId"] = json!("1");
        let mut blocked = shared.clone();
        blocked.access.operate = false;
        assert_eq!(
            uploads::persist(&blocked, parse(&request)).await,
            Err(Fault::Denied)
        );
        let receipts = uploads::persist(&shared, parse(&request)).await.unwrap();
        let refs = receipts["attachments"].as_array().unwrap();
        assert!(
            shared
                .uploads
                .take(thread.id(), "answer-1", refs, false)
                .is_err()
        );
        answer["attachmentsByQuestionId"] = json!({"1":refs});
        let mut other = shared.clone();
        other.uploads = std::sync::Arc::new(shared.uploads.fork());
        assert!(
            super::dispatch(&other, &host.space, answer.clone())
                .await
                .is_err()
        );
        let mut forged = answer.clone();
        forged["attachmentsByQuestionId"] = json!({"0":refs});
        assert!(super::dispatch(&shared, &host.space, forged).await.is_err());
        assert!(
            super::dispatch(&shared, &host.space, answer.clone())
                .await
                .is_err()
        );
        let receipts = uploads::persist(&shared, parse(&request)).await.unwrap();
        answer["attachmentsByQuestionId"] = json!({"1":receipts["attachments"]});
        super::dispatch(&shared, &host.space, answer.clone())
            .await
            .unwrap();
        until(&thread, State::Done).await;
        assert!(uploads::persist(&shared, parse(&request)).await.is_err());
        let _ = super::dispatch(&shared, &host.space, answer).await;
        let received = host.received();
        assert_eq!(received.len(), 2);
        let labels = &received[1]["response"]["response"]["updatedInput"]["answers"];
        assert_eq!(labels["Which?"], "A");
        let path = labels["What else?"]
            .as_str()
            .unwrap()
            .strip_prefix(r#"Attached file "notes.txt": "#)
            .unwrap();
        let path = serde_json::from_str::<std::path::PathBuf>(path).unwrap();
        assert!(!path.starts_with(&host.space.root));
        assert_eq!(fs::read(&path).unwrap(), b"test");
        let projection = crate::projection::detail(&thread, &host.space, shared.access).unwrap();
        let item = projection["turnItems"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "user_input_request")
            .unwrap();
        assert_eq!(item["status"], "completed");
        assert_eq!(item["requestId"], request["requestId"]);
        assert_eq!(
            item["questionAnswer"]["attachmentsByQuestionId"]["1"],
            receipts["attachments"]
        );
        assert_eq!(item["questionAnswer"]["answers"]["0"], "A");
        assert_eq!(item["questionAnswer"]["answers"]["1"], "");
        assert_eq!(projection["messages"][0]["attachments"], json!([]));
        assert!(
            projection["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|msg| msg["attachments"] == receipts["attachments"])
        );
        assert!(!projection.to_string().contains(path.to_str().unwrap()));
        let guest = crate::projection::detail(
            &thread,
            &host.space,
            Access {
                changes: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!guest.to_string().contains("notes.txt"));
        assert!(!guest.to_string().contains("questionAnswer"));
        assert!(!guest.to_string().contains(path.to_str().unwrap()));
        thread.read(|current| {
            let files = &current.record().session.turns()[0].question_answers[0].files;
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].question, 1);
            assert_eq!(files[0].name, "notes.txt");
        });
    });
}

#[test]
fn only_the_displayed_options_can_answer_the_active_questions() {
    run(async {
        let host = Host::new();
        let thread = host.start("question").await;
        until(&thread, State::Waiting).await;
        for (index, answers) in [
            json!({"0":"A"}),
            json!({"0":"unlisted","1":["D"]}),
            json!({"0":["A"],"1":["D"]}),
            json!({"0":"A","1":["D","D"]}),
            json!({"0":"B","2":["C"]}),
        ]
        .into_iter()
        .enumerate()
        {
            let mut invalid = respond(&thread, 0, &format!("bad-{index}"));
            invalid["answers"] = answers;
            assert_eq!(host.dispatch(invalid).await, Err(Fault::Invalid));
        }
        let mut chosen = respond(&thread, 0, "ok");
        chosen["answers"] = json!({"0":"B","1":["D","C"]});
        host.dispatch(chosen).await.unwrap();
        until(&thread, State::Done).await;
        let received = host.received();
        assert_eq!(received.len(), 2);
        assert_eq!(
            received[1]["response"]["response"]["updatedInput"]["answers"],
            json!({"Which?":"B","What else?":"D, C"})
        );
    });
}

#[test]
fn a_local_session_grant_blocks_followups() {
    run(async {
        let host = Host::new();
        let thread = host.start("approval").await;
        until(&thread, State::Waiting).await;
        thread
            .desk(Action::AllowForSessionAtTheComputer {
                request: thread.request_id().unwrap(),
            })
            .unwrap();
        until(&thread, State::Done).await;
        assert!(thread.read(|t| !t.allowed().is_empty()));
        assert_eq!(
            host.dispatch(send(&thread, "granted", "again")).await,
            Err(Fault::Stale)
        );
        assert_eq!(host.received().len(), 2);
    });
}

#[test]
fn a_recorded_delivery_without_a_known_turn_is_not_sent_again() {
    run(async {
        let mut host = Host::new();
        let thread = host.start("test").await;
        until(&thread, State::Done).await;
        let follow = send(&thread, "next", "followup");
        host.dispatch(follow.clone()).await.unwrap();
        until(&thread, State::Done).await;
        // A restart can find only the pre-send record for either delivery.
        thread.desk_with(|thread| {
            for delivery in &mut thread.record_mut().deliveries {
                delivery.turn = None;
            }
            thread.save();
        });
        host.restart();
        assert_eq!(
            launch(&host.engine, &host.space, host.payload("test")).await,
            Err(Fault::Unknown)
        );
        assert_eq!(host.dispatch(follow).await, Err(Fault::Unknown));
        assert_eq!(host.engine.watch_threads().threads.len(), 1);
        assert_eq!(host.received().len(), 2);
    });
}

#[test]
fn a_local_provider_change_cannot_redirect_an_implicit_send() {
    run(async {
        let host = Host::new();
        let thread = host.start("test").await;
        until(&thread, State::Done).await;
        thread
            .desk(Action::SetModel(Model {
                provider: Provider::Codex,
                ..Model::default()
            }))
            .unwrap();
        assert_eq!(
            host.dispatch(send(&thread, "next", "followup")).await,
            Err(Fault::Stale)
        );
        assert_eq!(host.received().len(), 1);
    });
}
