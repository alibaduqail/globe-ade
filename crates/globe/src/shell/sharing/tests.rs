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
    w.simulate_resize(size(px(720.), px(760.)));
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
    w.simulate_keystrokes("pagedown");
    w.run_until_parked();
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
