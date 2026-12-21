// A glob import would bring in `gpui::test` and make `#[gpui::test]` expand into itself.
use super::{CARD_INSET, Shell};
use crate::{
    archive::Worker,
    history::{History, Record},
};
use gpui::{Entity, TestAppContext, px, size};

fn setup(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(crate::initialize);
    let (root, cx) = cx.add_window_view(crate::root);
    let shell = root.read_with(cx, |root, _| {
        root.view().clone().downcast::<Shell>().unwrap()
    });
    (shell, cx)
}

#[gpui::test]
fn the_card_takes_the_width_the_sidebar_leaves(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);

    for width in [720., 1320.] {
        cx.simulate_resize(size(px(width), px(600.)));
        cx.run_until_parked();

        let sidebar = cx.debug_bounds("sidebar").unwrap();
        let card = cx.debug_bounds("card").unwrap();
        assert_eq!(sidebar.left(), px(0.));
        assert_eq!(sidebar.size.width, px(264.));
        assert_eq!(card.left(), sidebar.right());
        assert_eq!(card.right(), px(width) - CARD_INSET);
        assert_eq!(card.size.height, px(600.) - CARD_INSET * 2.);
    }
}

#[gpui::test]
fn sidebar_drag_previews_the_width_and_saves_only_a_changed_release(cx: &mut TestAppContext) {
    use gpui::MouseButton::Left;
    let (shell, cx) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |s, _| s.preferences = Some(file.clone()));
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();

    let start = point(px(262.), px(30.));
    cx.simulate_event(gpui::MouseDownEvent {
        button: Left,
        position: start,
        click_count: 2,
        ..Default::default()
    });
    cx.simulate_mouse_up(start, Left, Modifiers::default());
    assert!(!file.exists());

    cx.simulate_mouse_down(start, Left, Modifiers::default());
    cx.simulate_mouse_move(point(px(362.), px(180.)), Left, Modifiers::default());
    assert_eq!(cx.debug_bounds("sidebar").unwrap().right(), px(364.));
    assert_eq!(cx.debug_bounds("globe-brand").unwrap().center().x, px(182.));
    assert_eq!(cx.debug_bounds("card").unwrap().left(), px(364.));
    assert!(!file.exists());
    cx.simulate_mouse_up(point(px(398.), px(240.)), Left, Modifiers::default());
    assert_eq!(
        super::Settings::load(&file).unwrap().sidebar_width,
        px(400.)
    );
    cx.simulate_mouse_move(point(px(500.), px(300.)), None, Modifiers::default());
    assert_eq!(cx.debug_bounds("card").unwrap().left(), px(400.));
    add_project(cx);
    assert_eq!(cx.debug_bounds("card").unwrap().left(), px(400.));
}

fn drag_sidebar(cx: &mut VisualTestContext, x: f32) {
    use gpui::MouseButton::Left;
    let start = cx.debug_bounds("sidebar-handle").unwrap().center();
    let end = point(px(x), start.y);
    cx.simulate_mouse_down(start, Left, Modifiers::default());
    cx.simulate_mouse_move(end, Left, Modifiers::default());
    cx.simulate_mouse_up(end, Left, Modifiers::default());
}

#[gpui::test]
fn collapsing_the_sidebar_keeps_focus_and_restores_the_resized_width(cx: &mut TestAppContext) {
    cx.update(super::register_menu);
    let (shell, cx) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |s, _| s.preferences = Some(file.clone()));
    cx.simulate_resize(size(px(960.), px(800.)));
    cx.run_until_parked();
    drag_sidebar(cx, 360.);
    let focus = cx.update(|w, cx| w.focused(cx).unwrap());
    let toggle = cx.debug_bounds("toggle-sidebar").unwrap();
    click(cx, "toggle-sidebar");
    assert!(cx.update(|w, _| focus.is_focused(w)));
    assert_eq!(cx.debug_bounds("toggle-sidebar").unwrap(), toggle);
    assert!(cx.debug_bounds("sidebar").is_none());
    assert!(cx.debug_bounds("sidebar-handle").is_none());
    let card = cx.debug_bounds("card").unwrap();
    assert_eq!(card.origin, point(px(8.), px(44.)));
    assert_eq!(card.right(), px(952.));
    assert_eq!(card.bottom(), px(792.));
    let saved = super::Settings::load(&file).unwrap();
    assert!(saved.sidebar_collapsed);
    assert_eq!(saved.sidebar_width, px(360.));

    cx.simulate_keystrokes("cmd-s");
    assert!(cx.update(|w, _| focus.is_focused(w)));
    assert_eq!(cx.debug_bounds("sidebar").unwrap().right(), px(360.));
    assert_eq!(cx.debug_bounds("card").unwrap().left(), px(360.));
    assert!(!super::Settings::load(&file).unwrap().sidebar_collapsed);
    cx.simulate_keystrokes("cmd-s");
    assert!(cx.debug_bounds("sidebar").is_none());
}

