#![allow(clippy::unwrap_used)]
mod agents;
mod author;
mod language;
mod source;
mod typescript;

use super::*;
use crate::{
    archive::Worker,
    engine::cli::{Command, Reply},
};

const GATE: &str = r#"{
    "name":"release", "version":1,
    "steps":[
        {"kind":"step","name":"notes","value":"Release {{input.name}}"},
        {"kind":"ask","name":"ship","title":"{{steps.notes}}?","choices":["Ship","Hold"]},
        {"kind":"stop","name":"held","unless":{"step":"ship","equals":"Ship"},"reason":"Held back"},
        {"kind":"step","name":"result","value":"Shipped {{input.name}}"}
    ]
}"#;

fn request(engine: &Engine, action: Action) -> Result<Box<Snapshot>, String> {
    let reply = Command::Workflows(Box::new(action)).execute(engine, "test")?;
    let Reply::Workflows(snapshot) = reply else {
        panic!("missing workflow response");
    };
    Ok(snapshot)
}

fn define(source: &str) -> Action {
    Action::Define {
        source: source.into(),
    }
}

#[test]
fn a_definition_is_immutable_and_survives_an_offline_read() {
    let profile = tempfile::tempdir().unwrap();
    let engine = Engine::new(Some(Worker::start(profile.path().into())));
    engine.enable_workflows();
    request(&engine, define(GATE)).unwrap();
    request(&engine, define(GATE)).unwrap();
    assert!(request(&engine, define(&GATE.replace("Held back", "No"))).is_err());
    request(
        &engine,
        define(&GATE.replace("\"version\":1", "\"version\":2")),
    )
    .unwrap();
    engine.shutdown();
    let snapshot = saved(profile.path(), Action::List).unwrap();
    assert_eq!(snapshot.workflows.len(), 2);
    assert_eq!(snapshot.workflows[0].name, "release");
    assert_eq!(snapshot.workflows[0].version, 2);
    assert!(snapshot.runs.is_empty());
    assert!(saved(profile.path(), define(GATE)).is_err());
}

fn start(workflow: &str, key: &str, project: Option<String>) -> Action {
    Action::Start {
        workflow: workflow.into(),
        version: None,
        project,
        input: serde_json::json!({"name":"Globe"}),
        key: Some(key.into()),
        subject: None,
    }
}

#[test]
fn a_question_survives_restart_and_answers_the_version_that_asked_it() {
    let profile = tempfile::tempdir().unwrap();
    let open = || {
        let engine = Engine::new(Some(Worker::start(profile.path().into())));
        engine.enable_workflows();
        engine
    };
    let engine = open();
    request(&engine, define(GATE)).unwrap();
    let initial = request(&engine, start("release", "same", None)).unwrap();
    let question = &initial.questions[0];
    assert_eq!(question.request.title, "Release Globe?");
    let original = &initial.runs[0];
    let approve = original.change(Change::Signal {
        name: "ship".into(),
        choice: "Ship".into(),
        reason: None,
    });
    engine.shutdown();
    let engine = open();
    let new = GATE
        .replace("\"version\":1", "\"version\":2")
        .replace("Shipped", "Published");
    request(&engine, define(&new)).unwrap();
    let duplicate = request(&engine, start("release", "same", None)).unwrap();
    assert_eq!(duplicate.runs.len(), 1);
    assert_eq!(duplicate.runs[0].run_id, original.run_id);
    assert!(
        request(
            &engine,
            Action::Delete {
                name: "release".into(),
                version: 1
            }
        )
        .is_err()
    );
    let accepted = request(&engine, approve.clone()).unwrap().detail.unwrap();
    assert_eq!(accepted.run.status, Status::Completed);
    assert_eq!(
        accepted.run.result,
        Some(serde_json::json!("Shipped Globe"))
    );
    assert_eq!(accepted.steps[1].result.as_ref().unwrap()["choice"], "Ship");
    assert!(request(&engine, approve).is_err());
    let second = request(&engine, start("release", "other", None)).unwrap();
    assert_eq!(second.runs[0].version, 2);
    let held = request(
        &engine,
        second.runs[0].change(Change::Signal {
            name: "ship".into(),
            choice: "Hold".into(),
            reason: None,
        }),
    )
    .unwrap()
    .detail
    .unwrap();
    assert_eq!(held.run.status, Status::Stopped);
    assert_eq!(held.run.detail.as_deref(), Some("Held back"));
    assert_eq!(held.steps.len(), 3);
    assert!(held.questions.is_empty());
    engine.shutdown();
}

use crate::engine::cli::common;

use crate::{
    engine::{Space, ThreadHandle},
    models::Model,
    thread::State as ThreadState,
};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::runtime::Permissions;
use std::{fs, time::Duration};

const TEXT: &str = include_str!("../../../../../../fixtures/claude-code/text.jsonl");
const INTERRUPT: &str =
    include_str!("../../../../../../fixtures/claude-code/permission-interrupt.jsonl");
const PIPELINE: &str = r#"{
    "name":"explain", "version":1,
    "steps":[
        {"kind":"agent","name":"read","provider":"claude","brief":"Inspect {{input.name}} first"},
        {"kind":"ask","name":"go","title":"Continue? {{steps.read}}","choices":["Yes","No"]},
        {"kind":"stop","name":"stop","unless":{"step":"go","equals":"Yes"},"reason":"Declined"},
        {"kind":"agent","name":"write","provider":"claude","brief":"Follow up on {{steps.read}}"}
    ]
}"#;

struct Host {
    dir: tempfile::TempDir,
    engine: Engine,
}

