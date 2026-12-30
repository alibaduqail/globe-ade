use super::{Served, close, until, work};
use crate::shell::tests::click;
use globe_core::runtime::Permissions;
use globe_engine::{
    engine::cli::{
        Command, Reply,
        schedules::{Action, Destination, Schedule, Spec, State},
    },
    thread::Action as Desktop,
};
use gpui::{TestAppContext, VisualTestContext, px, size};

#[gpui::test]
fn a_proposed_schedule_is_only_armed_by_the_native_confirmation(cx: &mut TestAppContext) {
    let served = Served::new();
    served.engine.enable_schedules();
    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1140.), px(1080.)));
    let thread = view.read(|cx| {
        let shell = shell.read(cx);
        let space = &shell.spaces[0];
        shell
            .engine
            .thread(space.threads[space.selected].read(cx).id())
            .unwrap()
    });
    thread
        .desk(Desktop::ChangePermissionsAtTheComputer(Permissions::Manual))
        .unwrap();
    work(&served, &shell, view);
    let origin = served.engine.thread(thread.id()).unwrap();
    let draft = Spec {
        title: "Daily recap".into(),
        prompt: "Summarize the pending changes".into(),
        project: served.engine.spaces()[0].id(),
        model: origin.read(|t| t.model(&served.engine.models())),
        schedule: Schedule::Interval { minutes: 1440 },
        destination: Destination::Thread {
            thread: thread.id().to_owned(),
        },
    };
    let propose = |view: &mut VisualTestContext| {
        view.update(|w, cx| {
            shell.update(cx, |s, cx| {
                s.propose_schedule(draft.clone(), w, cx).unwrap();
                assert!(s.propose_schedule(draft.clone(), w, cx).is_err());
            })
        });
        view.run_until_parked();
        assert!(view.debug_bounds("schedule-save").is_some());
    };
    let saved = || {
        let reply = Command::Schedules(Box::new(Action::List))
            .saved(served.dir.path(), &[], false)
            .unwrap();
        let Reply::Schedules(tasks) = reply else {
            panic!("expected scheduled tasks")
        };
        tasks
    };
    propose(view);
    assert!(saved().is_empty());
    click(view, "schedule-discard");
    view.run_until_parked();
    assert!(saved().is_empty());
    propose(view);
    click(view, "schedule-save");
    until(view, |view| view.debug_bounds("schedule-new").is_some());
    let tasks = saved();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].spec, draft);
    assert!(matches!(tasks[0].state, State::Active { .. }));
    assert!(tasks[0].history.is_empty());
    assert!(origin.queue().is_empty());
    close(&shell, view);
}
