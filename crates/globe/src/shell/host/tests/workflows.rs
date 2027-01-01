use super::{Served, close, until};
use crate::shell::{OpenWorkflows, tests::click};
use globe_engine::engine::cli::{
    Command, Reply,
    schedules::Schedule,
    workflows::{Action, Status},
};
use gpui::{TestAppContext, px, size};

#[gpui::test]
fn a_saved_definition_runs_only_after_confirmation_and_waits_for_a_human_choice(
    cx: &mut TestAppContext,
) {
    let served = Served::new();
    served.engine.enable_workflows();
    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1140.), px(1080.)));
    view.dispatch_action(OpenWorkflows);
    until(view, |view| view.debug_bounds("workflow-new").is_some());
    click(view, "workflow-new");
    view.run_until_parked();
    click(view, "workflow-discard");
    view.run_until_parked();
    assert!(view.debug_bounds("workflow-empty").is_some());
    assert!(!served.dir.path().join("workflows.json").exists());
    let saved = || {
        let reply = Command::Workflows(Box::new(Action::List))
            .saved(served.dir.path(), &[], false)
            .unwrap();
        let Reply::Workflows(state) = reply else {
            panic!("missing workflow state")
        };
        state
    };
    click(view, "workflow-new");
    view.run_until_parked();
    click(view, "workflow-save");
    until(view, |view| {
        view.debug_bounds("workflow-review-review-1").is_some()
    });
    assert!(saved().runs.is_empty());
    click(view, "workflow-review-review-1");
    until(view, |view| view.debug_bounds("workflow-start").is_some());
    click(view, "workflow-start");
    view.run_until_parked();
    assert!(saved().runs.is_empty());
    click(view, "workflow-save");
    until(view, |view| {
        view.debug_bounds("workflow-answer-0").is_some()
    });
    assert_eq!(saved().questions[0].name, "approve");
    click(view, "workflow-answer-0");
    view.run_until_parked();
    assert_eq!(saved().runs[0].status, Status::Waiting);
    click(view, "workflow-save");
    until(view, |view| view.debug_bounds("workflow-forget").is_some());
    let state = saved();
    assert!(state.questions.is_empty());
    assert_eq!(state.runs.len(), 1);
    assert_eq!(state.runs[0].status, Status::Completed);
    assert_eq!(
        state.runs[0].result,
        Some(serde_json::json!("Review approved"))
    );
    close(&shell, view);
}

#[gpui::test]
fn a_wait_accepts_native_json_and_a_shared_value_can_be_edited_and_removed(
    cx: &mut TestAppContext,
) {
    let served = Served::new();
    served.engine.enable_workflows();
    let command = |action| {
        let stream = globe_host::connect(served.dir.path()).unwrap();
        let reply = Command::Workflows(Box::new(action))
            .request(stream, "test".into())
            .unwrap();
        let Reply::Workflows(state) = reply else {
            panic!("missing workflow state")
        };
        state
    };
    command(Action::Define {
        source: r#"{"name":"build","version":1,"steps":[
            {"kind":"wait","name":"ci","channel":"build"},
            {"kind":"store","name":"keep","key":"ci/latest","from":"ci"}
        ]}"#
        .into(),
    });
    let start = command(Action::Start {
        workflow: "build".into(),
        version: None,
        project: None,
        input: serde_json::json!({}),
        key: Some("ui-test".into()),
        subject: None,
    });
    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1140.), px(1080.)));
    view.dispatch_action(OpenWorkflows);
    assert_eq!(start.runs[0].status, Status::Waiting);
    until(view, |view| view.debug_bounds("workflow-open-0").is_some());
    click(view, "workflow-open-0");
    until(view, |view| view.debug_bounds("workflow-signal").is_some());
    click(view, "workflow-signal");
    view.run_until_parked();
    view.simulate_input(r#"{"status":"ok"}"#);
    click(view, "workflow-save");
    until(view, |view| view.debug_bounds("workflow-forget").is_some());
    click(view, "workflow-back");
    until(view, |view| view.debug_bounds("workflow-store").is_some());
    click(view, "workflow-store");
    until(view, |view| {
        view.debug_bounds("workflow-store-edit-0").is_some()
    });
    let store = || {
        command(Action::Store {
            prefix: String::new(),
        })
        .entries
    };
    assert_eq!(store()[0].value, serde_json::json!({"status":"ok"}));
    click(view, "workflow-store-edit-0");
    view.run_until_parked();
    view.simulate_keystrokes("secondary-a");
    view.simulate_input("false");
    click(view, "workflow-save");
    until(view, |view| {
        view.debug_bounds("workflow-store-delete-0").is_some()
    });
    assert_eq!(store()[0].value, serde_json::json!(false));
    click(view, "workflow-store-delete-0");
    view.run_until_parked();
    assert_eq!(store().len(), 1);
    click(view, "workflow-store-confirm");
    until(view, |view| {
        view.debug_bounds("workflow-store-empty").is_some()
    });
    assert!(store().is_empty());
    close(&shell, view);
}