#[gpui::test]
fn settings_stay_accessible_with_the_workspace_sidebar_hidden(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.run_until_parked();
    click(cx, "example");
    click(cx, "toggle-sidebar");
    click(cx, "settings");
    assert_eq!(cx.debug_bounds("settings-panel").unwrap().left(), px(264.));
    assert!(cx.debug_bounds("sidebar-handle").is_some());
    click(cx, "spaces");
    click(cx, "done");
    assert!(cx.debug_bounds("transcript").is_some());
    assert!(cx.debug_bounds("sidebar").is_none());
    click(cx, "toggle-sidebar");
    assert!(cx.debug_bounds("sidebar").is_some());
}

#[gpui::test]
fn sidebar_limits_keep_settings_usable_and_restore_the_preferred_width(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    cx.simulate_resize(size(px(960.), px(800.)));
    cx.run_until_parked();
    drag_sidebar(cx, 80.);
    assert_eq!(cx.debug_bounds("card").unwrap().left(), px(220.));
    let brand = cx.debug_bounds("globe-brand").unwrap();
    assert_eq!(brand.center().x, px(110.));
    assert!(brand.left() >= px(80.));
    assert!(brand.bottom() <= px(44.));
    assert!(brand.right() <= cx.debug_bounds("settings").unwrap().left());
    add_project(cx);
    click(cx, "settings");
    assert_eq!(cx.debug_bounds("settings-panel").unwrap().left(), px(220.));
    assert_eq!(cx.debug_bounds("globe-brand").unwrap(), brand);
    let dial = cx.debug_bounds("dither").unwrap();
    drag_sidebar(cx, 800.);
    let panel = cx.debug_bounds("settings-panel").unwrap();
    assert_eq!(panel.left(), px(480.));
    assert_eq!(cx.debug_bounds("globe-brand").unwrap().center().x, px(240.));
    assert!(cx.debug_bounds("dither").unwrap().size.width < dial.size.width);
    assert!(cx.debug_bounds("app-icon-11").unwrap().right() <= panel.right());
    click(cx, "done");

    cx.simulate_resize(size(px(720.), px(500.)));
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("card").unwrap().size.width, px(448.));
    assert_eq!(cx.debug_bounds("globe-brand").unwrap().center().x, px(132.));
    click(cx, "sidebar-handle");
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("card").unwrap().left(), px(480.));
}

#[gpui::test]
fn example_and_prompt_navigation(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    click(cx, "example");
    cx.update(|_, cx| cx.set_reduce_motion(true));
    for (button, expected) in [("prompt-2", 2), ("previous", 1), ("next", 2)] {
        let position = cx.debug_bounds(button).unwrap().center();
        cx.simulate_click(position, gpui::Modifiers::default());
        assert_eq!(
            shell.read_with(cx, |s, cx| s.spaces[s.active].example.read(cx).current),
            expected
        );
    }
    for (button, is_open) in [("close-example", false), ("example", true)] {
        let position = cx.debug_bounds(button).unwrap().center();
        cx.simulate_click(position, gpui::Modifiers::default());
        assert_eq!(cx.debug_bounds("transcript").is_some(), is_open);
    }
}
use crate::theme::{Grain, Hue};
use gpui::{Modifiers, ScrollDelta, ScrollEvent, TouchPhase, VisualTestContext, point};
use std::{path::PathBuf, time::Duration};

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let p = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"))
        .center();
    cx.simulate_click(p, Modifiers::default());
}

