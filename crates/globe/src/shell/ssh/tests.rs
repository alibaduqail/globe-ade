use super::{Panel, Permission};
use crate::shell::tests::{click, setup};
use gpui::{Focusable, TestAppContext, px, size};

#[gpui::test]
fn ssh_project_discovery_prepares_a_review_without_connecting(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("fake-ssh");
    globe_testing::script(
        &program,
        r#"#!/bin/sh
set -eu
case "$*" in
  *"exec globe --ssh-projects") printf '%s' '["/srv/alpha","/srv/team notes"]' ;;
  *) exit 63 ;;
esac
"#,
    );
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1200.), px(880.)));
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_panel(Panel::Ssh, window, cx);
            s.ssh.program = Some(program);
            s.ssh
                .host
                .update(cx, |v, cx| v.set_value("dev@builder", window, cx));
        });
    });
    w.run_until_parked();
    click(w, "ssh-discover");
    w.run_until_parked();
    assert!(w.debug_bounds("ssh-project-first").is_some());
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.ssh.host.focus_handle(cx).focus(window, cx);
        });
    });
    w.simulate_input("2");
    w.run_until_parked();
    assert!(w.debug_bounds("ssh-project-first").is_none());
    click(w, "ssh-discover");
    w.run_until_parked();
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.ssh.project.focus_handle(cx).focus(window, cx);
        });
    });
    w.simulate_input("team");
    w.run_until_parked();
    click(w, "ssh-project-first");
    w.run_until_parked();
    assert!(w.debug_bounds("ssh-connect").is_none());
    click(w, "ssh-review");
    w.run_until_parked();
    shell.read_with(w, |s, _| {
        let grant = s.ssh.review.as_ref().unwrap();
        assert_eq!(grant.request.project, "/srv/team notes");
        assert!(grant.request.permissions.is_empty());
        assert!(s.ssh.sessions.is_empty());
    });
}

#[gpui::test]
fn ssh_requires_review_and_never_reuses_a_previous_grant(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1200.), px(880.)));
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_panel(Panel::Ssh, window, cx);
            s.ssh
                .host
                .update(cx, |v, cx| v.set_value("dev@builder", window, cx));
            s.ssh
                .project
                .update(cx, |v, cx| v.set_value("/srv/notes", window, cx));
        });
    });
    w.run_until_parked();
    assert!(w.debug_bounds("ssh-connect").is_none());
    click(w, "ssh-review");
    w.run_until_parked();
    assert!(w.debug_bounds("ssh-connect").is_some());
    click(w, "ssh-git");
    w.run_until_parked();
    shell.read_with(w, |s, _| {
        let request = &s.ssh.review.as_ref().unwrap().request;
        assert_eq!(
            serde_json::to_value(request).unwrap()["permissions"],
            serde_json::json!(["git_write"])
        );
    });
    click(w, "ssh-git");
    w.run_until_parked();
    click(w, "ssh-edit-issues");
    w.run_until_parked();
    shell.read_with(w, |s, _| {
        let request = &s.ssh.review.as_ref().unwrap().request;
        assert_eq!(
            serde_json::to_value(request).unwrap()["permissions"],
            serde_json::json!(["issues", "edit_issues"])
        );
    });
    click(w, "ssh-issues");
    w.run_until_parked();
    assert!(shell.read_with(w, |s, _| {
        s.ssh
            .review
            .as_ref()
            .unwrap()
            .request
            .permissions
            .is_empty()
    }));
    click(w, "ssh-edit-files");
    w.run_until_parked();
    shell.read_with(w, |s, _| {
        let permissions = &s.ssh.review.as_ref().unwrap().request.permissions;
        assert!(permissions.contains(&Permission::Files));
        assert!(permissions.contains(&Permission::EditFiles));
        assert!(!permissions.contains(&Permission::Terminal));
        assert!(s.ssh.sessions.is_empty());
    });
    click(w, "ssh-files");
    w.run_until_parked();
    shell.read_with(w, |s, _| {
        assert!(
            s.ssh
                .review
                .as_ref()
                .unwrap()
                .request
                .permissions
                .is_empty()
        );
    });
    click(w, "ssh-terminal");
    w.run_until_parked();
    click(w, "ssh-edit");
    w.run_until_parked();
    click(w, "ssh-review");
    w.run_until_parked();
    shell.read_with(w, |s, _| {
        assert!(
            s.ssh
                .review
                .as_ref()
                .unwrap()
                .request
                .permissions
                .is_empty()
        );
        assert!(s.ssh.sessions.is_empty());
    });
}