impl Host {
    fn new(fixture: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("project")).unwrap();
        globe_testing::script(&dir.path().join("replay"), &common::replay(fixture, &[]));
        let engine = Self::open(dir.path());
        Self { dir, engine }
    }

    fn open(dir: &Path) -> Engine {
        Self::open_with_policy(dir, policy::current())
    }

    fn open_with_policy(dir: &Path, policy: &Policy) -> Engine {
        let engine = Engine::new(Some(Worker::start(dir.join("data"))));
        engine.use_program(dir.join("replay"));
        engine.load_workflows(None, policy);
        let root = dir.join("project").canonicalize().unwrap();
        engine.set_spaces(vec![Space {
            root: root.clone(),
            name: "Example".into(),
            symbol: "E".into(),
            colors: (0, 0),
            model: Model::default(),
            instructions: None,
        }]);
        engine.load(&root, Model::default()).unwrap();
        assert!(!engine.has_window());
        engine
    }

    fn restart_managed(&mut self) {
        self.engine.shutdown();
        let file = self.dir.path().join("policy.json");
        fs::write(&file, r#"{"schemaVersion":1,"organization":"Test","limits":{"maxRuntimeMode":"approval-required"}}"#).unwrap();
        self.engine = Self::open_with_policy(self.dir.path(), &Policy::check_file(&file).unwrap());
    }

    fn restart(&mut self) {
        self.engine.shutdown();
        self.engine = Self::open(self.dir.path());
    }

    fn detach_archive(&mut self) -> PathBuf {
        self.engine.shutdown();
        let data = self.dir.path().join("data");
        let retained = self.dir.path().join("retained");
        fs::rename(&data, &retained).unwrap();
        fs::create_dir(&data).unwrap();
        fs::copy(retained.join(store::FILE), data.join(store::FILE)).unwrap();
        self.engine = Self::open(self.dir.path());
        retained
    }

    fn request(&self, action: Action) -> Box<Snapshot> {
        request(&self.engine, action).unwrap()
    }

    fn start(&self) -> Action {
        start("explain", "once", Some(self.engine.spaces()[0].id()))
    }

    fn advance(&self) -> Run {
        self.engine.advance_workflows(Timestamp::now()).unwrap();
        self.request(Action::List).runs.remove(0)
    }

    fn threads(&self) -> Vec<ThreadHandle> {
        self.engine.project_threads(&self.engine.spaces()[0])
    }

    fn received(&self) -> String {
        fs::read_to_string(self.dir.path().join("project/received")).unwrap()
    }

    fn launch(&self, state: ThreadState) -> ThreadHandle {
        self.launch_with(state, || {
            let run = self.advance();
            assert_eq!(run.status, Status::Running, "{run:?}");
        })
    }

    fn launch_with(&self, state: ThreadState, dispatch: impl FnOnce()) -> ThreadHandle {
        let watch = self.engine.watch_threads();
        dispatch();
        let handle = block_on(
            async {
                while let Ok(change) = watch.changes.recv().await {
                    if let crate::engine::ListChange::Thread(row) = change
                        && !watch.threads.iter().any(|prior| prior.id == row.id)
                    {
                        return self.engine.thread(&row.id).unwrap();
                    }
                }
                panic!("host disconnected")
            }
            .or(async {
                Timer::after(Duration::from_secs(12)).await;
                panic!(
                    "did not receive a thread for {:?}",
                    self.request(Action::List).runs
                );
            }),
        );
        self.wait(&handle, state);
        handle
    }

    fn wait(&self, thread: &ThreadHandle, state: ThreadState) {
        let _ = thread.opened().recv_blocking();
        let watch = thread.watch(None).unwrap();
        block_on(
            async {
                while thread.state() != state {
                    assert_ne!(
                        thread.state(),
                        ThreadState::Error,
                        "{:?}",
                        thread.read(|t| t.error().map(str::to_owned))
                    );
                    watch.pushes.recv().await.unwrap();
                }
            }
            .or(async {
                Timer::after(Duration::from_secs(12)).await;
                panic!("agent stalled at {:?}", thread.state());
            }),
        );
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

#[test]
fn outside_workflow_history_excludes_private_runs_even_as_page_cursors() {
    use serde_json::json;

    let mut host = Host::new(TEXT);
    host.restart_managed();
    let first = host.engine.spaces().remove(0);
    let project = first.id();
    let other = Space {
        root: first.root.with_file_name("other"),
        ..first.clone()
    };
    fs::create_dir(&other.root).unwrap();
    host.engine.set_spaces(vec![first, other.clone()]);
    host.engine.load(&other.root, other.model.clone()).unwrap();
    host.request(define(GATE));
    host.request(define(PIPELINE));
    let oldest = host.request(host.start()).runs.remove(0);
    let global = host.request(start("release", "local", None)).runs.remove(0);
    let foreign = host
        .request(start("explain", "other", Some(other.id())))
        .runs
        .remove(0);
    let private = agents::call(&host, &Uuid::new_v4().to_string(), json!({
        "action":"start","workflow":"explain","input":{"name":"private"},"idempotencyKey":"personal"
    }), |_| Ok(())).unwrap();
    let inspect = |args| {
        host.engine
            .project_workflows(&project, serde_json::from_value(args).unwrap())
            .unwrap()
    };
    let list = inspect(json!({"action":"list","limit":1})).unwrap();
    assert_eq!(list["runs"].as_array().unwrap().len(), 1);
    assert_eq!(list["runs"][0]["runId"], oldest.run_id);
    assert_eq!(list["more"], false);
    for hidden in [
        json!(global.run_id),
        json!(foreign.run_id),
        private["run"]["runId"].clone(),
    ] {
        assert!(inspect(json!({"action":"read","runId":hidden})).is_none());
        assert!(inspect(json!({"action":"list","before":hidden})).is_none());
        for input in [
            json!({"action":"cancel","runId":hidden}),
            json!({"action":"signal","runId":hidden,"wait":"read","value":null,"signalId":"id"}),
        ] {
            assert!(matches!(
                host.engine.control_project_workflow(
                    &host.engine.spaces()[0],
                    serde_json::from_value(input).unwrap(),
                    &globe_core::git::Stop::default(),
                ),
                Err(crate::engine::Rejection::NotFound)
            ));
        }
    }
    let latest = host
        .request(start("explain", "again", Some(project.clone())))
        .runs
        .remove(0);
    let page = inspect(json!({"action":"list","status":"running","limit":1})).unwrap();
    assert_eq!(page["runs"][0]["runId"], latest.run_id);
    assert_eq!(page["more"], true);
    assert_eq!(
        inspect(json!({"action":"list","before":latest.run_id})).unwrap(),
        list
    );
    assert_eq!(
        inspect(json!({"action":"list","status":"waiting"})).unwrap(),
        json!({"runs":[]})
    );
    assert!(host.threads().is_empty());
}

#[test]
fn outside_workflow_start_keeps_the_project_and_version_across_restart() {
    use globe_core::git::Stop;
    use serde_json::json;
    let mut host = Host::new(TEXT);
    let first = host.engine.spaces().remove(0);
    let invoke = |host: &Host, space: &Space, key: &str| {
        host.engine.control_project_workflow(
            space,
            serde_json::from_value(
                json!({"action":"start","workflow":"sync","idempotencyKey":key}),
            )
            .unwrap(),
            &Stop::default(),
        )
    };
    host.request(define(
        r#"{"name":"sync","version":1,"steps":[{"kind":"wait","name":"ready"}]}"#,
    ));
    assert!(invoke(&host, &first, "once").is_err());
    host.restart_managed();
    let owner = host.request(start("sync", "once", None)).runs.remove(0);
    host.request(Action::Enable(false));
    assert!(invoke(&host, &first, "once").is_err());
    host.request(Action::Enable(true));
    let run = invoke(&host, &first, " once ").unwrap();
    assert_ne!(run["run"]["runId"], owner.run_id);
    assert_eq!(run["run"]["version"], 1);
    assert_eq!(run["run"]["status"], "waiting");
    let other = Space {
        root: first.root.with_file_name("other"),
        ..first.clone()
    };
    fs::create_dir(&other.root).unwrap();
    host.engine.set_spaces(vec![first.clone(), other.clone()]);
    host.engine.load(&other.root, other.model.clone()).unwrap();
    let foreign = invoke(&host, &other, "once").unwrap();
    assert_ne!(run["run"]["runId"], foreign["run"]["runId"]);
    host.request(define(
        r#"{"name":"sync","version":2,"steps":[
        {"kind":"agent","name":"review","provider":"claude","brief":"Inspect"}
    ]}"#,
    ));
    host.restart_managed();
    lock(host.engine.workflow_store().unwrap()).hook_project = Some(first.id());
    assert_eq!(invoke(&host, &first, "once").unwrap(), run);
    assert!(invoke(&host, &first, "new").is_err());
    let id = run["run"]["runId"].as_str().unwrap();
    host.engine
        .control_project_workflow(
            &first,
            ProjectControl::Signal {
                run_id: id.parse().unwrap(),
                wait: "ready".into(),
                value: json!(true),
                signal_id: None,
            },
            &Stop::default(),
        )
        .unwrap();
    host.restart_managed();
    let replay = invoke(&host, &first, "once").unwrap();
    assert_eq!(replay["run"]["runId"], id);
    assert_eq!(replay["run"]["status"], "completed");
    assert_eq!(host.request(Action::List).runs.len(), 3);
    assert!(host.threads().is_empty());
}

