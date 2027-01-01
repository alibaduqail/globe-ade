//! A later agent step sends its brief to the thread of an earlier one, and
//! only to a thread that this run's own earlier step proved it used.
use super::*;
use crate::thread::Action as Desk;
use std::time::Instant;

const SWEEP: &str = r#"const { workflow, agent, ask, stop } = T3;
workflow("todo-sweep", { version: 1, payload: Schema.Struct({ name: Schema.String }) },
  Effect.fn(function* (payload) {
    const audit = yield* agent("audit", { brief: `List the TODO comments in ${payload.name}` });
    const answer = yield* ask("approve", { title: "Fix them?", choices: ["fix", "skip"], timeout: "1 day" });
    if (Option.getOrNull(answer)?.choice !== "fix") return yield* stop("skipped");
    const fixed = yield* agent("fix", { thread: audit.thread, brief: `Fix the TODO comments in ${payload.name}` });
    return fixed.value;
  }));"#;

const AUDIT: &str = "List the TODO comments in Globe";
const FIX: &str = "Fix the TODO comments in Globe";

#[test]
fn a_start_review_names_the_thread_that_a_later_step_can_continue() {
    let host = Host::new(TEXT);
    host.request(define(SWEEP));
    let proposal = serde_json::json!({
        "action": "start", "workflow": "todo-sweep", "input": {"name":"Globe"},
        "idempotencyKey": "preview"
    });
    let result = agents::call(&host, &Uuid::new_v4().to_string(), proposal, |review| {
        assert!(
            review
                .details
                .contains("fix continues the thread from audit.")
        );
        Err("Declined".into())
    });
    assert_eq!(result.unwrap_err(), "Declined");
    assert!(host.request(Action::List).runs.is_empty());
    assert!(host.threads().is_empty());
}

fn sweep(host: &Host, key: &str) -> (Run, ThreadHandle) {
    host.request(start("todo-sweep", key, Some(host.engine.spaces()[0].id())));
    let audit = host.launch(ThreadState::Done);
    let run = host.advance();
    assert_eq!(run.status, Status::Waiting, "{run:?}");
    (run, audit)
}

fn answer(host: &Host, run: &Run, choice: &str) {
    host.request(run.change(Change::Signal {
        name: "approve".into(),
        choice: choice.into(),
        reason: None,
    }));
}

fn show(host: &Host, run: &Run) -> Detail {
    host.request(Action::Show {
        run_id: run.run_id.clone(),
    })
    .detail
    .unwrap()
}

fn step<'a>(detail: &'a Detail, name: &str) -> &'a StepRecord {
    detail.steps.iter().find(|step| step.name == name).unwrap()
}

