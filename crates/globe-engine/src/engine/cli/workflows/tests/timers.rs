use super::*;
use crate::engine::cli::schedules::Schedule;
use serde_json::json;

const CLOCK: &str = r#"{"name":"clock","version":1,"steps":[
    {"kind":"step","name":"tick","value":"{{input.scheduledAt}}"}
]}"#;

fn schedule(timing: Schedule) -> Action {
    Action::Schedule(ScheduleRequest {
        id: Uuid::new_v4().to_string(),
        workflow: "clock".into(),
        version: None,
        reviewed_source: None,
        input: json!({"build": 3}),
        project: None,
        subject: Some("build".into()),
        schedule: timing,
    })
}

fn at(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).unwrap()
}

#[test]
fn inline_schedules_need_current_review_and_stay_removed_across_restart() {
    let mut host = Host::new(TEXT);
    let source = r#"T3.workflow("clock", {version:1, payload:T3.Tick,
        triggers:[T3.every("5 minutes"), T3.daily("9:00")]},
        Effect.fn(function* (tick) { return tick.scheduledAt; }));"#;
    let registered = host.request(define(source));
    assert!(registered.timers.is_empty());
    host.restart();
    host.engine.advance_workflows(at(600_000)).unwrap();
    let snapshot = host.request(Action::Get {
        name: "clock".into(),
        version: Some(1),
    });
    assert!(snapshot.runs.is_empty() && snapshot.timers.is_empty());
    let reviewed = snapshot.definition.unwrap();
    let approve = Action::Schedule(ScheduleRequest {
        id: Uuid::new_v4().to_string(),
        workflow: "clock".into(),
        version: Some(1),
        project: None,
        subject: None,
        input: json!({}),
        schedule: reviewed.declared_schedules()[0].clone(),
        reviewed_source: Some(reviewed.source().unwrap()),
    });
    let delete = Action::Delete {
        name: "clock".into(),
        version: 1,
    };
    host.request(delete.clone());
    host.request(define(
        &source.replace("return tick.scheduledAt", "return 'changed'"),
    ));
    assert!(request(&host.engine, approve.clone()).is_err());
    assert!(host.request(Action::List).timers.is_empty());
    host.request(delete);
    host.request(define(source));
    host.request(Action::Enable(false));
    assert!(request(&host.engine, approve.clone()).is_err());
    host.request(Action::Enable(true));
    let approved = host
        .engine
        .workflow_at(approve.clone(), at(600_000))
        .unwrap();
    assert!(approved.runs.is_empty());
    assert_eq!(approved.timers.len(), 1);
    assert_eq!(approved.timers[0].next_ms, Some(900_000));
    host.request(define(&reviewed.source_for_version(2).unwrap()));
    host.restart();
    assert_eq!(host.request(approve.clone()).timers.len(), 1);
    host.engine.advance_workflows(at(901_000)).unwrap();
    let fired = host.request(Action::List);
    assert_eq!(fired.runs.len(), 1);
    assert_eq!(fired.runs[0].version, 1);
    assert_eq!(
        fired.runs[0].result,
        Some(json!("1970-01-01T00:15:00.000Z"))
    );
    host.request(fired.timers[0].change(TimerChange::Remove));
    host.restart();
    host.request(define(source));
    assert!(request(&host.engine, approve).is_err());
    host.engine.advance_workflows(at(1_200_000)).unwrap();
    let stopped = host.request(Action::List);
    assert!(stopped.timers.is_empty());
    assert_eq!(stopped.runs.len(), 1);
    host.engine.shutdown();
}