#[test]
fn outside_workflow_signal_receipts_survive_restart_and_keep_the_original_run() {
    use globe_core::git::Stop;
    use serde_json::json;
    let mut host = Host::new(TEXT);
    host.restart_managed();
    let space = host.engine.spaces().remove(0);
    host.request(define(
        r#"{"name":"release","version":1,"steps":[
        {"kind":"wait","name":"go"},
        {"kind":"wait","name":"finish"}
    ]}"#,
    ));
    let hook = host
        .request(Action::CreateHook {
            workflow: "release".into(),
            version: None,
            project: space.id(),
            name: "push".into(),
        })
        .hooks
        .remove(0);
    let path = host
        .request(Action::Hooks {
            id: Some(hook.id.clone()),
        })
        .hooks
        .remove(0)
        .path
        .unwrap();
    let post = |host: &Host, id| {
        host.engine
            .deliver_webhook(
                &space.id(),
                &hook.id,
                path.expose().rsplit('/').next().unwrap(),
                webhook_request(id),
            )
            .unwrap()
    };
    let run = post(&host, "one");
    let other = post(&host, "two");
    let owner = host.request(start("release", "local", None)).runs.remove(0);
    let local_signal = Action::Send {
        address: Address::Run {
            run_id: owner.run_id,
            name: "go".into(),
        },
        id: Some("delivery".into()),
        value: json!("local"),
    };
    host.request(local_signal.clone());
    let signal = |host: &Host, run: &str, name: &str, value, key: &str| {
        host.engine.control_project_workflow(
            &space,
            ProjectControl::Signal {
                run_id: run.parse().unwrap(),
                wait: name.into(),
                value,
                signal_id: Some(key.into()),
            },
            &Stop::default(),
        )
    };
    let send = |host: &Host| signal(host, &run, "go", Value::Null, "delivery");
    let old = host
        .request(Action::Show {
            run_id: run.clone(),
        })
        .detail
        .unwrap()
        .run;
    let stopped = Stop::default();
    stopped.now();
    assert!(
        host.engine
            .control_project_workflow(
                &space,
                ProjectControl::Cancel {
                    run_id: run.parse().unwrap(),
                    reason: None
                },
                &stopped
            )
            .is_err()
    );
    host.request(Action::Enable(false));
    assert!(send(&host).is_err());
    host.request(Action::Enable(true));
    assert_eq!(send(&host).unwrap(), json!({"delivery":"delivered"}));
    assert!(request(&host.engine, old.change(Change::Cancel { reason: None })).is_err());
    host.restart_managed();
    assert_eq!(post(&host, "one"), run);
    let retry = json!({"delivery":"delivered","alreadyDelivered":true});
    assert_eq!(send(&host).unwrap(), retry);
    assert!(signal(&host, &run, "go", json!(true), "delivery").is_err());
    assert!(signal(&host, &other, "go", Value::Null, "delivery").is_err());
    assert!(signal(&host, &run, "finish", Value::Null, "delivery").is_err());
    assert!(signal(&host, &run, "finish", json!("x".repeat(65536)), "end").is_err());
    let value = json!({"status":"done"});
    assert_eq!(
        signal(&host, &run, "finish", value.clone(), "end").unwrap(),
        json!({"delivery":"delivered"})
    );
    host.restart_managed();
    assert_eq!(send(&host).unwrap(), retry);
    assert!(host.request(local_signal).signal.unwrap().already_delivered);
    let view = host
        .request(Action::Show {
            run_id: run.clone(),
        })
        .detail
        .unwrap();
    assert_eq!(view.run.run_id, run);
    assert_eq!(view.run.status, Status::Completed);
    assert_eq!(view.run.revision, 3);
    assert_eq!(view.run.result, Some(value));
    assert_eq!(
        host.request(Action::Show { run_id: other })
            .detail
            .unwrap()
            .run
            .revision,
        1
    );
    assert!(host.threads().is_empty());
}