// Advance while the agent replies, until the run leaves Running.
fn finish(host: &Host, run: &Run) -> Detail {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        host.engine.advance_workflows(Timestamp::now()).unwrap();
        let detail = show(host, run);
        if detail.run.status != Status::Running {
            return detail;
        }
        assert!(Instant::now() < deadline, "{:?}", detail.run);
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn turns(host: &Host, thread: &str) -> usize {
    let handle = host.engine.thread(thread).unwrap();
    let _ = handle.opened().recv_blocking();
    handle.read(|t| t.record().turn_count())
}

#[test]
fn a_continued_agent_answers_in_the_same_thread_across_restarts() {
    let mut host = Host::new(TEXT);
    host.request(define(SWEEP));
    let (_, audit) = sweep(&host, "once");
    host.restart();
    let waiting = host.advance();
    assert_eq!(waiting.status, Status::Waiting);
    answer(&host, &waiting, "fix");
    assert_eq!(host.advance().status, Status::Running);
    // Restart once the reply is saved and before the run has read its receipt.
    let thread = host.engine.thread(audit.id()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(12);
    while !(thread.read(|t| t.record().turn_count() == 2 && !t.busy())
        && thread.state() == ThreadState::Done)
    {
        assert!(
            Instant::now() < deadline,
            "agent stalled at {:?}",
            thread.state()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    host.restart();
    let done = finish(&host, &waiting);
    assert_eq!(done.run.status, Status::Completed, "{:?}", done.run);
    assert!(
        done.run
            .result
            .as_ref()
            .and_then(Value::as_str)
            .is_some_and(|reply| reply.starts_with("A git worktree")),
        "{:?}",
        done.run
    );
    for name in ["audit", "fix"] {
        assert_eq!(step(&done, name).thread_id.as_deref(), Some(audit.id()));
        assert_eq!(step(&done, name).attempts, 1);
    }
    assert_eq!(host.threads().len(), 1);
    assert_eq!(turns(&host, audit.id()), 2);
    host.restart();
    assert_eq!(finish(&host, &waiting).run.status, Status::Completed);
    assert_eq!(host.threads().len(), 1);
    let received = host.received();
    assert_eq!(received.matches(AUDIT).count(), 1);
    assert_eq!(received.matches(FIX).count(), 1);
}

#[test]
fn each_run_continues_only_the_thread_of_its_own_earlier_agent() {
    let host = Host::new(TEXT);
    host.request(define(SWEEP));
    let (first, a) = sweep(&host, "a");
    let (second, b) = sweep(&host, "b");
    assert_ne!(a.id(), b.id());
    answer(&host, &second, "fix");
    answer(&host, &first, "fix");
    for (run, audit) in [(&first, &a), (&second, &b)] {
        let done = finish(&host, run);
        assert_eq!(done.run.status, Status::Completed, "{:?}", done.run);
        assert_eq!(step(&done, "fix").thread_id.as_deref(), Some(audit.id()));
        assert_eq!(turns(&host, audit.id()), 2);
    }
    assert_eq!(host.threads().len(), 2);
    assert_eq!(host.received().matches(FIX).count(), 2);
}

#[test]
fn a_thread_that_is_no_longer_supervised_gets_nothing_until_it_is_again() {
    let host = Host::new(TEXT);
    host.request(define(SWEEP));
    let (waiting, audit) = sweep(&host, "once");
    audit
        .desk(Desk::ChangePermissionsAtTheComputer(Permissions::Edits))
        .unwrap();
    assert_eq!(audit.read(|t| t.record().permissions), Permissions::Edits);
    answer(&host, &waiting, "fix");
    let paused = host.advance();
    assert_eq!(paused.status, Status::Paused, "{paused:?}");
    assert!(!paused.uncertain);
    assert!(paused.detail.as_deref().unwrap().contains("continue"));
    assert!(request(&host.engine, paused.change(Change::Resume)).is_ok());
    assert_eq!(host.advance().status, Status::Paused);
    assert_eq!(host.threads().len(), 1);
    assert!(!host.received().contains(FIX));

    audit
        .desk(Desk::ChangePermissionsAtTheComputer(Permissions::Manual))
        .unwrap();
    host.request(host.advance().change(Change::Resume));
    let done = finish(&host, &waiting);
    assert_eq!(done.run.status, Status::Completed, "{:?}", done.run);
    let fix = step(&done, "fix");
    assert_eq!(fix.attempts, 3);
    assert_eq!(fix.thread_id.as_deref(), Some(audit.id()));
    assert!(
        fix.failures
            .iter()
            .all(|failure| failure.thread_id.is_none())
    );
    assert_eq!(host.threads().len(), 1);
    assert_eq!(turns(&host, audit.id()), 2);
    assert_eq!(host.received().matches(FIX).count(), 1);
}

#[test]
fn only_an_earlier_agent_result_of_the_same_run_names_a_thread() {
    let parsed = Definition::parse(SWEEP).unwrap();
    assert!(parsed.steps.iter().any(|step| matches!(
        step,
        Step::Agent { name, thread: Some(earlier), .. } if name == "fix" && earlier == "audit"
    )));
    assert!(parsed.steps.iter().any(|step| matches!(
        step,
        Step::Agent { name, thread: None, .. } if name == "audit"
    )));
    let option = "thread: audit.thread,";
    let mut refused: Vec<String> = [
        "payload.name",
        r#""00000000-0000-4000-8000-000000000001""#,
        "answer.thread",
        "audit.value",
        "audit",
        "fixed.thread",
        "audit.thread.id",
    ]
    .iter()
    .map(|value| SWEEP.replace("audit.thread", value))
    .collect();
    refused.push(SWEEP.replace(r#"agent("audit""#, r#"agent.try("audit""#));
    for extra in [
        r#"title: "Fix","#,
        r#"project: "/one","#,
        r#"model: {instanceId: "claude", model: "example"},"#,
        r#"workspace: {type: "root"},"#,
        r#"interactionMode: "default","#,
        r#"runtimeMode: "approval-required","#,
    ] {
        refused.push(SWEEP.replace(option, &format!("{option} {extra}")));
    }
    for source in refused {
        assert!(Definition::parse(&source).is_err(), "{source}");
    }
    assert!(
        Definition::parse(&SWEEP.replace(option, &format!("{option} timeout: \"1 hour\",")))
            .is_ok()
    );
    let saved = r#"{"name":"sweep","version":1,"steps":[
        {"kind":"agent","name":"audit","provider":"claude","brief":"List"},
        {"kind":"agent","name":"fix","provider":"claude","brief":"Fix","thread":"audit"}
    ]}"#;
    assert!(Definition::parse(saved).is_err());
}