fn swipe(cx: &mut VisualTestContext, x: f32, y: f32, phase: TouchPhase) {
    let position = cx
        .debug_bounds("card")
        .or_else(|| cx.debug_bounds("settings-panel"))
        .unwrap()
        .center();
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(x), px(y))),
        touch_phase: phase,
        ..Default::default()
    });
}

fn finish_slide(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(380));
    cx.update(|w, cx| w.simulate_next_frame(cx));
    cx.run_until_parked();
}

fn add_project(cx: &mut VisualTestContext) {
    click(cx, "open-folder");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files);
        Some(vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")])
    });
    cx.run_until_parked();
    finish_slide(cx);
}

#[gpui::test]
fn swiping_changes_space_but_vertical_flow_keeps_its_place(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    click(cx, "example");
    add_project(cx);
    click(cx, "graph-preview");
    assert_eq!(shell.read_with(cx, |s, _| s.active), 1);
    assert!(cx.debug_bounds("back").is_some());
    cx.simulate_event(ScrollEvent {
        position: point(px(100.), px(390.)),
        delta: ScrollDelta::Pixels(point(px(110.), px(-1.))),
        touch_phase: TouchPhase::Started,
        ..Default::default()
    });
    finish_slide(cx);
    assert_eq!(shell.read_with(cx, |s, _| s.active), 0);
    // A diagonal gesture that began vertically stays in the transcript.
    swipe(cx, -3., -900., TouchPhase::Started);
    swipe(cx, -120., -2., TouchPhase::Moved);
    assert_eq!(
        shell.read_with(cx, |s, cx| (s.active, s.spaces[0].example.read(cx).current)),
        (0, 1)
    );
    swipe(cx, -40., -1., TouchPhase::Started);
    swipe(cx, -60., -2., TouchPhase::Moved);
    swipe(cx, -400., 0., TouchPhase::Moved);
    finish_slide(cx);
    assert_eq!(shell.read_with(cx, |s, _| s.active), 1);
    click(cx, "space-0");
    finish_slide(cx);
    assert_eq!(
        shell.read_with(cx, |s, cx| (s.active, s.spaces[0].example.read(cx).current)),
        (0, 1)
    );
}

#[gpui::test]
fn preferences_and_pages_are_independent_on_a_small_window(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.run_until_parked();
    click(cx, "example");
    let original = shell.read_with(cx, |s, _| s.spaces[0].project.theme);
    click(cx, "graph-preview");
    assert!(cx.debug_bounds("back").is_some());
    let graph_control = cx.debug_bounds("graph-preview").unwrap();
    let project = cx.debug_bounds("space-0").unwrap();
    assert!(graph_control.size.height >= px(33.));
    assert!(graph_control.bottom() <= project.top());
    click(cx, "back");
    assert!(cx.debug_bounds("transcript").is_some());
    add_project(cx);
    add_project(cx);
    click(cx, "settings");
    click(cx, "Top-2");
    click(cx, "Bottom-3");
    click(cx, "dither");
    cx.simulate_keystrokes("end");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.spaces.len(), 2);
        assert!(s.slide.is_none());
        let theme = s.spaces[1].project.theme;
        assert_eq!(
            (theme.top, theme.bottom, theme.grain),
            (Hue::Honey, Hue::Moss, Grain::new(100))
        );
        assert_eq!(s.spaces[0].project.theme, original);
    });
    click(cx, "spaces");
    click(cx, "remove");
    click(cx, "done");
    assert_eq!(shell.read_with(cx, |s, _| s.spaces.len()), 1);
    assert!(cx.debug_bounds("transcript").is_some());
}

