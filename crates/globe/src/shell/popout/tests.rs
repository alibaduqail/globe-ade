use crate::shell::{
    NewThread, PopOutThread,
    tests::{click, setup},
};
use gpui::{TestAppContext, VisualTestContext};

#[gpui::test]
fn a_popout_has_one_composer_and_returns_its_draft(cx: &mut TestAppContext) {
    let (shell, main) = setup(cx);
    main.simulate_input("one");
    main.dispatch_action(PopOutThread);
    main.run_until_parked();
    assert_eq!(main.cx.windows().len(), 1);
    shell.update(main, |shell, _| shell.popouts.enabled = true);
    main.dispatch_action(PopOutThread);
    main.run_until_parked();
    assert_eq!(main.cx.windows().len(), 2);
    assert!(main.debug_bounds("bring-thread-back").is_some());
    assert!(main.debug_bounds("composer").is_none());
    let here = main.update(|w, _| w.window_handle());
    let other = main.cx.windows().into_iter().find(|w| *w != here).unwrap();
    let mut popout = VisualTestContext::from_window(other, &main.cx);
    assert!(popout.debug_bounds("composer").is_some());
    popout.simulate_input(" two");
    popout.run_until_parked();
    click(main, "bring-thread-back");
    main.run_until_parked();
    assert_eq!(main.cx.windows().len(), 1);
    assert!(main.debug_bounds("composer").is_some());
    main.simulate_input(" three");
    main.run_until_parked();
    shell.read_with(main, |shell, cx| {
        assert_eq!(
            shell.spaces[0].threads[0].read(cx).summary().title,
            "one two three"
        );
    });
}

#[gpui::test]
fn an_empty_popout_can_send_and_return_after_new_thread(cx: &mut TestAppContext) {
    use crate::chat::tests::{
        wait_for,
        worktrees::{agent, idle},
    };

    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let (shell, main) = setup(cx);
    main.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.use_storage(tmp.path().join("support"), window, cx);
            s.engine.use_program(agent(tmp.path()));
            s.open_folders(vec![project.clone()], window, cx);
            s.inbox.scope = crate::shell::inbox::Scope::Project;
            s.popouts.enabled = true;
        });
    });
    main.run_until_parked();
    let first = shell.read_with(main, |s, _| s.open_now().upgrade().unwrap());
    main.dispatch_action(PopOutThread);
    let here = main.update(|w, _| w.window_handle());
    let other = main.cx.windows().into_iter().find(|w| *w != here).unwrap();
    let mut popout = VisualTestContext::from_window(other, &main.cx);
    main.dispatch_action(NewThread);
    let second = shell.read_with(main, |s, _| s.open_now().upgrade().unwrap());
    assert_ne!(first, second);
    let thread = shell.read_with(main, |s, cx| {
        assert!(s.spaces[s.active].threads.contains(&first));
        s.engine.thread(first.read(cx).id()).unwrap()
    });

    main.simulate_input("Main draft");
    popout.simulate_input("Detached prompt");
    popout.simulate_keystrokes("enter");
    wait_for(&mut popout, "detached reply", |_| idle(&thread));
    assert_eq!(
        thread.state(),
        crate::chat::State::Done,
        "{:?}",
        thread.error()
    );
    let log = std::fs::read_to_string(project.join("module")).unwrap();
    assert_eq!(log.matches("Detached prompt").count(), 1);

    popout.dispatch_action(PopOutThread);
    main.run_until_parked();
    assert_eq!(main.cx.windows().len(), 1);
    assert!(main.debug_bounds("composer").is_some());
    shell.read_with(main, |s, cx| {
        assert_eq!(s.open_now().upgrade().unwrap(), first);
        assert_eq!(second.read(cx).typed(cx), "Main draft");
        assert_eq!(
            first.read(cx).turns()[0].prompt.as_deref(),
            Some("Detached prompt")
        );
    });
}

#[gpui::test]
fn closing_a_popout_keeps_the_current_thread_in_the_main_window(cx: &mut TestAppContext) {
    let (shell, main) = setup(cx);
    shell.update(main, |shell, _| shell.popouts.enabled = true);
    main.simulate_input("first");
    main.dispatch_action(PopOutThread);
    main.run_until_parked();
    let here = main.update(|w, _| w.window_handle());
    let other = main.cx.windows().into_iter().find(|w| *w != here).unwrap();
    main.dispatch_action(NewThread);
    main.run_until_parked();
    main.simulate_input("second");
    main.run_until_parked();
    let mut popout = VisualTestContext::from_window(other, &main.cx);
    popout.update(|window, _| window.remove_window());
    main.run_until_parked();
    assert_eq!(main.cx.windows().len(), 1);
    assert!(main.debug_bounds("composer").is_some());
    shell.read_with(main, |shell, cx| {
        let space = &shell.spaces[shell.active];
        assert_eq!(
            space.threads[space.selected].read(cx).summary().title,
            "second"
        );
    });
}

#[gpui::test]
fn popout_shortcuts_target_the_detached_composer_only(cx: &mut TestAppContext) {
    use crate::shell::controls::ChooseModel;
    let (shell, main) = setup(cx);
    shell.update(main, |shell, _| shell.popouts.enabled = true);
    main.simulate_input("first");
    let first = shell.read_with(main, |shell, _| shell.spaces[0].threads[0].clone());
    main.dispatch_action(PopOutThread);
    main.run_until_parked();
    let here = main.update(|w, _| w.window_handle());
    let other = main.cx.windows().into_iter().find(|w| *w != here).unwrap();
    let mut popout = VisualTestContext::from_window(other, &main.cx);
    main.dispatch_action(NewThread);
    main.run_until_parked();
    main.simulate_input("second");
    popout.dispatch_action(ChooseModel);
    popout.run_until_parked();
    assert!(popout.debug_bounds("model-picker").is_some());
    assert!(main.debug_bounds("model-picker").is_none());
    popout.simulate_keystrokes("escape");
    popout.run_until_parked();
    assert!(popout.debug_bounds("model-picker").is_none());
    popout.simulate_input(" only");
    popout.run_until_parked();
    shell.read_with(main, |shell, cx| {
        let space = &shell.spaces[shell.active];
        assert_eq!(first.read(cx).typed(cx), "first only");
        assert_eq!(
            space.threads[space.selected].read(cx).summary().title,
            "second"
        );
    });
}
