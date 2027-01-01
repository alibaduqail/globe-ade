use super::{Origin, Panel};
use crate::shell::tests::{click, setup};
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size};

#[gpui::test]
fn each_destination_stays_reachable_in_the_shortest_settings_window(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(crate::placement::LEAST);
    w.update(|window, cx| {
        shell.update(cx, |s, cx| s.open_panel(Panel::LocalServer, window, cx));
    });
    w.run_until_parked();
    let sidebar = w.debug_bounds("sidebar").expect("settings navigation");
    for id in ["appearance", "local-server", "phone", "shortcuts"] {
        let item = w.debug_bounds(id).expect("settings item");
        assert!(
            item.top() >= sidebar.top() && item.bottom() <= sidebar.bottom(),
            "{id} clipped"
        );
    }
    click(w, "shortcuts");
    assert!(shell.read_with(w, |s, _| s.panel == Some(Panel::Shortcuts)));
}

#[gpui::test]
fn each_switch_grants_only_its_own_access_until_settings_close(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    // Tall enough to press every switch without scrolling.
    w.simulate_resize(size(px(720.), px(1600.)));
    let open = |w: &mut VisualTestContext| {
        w.update(|window, cx| {
            shell.update(cx, |s, cx| s.open_panel(Panel::LocalServer, window, cx));
        });
        w.run_until_parked();
    };
    let grants = |w: &VisualTestContext| {
        shell.read_with(w, |s, _| {
            let access = s.share_draft().unwrap().access();
            [
                access.operate,
                access.changes,
                access.files,
                access.edit_files,
                access.terminal,
            ]
        })
    };
    open(w);
    assert_eq!(grants(w), [false; 5]);
    assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().extras.is_empty()));
    click(w, "local-server-edit-issues");
    let access = shell.read_with(w, |s, _| s.share_draft().unwrap().access());
    assert!(access.issues && access.edit_issues);
    assert_eq!(
        access.scopes(),
        ["orchestration:read", "issues:read", "issues:write"]
    );
    assert_eq!(grants(w), [false; 5]);
    click(w, "local-server-edit-issues");
    let access = shell.read_with(w, |s, _| s.share_draft().unwrap().access());
    assert_eq!(access.scopes(), ["orchestration:read", "issues:read"]);
    click(w, "local-server-edit-issues");
    click(w, "local-server-issues");
    assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().extras.is_empty()));
    click(w, "local-server-issues");
    let access = shell.read_with(w, |s, _| s.share_draft().unwrap().access());
    assert_eq!(access.scopes(), ["orchestration:read", "issues:read"]);
    assert_eq!(grants(w), [false; 5]);
    click(w, "local-server-issues");
    assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().extras.is_empty()));
    for (selector, is_git) in [
        ("local-server-git", true),
        ("local-server-tailscale", false),
    ] {
        click(w, selector);
        let grant = shell.read_with(w, |s, _| s.share_draft().unwrap());
        assert_eq!(grant.access().git_write, is_git);
        assert_eq!(grant.extras.contains(&super::Permission::Tailnet), !is_git);
        assert_eq!(grants(w), [false; 5]);
        click(w, selector);
        assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().extras.is_empty()));
    }
    for (selector, expected) in [
        ("local-server-operate", [true, false, false, false, false]),
        ("local-server-changes", [false, true, false, false, false]),
        ("local-server-files", [false, false, true, false, false]),
        ("local-server-terminal", [false, false, false, false, true]),
    ] {
        click(w, selector);
        assert_eq!(grants(w), expected);
        click(w, selector);
        assert_eq!(grants(w), [false; 5]);
    }
    click(w, "local-server-edit-files");
    assert_eq!(grants(w), [false, false, true, true, false]);
    click(w, "local-server-edit-files");
    assert_eq!(grants(w), [false, false, true, false, false]);
    click(w, "local-server-edit-files");
    click(w, "local-server-files");
    assert_eq!(grants(w), [false; 5]);
    click(w, "local-server-terminal");
    click(w, "local-server-edit-issues");
    click(w, "done");
    open(w);
    assert_eq!(grants(w), [false; 5]);
    assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().extras.is_empty()));
    assert!(w.debug_bounds("local-server-token").is_none());
}