#[gpui::test]
fn app_icon_persists_across_spaces_and_theme_resets(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |s, _| s.preferences = Some(file.clone()));
    cx.simulate_resize(size(px(1240.), px(820.)));
    cx.run_until_parked();
    add_project(cx);
    click(cx, "settings");
    click(cx, "app-icon-11");
    let chosen = crate::icon::Icon::ALL[11];
    assert_eq!(super::Settings::load(&file).unwrap().icon, chosen);
    click(cx, "spaces");
    click(cx, "activate-0");
    click(cx, "appearance");
    click(cx, "reset-theme");
    assert_eq!(shell.read_with(cx, |s, _| s.icon), chosen);
    assert_eq!(super::Settings::load(&file).unwrap().icon, chosen);

    cx.simulate_resize(size(px(720.), px(500.)));
    cx.run_until_parked();
    let panel = cx.debug_bounds("settings-panel").unwrap();
    let last = cx.debug_bounds("app-icon-11").unwrap();
    assert!(last.right() <= panel.right());
    assert!(last.size.width >= px(28.));
    assert!(last.size.height >= px(28.));
}

#[gpui::test]
fn command_comma_and_escape_restore_the_active_page(cx: &mut TestAppContext) {
    cx.update(super::register_menu);
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(1240.), px(820.)));
    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.run_until_parked();
    click(cx, "example");
    click(cx, "prompt-2");
    cx.simulate_keystrokes("cmd-,");
    assert!(cx.debug_bounds("settings-panel").is_some());
    click(cx, "subscriptions");
    assert!(cx.debug_bounds("accounts").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("transcript").is_some());
    assert_eq!(
        shell.read_with(cx, |shell, cx| shell.spaces[0].example.read(cx).current),
        2
    );
    click(cx, "graph-preview");
    cx.simulate_keystrokes("cmd-,");
    assert!(cx.debug_bounds("appearance").is_some());
    click(cx, "done");
    assert!(cx.debug_bounds("back").is_some());
}

#[gpui::test]
fn settings_ignore_swipes_and_apply_changes_to_only_the_selected_space(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.run_until_parked();
    add_project(cx);
    click(cx, "settings");
    let active = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.active);
    swipe(cx, 160., 0., TouchPhase::Started);
    assert_eq!(active(cx), 1);
    click(cx, "spaces");
    click(cx, "activate-0");
    assert_eq!(active(cx), 0);
    click(cx, "appearance");
    click(cx, "Bottom-7");
    click(cx, "dither");
    cx.simulate_keystrokes("end");
    click(cx, "reset-theme");
    shell.read_with(cx, |s, _| {
        assert_eq!(s.spaces[0].project.theme, super::Theme::for_space(0));
        assert_eq!(s.spaces[1].project.theme, super::Theme::for_space(1));
    });
    click(cx, "done");
    swipe(cx, -110., 0., TouchPhase::Started);
    assert_eq!(active(cx), 1);
}

#[gpui::test]
fn two_finger_rotation_owns_the_graph_but_the_sidebar_still_switches_spaces(
    cx: &mut TestAppContext,
) {
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    add_project(cx);
    click(cx, "graph-preview");
    let orientation = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            assert_eq!(s.active, 1);
            s.spaces[1].graph.read(cx).orientation()
        })
    };
    let before = orientation(cx);
    swipe(cx, 120., 0., TouchPhase::Started);
    let horizontal = orientation(cx);
    assert_ne!(before, horizontal);
    cx.executor().advance_clock(Duration::from_millis(16));
    swipe(cx, 0., 90., TouchPhase::Moved);
    let vertical = orientation(cx);
    assert_ne!(vertical, horizontal);
    swipe(cx, 0., 0., TouchPhase::Ended);
    // The OS can send a momentum tail as another Moved event after lift.
    swipe(cx, 220., 0., TouchPhase::Moved);
    assert_eq!(orientation(cx), vertical);
    finish_slide(cx);
    let spun = orientation(cx);
    assert_ne!(spun, vertical);
    click(cx, "graph");
    finish_slide(cx);
    assert_eq!(orientation(cx), spun);
    cx.update(|_, app| app.set_reduce_motion(true));
    swipe(cx, 95., -30., TouchPhase::Started);
    swipe(cx, 0., 0., TouchPhase::Ended);
    let direct = orientation(cx);
    assert_ne!(spun, direct);
    finish_slide(cx);
    assert_eq!(direct, orientation(cx));
    cx.simulate_event(ScrollEvent {
        position: point(px(90.), px(240.)),
        delta: ScrollDelta::Pixels(point(px(120.), px(0.))),
        touch_phase: TouchPhase::Started,
        ..Default::default()
    });
    assert_eq!(shell.read_with(cx, |s, _| s.active), 0);
}

