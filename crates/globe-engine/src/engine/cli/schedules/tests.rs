#![allow(clippy::unwrap_used)]
mod agents;

use crate::engine::cli::common;

use super::*;
use crate::{
    archive::Worker,
    engine::{Space, ThreadHandle},
    thread::{Action as Desktop, State as ThreadState},
};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::runtime::Permissions;
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

const TEXT: &str = include_str!("../../../../../../fixtures/claude-code/text.jsonl");
const ASK: &str = include_str!("../../../../../../fixtures/claude-code/permission-allow.jsonl");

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

    fn cold(dir: &Path) -> Engine {
        let worker = Worker::start(dir.join("data")).with_agent_tools("/bin/false".into());
        let engine = Engine::new(Some(worker));
        engine.use_program(dir.join("replay"));
        engine
    }

    fn open(dir: &Path) -> Engine {
        let engine = Self::cold(dir);
        engine.enable_schedules();
        let root = dir.join("project").canonicalize().unwrap();
        engine.set_spaces(vec![Space {
            root: root.clone(),
            name: "Test".into(),
            symbol: "T".into(),
            colors: (0, 0),
            model: Model::default(),
            instructions: None,
        }]);
        engine.load(&root, Model::default()).unwrap();
        engine
    }

    fn restart(&mut self) {
        self.engine.shutdown();
        self.engine = Self::open(self.dir.path());
    }

    fn spec(&self) -> Spec {
        Spec {
            project: self.engine.spaces()[0].id(),
            title: "Review changes".into(),
            prompt: "Review the new changes".into(),
            model: Model::default(),
            schedule: Schedule::Once { at_ms: 10 },
            destination: Destination::New {
                worktree: false,
                plan: false,
            },
        }
    }

    fn add(&self, spec: Spec) -> Task {
        self.engine
            .schedule_at(
                Action::Create {
                    id: Uuid::new_v4().to_string(),
                    spec,
                },
                0,
            )
            .unwrap()
            .pop()
            .unwrap()
    }

    fn list(&self) -> Vec<Task> {
        self.engine.schedule(Action::List).unwrap()
    }

    fn run(&self, now: i64) -> Task {
        self.engine
            .advance_schedules(now, &TimeZone::system())
            .unwrap();
        self.list().pop().unwrap()
    }

    fn wait_for(&self, task: &Task, state: ThreadState) -> ThreadHandle {
        let run = &task.history[0];
        assert_eq!(run.status, Status::Running);
        let handle = self.engine.thread(run.thread.as_ref().unwrap()).unwrap();
        let watch = handle.watch(None).unwrap();
        block_on(
            async {
                while handle.state() != state {
                    assert_ne!(
                        handle.state(),
                        ThreadState::Error,
                        "{:?}",
                        handle.read(|t| t.error().map(str::to_owned))
                    );
                    watch.pushes.recv().await.unwrap();
                }
            }
            .or(async {
                Timer::after(Duration::from_secs(12)).await;
                panic!("agent stalled at {:?}", handle.state());
            }),
        );
        handle
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

#[test]
fn task_creation_time_survives_retries_edits_and_restart() {
    let mut host = Host::new(TEXT);
    let create = Action::Create {
        id: Uuid::new_v4().to_string(),
        spec: host.spec(),
    };
    host.engine.schedule_at(create.clone(), 1).unwrap();
    let task = host.engine.schedule_at(create, 2).unwrap().remove(0);
    let edit = task.change(Change::Edit(Spec {
        schedule: Schedule::Interval { minutes: 15 },
        ..task.spec.clone()
    }));
    let edited = host.engine.schedule_at(edit, 3).unwrap().remove(0);
    host.engine.book().unwrap().claim(edited, 4, None).unwrap();
    host.restart();
    assert_eq!(host.list()[0].created_ms, Some(1));
}

#[test]
fn legacy_task_creation_time_is_saved_before_run_history_rolls_over() {
    for (runs, expected) in [(0, 100), (HISTORY, 1)] {
        let mut host = Host::new(TEXT);
        let mut task = host.add(host.spec());
        task.created_ms = None;
        task.history = (1..=runs)
            .rev()
            .map(|n| Run {
                id: Uuid::new_v4().to_string(),
                started_ms: n as i64,
                due_ms: None,
                thread: None,
                status: Status::Completed,
            })
            .collect();
        host.engine.book().unwrap().commit(vec![task]).unwrap();
        host.restart();
        let task = host.list().remove(0);
        assert_eq!(task.created_ms, None);
        host.engine.book().unwrap().claim(task, 100, None).unwrap();
        host.restart();
        assert_eq!(host.list()[0].created_ms, Some(expected));
    }
}

#[test]
fn a_phone_can_only_run_a_visible_widget_task_and_preserves_the_next_due_time() {
    let host = Host::new(TEXT);
    let engine = &host.engine;
    let space = engine.spaces()[0].clone();
    let task = host.add(host.spec());
    let project = space.id();
    let run = || engine.run_widget_task(&project, &task.id, || true);
    assert!(run().is_err());
    let mut record = crate::history::Record::new(space.root);
    record.session.import_exchange("Hi".into(), "Hello".into());
    let writer = engine.adopt(record, space.model);
    let widget = engine.set_home_widget(&project, writer.id(), serde_json::json!({
        "title":"My checks","elements":[{"type":"row","items":[{
            "type":"button","label":"Review","action":{"type":"runTask","scheduledTaskId":task.id}
        }]}]
    })).unwrap();
    assert!(
        engine
            .run_widget_task(&project, &task.id, || false)
            .is_err()
    );
    assert!(
        engine
            .run_widget_task(&Uuid::new_v4().to_string(), &task.id, || true)
            .is_err()
    );
    assert!(host.list()[0].history.is_empty());
    let started = run().unwrap();
    assert_eq!(started.state, task.state);
    assert_eq!(started.history.len(), 1);
    let _ = host.wait_for(&started, ThreadState::Done);
    assert!(run().is_err());
    engine
        .delete_home_widget(&project, widget["id"].as_str().unwrap())
        .unwrap();
    assert!(run().is_err());
    assert_eq!(host.list()[0].history.len(), 1);
}

#[test]
fn a_weekly_task_moving_east_runs_at_the_earlier_local_deadline_only() {
    let mut host = Host::new(TEXT);
    let ms = |utc: &str| utc.parse::<Timestamp>().unwrap().as_millisecond();
    let zone = TimeZone::get("Asia/Shanghai").unwrap();
    let bangkok = ms("2026-12-28T00:30Z");
    let shanghai = ms("2026-12-27T23:30Z");
    let mut spec = host.spec();
    spec.schedule = Schedule::fixed("07:30", 2).unwrap();
    let mut task = host.add(spec);
    task.state = State::Active { next_ms: bangkok };
    host.engine.book().unwrap().commit(vec![task]).unwrap();
    host.restart();
    host.engine.advance_schedules(shanghai - 1, &zone).unwrap();
    assert_eq!(host.list()[0].due(), Some(shanghai));
    host.engine.advance_schedules(shanghai, &zone).unwrap();
    let task = host.list().remove(0);
    assert_eq!(task.history[0].due_ms, Some(shanghai));
    assert_eq!(task.due(), Some(ms("2027-01-03T23:30Z")));
    host.wait_for(&task, ThreadState::Done);
    host.engine.advance_schedules(bangkok, &zone).unwrap();
    assert_eq!(host.list()[0].history.len(), 1);
}

#[test]
fn a_cold_controller_observes_only_its_widget_run_until_the_desktop_attaches() {
    let mut host = Host::new(TEXT);
    let space = host.engine.spaces()[0].clone();
    let project = space.id();
    let previous = host.add(host.spec());
    let previous = host
        .engine
        .schedule_at(previous.change(Change::Run), 1)
        .unwrap()
        .pop()
        .unwrap();
    let writer = host.wait_for(&previous, ThreadState::Done);
    let task = host.add(host.spec());
    let widget = host.engine.set_home_widget(&project, writer.id(), serde_json::json!({
        "title":"Checks","elements":[{"type":"row","items":[{
            "type":"button","label":"Review","action":{"type":"runTask","scheduledTaskId":task.id}
        }]}]
    })).unwrap();
    host.engine.shutdown();

    host.engine = Host::cold(host.dir.path());
    let (controller, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
    host.engine.seed_service(space, &controller).unwrap();
    assert_eq!(
        host.engine.home_widgets(&project).unwrap()["widgets"][0],
        widget
    );
    let started = host
        .engine
        .run_widget_task(&project, &task.id, || true)
        .unwrap();
    host.wait_for(&started, ThreadState::Done);
    host.engine
        .advance_schedules(20, &TimeZone::system())
        .unwrap();
    assert!(!host.engine.poll_schedules());
    assert!(
        host.engine
            .schedule(previous.change(Change::Pause))
            .is_err()
    );

    host.engine.enable_schedules();
    let tasks = host.list();
    assert_eq!(tasks[0], previous);
    assert_eq!(tasks[1].state, task.state);
    assert_eq!(tasks[1].history.len(), 1);
    assert_eq!(tasks[1].history[0].status, Status::Completed);
    host.engine
        .advance_schedules(20, &TimeZone::system())
        .unwrap();
    let due = host.list().remove(0);
    assert_eq!(due.history[0].due_ms, Some(10));
    host.wait_for(&due, ThreadState::Done);
}

#[test]
fn the_host_tick_claims_one_overdue_slot_even_when_reentered() {
    let host = Host::new(TEXT);
    let watch = host.engine.watch_threads();
    assert!(!host.engine.poll_schedules());
    host.add(host.spec());
    assert!(host.engine.poll_schedules());
    assert!(host.engine.poll_schedules());
    let id = block_on(
        async {
            while let Ok(change) = watch.changes.recv().await {
                if let crate::engine::ListChange::Thread(row) = change
                    && row.summary.state == ThreadState::Done
                {
                    return row.id;
                }
            }
            panic!("host disconnected");
        }
        .or(async {
            Timer::after(Duration::from_secs(12)).await;
            panic!("scheduled prompt never completed");
        }),
    );
    let slots = host.list();
    assert_eq!(slots[0].state, State::Finished);
    assert_eq!(slots[0].history.len(), 1);
    assert_eq!(host.engine.watch_threads().threads.len(), 1);
    assert_eq!(
        host.engine
            .thread(&id)
            .unwrap()
            .record()
            .session
            .turns()
            .len(),
        1
    );
}

#[test]
fn restarting_after_a_lost_receipt_recovers_the_exact_turn_and_never_sends_twice() {
    let mut host = Host::new(TEXT);
    let task = host.add(host.spec());
    let saved = host.dir.path().join("data").join(FILE);
    assert_eq!(
        fs::metadata(&saved).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(host.run(9).history.is_empty());
    let mut claimed = host
        .engine
        .book()
        .unwrap()
        .claim(task, 15, Some(&TimeZone::system()))
        .unwrap();
    // The agent received it, but the host never saved its reply to the scheduler.
    claimed.history[0] = claimed.deliver(&host.engine);
    host.wait_for(&claimed, ThreadState::Done);
    host.restart();
    let done = host.run(500_000);
    assert_eq!(done.state, State::Finished);
    assert_eq!(done.history[0].status, Status::Completed);
    assert_eq!(done.history[0].thread, claimed.history[0].thread);
    assert_eq!(host.run(600_000).history.len(), 1);
    let sent = fs::read_to_string(host.dir.path().join("project/received")).unwrap();
    assert_eq!(sent.matches("Review the new changes").count(), 1);
}

#[test]
fn a_crash_before_send_is_uncertain_and_a_stale_run_now_cannot_replay_it() {
    let mut host = Host::new(TEXT);
    let task = host.add(host.spec());
    let run_now = task.change(Change::Run);
    host.engine
        .book()
        .unwrap()
        .claim(task, 10, Some(&TimeZone::system()))
        .unwrap();
    host.restart();
    let result = host.run(20);
    assert_eq!(result.history[0].status, Status::Unknown);
    assert!(host.engine.schedule_at(run_now, 20).is_err());
    assert!(!host.dir.path().join("project/received").exists());
    let task = host
        .engine
        .schedule_at(result.change(Change::Run), 30)
        .unwrap()
        .pop()
        .unwrap();
    host.wait_for(&task, ThreadState::Done);
    assert_eq!(host.run(31).history[0].status, Status::Completed);
    assert_eq!(task.state, State::Finished);
}

#[test]
fn a_failed_extra_run_preserves_the_deadline_but_a_failed_due_run_pauses() {
    let host = Host::new(TEXT);
    let task = host.add(Spec {
        schedule: Schedule::Interval { minutes: 1 },
        ..host.spec()
    });
    host.engine.set_spaces(Vec::new());
    host.engine
        .schedule_at(task.change(Change::Run), 10)
        .unwrap();
    let manual = host.list().pop().unwrap();
    assert!(matches!(manual.history[0].status, Status::Failed(_)));
    assert_eq!(manual.history[0].due_ms, None);
    assert_eq!(manual.due(), Some(60_000));

    let scheduled = host.run(60_000);
    assert!(matches!(scheduled.history[0].status, Status::Failed(_)));
    assert_eq!(scheduled.history[0].due_ms, Some(60_000));
    assert_eq!(scheduled.state, State::Paused);
}

#[test]
fn an_uncertain_repeating_run_pauses_before_another_occurrence_can_send() {
    for manual in [false, true] {
        let mut host = Host::new(TEXT);
        let mut spec = host.spec();
        spec.schedule = Schedule::Interval { minutes: 1 };
        let task = host.add(spec);
        host.engine
            .book()
            .unwrap()
            .claim(task, 60_000, (!manual).then_some(&TimeZone::system()))
            .unwrap();
        host.restart();
        let recovered = host.run(360_000);
        assert_eq!(recovered.state, State::Paused);
        assert_eq!(recovered.history.len(), 1);
        assert_eq!(recovered.history[0].status, Status::Unknown);
        assert!(!host.dir.path().join("project/received").exists());
    }
}

#[test]
fn a_late_receipt_cannot_overwrite_storage_after_the_host_releases_it() {
    let host = Host::new(TEXT);
    let task = host.add(host.spec());
    let claimed = host
        .engine
        .book()
        .unwrap()
        .claim(task, 10, Some(&TimeZone::system()))
        .unwrap();
    host.engine.drain();
    let mut run = claimed.history[0].clone();
    run.status = Status::Completed;
    assert!(
        host.engine
            .book()
            .unwrap()
            .record(&claimed.id, run)
            .is_err()
    );
    assert_eq!(saved(&host.dir.path().join("data")).unwrap(), [claimed]);
}

#[test]
fn a_paused_interval_survives_restart_and_a_manual_run_does_not_move_the_clock() {
    let mut host = Host::new(TEXT);
    let mut spec = host.spec();
    spec.schedule = Schedule::Interval { minutes: 1 };
    let task = host.add(spec.clone());
    host.engine
        .schedule_at(task.change(Change::Pause), 5)
        .unwrap();
    host.restart();
    let paused = host.run(100_000);
    assert!(paused.history.is_empty());
    assert_eq!(paused.state, State::Paused);
    let resume = paused.change(Change::Resume);
    host.engine.schedule_at(resume, 100_000).unwrap();
    let late = host.run(280_200);
    assert_eq!(late.due(), Some(340_000));
    assert_eq!(late.history[0].due_ms, Some(160_000));
    host.wait_for(&late, ThreadState::Done);
    let done = host.run(280_300);
    let manual = done.change(Change::Run);
    let extra = host
        .engine
        .schedule_at(manual.clone(), 300_000)
        .unwrap()
        .pop()
        .unwrap();
    assert!(host.engine.schedule_at(manual, 300_000).is_err());
    assert_eq!(extra.due(), Some(340_000));
    assert_eq!(extra.history[0].due_ms, None);
    host.wait_for(&extra, ThreadState::Done);
    let done = host.run(300_001);
    spec.prompt = "Different instructions".into();
    host.engine
        .schedule_at(done.change(Change::Edit(spec)), 310_000)
        .unwrap();
    let edited = host.run(339_999);
    assert_eq!(edited.due(), Some(340_000));
    assert_eq!(edited.history.len(), 2);
    host.engine.schedule(edited.change(Change::Remove)).unwrap();
    host.restart();
    assert!(host.list().is_empty());
}

#[test]
fn an_approval_is_never_answered_and_cancellation_only_removes_the_scheduled_queue_entry() {
    let host = Host::new(ASK);
    host.add(host.spec());
    let first = host.run(10);
    let thread = host.wait_for(&first, ThreadState::Waiting);
    let mut spec = host.spec();
    spec.destination = Destination::Thread {
        thread: thread.id().to_owned(),
    };
    spec.model = thread.read(|t| t.model(&host.engine.catalog()));
    host.add(spec);
    let queued = host.run(11);
    assert_eq!(queued.history[0].status, Status::Queued);
    assert_eq!(thread.queue().len(), 1);
    assert!(
        host.engine
            .schedule(queued.change(Change::Cancel {
                run: first.history[0].id.clone()
            }))
            .is_err()
    );
    host.engine
        .schedule(queued.change(Change::Cancel {
            run: queued.history[0].id.clone(),
        }))
        .unwrap();
    assert_eq!(thread.queue().len(), 0);
    assert_eq!(thread.state(), ThreadState::Waiting);
    assert_eq!(host.run(12).history[0].status, Status::Stopped);
}

#[test]
fn a_schedule_cannot_send_prompts_to_a_board_thread() {
    let host = Host::new(TEXT);
    host.add(host.spec());
    let ordinary = host.wait_for(&host.run(10), ThreadState::Done);
    let mut spec = host.spec();
    spec.model = ordinary.read(|thread| thread.model(&host.engine.catalog()));
    spec.destination = Destination::Thread {
        thread: ordinary.id().to_owned(),
    };
    assert!(spec.target(&host.engine).is_ok());

    let mut record = ordinary.read(|thread| thread.record().clone());
    record.id = Uuid::new_v4().to_string();
    record.board_agent = Some(crate::board::Agent::Main);
    let board = host.engine.adopt(record, spec.model.clone());
    spec.destination = Destination::Thread {
        thread: board.id().to_owned(),
    };
    assert!(spec.target(&host.engine).is_err());
}

#[test]
fn permissions_changed_after_scheduling_never_escalate_a_prompt() {
    let host = Host::new(TEXT);
    host.add(host.spec());
    let thread = host.wait_for(&host.run(10), ThreadState::Done);
    let mut spec = host.spec();
    spec.destination = Destination::Thread {
        thread: thread.id().to_owned(),
    };
    spec.model = thread.read(|t| t.model(&host.engine.catalog()));
    host.add(spec);
    thread
        .desk(Desktop::ChangePermissionsAtTheComputer(Permissions::Bypass))
        .unwrap();
    assert!(matches!(host.run(11).history[0].status, Status::Failed(_)));
    assert_eq!(thread.record().session.turns().len(), 1);
    assert!(thread.queue().is_empty());
}

#[test]
fn an_agents_proposal_only_prepares_an_unsaved_draft_in_its_own_thread() {
    let host = Host::new(TEXT);
    host.add(host.spec());
    let task = host.run(10);
    let thread = host.wait_for(&task, ThreadState::Done);
    let before = host.list();
    let mut proposal: Proposal = serde_json::from_str(
        r#"{"title":"Weekly recap","prompt":"Check status","daily":"09:15","weekdays":[1,3]}"#,
    )
    .unwrap();
    let draft = proposal.clone().prepare(&thread).unwrap();
    assert_eq!(draft.project, task.spec.project);
    assert_eq!(
        draft.destination,
        Destination::Thread {
            thread: thread.id().to_owned()
        }
    );
    assert_eq!(
        draft.schedule,
        Schedule::Fixed {
            hour: 9,
            minute: 15,
            weekdays: 10
        }
    );
    proposal.every_minutes = Some(15);
    assert!(proposal.prepare(&thread).is_err());
    assert_eq!(host.list(), before);
}

#[test]
fn a_read_only_copy_and_a_damaged_store_cannot_start_or_overwrite_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    let file =
        saved_file::prepare(dir.path(), |writer| std::io::Write::write_all(writer, b"{")).unwrap();
    file.persist(&path).unwrap();
    let copy = Engine::new(Some(Worker::read_only(dir.path().to_owned())));
    copy.enable_schedules();
    assert!(!copy.poll_schedules());
    assert_eq!(copy.schedule(Action::List).unwrap_err(), OFFLINE);
    assert_eq!(saved(dir.path()).unwrap_err(), INVALID);
    assert_eq!(fs::read(path).unwrap(), b"{");
    copy.shutdown();
}