#[test]
fn a_share_does_not_resume_local_jobs_until_the_desktop_attaches() {
    let host = Host::new(TEXT);
    host.request(define(PIPELINE));
    host.request(host.start());
    let project = host.engine.spaces()[0].id();
    lock(host.engine.workflow_store().unwrap()).hook_project = Some(project.clone());
    host.engine.enable_workflow_hooks(&project);
    assert!(!host.engine.poll_workflows());
    host.engine.advance_workflows(Timestamp::now()).unwrap();
    assert!(host.threads().is_empty());
    assert!(request(&host.engine, host.start()).is_err());
    host.engine.enable_workflows();
    host.launch_with(ThreadState::Done, || assert!(host.engine.poll_workflows()));
}

#[test]
fn an_agent_workflow_dispatches_only_an_approved_supervised_prompt() {
    use serde_json::json;
    let mut host = Host::new(TEXT);
    host.request(define(
        &PIPELINE.replace("Inspect {{input.name}} first", "{{input.name}}"),
    ));
    let actor = Uuid::new_v4().to_string();
    let start = |key: &str, text: &str| {
        json!({
            "action":"start","workflow":"explain","input":{"name":text},"idempotencyKey":key
        })
    };
    let request = start("review", "Inspect Globe first");
    assert!(agents::call(&host, &actor, request.clone(), |_| Err("Declined".into())).is_err());
    assert!(!host.engine.poll_workflows());
    assert!(host.threads().is_empty());
    agents::call(&host, &actor, start("slash", "  /example"), |_| Ok(())).unwrap();
    let rejected = host.advance();
    assert_eq!(rejected.status, Status::Paused);
    assert!(rejected.detail.unwrap().contains("slash"));
    assert!(host.threads().is_empty());
    let first = agents::call(&host, &actor, request.clone(), |review| {
        assert!(review.details.contains("2 supervised agent steps"));
        assert!(review.details.contains("Inspect Globe first"));
        Ok(())
    })
    .unwrap();
    let thread = host.launch(ThreadState::Done);
    assert_eq!(thread.read(|t| t.record().permissions), Permissions::Manual);
    assert!(thread.read(|t| t.supervised()));
    assert_eq!(thread.slot.space, host.engine.spaces()[0].id());
    host.restart();
    assert_eq!(host.advance().status, Status::Waiting);
    let retry = agents::call(&host, &actor, request, |_| {
        panic!("a retry needs no new launch")
    })
    .unwrap();
    assert_eq!(retry["run"]["runId"], first["run"]["runId"]);
    assert_eq!(retry["questions"][0]["thread"]["threadId"], thread.id());
    assert_eq!(host.received().matches("Inspect Globe first").count(), 1);
}