#[gpui::test]
fn inline_schedules_only_create_the_time_confirmed_in_the_editor(cx: &mut TestAppContext) {
    let served = Served::new();
    served.engine.enable_workflows();
    let command = |action| {
        let stream = globe_host::connect(served.dir.path()).unwrap();
        let Reply::Workflows(snapshot) = Command::Workflows(Box::new(action))
            .request(stream, "test".into())
            .unwrap()
        else {
            panic!("missing workflow state")
        };
        snapshot
    };
    let source = r#"const { workflow, Tick, every, daily } = T3;
        workflow("clock", {version:1, payload:Tick, triggers:[
            daily("9:15", {weekdays:[1,3]}), every("2 hours")
        ]}, Effect.fn(function* (tick) { return tick.scheduledAt; }));"#;
    command(Action::Define {
        source: source.into(),
    });
    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1140.), px(1150.)));
    view.dispatch_action(OpenWorkflows);
    until(view, |v| {
        v.debug_bounds("workflow-review-clock-1").is_some()
    });
    click(view, "workflow-review-clock-1");
    until(view, |v| v.debug_bounds("workflow-schedule").is_some());
    click(view, "workflow-schedule");
    view.run_until_parked();
    click(view, "workflow-trigger-0");
    view.run_until_parked();
    click(view, "workflow-discard");
    view.run_until_parked();
    assert!(command(Action::List).timers.is_empty());
    click(view, "workflow-schedule");
    view.run_until_parked();
    click(view, "workflow-trigger-1");
    view.run_until_parked();
    assert!(command(Action::List).timers.is_empty());
    click(view, "workflow-save");
    until(view, |v| v.debug_bounds("workflow-pause-0").is_some());
    let state = command(Action::List);
    assert!(state.runs.is_empty());
    assert_eq!(state.timers.len(), 1);
    assert_eq!(
        state.timers[0].schedule,
        Schedule::Interval { minutes: 120 }
    );
    close(&shell, view);
}

#[gpui::test]
fn a_workflow_schedule_needs_confirmation_and_can_be_paused_resumed_and_removed(
    cx: &mut TestAppContext,
) {
    let served = Served::new();
    served.engine.enable_workflows();
    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1140.), px(1150.)));
    let saved = || {
        let Reply::Workflows(state) = Command::Workflows(Box::new(Action::List))
            .saved(served.dir.path(), &[], false)
            .unwrap()
        else {
            panic!("missing workflow state")
        };
        assert!(state.runs.is_empty());
        state.timers
    };
    view.dispatch_action(OpenWorkflows);
    until(view, |v| v.debug_bounds("workflow-new").is_some());
    click(view, "workflow-new");
    view.run_until_parked();
    click(view, "workflow-save");
    until(view, |v| {
        v.debug_bounds("workflow-review-review-1").is_some()
    });
    click(view, "workflow-review-review-1");
    until(view, |v| v.debug_bounds("workflow-schedule").is_some());
    click(view, "workflow-schedule");
    view.run_until_parked();
    assert!(saved().is_empty());
    click(view, "workflow-save");
    until(view, |v| v.debug_bounds("workflow-pause-0").is_some());
    assert_eq!(saved().len(), 1);
    click(view, "workflow-pause-0");
    until(view, |v| v.debug_bounds("workflow-resume-0").is_some());
    assert!(saved()[0].paused);
    click(view, "workflow-resume-0");
    until(view, |v| v.debug_bounds("workflow-pause-0").is_some());
    assert!(!saved()[0].paused);
    click(view, "workflow-unschedule-0");
    view.run_until_parked();
    assert_eq!(saved().len(), 1);
    click(view, "workflow-unschedule-confirm");
    until(view, |v| v.debug_bounds("workflow-timers-empty").is_some());
    assert!(saved().is_empty());
    close(&shell, view);
}

#[gpui::test]
fn a_parent_can_open_its_waiting_child_and_return_to_the_collected_result(cx: &mut TestAppContext) {
    let served = Served::new();
    served.engine.enable_workflows();
    for source in [
        r#"{"name":"review","version":1,"steps":[{"kind":"ask","name":"approve","title":"Approve?","choices":["Yes","No"]}]}"#,
        r#"{"name":"owner","version":1,"steps":[{"kind":"invoke","name":"check","workflow":"review","version":1}]}"#,
    ] {
        let stream = globe_host::connect(served.dir.path()).unwrap();
        Command::Workflows(Box::new(Action::Define {
            source: source.into(),
        }))
        .request(stream, "test".into())
        .unwrap();
    }
    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1140.), px(1180.)));
    view.dispatch_action(OpenWorkflows);
    until(view, |v| {
        v.debug_bounds("workflow-review-owner-1").is_some()
    });
    click(view, "workflow-review-owner-1");
    until(view, |v| v.debug_bounds("workflow-start").is_some());
    click(view, "workflow-start");
    view.run_until_parked();
    click(view, "workflow-save");
    until(view, |v| v.debug_bounds("workflow-child-check").is_some());
    click(view, "workflow-child-check");
    until(view, |v| v.debug_bounds("workflow-answer-0").is_some());
    click(view, "workflow-answer-0");
    view.run_until_parked();
    click(view, "workflow-save");
    until(view, |v| v.debug_bounds("workflow-forget").is_some());
    click(view, "workflow-parent");
    until(view, |v| v.debug_bounds("workflow-child-check").is_some());
    assert!(view.debug_bounds("workflow-forget").is_some());
    let Reply::Workflows(state) = Command::Workflows(Box::new(Action::List))
        .saved(served.dir.path(), &[], false)
        .unwrap()
    else {
        panic!("missing workflows")
    };
    assert_eq!(state.runs.len(), 2);
    assert!(state.runs.iter().all(|run| run.status == Status::Completed));
    close(&shell, view);
}