#[gpui::test]
fn switching_projects_discards_access_and_a_pending_press(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    let other = tempfile::tempdir().unwrap();
    w.simulate_resize(size(px(900.), px(760.)));
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_folders(vec![other.path().to_owned()], window, cx);
            s.open_panel(Panel::LocalServer, window, cx);
        });
    });
    w.run_until_parked();
    w.simulate_keystrokes("pagedown");
    w.run_until_parked();
    click(w, "local-server-files");
    let point = w.debug_bounds("local-server-terminal").unwrap().center();
    w.simulate_mouse_down(point, MouseButton::Left, Modifiers::default());
    w.update(|window, cx| {
        shell.update(cx, |s, cx| s.switch(0, window, cx));
    });
    w.run_until_parked();
    w.simulate_mouse_up(point, MouseButton::Left, Modifiers::default());
    let access = shell.read_with(w, |s, _| s.share_draft().unwrap().access());
    assert!(!access.terminal && !access.files);
    for origin in [Origin::Welcome, Origin::Scratch] {
        shell.update(w, |s, cx| {
            s.spaces[s.active].origin = origin;
            cx.notify();
        });
        w.run_until_parked();
        assert!(w.debug_bounds("local-server-start").is_none());
    }
}

#[gpui::test]
fn a_custom_frontend_needs_agreement_grants_nothing_and_can_be_undone(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(900.), px(1600.)));
    let open = |w: &mut VisualTestContext| {
        w.update(|window, cx| {
            shell.update(cx, |s, cx| s.open_panel(Panel::LocalServer, window, cx));
        });
        w.run_until_parked();
    };
    let frontend = |w: &VisualTestContext| {
        shell.read_with(w, |s, _| {
            let grant = s.share_draft().unwrap();
            assert_eq!(grant.access().scopes(), ["orchestration:read"]);
            grant.frontend
        })
    };
    let pick = |w: &mut VisualTestContext, folder: &std::path::Path| {
        click(w, "local-server-frontend-choose");
        assert!(w.did_prompt_for_paths());
        let folder = folder.to_owned();
        w.simulate_path_prompt_response(|_| Some(vec![folder]));
        w.run_until_parked();
    };
    let build = tempfile::tempdir().unwrap();
    open(w);
    assert_eq!(frontend(w), None);

    std::fs::write(build.path().join("index.html"), "app").unwrap();
    pick(w, build.path());
    assert!(w.debug_bounds("local-server-frontend-trust").is_none());

    std::fs::create_dir(build.path().join("assets")).unwrap();
    pick(w, build.path());
    assert_eq!(frontend(w), None, "picking a folder is not an agreement");
    click(w, "local-server-frontend-cancel");
    w.run_until_parked();
    assert!(w.debug_bounds("local-server-frontend-trust").is_none());

    // A web page can't edit issues, whichever the owner turns on first.
    pick(w, build.path());
    click(w, "local-server-edit-issues");
    w.run_until_parked();
    click(w, "local-server-frontend-trust");
    w.run_until_parked();
    assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().frontend.is_none()));
    click(w, "local-server-issues");
    w.run_until_parked();
    click(w, "local-server-frontend-trust");
    w.run_until_parked();
    let real = build.path().canonicalize().unwrap();
    assert_eq!(frontend(w), Some(real.clone()));
    click(w, "local-server-edit-issues");
    w.run_until_parked();
    assert_eq!(frontend(w), Some(real.clone()));

    // The choice outlives Settings, and a folder that waits for review does not.
    click(w, "local-server-frontend-choose");
    w.run_until_parked();
    click(w, "done");
    let late = real.clone();
    w.simulate_path_prompt_response(|_| Some(vec![late]));
    w.run_until_parked();
    open(w);
    assert!(w.debug_bounds("local-server-frontend-trust").is_none());
    assert_eq!(frontend(w), Some(real));

    click(w, "local-server-frontend-restore");
    w.run_until_parked();
    assert_eq!(frontend(w), None);
    assert!(w.debug_bounds("local-server-frontend-restore").is_none());

    // Another project starts without it.
    pick(w, build.path());
    click(w, "local-server-frontend-trust");
    w.run_until_parked();
    let other = tempfile::tempdir().unwrap();
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_folders(vec![other.path().to_owned()], window, cx);
            s.open_panel(Panel::LocalServer, window, cx);
        });
    });
    w.run_until_parked();
    assert_eq!(frontend(w), None);
}