#[test]
fn a_windowless_host_recovers_an_agent_receipt_and_passes_only_its_reply_to_the_next_step() {
    let mut host = Host::new(TEXT);
    assert!(!host.engine.poll_workflows());
    host.request(define(PIPELINE));
    let a = host.start();
    let b = a.clone();
    std::thread::scope(|scope| {
        let other = scope.spawn(|| host.request(a));
        let run = host.request(b);
        assert_eq!(run.runs[0].run_id, other.join().unwrap().runs[0].run_id);
    });
    assert!(host.threads().is_empty());
    let first = host.launch_with(ThreadState::Done, || {
        assert!(host.engine.poll_workflows());
        assert!(host.engine.poll_workflows());
    });
    assert_eq!(first.read(|t| t.record().permissions), Permissions::Manual);
    host.restart();
    let waiting = host.advance();
    assert_eq!(waiting.status, Status::Waiting);
    assert_eq!(host.threads().len(), 1);
    assert_eq!(host.received().matches("Inspect Globe first").count(), 1);
    let questions = host.request(Action::List).questions;
    assert!(
        questions[0]
            .request
            .title
            .starts_with("Continue? A git worktree")
    );
    assert_eq!(questions[0].thread.as_ref().unwrap().thread_id, first.id());
    host.request(waiting.change(Change::Signal {
        name: "go".into(),
        choice: "Yes".into(),
        reason: None,
    }));
    let second = host.launch(ThreadState::Done);
    assert_ne!(first.id(), second.id());
    let complete = host.advance();
    assert_eq!(complete.status, Status::Completed);
    assert_eq!(complete.progress.done, 4);
    assert_eq!(
        host.received()
            .matches("Follow up on A git worktree")
            .count(),
        1
    );
    host.restart();
    let original = host.request(host.start());
    assert_eq!(original.runs.len(), 1);
    assert_eq!(original.runs[0].status, Status::Completed);
    host.advance();
    assert_eq!(host.threads().len(), 2);
}

#[test]
fn cancelling_a_waiting_agent_interrupts_only_its_supervised_turn() {
    let mut host = Host::new(INTERRUPT);
    host.request(define(PIPELINE));
    host.request(host.start());
    let thread = host.launch(ThreadState::Waiting);
    let waiting = host.advance();
    assert_eq!(waiting.status, Status::Waiting);
    assert!(host.request(Action::List).questions.is_empty());
    assert_eq!(thread.state(), ThreadState::Waiting);
    let cancelling = host.request(waiting.change(Change::Cancel {
        reason: Some("Changed plans".into()),
    }));
    assert!(cancelling.runs[0].cancelling);
    host.advance();
    host.wait(&thread, ThreadState::Stopped);
    let cancelled = host.advance();
    assert_eq!(cancelled.status, Status::Cancelled);
    assert_eq!(cancelled.detail.as_deref(), Some("Changed plans"));
    assert!(!host.received().contains("control_response"));
    host.restart();
    assert!(request(&host.engine, cancelled.change(Change::Resume)).is_err());
    assert_eq!(host.advance().status, Status::Cancelled);
    assert_eq!(host.threads().len(), 1);
}

#[test]
fn a_failed_attempt_retries_only_after_a_decision_and_keeps_the_failure() {
    let mut host = Host::new(TEXT);
    globe_testing::script(&host.dir.path().join("replay"), &common::limited());
    host.request(define(PIPELINE));
    host.request(host.start());
    let first = host.launch(ThreadState::Failed);
    let paused = host.advance();
    assert_eq!(paused.status, Status::Paused);
    assert!(!paused.uncertain);
    host.restart();
    assert_eq!(host.advance().status, Status::Paused);
    assert_eq!(host.threads().len(), 1);
    host.request(paused.change(Change::Retry));
    assert!(request(&host.engine, paused.change(Change::Retry)).is_err());
    let second = host.launch(ThreadState::Done);
    let waiting = host.advance();
    assert_eq!(waiting.status, Status::Waiting);
    let detail = host
        .request(Action::Show {
            run_id: waiting.run_id,
        })
        .detail
        .unwrap();
    let step = &detail.steps[0];
    assert_eq!(step.attempts, 2);
    assert_eq!(step.thread_id.as_deref(), Some(second.id()));
    assert_eq!(step.failures[0].thread_id.as_deref(), Some(first.id()));
    assert!(!step.failures[0].detail.is_empty());
    assert_eq!(host.received().matches("Inspect Globe first").count(), 2);
}

#[test]
fn a_missing_receipt_can_be_rechecked_but_never_authorizes_a_second_delivery() {
    let mut host = Host::new(TEXT);
    host.request(define(PIPELINE));
    host.request(host.start());
    host.launch(ThreadState::Done);
    let retained = host.detach_archive();
    let data = host.dir.path().join("data");
    let paused = host.advance();
    assert_eq!(paused.status, Status::Paused);
    assert!(paused.uncertain);
    assert!(request(&host.engine, paused.change(Change::Retry)).is_err());
    host.request(paused.change(Change::Resume));
    let paused = host.advance();
    assert!(paused.uncertain);
    assert!(host.threads().is_empty());
    assert_eq!(host.received().matches("Inspect Globe first").count(), 1);

    host.engine.shutdown();
    fs::copy(data.join(store::FILE), retained.join(store::FILE)).unwrap();
    fs::rename(&data, host.dir.path().join("without-receipt")).unwrap();
    fs::rename(&retained, &data).unwrap();
    host.engine = Host::open(host.dir.path());
    host.request(paused.change(Change::Resume));
    assert_eq!(host.advance().status, Status::Waiting);
    assert_eq!(host.request(Action::List).questions[0].name, "go");
    assert_eq!(host.threads().len(), 1);
    assert_eq!(host.received().matches("Inspect Globe first").count(), 1);
}

#[test]
fn cancelling_an_unconfirmed_attempt_reports_that_an_external_stop_is_unconfirmed() {
    let mut host = Host::new(TEXT);
    host.request(define(PIPELINE));
    host.request(host.start());
    host.launch(ThreadState::Done);
    host.detach_archive();
    let paused = host.advance();
    assert!(paused.uncertain);
    host.request(Action::Enable(false));
    host.request(paused.change(Change::Cancel { reason: None }));
    let cancelled = host.advance();
    assert_eq!(cancelled.status, Status::Cancelled);
    assert!(cancelled.detail.unwrap().contains("could not confirm"));
    assert!(host.threads().is_empty());
    assert_eq!(host.received().matches("Inspect Globe first").count(), 1);
}