#[gpui::test]
fn dither_supports_dragging_past_the_edge_and_keyboard_adjustments(cx: &mut TestAppContext) {
    use gpui::MouseButton;
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.run_until_parked();
    click(cx, "settings");
    let bounds = cx.debug_bounds("dither").unwrap();
    assert!(
        cx.debug_bounds("settings-panel")
            .unwrap()
            .contains(&bounds.bottom_right())
    );
    let percent = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| s.spaces[0].project.theme.grain.percent())
    };
    let from = bounds.center();
    let to = from - point(px(0.), px(60.));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    assert_eq!(percent(cx), 50);
    assert_eq!(
        shell.read_with(cx, |s, _| s
            .dial
            .preview(s.spaces[0].project.theme)
            .grain
            .percent()),
        89
    );
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    assert_eq!(percent(cx), 89);
    cx.simulate_keystrokes("right shift-down");
    assert_eq!(percent(cx), 80);
    let rim = point(bounds.right() - px(4.), from.y);
    cx.simulate_click(rim, Modifiers::default());
    assert_eq!(percent(cx), 83);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    cx.simulate_keystrokes("escape");
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    assert_eq!(percent(cx), 83);
    assert!(cx.debug_bounds("dither").is_some());
    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position: from,
        click_count: 2,
        ..Default::default()
    });
    cx.simulate_mouse_up(from, MouseButton::Left, Modifiers::default());
    assert_eq!(percent(cx), 50);
}

#[gpui::test]
fn single_clicks_and_navigation_do_not_zoom_the_window(cx: &mut TestAppContext) {
    use gpui::MouseButton;
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    click(cx, "example");
    cx.update(|_, cx| cx.set_reduce_motion(true));
    // GPUI's test window panics on zoom, so exercise the gestures that must skip it.
    cx.simulate_click(point(px(600.), px(30.)), Modifiers::default());
    let position = cx.debug_bounds("next").unwrap().center();
    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position,
        click_count: 2,
        ..Default::default()
    });
    cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    assert_eq!(
        shell.read_with(cx, |s, cx| s.spaces[s.active].example.read(cx).current),
        1
    );
}

#[gpui::test]
fn drafts_rename_and_archive_follow_the_selected_thread(cx: &mut TestAppContext) {
    cx.update(super::register_menu);
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.update(|_, app| app.set_reduce_motion(true));
    cx.run_until_parked();
    let selected = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let space = &s.spaces[s.active];
            let chat = space.threads[space.selected].read(cx);
            (
                space.threads.len(),
                chat.title().to_owned(),
                chat.archived(),
            )
        })
    };
    cx.simulate_input("first line");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("second line");
    assert!(cx.debug_bounds("send").is_some());
    cx.simulate_keystrokes("cmd-n");
    assert_eq!(selected(cx).0, 2);
    click(cx, "thread-1");
    click(cx, "rename");
    cx.simulate_input("First change");
    cx.simulate_keystrokes("enter");
    assert_eq!(selected(cx), (2, "First change".into(), false));
    click(cx, "rename");
    cx.simulate_input("discarded");
    cx.simulate_keystrokes("escape");
    assert_eq!(selected(cx).1, "First change");
    click(cx, "archive");
    assert!(cx.debug_bounds("composer").is_none());
    click(cx, "new-thread");
    assert_eq!(selected(cx), (2, "New thread".into(), false));
    click(cx, "archived");
    click(cx, "thread-1");
    assert!(selected(cx).2);
    click(cx, "archive");
    assert!(!selected(cx).2);
    click(cx, "graph-preview");
    click(cx, "back");
    assert!(cx.debug_bounds("composer").is_some());
    add_project(cx);
    assert_eq!(selected(cx).0, 1);
    click(cx, "space-0");
    assert_eq!(selected(cx), (2, "First change".into(), false));
    assert!(cx.debug_bounds("composer").is_some());
}

