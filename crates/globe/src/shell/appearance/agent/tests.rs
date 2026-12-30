use crate::{
    shell::tests::{click, setup},
    theme::appearance::{Preferences, Tone},
    ui,
};
use globe_engine::engine::cli::theme::Action;
use gpui::{Rgba, TestAppContext, VisualTestContext, px, rgb, size};
use serde_json::json;

#[gpui::test]
fn only_the_current_review_can_save_and_undo_restores_the_previous_profile(
    cx: &mut TestAppContext,
) {
    let (shell, w) = setup(cx);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("appearance.json");
    w.simulate_resize(size(px(920.), px(760.)));
    let thread = w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.preferences = Some(dir.path().join("spaces.json"));
            s.focused_chat(window, cx).read(cx).id().to_owned()
        })
    });
    let initial = Rgba::from(ui::CARD);
    let send = |w: &mut VisualTestContext, id: &str, origin: &str, action| {
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.theme_tool(id.to_string(), origin.to_string(), action, window, cx);
            })
        });
        w.run_until_parked();
    };
    let request = || {
        Action::Review(serde_json::from_value(json!({
        "themeId":"midnight","theme":{"name":"Midnight","appearance":"dark","canvas":"#0a131c","accent":"#88ddee"}
    })).unwrap())
    };
    let apply = |id: &str| Action::Apply { review: id.into() };
    send(w, "foreign", "another thread", request());
    assert!(w.debug_bounds("theme-review-apply").is_none());
    send(w, "first", &thread, request());
    assert!(w.debug_bounds("theme-review-apply").is_some());
    assert_eq!(Rgba::from(ui::CARD), initial);
    send(w, "too-early", &thread, apply("first"));
    assert!(!path.exists());
    click(w, "theme-review-decline");
    send(w, "expired", &thread, request());
    w.update(|_, cx| shell.update(cx, |s, cx| s.cancel_theme_tool("expired", cx)));
    w.run_until_parked();
    send(w, "no-longer-live", &thread, apply("expired"));
    assert!(!path.exists());
    send(w, "second", &thread, request());
    click(w, "theme-review-apply");
    send(w, "wrong-thread", "another thread", apply("second"));
    send(w, "old", &thread, apply("first"));
    assert!(!path.exists());
    send(w, "approved", &thread, apply("second"));
    assert_eq!(Rgba::from(ui::CARD), rgb(0x0a131c));
    assert_eq!(
        Preferences::read(&path).unwrap().selected(Tone::Dark),
        "Midnight"
    );
    click(w, "theme-agent-undo");
    w.run_until_parked();
    send(w, "replay", &thread, apply("second"));
    assert_eq!(Rgba::from(ui::CARD), initial);
    assert_eq!(Preferences::read(&path).unwrap(), Preferences::default());

    send(w, "stale", &thread, request());
    let mut external = Preferences::default();
    external.code_font = Some("Changed by another window".into());
    external.write(&path).unwrap();
    click(w, "theme-review-apply");
    send(w, "would-overwrite", &thread, apply("stale"));
    assert_eq!(Preferences::read(&path).unwrap(), external);
    assert_eq!(Rgba::from(ui::CARD), initial);
    assert!(w.debug_bounds("theme-agent-undo").is_none());
}

#[gpui::test]
fn reviewed_thread_rows_move_the_real_title_and_undo_preserves_an_external_edit(
    cx: &mut TestAppContext,
) {
    let (shell, w) = setup(cx);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("appearance.json");
    w.simulate_resize(size(px(1220.), px(780.)));
    w.simulate_input("Thread with an unsent draft");
    w.run_until_parked();
    let top = |w: &mut VisualTestContext, name| w.debug_bounds(name).unwrap().top();
    let title = "thread-title-0-0";
    let project = "thread-project-0-0";
    assert!(top(w, project) < top(w, title));
    let rows = json!({
        "top":["title","spacer","time"],
        "middle":["projectIcon","projectName"],
        "hidden":["environment","branch","terminals","subagents","pullRequest","issues","agents"]
    });
    let action = Action::Review(serde_json::from_value(json!({"sidebarRowLayout":rows})).unwrap());
    let thread = w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.preferences = Some(dir.path().join("spaces.json"));
            let thread = s.focused_chat(window, cx).read(cx).id().to_owned();
            s.theme_tool("move".into(), thread.clone(), action, window, cx);
            thread
        })
    });
    w.run_until_parked();
    assert!(w.debug_bounds("theme-review-rows").is_some());
    click(w, "theme-review-apply");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.theme_tool(
                "apply".into(),
                thread,
                Action::Apply {
                    review: "move".into(),
                },
                window,
                cx,
            );
        })
    });
    w.run_until_parked();
    assert_eq!(
        serde_json::to_value(Preferences::read(&path).unwrap().rows).unwrap(),
        rows
    );
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(top(w, title) < top(w, project));
    assert!(w.debug_bounds("thread-provider-0-0").is_none());
    click(w, title);
    w.update(|w, cx| shell.update(cx, |s, cx| s.open_themes(w, cx)));
    w.run_until_parked();
    let mut external = Preferences::read(&path).unwrap();
    external.code_font = Some("Newer local preference".into());
    external.write(&path).unwrap();
    click(w, "theme-agent-undo");
    w.run_until_parked();
    assert_eq!(Preferences::read(&path).unwrap(), external);
}