#[test]
fn a_deadline_stops_the_waiting_turn_before_offering_retry() {
    let host = Host::new(INTERRUPT);
    let timed = PIPELINE.replacen(
        r#""provider":"claude""#,
        r#""timeoutSeconds":30,"provider":"claude""#,
        1,
    );
    host.request(define(&timed));
    host.request(host.start());
    let thread = host.launch(ThreadState::Waiting);
    let later = Timestamp::from_millisecond(Timestamp::now().as_millisecond() + 60_000).unwrap();
    host.engine.advance_workflows(later).unwrap();
    host.wait(&thread, ThreadState::Stopped);
    let paused = host.advance();
    assert_eq!(paused.status, Status::Paused);
    assert!(paused.detail.unwrap().contains("time limit"));
    assert_eq!(host.threads().len(), 1);
}

#[test]
fn a_disabled_host_holds_sleep_and_approval_and_withdrawal_ends_the_run() {
    let mut host = Host::new(TEXT);
    let source = r#"{"name":"wait","version":1,"steps":[
        {"kind":"sleep","name":"cooldown","seconds":120},
        {"kind":"ask","name":"ready","title":"Proceed?","questionKind":"release","choices":[{"value":"Yes","requireReason":true},"No"]},
        {"kind":"step","name":"report","value":"Approved {{steps.ready.reason}}"}
    ]}"#;
    host.request(define(source));
    let start = host.request(start("wait", "a", None));
    assert_eq!(start.runs[0].status, Status::Waiting);
    assert!(start.questions.is_empty());
    host.request(Action::Enable(false));
    host.restart();
    let later = Timestamp::from_millisecond(Timestamp::now().as_millisecond() + 180_000).unwrap();
    host.engine.advance_workflows(later).unwrap();
    assert!(host.request(Action::List).questions.is_empty());
    host.request(Action::Enable(true));
    host.engine.advance_workflows(later).unwrap();
    let asking = host.request(Action::List);
    assert_eq!(asking.questions[0].kind.as_deref(), Some("release"));
    let decision = |name: &str, reason: Option<String>| {
        asking.runs[0].change(Change::Signal {
            name: name.to_owned(),
            choice: "Yes".into(),
            reason,
        })
    };
    assert!(request(&host.engine, decision("ready", None)).is_err());
    assert!(request(&host.engine, decision("earlier", Some("old".into()))).is_err());
    host.request(Action::Enable(false));
    assert!(request(&host.engine, decision("ready", Some("new".into()))).is_err());
    host.request(Action::Enable(true));
    let withdrawn = host.request(asking.runs[0].change(Change::Withdraw {
        name: "ready".into(),
        reason: Some("No longer needed".into()),
    }));
    assert_eq!(withdrawn.runs[0].status, Status::Stopped);
    assert_eq!(withdrawn.runs[0].progress.done, 2);
    assert!(withdrawn.questions.is_empty());
    assert!(
        host.request(withdrawn.runs[0].change(Change::Forget))
            .runs
            .is_empty()
    );
}

#[test]
fn a_malformed_checkpoint_never_dispatches_or_replaces_the_original_file() {
    let mut host = Host::new(TEXT);
    host.request(define(PIPELINE));
    host.request(host.start());
    host.engine.shutdown();
    let data = host.dir.path().join("data");
    let path = data.join(store::FILE);
    let mut damaged: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    damaged["runs"][0]["steps"] = serde_json::json!([]);
    let bytes = serde_json::to_vec(&damaged).unwrap();
    let file =
        crate::saved_file::prepare(&data, |out| std::io::Write::write_all(out, &bytes)).unwrap();
    file.persist(&path).unwrap();
    assert!(saved(&data, Action::List).is_err());
    host.engine = Host::open(host.dir.path());
    assert!(!host.engine.poll_workflows());
    assert!(request(&host.engine, define(GATE)).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(host.threads().is_empty());
}

#[test]
fn invalid_output_references_and_missing_inputs_are_rejected_before_an_agent_can_start() {
    let host = Host::new(TEXT);
    for reference in ["steps.read.reason", "steps.stop", "steps.unknown"] {
        let invalid = PIPELINE.replace(
            "Follow up on {{steps.read}}",
            &format!("Follow up on {{{{{reference}}}}}"),
        );
        assert!(
            request(&host.engine, define(&invalid)).is_err(),
            "{reference}"
        );
    }
    let missing = PIPELINE.replace("Follow up on {{steps.read}}", "{{input.details.request}}");
    host.request(define(&missing));
    assert!(request(&host.engine, host.start()).is_err());
    assert!(host.request(Action::List).runs.is_empty());
    assert!(host.threads().is_empty());
}

#[test]
fn a_channel_signal_survives_restart_and_advances_exactly_one_wait_in_arrival_order() {
    let mut host = Host::new(TEXT);
    host.request(define(
        r#"{"name":"integration","version":1,"steps":[
        {"kind":"wait","name":"review","channel":"ci-{{input.name}}"},
        {"kind":"step","name":"report","value":"Build {{steps.review.state}}"}
    ]}"#,
    ));
    let notify = |id: &str, state: &str| {
        serde_json::from_value(serde_json::json!({
            "Send": {
                "address":{"Channel":{"workflow":"integration","channel":"ci-Globe"}},
                "id":id, "value":{"state":state}
            }
        }))
        .unwrap()
    };
    host.request(notify("first", "passed"));
    host.restart();
    let first = host.request(start("integration", "one", None));
    assert_eq!(
        first.runs[0].result,
        Some(serde_json::json!("Build passed"))
    );
    host.request(notify("first", "passed"));
    let second = host.request(start("integration", "two", None));
    assert_eq!(second.runs[0].status, Status::Waiting);
    let third = host.request(start("integration", "three", None));
    assert_eq!(third.runs[0].status, Status::Waiting);
    host.request(notify("second", "skipped"));
    let runs = host.request(Action::List).runs;
    assert_eq!(runs[0].status, Status::Waiting);
    assert_eq!(runs[1].result, Some(serde_json::json!("Build skipped")));
    host.restart();
    host.request(notify("second", "skipped"));
    assert_eq!(host.request(Action::List).runs[0].status, Status::Waiting);
    let finish: Action = serde_json::from_value(serde_json::json!({
        "Send": {
            "address":{"Run":{"run_id":runs[0].run_id,"name":"review"}},
            "id":"third", "value":{"state":"green"}
        }
    }))
    .unwrap();
    host.request(finish.clone());
    host.request(finish);
    assert_eq!(
        host.request(Action::List).runs[0].result,
        Some(serde_json::json!("Build green"))
    );
    assert!(host.threads().is_empty());
}