#[gpui::test]
fn removing_a_space_saves_the_sent_prompt_before_the_next_ui_batch(cx: &mut TestAppContext) {
    use std::{fs, os::unix::fs::PermissionsExt, time::Instant};
    cx.executor().allow_parking();
    let storage = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let path = project.path().canonicalize().unwrap();
    let program = project.path().join("replay");
    fs::write(
        &program,
        "#!/bin/sh\nset -e\nread -r line\n: > received\nread -r line\n",
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();

    let (shell, view) = setup(cx);
    view.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.worker = Some(Worker::start(storage.path().into()));
            s.open_folders(vec![path.clone()], w, cx);
        });
    });
    view.run_until_parked();
    view.simulate_input("test prompt");
    view.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.spaces[s.active].threads[0].update(cx, |chat, cx| chat.submit_to(program, w, cx));
        });
    });

    // Wait for the child without letting GPUI process the acknowledgement.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !project.path().join("received").exists() {
        assert!(
            Instant::now() < deadline,
            "the child never received the prompt"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    view.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.remove(&Default::default(), w, cx);
            assert_eq!(s.spaces.len(), 1);
            s.open_folders(vec![path], w, cx);
            s.worker.as_mut().unwrap().finish();
        });
    });
    view.run_until_parked();
    shell.read_with(view, |s, cx| {
        let space = &s.spaces[s.active];
        assert_eq!(space.threads.len(), 1);
        let chat = space.threads[space.selected].read(cx);
        assert_eq!(chat.turns().len(), 1);
        assert_eq!(chat.turns()[0].prompt.as_deref(), Some("test prompt"));
        assert_eq!(chat.title(), "test prompt");
    });
}

#[gpui::test]
fn quitting_saves_the_partial_reply(cx: &mut TestAppContext) {
    check_partial_reply(cx, false);
}

#[gpui::test]
fn closing_the_window_saves_the_partial_reply(cx: &mut TestAppContext) {
    check_partial_reply(cx, true);
}

fn check_partial_reply(cx: &mut TestAppContext, close_window: bool) {
    use globe_core::session::ItemContent;
    cx.executor().allow_parking();
    let storage = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let path = project.path().canonicalize().unwrap();
    let (shell, view) = setup(cx);
    view.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.worker = Some(Worker::start(storage.path().into()));
            s.open_folders(vec![path.clone()], w, cx);
            s.spaces[s.active].threads[0].update(cx, |chat, cx| chat.receive_partial_reply(w, cx));
        });
    });
    drop(shell);
    view.run_until_parked();
    if close_window {
        view.update(|w, _| w.remove_window());
        view.run_until_parked();
    }
    cx.quit();
    let records = History::new(storage.path().into()).load(&path).unwrap();
    assert_eq!(records.len(), 1);
    let items = &records[0].session.turns()[0].items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].content, ItemContent::Text("So far".into()));
}

#[gpui::test]
fn loading_history_respects_a_new_thread_selection(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let storage = tempfile::tempdir().unwrap();
    let automatic = tempfile::tempdir().unwrap();
    let explicit = tempfile::tempdir().unwrap();
    let paths = [automatic.path(), explicit.path()].map(|p| p.canonicalize().unwrap());
    let history = History::new(storage.path().into());
    for path in &paths {
        let mut saved = Record::new(path.clone());
        saved.title = "Previous conversation".into();
        history.save(&saved).unwrap();
    }
    let (shell, view) = setup(cx);
    view.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.worker = Some(Worker::start(storage.path().into()));
            s.open_folders(paths.into(), w, cx);
            s.new_thread(w, cx);
            // Finish the queued reads before GPUI handles their results.
            s.worker.as_mut().unwrap().finish();
        });
    });
    view.run_until_parked();
    shell.read_with(view, |s, cx| {
        let restored = &s.spaces[1];
        assert_eq!(
            restored.threads[restored.selected].read(cx).title(),
            "Previous conversation"
        );
        let space = &s.spaces[s.active];
        assert_eq!(space.threads.len(), 2);
        assert!(space.threads[space.selected].read(cx).blank(cx));
        assert_eq!(space.threads[1].read(cx).title(), "Previous conversation");
    });
}