#[test]
fn inline_schedules_keep_agent_steps_in_the_declared_project() {
    let host = Host::new(TEXT);
    let project = host.engine.spaces()[0].id();
    let source =
        r#"T3.workflow("clock", {version:1, payload:T3.Tick, triggers:[T3.every("1 day")]},
        Effect.fn(function* (tick) {
            yield* T3.agent("review", {project:"PROJECT", brief:tick.scheduledAt});
        }));"#
            .replace("PROJECT", &project);
    host.request(define(&source));
    let mut other = host.engine.spaces()[0].clone();
    other.root = host.dir.path().join("other");
    fs::create_dir(&other.root).unwrap();
    other.root = other.root.canonicalize().unwrap();
    let mut spaces = host.engine.spaces();
    spaces.push(other.clone());
    host.engine.set_spaces(spaces);
    host.engine.loaded(&other.root);
    let schedule = |id| {
        Action::Schedule(ScheduleRequest {
            id: Uuid::new_v4().to_string(),
            workflow: "clock".into(),
            version: Some(1),
            project: Some(id),
            subject: None,
            input: json!({}),
            schedule: Schedule::Interval { minutes: 1440 },
            reviewed_source: Some(source.clone()),
        })
    };
    let error = request(&host.engine, schedule(other.id())).unwrap_err();
    assert!(error.contains("declared local project"), "{error}");
    assert!(host.request(Action::List).timers.is_empty());
    let saved = host.request(schedule(project.clone()));
    assert_eq!(saved.timers[0].project.as_ref(), Some(&project));
    assert!(saved.runs.is_empty());
    host.engine.shutdown();
}

#[test]
fn removed_timer_ids_survive_restart_and_forgotten_history() {
    let mut host = Host::new(TEXT);
    host.request(define(CLOCK));
    let interval = Schedule::Interval { minutes: 5 };
    let first = schedule(interval.clone());
    let unused = host.request(first.clone()).timers.remove(0);
    host.request(unused.change(TimerChange::Remove));
    host.restart();
    assert!(request(&host.engine, first).is_err());
    assert!(host.request(Action::List).timers.is_empty());

    let second = schedule(interval.clone());
    let timer = host.request(second.clone()).timers.remove(0);
    host.engine
        .advance_workflows(at(timer.next_ms.unwrap()))
        .unwrap();
    let snapshot = host.request(Action::List);
    host.request(snapshot.timers[0].change(TimerChange::Remove));
    host.request(snapshot.runs[0].change(Change::Forget));
    host.restart();
    assert!(request(&host.engine, second).is_err());
    assert!(host.request(Action::List).timers.is_empty());
    assert_eq!(host.request(schedule(interval)).timers.len(), 1);
    host.engine.shutdown();
}

#[test]
fn forgetting_the_last_run_of_a_legacy_removed_timer_preserves_its_id() {
    let mut host = Host::new(TEXT);
    host.request(define(CLOCK));
    let create = schedule(Schedule::Interval { minutes: 5 });
    let timer = host.request(create.clone()).timers.remove(0);
    host.engine
        .advance_workflows(at(timer.next_ms.unwrap()))
        .unwrap();
    let snapshot = host.request(Action::List);
    host.engine.shutdown();
    let path = host.dir.path().join("data").join(store::FILE);
    let mut legacy: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    // Older hosts deleted the trigger and left only its scheduled run.
    legacy.as_object_mut().unwrap().remove("triggers");
    fs::write(path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    host.engine = Host::open(host.dir.path());
    host.request(snapshot.runs[0].change(Change::Forget));
    host.restart();
    assert!(request(&host.engine, create).is_err());
    assert!(host.request(Action::List).timers.is_empty());
    host.engine.shutdown();
}

#[test]
fn competing_ticks_after_sleep_claim_one_slot_even_if_its_run_is_later_forgotten() {
    let mut host = Host::new(TEXT);
    host.request(define(CLOCK));
    let create = schedule(Schedule::Interval { minutes: 5 });
    let first = host.request(create.clone()).timers.remove(0);
    let due = first.next_ms.unwrap();
    host.request(define(&CLOCK.replace("\"version\":1", "\"version\":2")));
    assert_eq!(host.request(create).timers.len(), 1);
    assert!(
        request(
            &host.engine,
            Action::Delete {
                name: "clock".into(),
                version: 1
            }
        )
        .is_err()
    );
    let wake = at(due + 3 * 300_000 + 800);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| host.engine.advance_workflows(wake).unwrap());
        }
    });
    host.restart();
    host.engine.advance_workflows(wake).unwrap();
    let snapshot = host.request(Action::List);
    assert_eq!(snapshot.runs.len(), 1);
    let timer = &snapshot.timers[0];
    assert_eq!(timer.next_ms, Some(due + 4 * 300_000));
    assert_eq!(timer.last_scheduled_ms, Some(due));
    let run = &snapshot.runs[0];
    assert_eq!(run.version, 1);
    assert_eq!(run.subject.as_deref(), Some("build"));
    assert_eq!(timer.last_run_id.as_ref(), Some(&run.run_id));
    let detail = host
        .request(Action::Show {
            run_id: run.run_id.clone(),
        })
        .detail
        .unwrap();
    assert_eq!(detail.input["build"], 3);
    let result = detail.run.result.unwrap();
    assert_eq!(
        result.as_str().unwrap().parse::<Timestamp>().unwrap(),
        at(due)
    );
    assert_eq!(detail.input["scheduledAt"], result);
    assert_eq!(
        detail.key,
        Some(format!("trigger:{}:{}", timer.id, result.as_str().unwrap()))
    );
    host.request(run.change(Change::Forget));
    host.restart();
    host.engine.advance_workflows(at(due)).unwrap();
    assert!(host.request(Action::List).runs.is_empty());
    host.engine
        .advance_workflows(at(due + 4 * 300_000))
        .unwrap();
    assert_eq!(host.request(Action::List).runs.len(), 1);
    host.engine.shutdown();
}

