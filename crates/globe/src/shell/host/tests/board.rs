use super::{Says, Served, Settings, answer, close, stays, until};
use crate::shell::tests::click;
use gpui::{TestAppContext, px, size};

#[gpui::test]
fn a_board_opened_offline_links_once_its_project_is_saved(cx: &mut TestAppContext) {
    use crate::shell::board::tests::said;
    use globe_engine::board::Say;
    use std::fs;

    let served = Served::new();
    let _boards = globe_host::serve_board_for_test(&served.engine, served.dir.path()).unwrap();
    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1200.), px(800.)));
    click(view, "talk");
    let original = view.read(|cx| shell.read(cx).spaces[0].board.clone());
    for links in 1..=3 {
        until(view, |cx| {
            cx.read(|cx| shell.read(cx).host.links == links && original.read(cx).online())
        });
        served.cut();
    }
    until(view, |cx| {
        cx.read(|cx| shell.read(cx).host.says == Says::Gone)
    });
    let folder = served.dir.path().join("offline");
    fs::create_dir(&folder).unwrap();
    view.update(|window, cx| shell.update(cx, |s, cx| s.open_folders(vec![folder], window, cx)));
    view.run_until_parked();
    click(view, "talk");
    let added = view.read(|cx| shell.read(cx).spaces[1].board.clone());
    said(&shell, view, 0);
    said(&shell, view, 1);

    // Keep the host's project list unchanged through the first reconnect save.
    let profile = served.dir.path().join("spaces.json");
    fs::remove_file(&profile).unwrap();
    fs::create_dir(&profile).unwrap();
    view.update(|window, cx| shell.update(cx, |s, cx| s.try_again(window, cx)));
    until(view, |cx| cx.read(|cx| original.read(cx).online()));
    assert_eq!(served.engine.spaces().len(), 1);
    assert!(said(&shell, view, 1).is_empty());

    fs::remove_dir(&profile).unwrap();
    shell.update(view, |s, _| s.save());
    until(view, |cx| cx.read(|cx| added.read(cx).online()));
    assert!(view.read(|cx| added.read(cx).refused().is_none()));
    for index in 0..=1 {
        assert!(matches!(&said(&shell, view, index)[..], [Say::Team { .. }]));
    }
    close(&shell, view);
}

#[gpui::test]
fn a_confirmed_request_reaches_the_linked_host_once(cx: &mut TestAppContext) {
    let served = Served::new();
    let _boards = globe_host::serve_board_for_test(&served.engine, served.dir.path()).unwrap();
    let (shell, view) = served.open(cx);
    view.simulate_resize(size(px(1200.), px(800.)));
    let board = view.read(|cx| shell.read(cx).spaces[0].board.clone());
    click(view, "talk");
    until(view, |cx| cx.read(|cx| board.read(cx).online()));
    view.simulate_input("Check the sign-in flow");
    view.simulate_keystrokes("enter");
    assert_eq!(
        view.read(|cx| board.read(cx).state().unwrap().posts.len()),
        0
    );
    click(view, "board-confirm");
    let posted = |cx: &gpui::App| {
        board
            .read(cx)
            .state()
            .unwrap()
            .posts
            .values()
            .filter(|post| {
                post.by == globe_engine::board::By::User
                    && post.fact.says() == Some("Check the sign-in flow")
            })
            .count()
    };
    until(view, |cx| cx.read(|cx| posted(cx) == 1));
    served.cut();
    until(view, |cx| {
        cx.read(|cx| shell.read(cx).host.links >= 2 && board.read(cx).online())
    });
    assert_eq!(view.read(posted), 1);

    // A third loss leaves the window offline until the user asks to reconnect.
    served.cut();
    until(view, |cx| {
        cx.read(|cx| shell.read(cx).host.links == 3 && board.read(cx).online())
    });
    served.cut();
    until(view, |cx| {
        cx.read(|cx| shell.read(cx).host.says == Says::Gone)
    });
    let note = "Keep this request offline";
    view.simulate_input(note);
    let has_draft =
        |p: &crate::spaces::Project| p.profile.board.drafts.values().any(|text| text == note);
    until(view, |cx| {
        cx.read(|cx| has_draft(&shell.read(cx).spaces[0].project))
    });
    assert!(
        stays(&shell, view),
        "a draft awaiting its debounce needs a warning"
    );
    answer(view, "question-stay");
    assert!(stays(&shell, view), "a failed save still needs a warning");
    answer(view, "question-stay");
    view.update(|window, cx| shell.update(cx, |s, cx| s.try_again(window, cx)));
    let profile = served.dir.path().join("spaces.json");
    until(view, |_| {
        Settings::load(&profile).is_ok_and(|s| has_draft(&s.projects[0]))
    });
    assert!(!stays(&shell, view));
    close(&shell, view);
    assert!(has_draft(&Settings::load(&profile).unwrap().projects[0]));
}