#[gpui::test]
fn tracker_triggers_use_the_declared_name_and_offer_no_secret_path(cx: &mut TestAppContext) {
    let served = Served::new();
    served.engine.enable_workflows();
    let (shell, view) = served.open(cx);
    let project = served.engine.spaces()[0].id();
    let source = format!(
        r#"const {{ workflow, issues, Issue }} = T3;
        workflow("triage", {{
            version: 1,
            payload: Issue,
            triggers: [issues.opened({{ project: "{project}" }})],
        }}, Effect.fn(function* (issue) {{ return issue.title; }}));"#
    );
    let stream = globe_host::connect(served.dir.path()).unwrap();
    Command::Workflows(Box::new(Action::Define { source }))
        .request(stream, "test".into())
        .unwrap();
    view.simulate_resize(size(px(1220.), px(1250.)));
    view.dispatch_action(OpenWorkflows);
    until(view, |v| {
        v.debug_bounds("workflow-review-triage-1").is_some()
    });
    click(view, "workflow-review-triage-1");
    until(view, |v| v.debug_bounds("workflow-hook").is_some());
    click(view, "workflow-hook");
    view.run_until_parked();
    click(view, "workflow-save");
    until(view, |v| v.debug_bounds("hook-pause-0").is_some());
    assert!(view.debug_bounds("hook-copy-0").is_none());
    assert!(view.debug_bounds("hook-rotate-0").is_none());
    click(view, "hook-pause-0");
    until(view, |v| v.debug_bounds("hook-resume-0").is_some());
    click(view, "hook-remove-0");
    view.run_until_parked();
    click(view, "hook-remove-confirm");
    until(view, |v| v.debug_bounds("workflow-hooks-empty").is_some());
    close(&shell, view);
}

#[gpui::test]
fn webhook_paths_need_a_deliberate_copy_and_rotation_expires_the_previous_path(
    cx: &mut TestAppContext,
) {
    let served = Served::new();
    served.engine.enable_workflows();
    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1220.), px(1250.)));
    view.dispatch_action(OpenWorkflows);
    until(view, |v| v.debug_bounds("workflow-new").is_some());
    click(view, "workflow-new");
    view.run_until_parked();
    click(view, "workflow-save");
    until(view, |v| {
        v.debug_bounds("workflow-review-review-1").is_some()
    });
    click(view, "workflow-review-review-1");
    until(view, |v| v.debug_bounds("workflow-hook").is_some());
    view.write_to_clipboard(gpui::ClipboardItem::new_string("untouched".into()));
    click(view, "workflow-hook");
    view.run_until_parked();
    click(view, "workflow-save");
    until(view, |v| v.debug_bounds("hook-copy-0").is_some());
    assert_eq!(
        view.read_from_clipboard().unwrap().text().as_deref(),
        Some("untouched")
    );
    click(view, "hook-copy-0");
    until(view, |v| v.debug_bounds("hook-copied-0").is_some());
    let path = view.read_from_clipboard().unwrap().text().unwrap();
    assert!(path.starts_with("/api/hooks/wf-"));
    click(view, "hook-pause-0");
    until(view, |v| v.debug_bounds("hook-resume-0").is_some());
    click(view, "hook-rotate-0");
    view.run_until_parked();
    click(view, "hook-rotate-confirm");
    until(view, |v| {
        v.debug_bounds("hook-rotate-confirm").is_none() && v.debug_bounds("hook-copy-0").is_some()
    });
    click(view, "hook-copy-0");
    until(view, |v| v.debug_bounds("hook-copied-0").is_some());
    assert!(view.read_from_clipboard().unwrap().text().unwrap() != path);
    click(view, "hook-resume-0");
    until(view, |v| v.debug_bounds("hook-pause-0").is_some());
    click(view, "hook-remove-0");
    view.run_until_parked();
    click(view, "hook-remove-confirm");
    until(view, |v| v.debug_bounds("workflow-hooks-empty").is_some());
    close(&shell, view);
}