#[test]
fn pausing_skips_slots_and_stale_controls_cannot_reactivate_a_schedule() {
    let mut host = Host::new(TEXT);
    host.request(define(CLOCK));
    let timer = host
        .request(schedule(Schedule::Interval { minutes: 5 }))
        .timers
        .remove(0);
    let due = timer.next_ms.unwrap();
    let pause = timer.change(TimerChange::Pause);
    let paused = host.request(pause.clone()).timers.remove(0);
    assert!(paused.paused);
    host.restart();
    let wake = at(due + 1);
    host.engine.advance_workflows(wake).unwrap();
    assert!(host.request(Action::List).runs.is_empty());
    assert!(request(&host.engine, pause).is_err());
    let resumed = host
        .engine
        .workflow_at(paused.change(TimerChange::Resume), wake)
        .unwrap();
    assert_eq!(resumed.timers[0].next_ms, Some(due + 300_000));
    assert!(!resumed.timers[0].paused);
    host.engine.advance_workflows(wake).unwrap();
    host.request(Action::Enable(false));
    host.engine.advance_workflows(at(due + 300_000)).unwrap();
    let snapshot = host
        .engine
        .workflow_at(Action::Enable(true), at(due + 300_001))
        .unwrap();
    assert!(snapshot.runs.is_empty());
    assert_eq!(snapshot.timers[0].next_ms, Some(due + 600_000));
    let removed = host.request(snapshot.timers[0].change(TimerChange::Remove));
    assert!(removed.timers.is_empty());
    host.restart();
    host.engine.advance_workflows(at(due + 600_000)).unwrap();
    assert!(host.request(Action::List).runs.is_empty());
    host.engine.shutdown();
}

#[test]
fn a_daily_timer_moving_west_claims_only_the_local_morning_after_restart() {
    let mut host = Host::new(TEXT);
    host.request(define(CLOCK));
    host.request(schedule(Schedule::fixed("07:30", 127).unwrap()));
    let zone = jiff::tz::TimeZone::get("Asia/Bangkok").unwrap();
    let shanghai: Timestamp = "2026-12-27T23:30Z".parse().unwrap();
    let bangkok: Timestamp = "2026-12-28T00:30Z".parse().unwrap();
    let next: Timestamp = "2026-12-29T00:30Z".parse().unwrap();
    host.engine.shutdown();
    let path = host.dir.path().join("data").join(store::FILE);
    let mut profile: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    profile["triggers"][0]["timer"]["nextMs"] = json!(shanghai.as_millisecond());
    fs::write(path, serde_json::to_vec(&profile).unwrap()).unwrap();
    host.engine = Host::open(host.dir.path());
    lock(host.engine.workflow_store().unwrap())
        .fire_timer(shanghai, &zone)
        .unwrap();
    host.restart();
    let snapshot = host.request(Action::List);
    assert!(snapshot.runs.is_empty());
    assert_eq!(snapshot.timers[0].next_ms, Some(bangkok.as_millisecond()));
    lock(host.engine.workflow_store().unwrap())
        .fire_timer(bangkok, &zone)
        .unwrap();
    let snapshot = host.request(Action::List);
    assert_eq!(snapshot.runs.len(), 1);
    assert_eq!(
        snapshot.timers[0].last_scheduled_ms,
        Some(bangkok.as_millisecond())
    );
    assert_eq!(snapshot.timers[0].next_ms, Some(next.as_millisecond()));
    host.engine.shutdown();
}