#[test]
fn a_store_step_reads_shared_json_once_and_a_later_write_survives_restart() {
    let mut host = Host::new(TEXT);
    let shared = r#"{"name":"triage","version":1,"steps":[
        {"kind":"store","name":"load","key":"release/target"},
        {"kind":"ask","name":"go","title":"Publish {{steps.load.name}}?","choices":["Yes","No"]},
        {"kind":"store","name":"save","key":"release/published","from":"load"},
        {"kind":"step","name":"done","value":"Published {{steps.save.name}}"}
    ]}"#;
    host.request(define(shared));
    let paused = host.request(start("triage", "one", None));
    assert_eq!(paused.runs[0].status, Status::Paused);
    let set = |name: &str| {
        serde_json::from_value(serde_json::json!({
            "Put": {"key":"release/target","value":{"name":name},"revision":null}
        }))
        .unwrap()
    };
    host.request(set("First"));
    let asking = host.request(paused.runs[0].change(Change::Resume));
    assert_eq!(asking.questions[0].request.title, "Publish First?");
    host.request(set("Second"));
    host.restart();
    let published = host.request(asking.runs[0].change(Change::Signal {
        name: "go".into(),
        choice: "Yes".into(),
        reason: None,
    }));
    assert_eq!(
        published.runs[0].result,
        Some(serde_json::json!("Published First"))
    );
    host.restart();
    let read: Action =
        serde_json::from_value(serde_json::json!({"Store":{"prefix":"release/p"}})).unwrap();
    let entries =
        serde_json::to_value(saved(&host.dir.path().join("data"), read).unwrap()).unwrap();
    assert_eq!(
        entries["entries"],
        serde_json::json!([{"key":"release/published","value":{"name":"First"}}])
    );
    let remove = |revision: u64| {
        serde_json::from_value(serde_json::json!({
            "Remove": {"key":"release/published", "revision":revision}
        }))
        .unwrap()
    };
    assert!(request(&host.engine, remove(1)).is_err());
    host.request(remove(entries["storeRevision"].as_u64().unwrap()));
    assert!(host.threads().is_empty());
}

#[test]
fn a_failed_checkpoint_blocks_a_new_send_and_replays_only_the_saved_receipt() {
    let mut host = Host::new(TEXT);
    host.request(define(PIPELINE));
    host.request(host.start());
    let data = host.dir.path().join("data");
    let path = data.join(store::FILE);
    let backup = data.join("preserved");
    let fail_next_checkpoint = |engine: &Engine| {
        fs::rename(&path, &backup).unwrap();
        fs::create_dir(&path).unwrap();
        let result = engine.advance_workflows(Timestamp::now());
        fs::remove_dir(&path).unwrap();
        fs::rename(&backup, &path).unwrap();
        assert!(result.is_err());
    };
    fail_next_checkpoint(&host.engine);
    assert!(host.threads().is_empty());
    host.launch(ThreadState::Done);
    fail_next_checkpoint(&host.engine);
    host.restart();
    assert_eq!(host.advance().status, Status::Waiting);
    assert_eq!(host.request(Action::List).questions[0].name, "go");
    assert_eq!(host.threads().len(), 1);
    assert_eq!(host.received().matches("Inspect Globe first").count(), 1);
}

mod children;
mod continuation;
mod ending;
mod issues;
mod lanes;
mod outcomes;
mod pools;
mod retry;
mod returns;
mod timers;
mod updates;
mod webhooks;