#[gpui::test]
fn commands_persist_for_only_their_space(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1200.), px(800.)));
    w.run_until_parked();
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    click(w, "open-folder");
    w.simulate_path_prompt_response(|_| Some(vec![tmp.path().to_path_buf()]));
    w.run_until_parked();
    finish_slide(w);
    click(w, "run");
    w.simulate_input("echo setup");
    click(w, "run-save");
    let settings = crate::spaces::Settings::load(&file).unwrap();
    assert_eq!(settings.projects[1].profile.environment.setup, "echo setup");
    assert!(settings.projects[0].profile.environment.setup.is_empty());
    click(w, "tool-back");
    click(w, "new-thread");
    w.run_until_parked();
    shell.read_with(w, |s, _| assert_eq!(s.spaces[1].threads.len(), 2));
}
mod split;

#[gpui::test]
fn commands_can_cancel_open_a_file_and_return_to_another_space(cx: &mut TestAppContext) {
    cx.update(super::register_menu);
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    let previous = w.update(|window, cx| window.focused(cx).unwrap());
    let first = shell.read_with(w, |s, _| s.spaces[0].project.name());
    w.simulate_keystrokes("cmd-k");
    assert!(w.debug_bounds("palette").is_some());
    w.simulate_input("New thread");
    w.simulate_keystrokes("escape");
    assert!(w.debug_bounds("palette").is_none());
    assert!(w.update(|window, _| previous.is_focused(window)));
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("UniqueCommandPath.txt"), "quick open").unwrap();
    click(w, "open-folder");
    w.simulate_path_prompt_response(|_| Some(vec![tmp.path().to_path_buf()]));
    w.run_until_parked();
    finish_slide(w);
    w.simulate_input("kept draft");
    click(w, "command-bar");
    w.simulate_input("UniqueCommandPath");
    w.run_until_parked();
    assert!(
        w.debug_bounds("palette-file-UniqueCommandPath.txt")
            .is_some()
    );
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(w.debug_bounds("explorer-preview").is_some());
    click(w, "tool-back");
    w.simulate_keystrokes("cmd-k");
    w.simulate_input(&first);
    w.simulate_keystrokes("enter");
    finish_slide(w);
    assert_eq!(shell.read_with(w, |s, _| s.active), 0);
}

#[gpui::test]
fn command_bar_targets_the_focused_split(cx: &mut TestAppContext) {
    cx.update(super::register_menu);
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    let tmp = tempfile::tempdir().unwrap();
    click(w, "open-folder");
    w.simulate_path_prompt_response(|_| Some(vec![tmp.path().to_path_buf()]));
    w.run_until_parked();
    finish_slide(w);
    w.simulate_input("first");
    click(w, "new-thread");
    w.simulate_input("second");
    click(w, "split-thread-1");
    w.simulate_keystrokes("cmd-k");
    w.simulate_input("Run space commands");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(
        w.debug_bounds("run-panel").unwrap().left()
            >= w.debug_bounds("split-right").unwrap().left()
    );
    shell.read_with(w, |s, _| assert!(s.spaces[1].split.is_some()));
}

#[gpui::test]
fn command_bar_finds_named_threads_across_spaces(cx: &mut TestAppContext) {
    cx.update(super::register_menu);
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    click(w, "rename");
    w.simulate_input("Compare compiler output");
    click(w, "rename-save");
    click(w, "new-thread");
    add_project(w);
    w.simulate_keystrokes("cmd-k");
    w.simulate_input("compiler");
    w.simulate_keystrokes("enter");
    finish_slide(w);
    shell.read_with(w, |s, cx| {
        assert_eq!(s.active, 0);
        assert_eq!(
            s.spaces[0].threads[s.spaces[0].selected].read(cx).title(),
            "Compare compiler output"
        );
    });
}