#[test]
fn fixed_times_skip_expired_slots_but_catch_todays_slot_in_the_grace_period() {
    let mut host = Host::new(TEXT);
    host.request(define(CLOCK));
    let clock = Schedule::fixed("09:00", 127).unwrap();
    let timer = host.request(schedule(clock.clone())).timers.remove(0);
    let due = timer.next_ms.unwrap();
    host.engine.advance_workflows(at(due + 600_001)).unwrap();
    let snapshot = host.request(Action::List);
    assert!(snapshot.runs.is_empty());
    assert_eq!(snapshot.timers[0].skipped_ms, Some(due));
    let next = clock.next(due, None).unwrap().unwrap();
    let today = clock.next(next, None).unwrap().unwrap();
    host.restart();
    host.engine.advance_workflows(at(today + 599_999)).unwrap();
    let snapshot = host.request(Action::List);
    assert_eq!(snapshot.runs.len(), 1);
    assert_eq!(snapshot.timers[0].last_scheduled_ms, Some(today));
    assert_eq!(snapshot.timers[0].next_ms, clock.next(today, None).unwrap());
    host.engine.shutdown();
}

#[test]
fn one_shots_finish_once_and_invalid_schedules_never_start() {
    let mut host = Host::new(TEXT);
    host.request(define(CLOCK));
    let now = Timestamp::now().as_millisecond();
    let future = now + 3_600_000;
    for bad in [
        schedule(Schedule::Once { at_ms: now - 1 }),
        schedule(Schedule::Interval { minutes: 0 }),
        start("clock", "trigger:manual", None),
    ] {
        assert!(request(&host.engine, bad).is_err());
    }
    for value in [json!({"scheduledAt": "fake"}), json!([])] {
        let mut bad = schedule(Schedule::Once { at_ms: future });
        if let Action::Schedule(spec) = &mut bad {
            spec.input = value;
        }
        assert!(request(&host.engine, bad).is_err());
    }
    let mut create = schedule(Schedule::Once { at_ms: future });
    host.request(create.clone());
    if let Action::Schedule(spec) = &mut create {
        spec.input = json!({"changed": true});
    }
    assert!(request(&host.engine, create).is_err());
    host.engine.advance_workflows(at(future - 1)).unwrap();
    assert!(host.request(Action::List).runs.is_empty());
    host.engine.advance_workflows(at(future + 10_000)).unwrap();
    host.restart();
    host.engine.advance_workflows(at(future)).unwrap();
    let snapshot = host.request(Action::List);
    assert_eq!(snapshot.runs.len(), 1);
    assert_eq!(snapshot.timers[0].next_ms, None);
    assert!(request(&host.engine, snapshot.timers[0].change(TimerChange::Resume)).is_err());
    host.engine.shutdown();
}

#[test]
fn a_windowless_timed_agent_is_claimed_before_launch_and_recovers_without_another_prompt() {
    let mut host = Host::new(TEXT);
    host.request(define(PIPELINE));
    let due = Timestamp::now().as_millisecond() + 3_600_000;
    let create = Action::Schedule(ScheduleRequest {
        id: Uuid::new_v4().to_string(),
        workflow: "explain".into(),
        version: Some(1),
        reviewed_source: None,
        input: json!({"name":"Globe"}),
        project: Some(host.engine.spaces()[0].id()),
        subject: None,
        schedule: Schedule::Once { at_ms: due },
    });
    host.request(create.clone());
    host.restart();
    let first = host.launch_with(ThreadState::Done, || {
        host.engine.advance_workflows(at(due)).unwrap();
    });
    let saved_state = saved(&host.dir.path().join("data"), Action::List).unwrap();
    assert!(saved_state.timers[0].next_ms.is_none());
    assert_eq!(saved_state.runs.len(), 1);
    assert_eq!(
        first.read(|thread| thread.record().permissions),
        Permissions::Manual
    );
    host.restart();
    host.engine.advance_workflows(at(due)).unwrap();
    let snapshot = host.request(create);
    assert_eq!(snapshot.runs.len(), 1);
    assert_eq!(snapshot.runs[0].status, Status::Waiting);
    assert_eq!(host.threads().len(), 1);
    assert_eq!(host.received().matches("Inspect Globe first").count(), 1);
}