fn webhook_host() -> (Host, String, Hook) {
    let host = Host::new(TEXT);
    let project = host.engine.spaces()[0].id();
    host.request(define(r#"{"name":"received","version":1,"steps":[{"kind":"step","name":"value","value":"{{input.method}} {{input.query}}"}]}"#));
    let hook = host
        .request(Action::CreateHook {
            workflow: "received".into(),
            version: None,
            project: project.clone(),
            name: "push".into(),
        })
        .hooks
        .remove(0);
    (host, project, hook)
}

fn webhook_request(id: &str) -> WebhookRequest {
    WebhookRequest {
        method: "POST".into(),
        query: "branch=main".into(),
        body: "b".repeat(72 << 10),
        headers: [("x-github-delivery".into(), id.into())].into(),
    }
}

#[test]
fn a_t3_webhook_keeps_its_project_and_deduplicates_while_awaiting_approval() {
    let mut host = Host::new(TEXT);
    host.request(define(r#"const { workflow, ask, WebhookRequest } = T3;
        workflow("delivery", {version: 1, payload: WebhookRequest}, Effect.fn(function* (event) {
          const reply = yield* ask("go", { title: `${event.method} ${event.query}`, choices: ["Yes", "No"] });
          return Option.isSome(reply);
        }));"#));
    let project = host.engine.spaces()[0].id();
    let hook = host
        .request(Action::CreateHook {
            workflow: "delivery".into(),
            version: None,
            project: project.clone(),
            name: "push".into(),
        })
        .hooks
        .remove(0);
    let path = host
        .request(Action::Hooks {
            id: Some(hook.id.clone()),
        })
        .hooks
        .remove(0)
        .path
        .unwrap();
    let secret = path.expose().rsplit('/').next().unwrap();
    let post = |host: &Host| {
        host.engine
            .deliver_webhook(&project, &hook.id, secret, webhook_request("one"))
    };
    let id = post(&host).unwrap();
    host.restart();
    assert_eq!(post(&host).unwrap(), id);
    let waiting = host.request(Action::List);
    assert_eq!(waiting.runs.len(), 1);
    assert_eq!(waiting.questions[0].request.title, "POST branch=main");
    assert_eq!(waiting.runs[0].project.as_ref(), Some(&project));
    let done = host.request(waiting.runs[0].change(Change::Signal {
        name: "go".into(),
        choice: "Yes".into(),
        reason: None,
    }));
    assert_eq!(done.runs[0].result, Some(Value::Bool(true)));
}

#[test]
fn hook_rotation_revocation_and_delivery_retries_survive_profile_handoff() {
    let (mut host, project, hook) = webhook_host();
    let path = host
        .request(Action::Hooks { id: None })
        .hooks
        .remove(0)
        .path
        .unwrap();
    let secret = path.expose().rsplit('/').next().unwrap();
    assert!(!format!("{path:?}").contains(secret));
    assert!(
        !serde_json::to_string(&host.request(Action::List))
            .unwrap()
            .contains(secret)
    );
    assert!(saved(&host.dir.path().join("data"), Action::Hooks { id: None }).is_err());
    let post = |host: &Host, target: &str, token: &str| {
        host.engine
            .deliver_webhook(target, &hook.id, token, webhook_request("one"))
    };
    assert_eq!(post(&host, &project, "wrong"), Err(WebhookError::Missing));
    assert_eq!(post(&host, "other", secret), Err(WebhookError::Missing));
    let id = post(&host, &project, secret).unwrap();
    host.restart();
    assert_eq!(post(&host, &project, secret).unwrap(), id);
    assert_eq!(host.request(Action::List).runs.len(), 1);
    let run = host
        .request(Action::Show { run_id: id.clone() })
        .detail
        .unwrap();
    assert_eq!(run.steps[0].result.as_ref().unwrap(), "POST branch=main");
    let paused = host.request(hook.change(HookChange::Pause)).hooks.remove(0);
    assert_eq!(post(&host, &project, secret), Err(WebhookError::Missing));
    assert!(request(&host.engine, hook.change(HookChange::Remove)).is_err());
    assert!(
        request(
            &host.engine,
            Action::Delete {
                name: "received".into(),
                version: 1
            }
        )
        .is_err()
    );
    let rotated = host
        .request(paused.change(HookChange::Rotate))
        .hooks
        .remove(0);
    let active = host
        .request(rotated.change(HookChange::Resume))
        .hooks
        .remove(0);
    let new_path = host
        .request(Action::Hooks {
            id: Some(active.id.clone()),
        })
        .hooks
        .remove(0)
        .path
        .unwrap();
    let current = new_path.expose().rsplit('/').next().unwrap();
    assert_ne!(secret, current);
    assert_eq!(post(&host, &project, secret), Err(WebhookError::Missing));
    assert_eq!(post(&host, &project, current).unwrap(), id);
    host.request(active.change(HookChange::Remove));
    assert_eq!(post(&host, &project, current), Err(WebhookError::Missing));
}

#[test]
fn hooks_count_unique_committed_starts_in_a_sliding_minute() {
    let (host, project, hook) = webhook_host();
    let path = host
        .request(Action::Hooks { id: None })
        .hooks
        .remove(0)
        .path
        .unwrap();
    let secret = path.expose().rsplit('/').next().unwrap();
    let send = |n: usize, seconds| {
        let mut req = webhook_request(&n.to_string());
        req.body.clear();
        host.engine.deliver_webhook_at(
            &project,
            &hook.id,
            secret,
            req,
            Timestamp::from_second(seconds).unwrap(),
        )
    };
    let first = send(0, 100).unwrap();
    for n in 1..60 {
        send(n, 130).unwrap();
    }
    assert_eq!(send(60, 159), Err(WebhookError::RateLimited));
    assert_eq!(send(0, 159).unwrap(), first);
    send(60, 160).unwrap();
    assert_eq!(send(61, 160), Err(WebhookError::RateLimited));
    assert_eq!(host.request(Action::List).runs.len(), 61);
}

#[test]
fn automatic_work_never_comes_from_a_link_or_a_public_file() {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let workflows = serde_json::to_vec(&store::Book::empty()).unwrap();
    for (name, bytes) in [
        ("workflows.json", workflows.as_slice()),
        ("scheduled-tasks.json", &b"[]"[..]),
    ] {
        let loading = || {
            if name == "workflows.json" {
                store::Book::open(root).is_ok()
            } else {
                super::super::schedules::saved(root).is_ok()
            }
        };
        let file = root.join(name);
        let other = root.join("elsewhere");
        assert!(loading());
        fs::write(&other, bytes).unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&other, &file).unwrap();
        assert!(!loading(), "{name} followed a symlink");
        fs::remove_file(&file).unwrap();
        fs::hard_link(&other, &file).unwrap();
        assert!(!loading(), "{name} accepted a hard link");
        fs::remove_file(&other).unwrap();
        assert!(loading());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!loading(), "{name} accepted a public file");
        assert_eq!(fs::read(file).unwrap(), bytes);
    }
}
