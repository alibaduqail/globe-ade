// A glob import would bring in `gpui::test` and make `#[gpui::test]` expand into itself.
use super::Shell;
use crate::history::{History, Record};
use gpui::{Entity, TestAppContext, px, size};

#[cfg(target_os = "macos")]
mod captures;

pub(super) fn setup(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(crate::initialize);
    let (root, cx) = cx.add_window_view(crate::root);
    let shell = root.read_with(cx, |root, _| {
        root.view().clone().downcast::<Shell>().unwrap()
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (shell, cx)
}

#[cfg(target_os = "linux")]
#[gpui::test]
fn linux_controls_have_their_own_row_only_with_client_decorations(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    let handle = cx.update(|window, _| window.window_handle());
    cx.simulate_window_decorations_change(
        handle,
        gpui::Decorations::Client {
            tiling: Default::default(),
        },
    );
    for width in [1320., 720.] {
        cx.simulate_resize(size(px(width), px(500.)));
        cx.run_until_parked();
        let close = cx.debug_bounds("window-close").unwrap();
        let card = cx.debug_bounds("card").unwrap();
        let minimize = cx.debug_bounds("window-minimize").unwrap();
        let maximize = cx.debug_bounds("window-maximize").unwrap();
        assert!(minimize.right() <= maximize.left());
        assert!(maximize.right() <= close.left());
        assert_eq!(close.right(), card.right());
        assert!(close.bottom() <= card.top());
        assert_eq!(card.bottom() + close.top(), px(500.));
    }
    cx.simulate_window_decorations_change(handle, gpui::Decorations::Server);
    cx.simulate_resize(size(px(1320.), px(600.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("window-close").is_none());
    assert_eq!(cx.debug_bounds("card").unwrap().top(), px(0.));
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
        assert_eq!(card.right(), px(width));
        assert_eq!(card.size.height, px(600.));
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
fn sidebar_brand_moves_without_scaling_as_the_divider_moves(cx: &mut TestAppContext) {
    use gpui::MouseButton::Left;
    let (_, cx) = setup(cx);
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    let initial = cx.debug_bounds("globe-wordmark").unwrap().size;
    let start = cx.debug_bounds("sidebar-handle").unwrap().center();
    cx.simulate_mouse_down(start, Left, Modifiers::default());
    for width in [220., 232., 263., 264., 360., 480.] {
        cx.simulate_mouse_move(point(px(width), start.y), Left, Modifiers::default());
        let brand = cx.debug_bounds("globe-brand").unwrap();
        let symbol = cx.debug_bounds("globe-symbol").unwrap();
        assert_eq!(symbol.size, size(px(18.), px(18.)));
        // A narrow sidebar has room for the symbol beside the buttons, not the name.
        if width < 264. {
            assert_eq!(
                (brand.left(), brand.right()),
                (symbol.left(), symbol.right())
            );
        } else {
            let wordmark = cx.debug_bounds("globe-wordmark").unwrap();
            assert_eq!(wordmark.size, initial);
            assert_eq!(wordmark.left() - symbol.right(), px(5.));
        }
        assert_eq!(brand.center(), point(px(width / 2.), px(22.)));
        assert!(brand.left() >= px(75.));
        assert!(brand.right() <= cx.debug_bounds("toggle-sidebar").unwrap().left());
    }
    cx.simulate_mouse_up(point(px(480.), start.y), Left, Modifiers::default());
}

#[gpui::test]
fn collapsing_the_sidebar_keeps_focus_and_restores_the_resized_width(cx: &mut TestAppContext) {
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
    assert_eq!(card.origin, point(px(0.), px(44.)));
    assert_eq!(card.right(), px(960.));
    assert_eq!(card.bottom(), px(800.));
    let saved = super::Settings::load(&file).unwrap();
    assert!(saved.sidebar_collapsed);
    assert_eq!(saved.sidebar_width, px(360.));

    cx.simulate_keystrokes("secondary-alt-s");
    assert!(cx.update(|w, _| focus.is_focused(w)));
    assert_eq!(cx.debug_bounds("sidebar").unwrap().right(), px(360.));
    assert_eq!(cx.debug_bounds("card").unwrap().left(), px(360.));
    assert!(!super::Settings::load(&file).unwrap().sidebar_collapsed);
    cx.simulate_keystrokes("secondary-alt-s");
    assert!(cx.debug_bounds("sidebar").is_none());
}

/// Runs on macOS too, where a shortcut that only works there would otherwise pass.
#[gpui::test]
fn linux_uses_control_where_macos_uses_command(cx: &mut TestAppContext) {
    use gpui::{OperatingSystem, PlatformInfo, PlatformTarget};
    cx.set_platform_info(PlatformInfo {
        os: OperatingSystem::Linux,
        target: PlatformTarget::Native,
    });
    let (shell, cx) = setup(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.run_until_parked();
    let sidebar = |cx: &mut VisualTestContext| cx.debug_bounds("sidebar").is_some();
    cx.simulate_keystrokes("super-alt-s");
    assert!(sidebar(cx));
    cx.simulate_keystrokes("ctrl-alt-s");
    assert!(!sidebar(cx));
    cx.simulate_keystrokes("ctrl-alt-s");
    cx.simulate_keystrokes("ctrl-shift-i");
    assert!(cx.debug_bounds("import-projects").is_some());
    cx.simulate_keystrokes("escape");
    add_project(cx);
    cx.simulate_keystrokes("super-alt-1");
    assert_eq!(shell.read_with(cx, |s, _| s.active), 1);
    cx.simulate_keystrokes("ctrl-alt-1");
    assert_eq!(shell.read_with(cx, |s, _| s.active), 0);
}

#[gpui::test]
fn settings_stay_accessible_with_the_workspace_sidebar_hidden(cx: &mut TestAppContext) {
    let (_, cx) = setup(cx);
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.run_until_parked();
    click(cx, "graph-toggle");
    click(cx, "toggle-sidebar");
    click(cx, "settings");
    assert_eq!(cx.debug_bounds("settings-panel").unwrap().left(), px(264.));
    assert!(cx.debug_bounds("sidebar-handle").is_some());
    click(cx, "spaces");
    click(cx, "done");
    assert!(cx.debug_bounds("back").is_some());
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
    assert!(brand.bottom() <= px(44.));
    assert!(brand.right() <= cx.debug_bounds("toggle-sidebar").unwrap().left());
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
    #[cfg(not(target_os = "linux"))]
    assert!(cx.debug_bounds("app-icon-11").unwrap().right() <= panel.right());
    click(cx, "done");

    cx.simulate_resize(size(px(720.), px(500.)));
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("card").unwrap().size.width, px(456.));
    assert_eq!(cx.debug_bounds("globe-brand").unwrap().center().x, px(132.));
    click(cx, "sidebar-handle");
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("card").unwrap().left(), px(480.));
}

use crate::theme::{Grain, Hue};
use gpui::{Modifiers, ScrollDelta, ScrollEvent, TouchPhase, VisualTestContext, point};
use std::{path::PathBuf, time::Duration};

pub(super) fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let p = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"))
        .center();
    cx.simulate_click(p, Modifiers::default());
}

/// Presses a line of the menu that the thread's name opens, or the button of the
/// same name if the bar shows one.
fn pick(cx: &mut VisualTestContext, name: &'static str) {
    if cx.debug_bounds(name).is_none() {
        click(cx, "thread-name");
        cx.run_until_parked();
    }
    click(cx, name);
}

/// What GPUI reports for fingers that move this far on a touchpad. On Linux it is
/// three times as much. See `Swipe::distance`.
pub(super) fn touchpad(cx: &mut VisualTestContext, x: f32, y: f32) -> ScrollDelta {
    let linux = cx.update(|_, cx| cx.platform_info().os == gpui::OperatingSystem::Linux);
    let by = point(px(x), px(y));
    ScrollDelta::Pixels(if linux { by * 3. } else { by })
}

fn swipe(cx: &mut VisualTestContext, x: f32, y: f32, phase: TouchPhase) {
    let position = cx
        .debug_bounds("card")
        .or_else(|| cx.debug_bounds("settings-panel"))
        .unwrap()
        .center();
    cx.simulate_mouse_move(position, None, Modifiers::default());
    let delta = touchpad(cx, x, y);
    cx.simulate_event(ScrollEvent {
        position,
        delta,
        touch_phase: phase,
        ..Default::default()
    });
}

fn finish_slide(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(380));
    cx.update(|w, cx| w.simulate_next_frame(cx));
    cx.run_until_parked();
}

pub(super) fn add_project(cx: &mut VisualTestContext) {
    click(cx, "space-menu");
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
fn space_buttons_stay_put_while_the_sidebar_slides(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    add_project(cx);
    let buttons =
        |cx: &mut VisualTestContext| ["space-0", "space-1"].map(|id| cx.debug_bounds(id).unwrap());
    let initial = buttons(cx);
    swipe(cx, 52., 0., TouchPhase::Started);
    assert_eq!(shell.read_with(cx, |s, _| s.active), 1);
    assert_ne!(cx.debug_bounds("sidebar").unwrap().left(), px(0.));
    assert_eq!(buttons(cx), initial);
    swipe(cx, 50., 0., TouchPhase::Moved);
    assert_eq!(shell.read_with(cx, |s, _| s.active), 0);
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.update(|w, cx| w.simulate_next_frame(cx));
    cx.run_until_parked();
    assert_ne!(cx.debug_bounds("sidebar").unwrap().left(), px(0.));
    assert_eq!(buttons(cx), initial);
    finish_slide(cx);
    assert_eq!(cx.debug_bounds("sidebar").unwrap().left(), px(0.));
    assert_eq!(buttons(cx), initial);
}

#[gpui::test]
fn a_project_swipe_preserves_the_neutral_workspace_and_switches_the_project(
    cx: &mut TestAppContext,
) {
    let (shell, cx) = setup(cx);
    let check = |cx: &mut VisualTestContext, project| {
        assert_eq!(shell.read_with(cx, |s, _| s.active), project);
        cx.update(|window, _| {
            let window_size = window.viewport_size().scale(window.scale_factor());
            let full = window
                .painted_quads()
                .into_iter()
                .filter(|q| q.bounds.size == window_size)
                .map(|q| q.background.as_solid())
                .collect::<Vec<_>>();
            assert!(full.contains(&Some(crate::ui::SIDEBAR.into())), "{full:?}");
            assert!(!full.contains(&None), "the workspace has a gradient");
        })
    };
    check(cx, 0);
    add_project(cx);
    check(cx, 1);
    swipe(cx, 66., 0., TouchPhase::Started);
    check(cx, 1);
    swipe(cx, 0., 0., TouchPhase::Ended);
    finish_slide(cx);
    check(cx, 1);
    swipe(cx, 66., 0., TouchPhase::Started);
    swipe(cx, 32., 0., TouchPhase::Moved);
    finish_slide(cx);
    check(cx, 0);
    click(cx, "toggle-sidebar");
    cx.simulate_keystrokes("f6");
    finish_slide(cx);
    check(cx, 1);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.simulate_keystrokes("f6");
    check(cx, 0);
}

#[gpui::test]
fn swiping_changes_space_but_vertical_scrolling_does_not(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    add_project(cx);
    click(cx, "graph-toggle");
    assert_eq!(shell.read_with(cx, |s, _| s.active), 1);
    assert!(cx.debug_bounds("back").is_some());
    let delta = touchpad(cx, 110., -1.);
    cx.simulate_event(ScrollEvent {
        position: point(px(100.), px(390.)),
        delta,
        touch_phase: TouchPhase::Started,
        ..Default::default()
    });
    finish_slide(cx);
    assert_eq!(shell.read_with(cx, |s, _| s.active), 0);
    // A diagonal gesture that began vertically belongs to the page.
    swipe(cx, -3., -900., TouchPhase::Started);
    swipe(cx, -120., -2., TouchPhase::Moved);
    assert_eq!(shell.read_with(cx, |s, _| s.active), 0);
    swipe(cx, -40., -1., TouchPhase::Started);
    swipe(cx, -60., -2., TouchPhase::Moved);
    swipe(cx, -400., 0., TouchPhase::Moved);
    finish_slide(cx);
    assert_eq!(shell.read_with(cx, |s, _| s.active), 1);
    // Each space keeps the page it was on.
    assert!(cx.debug_bounds("back").is_some());
    click(cx, "space-0");
    finish_slide(cx);
    assert!(cx.debug_bounds("composer").is_some());
}

#[gpui::test]
fn preferences_and_pages_are_independent_on_a_small_window(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.run_until_parked();
    let original = shell.read_with(cx, |s, _| s.spaces[0].project.theme);
    click(cx, "graph-toggle");
    assert!(cx.debug_bounds("back").is_some());
    let graph_control = cx.debug_bounds("graph-toggle").unwrap();
    assert!(graph_control.right() <= cx.debug_bounds("toggle-sidebar").unwrap().left());
    click(cx, "back");
    assert!(cx.debug_bounds("composer").is_some());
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
    assert!(cx.debug_bounds("composer").is_some());
}

#[cfg(not(target_os = "linux"))]
#[gpui::test]
fn app_icon_persists_across_spaces_and_theme_resets(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |s, _| s.preferences = Some(file.clone()));
    cx.simulate_resize(size(px(1240.), px(1000.)));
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

fn click_setting(cx: &mut VisualTestContext, selector: &'static str) {
    let position = cx.debug_bounds("sidebar").unwrap().center();
    let row = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), position.y - row.y)),
        ..Default::default()
    });
    click(cx, selector);
}

#[gpui::test]
fn github_account_is_available_without_a_repository(cx: &mut TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let (shell, cx) = setup(cx);
    cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.open_folders(vec![project.path().to_owned()], window, cx);
        });
    });
    cx.run_until_parked();
    finish_slide(cx);
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.run_until_parked();
    click(cx, "github-shortcut");
    cx.run_until_parked();
    assert!(cx.debug_bounds("github-account-panel").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("composer").is_some());
    cx.simulate_keystrokes("secondary-,");
    click_setting(cx, "github-settings");
    assert!(cx.debug_bounds("github-account-panel").is_some());
}

#[gpui::test]
fn command_comma_and_escape_restore_the_active_page(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(1240.), px(820.)));
    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.run_until_parked();
    cx.simulate_input("before");
    cx.simulate_keystrokes("secondary-,");
    assert!(cx.debug_bounds("settings-panel").is_some());
    click(cx, "subscriptions");
    assert!(cx.debug_bounds("accounts").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("composer").is_some());
    // The composer has the focus back, with its text.
    cx.simulate_input(" and after");
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        assert_eq!(
            shell.spaces[0].threads[0].read(cx).summary().title,
            "before and after"
        );
    });
    click(cx, "graph-toggle");
    cx.simulate_keystrokes("secondary-,");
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
    click(cx, "graph-toggle");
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
    let delta = touchpad(cx, 120., 0.);
    cx.simulate_event(ScrollEvent {
        position: point(px(90.), px(240.)),
        delta,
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
    let (_, cx) = setup(cx);
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    click(cx, "graph-toggle");
    cx.update(|_, cx| cx.set_reduce_motion(true));
    // GPUI's test window panics on zoom, so exercise the gestures that must skip it.
    cx.simulate_click(point(px(600.), px(30.)), Modifiers::default());
    let position = cx.debug_bounds("back").unwrap().center();
    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position,
        click_count: 2,
        ..Default::default()
    });
    cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    assert!(cx.debug_bounds("composer").is_some());
}

#[gpui::test]
fn drafts_rename_and_settle_follow_the_selected_thread(cx: &mut TestAppContext) {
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
                chat.summary().title.into_owned(),
                chat.summary().settled,
            )
        })
    };
    cx.simulate_input("first line");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("second line");
    assert!(cx.debug_bounds("send").is_some());
    cx.simulate_keystrokes("secondary-n");
    assert_eq!(selected(cx).0, 2);
    click(cx, "thread-1");
    pick(cx, "rename");
    cx.simulate_input("First change");
    cx.simulate_keystrokes("enter");
    // Opening it dropped the empty thread.
    assert_eq!(selected(cx), (1, "First change".into(), false));
    pick(cx, "rename");
    cx.simulate_input("discarded");
    cx.simulate_keystrokes("escape");
    assert_eq!(selected(cx).1, "First change");
    pick(cx, "settle");
    assert_eq!(selected(cx), (2, "New thread".into(), false));
    click(cx, "settled");
    click(cx, "thread-1");
    assert!(selected(cx).2);
    pick(cx, "settle");
    assert!(!selected(cx).2);
    click(cx, "graph-toggle");
    click(cx, "back");
    assert!(cx.debug_bounds("composer").is_some());
    add_project(cx);
    assert_eq!(selected(cx).0, 1);
    click(cx, "space-0");
    assert_eq!(selected(cx), (1, "First change".into(), false));
    assert!(cx.debug_bounds("composer").is_some());
}

#[gpui::test]
fn removing_a_space_saves_the_sent_prompt_before_the_next_ui_batch(cx: &mut TestAppContext) {
    use std::time::Instant;
    cx.executor().allow_parking();
    let storage = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let path = project.path().canonicalize().unwrap();
    let program = project.path().join("replay");
    globe_testing::script(
        &program,
        "#!/bin/sh\nset -e\nread -r line\n: > received\nread -r line\n",
    );

    let (shell, view) = setup(cx);
    view.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.use_storage(storage.path().into(), w, cx);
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
    let deadline = Instant::now() + Duration::from_secs(30);
    while !project.path().join("received").exists() {
        assert!(
            Instant::now() < deadline,
            "the child never received the prompt"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    view.update(|w, cx| {
        shell.update(cx, |s, cx| {
            let space = s.spaces[s.active].id();
            s.remove(space, w, cx);
            assert_eq!(s.spaces.len(), 1);
            s.open_folders(vec![path], w, cx);
            s.engine.finish_saving();
        });
    });
    let mut until = |what: &str, done: &mut dyn FnMut(&mut VisualTestContext) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        view.run_until_parked();
        while !done(view) {
            assert!(Instant::now() < deadline, "the thread was never {what}");
            std::thread::sleep(Duration::from_millis(5));
            view.run_until_parked();
        }
    };
    until("listed", &mut |view| {
        view.update(|w, cx| {
            shell.update(cx, |s, cx| {
                let mut threads = s.spaces[s.active].threads.iter();
                let sent = threads.find(|chat| chat.read(cx).summary().title == "test prompt");
                let Some(sent) = sent.cloned() else {
                    return false;
                };
                // Over a link the window can read the disk before the engine's last
                // save. Then the thread comes a moment later, beside a new one.
                s.open_thread(&sent, w, cx);
                true
            })
        })
    });
    until("opened", &mut |view| {
        shell.read_with(view, |s, cx| {
            let space = &s.spaces[s.active];
            !space.threads[space.selected].read(cx).turns().is_empty()
        })
    });
    shell.read_with(view, |s, cx| {
        let space = &s.spaces[s.active];
        assert_eq!(space.threads.len(), 1);
        let chat = space.threads[space.selected].read(cx);
        assert_eq!(chat.turns().len(), 1);
        assert_eq!(chat.turns()[0].prompt.as_deref(), Some("test prompt"));
        assert_eq!(chat.summary().title, "test prompt");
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
            s.use_storage(storage.path().into(), w, cx);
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
            s.use_storage(storage.path().into(), w, cx);
            s.open_folders(paths.into(), w, cx);
            s.new_in_project(w, cx);
            // Finish the queued reads before GPUI handles their results.
            s.engine.finish_saving();
        });
    });
    view.run_until_parked();
    shell.read_with(view, |s, cx| {
        let restored = &s.spaces[1];
        assert_eq!(
            restored.threads[restored.selected].read(cx).summary().title,
            "Previous conversation"
        );
        let space = &s.spaces[s.active];
        assert_eq!(space.threads.len(), 2);
        assert!(space.threads[space.selected].read(cx).untouched());
        assert_eq!(
            space.threads[1].read(cx).summary().title,
            "Previous conversation"
        );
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
    click(w, "space-menu");
    click(w, "open-folder");
    w.simulate_path_prompt_response(|_| Some(vec![tmp.path().to_path_buf()]));
    w.run_until_parked();
    finish_slide(w);
    pick(w, "run");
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
mod answer_keys;
mod attention;
mod cost;
mod editor;
pub(super) mod first_run;
mod inbox;
mod keyboard;
mod launches;
mod leave;
mod lifecycle;
mod reading;
mod recall;
mod safety;
mod sidebar;
mod split;
mod stash;
use split::drag;

#[gpui::test]
fn commands_can_cancel_open_a_file_and_return_to_another_space(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    let previous = w.update(|window, cx| window.focused(cx).unwrap());
    let first = shell.read_with(w, |s, _| s.spaces[0].project.name());
    w.simulate_keystrokes("secondary-k");
    assert!(w.debug_bounds("palette").is_some());
    w.simulate_input("New thread");
    w.simulate_keystrokes("escape");
    assert!(w.debug_bounds("palette").is_none());
    assert!(w.update(|window, _| previous.is_focused(window)));
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("UniqueCommandPath.txt"), "quick open").unwrap();
    click(w, "space-menu");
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
    w.simulate_keystrokes("secondary-k");
    w.simulate_input(&first);
    w.simulate_keystrokes("enter");
    finish_slide(w);
    assert_eq!(shell.read_with(w, |s, _| s.active), 0);
}

#[gpui::test]
fn command_bar_targets_the_focused_split(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    let tmp = tempfile::tempdir().unwrap();
    click(w, "space-menu");
    click(w, "open-folder");
    w.simulate_path_prompt_response(|_| Some(vec![tmp.path().to_path_buf()]));
    w.run_until_parked();
    finish_slide(w);
    w.simulate_input("first");
    click(w, "new-thread");
    w.simulate_input("second");
    drag(w, "thread-1", "thread-0");
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("Run commands");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(
        w.debug_bounds("run-panel").unwrap().left()
            >= w.debug_bounds("split-right").unwrap().left()
    );
    shell.read_with(w, |s, _| assert!(!s.spaces[1].project.groups.is_empty()));
}

#[gpui::test]
fn command_bar_finds_named_threads_across_spaces(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    pick(w, "rename");
    w.simulate_input("Compare compiler output");
    click(w, "rename-save");
    click(w, "new-thread");
    add_project(w);
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("compiler");
    w.simulate_keystrokes("enter");
    finish_slide(w);
    shell.read_with(w, |s, cx| {
        assert_eq!(s.active, 0);
        assert_eq!(
            s.spaces[0].threads[s.spaces[0].selected]
                .read(cx)
                .summary()
                .title,
            "Compare compiler output"
        );
    });
}

fn show_imports(shell: &Entity<Shell>, cx: &mut VisualTestContext, roots: &[PathBuf]) {
    use crate::discovery::{Candidate, Discovery};

    shell.update(cx, |s, cx| {
        let mut projects = vec![Candidate {
            root: s.spaces[0].project.root.clone(),
            sources: vec!["T3 Code"],
        }];
        projects.extend(roots.iter().enumerate().map(|(i, root)| Candidate {
            root: root.clone(),
            sources: match i {
                0 => vec!["T3 Code", "Claude Code"],
                1 => vec!["Claude Code"],
                _ => vec!["Codex"],
            },
        }));
        s.show_projects(
            Discovery {
                other_folders: vec![],
                projects,
                errors: vec![],
            },
            cx,
        );
    });
    cx.run_until_parked();
}

#[gpui::test]
fn import_projects_saves_only_selected_folders_across_filters(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folders = ["one", "two", "three"].map(|name| root.join(name));
    for folder in &folders {
        std::fs::create_dir(folder).unwrap();
    }
    let file = root.join("spaces.json");
    shell.update(cx, |s, _| s.preferences = Some(file.clone()));
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.run_until_parked();
    click(cx, "settings");
    click_setting(cx, "import-projects");
    show_imports(&shell, cx, &folders);
    let list = cx.debug_bounds("import-list").unwrap();
    let button = cx.debug_bounds("import-selected").unwrap();
    assert!(list.size.height > px(60.));
    assert!(button.right() <= px(712.) && button.bottom() <= px(492.));
    click(cx, "import-selected");
    assert!(!file.exists());
    click(cx, "import-claude");
    click(cx, "import-toggle-all");
    click(cx, "import-toggle-all");
    click(cx, "import-t3");
    click(cx, "import-row-0");
    click(cx, "import-codex");
    click(cx, "import-toggle-all");
    click(cx, "import-selected");
    cx.run_until_parked();

    let saved = super::Settings::load(&file).unwrap();
    assert_eq!(saved.projects.len(), 3);
    assert_eq!(saved.projects[1].root, folders[0]);
    assert_eq!(saved.projects[2].root, folders[2]);
    assert_eq!(saved.active, 2);
    assert!(cx.debug_bounds("settings-panel").is_none());
    click(cx, "settings");
    click_setting(cx, "import-projects");
    show_imports(&shell, cx, &[folders[0].clone(), folders[2].clone()]);
    // The whole message, in more than one line.
    let list = cx.debug_bounds("import-empty").unwrap();
    let message = cx.debug_bounds("import-none").unwrap();
    assert!(message.left() >= list.left() && message.right() <= list.right());
}

#[gpui::test]
fn import_projects_dismisses_without_opening_and_rechecks_moved_folders(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let folder = tempfile::tempdir().unwrap();
    let folders = [folder.path().canonicalize().unwrap()];
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    let import_shortcut = "secondary-shift-i";
    cx.simulate_keystrokes(import_shortcut);
    show_imports(&shell, cx, &folders);
    click(cx, "import-row-0");
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| {
        assert!(s.panel.is_none() && s.picker.is_none());
        assert_eq!(s.spaces.len(), 1);
    });

    cx.simulate_keystrokes(import_shortcut);
    show_imports(&shell, cx, &folders);
    click(cx, "import-row-0");
    folder.close().unwrap();
    click(cx, "import-selected");
    cx.run_until_parked();
    assert!(cx.debug_bounds("import-problem").is_some());
    cx.simulate_keystrokes("enter");
    assert!(cx.debug_bounds("import-problem").is_none());
    shell.read_with(cx, |s, _| assert_eq!(s.spaces.len(), 1));
}

#[gpui::test]
fn welcome_import_restores_a_chat_and_drops_the_placeholder(cx: &mut TestAppContext) {
    use crate::discovery::{Candidate, Discovery};
    use serde_json::json;
    cx.executor().allow_parking();
    let (shell, cx) = setup(cx);
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let project = home.join("Atlas");
    std::fs::create_dir(&project).unwrap();
    let key = project
        .to_string_lossy()
        .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let sessions = home.join(".claude/projects").join(key);
    std::fs::create_dir_all(&sessions).unwrap();
    let id = "00000000-1111-4222-8333-444444444444";
    let lines = [
        json!({"type":"user","sessionId":id,"cwd":project,"message":{"role":"user","content":"Help me plan"}}),
        json!({"type":"assistant","sessionId":id,"cwd":project,"message":{"role":"assistant","model":"sonnet","content":[{"type":"text","text":"Here is a plan."}]}}),
    ];
    std::fs::write(
        sessions.join(format!("{id}.jsonl")),
        format!("{}\n{}\n", lines[0], lines[1]),
    )
    .unwrap();
    let settings = home.join("spaces.json");
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.preferences = Some(settings.clone());
            s.use_storage(home.clone(), w, cx);
            s.placeholder = true;
            s.welcome_step(super::welcome::Step::Accounts, w, cx);
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("accounts").is_some());
    assert!(cx.debug_bounds("settings").is_none());
    click(cx, "welcome-next");
    shell.update(cx, |s, cx| {
        s.show_projects(
            Discovery {
                other_folders: vec![],
                projects: vec![Candidate {
                    root: project.clone(),
                    sources: vec!["Claude Code"],
                }],
                errors: vec![],
            },
            cx,
        )
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("welcome-card").unwrap().right() <= px(720.));
    assert!(cx.debug_bounds("welcome-brand").is_some());
    click(cx, "import-row-0");
    click(cx, "welcome-back");
    click(cx, "welcome-next");
    assert!(!settings.exists());
    click(cx, "import-selected");
    cx.run_until_parked();
    let title = shell.read_with(cx, |s, _| match &s.importing {
        Some(super::imports::Import::Finished(outcome)) => outcome.title(),
        _ => panic!("the import says nothing"),
    });
    assert_eq!(title, "Imported 1 chat in 1 project");
    assert!(cx.debug_bounds("import-problem").is_none());
    // The threads that load behind the result don't take its keys.
    cx.update(|w, cx| shell.update(cx, |s, cx| s.focus_page(w, cx)));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(cx.debug_bounds("import-done").is_none());
    assert!(cx.debug_bounds("welcome").is_none());
    let saved = super::Settings::load(&settings).unwrap();
    assert_eq!(saved.projects.len(), 1);
    assert_eq!(saved.projects[0].root, project);
    assert_eq!(
        saved.projects[0].profile.model.id.as_deref(),
        Some("sonnet")
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while cx.debug_bounds("fresh-session").is_none() || cx.debug_bounds("live-answer").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "The imported conversation did not open"
        );
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
    let chats = History::new(home).load(&project).unwrap();
    assert_eq!(chats.len(), 1);
    assert_eq!(
        chats[0].session.turns()[0].prompt.as_deref(),
        Some("Help me plan")
    );
    assert_eq!(
        chats[0]
            .resume(&saved.projects[0].profile.model)
            .unwrap()
            .session
            .as_str(),
        id
    );
}

#[gpui::test]
fn welcome_can_skip_both_sign_in_and_import(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("spaces.json");
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.preferences = Some(file.clone());
            s.placeholder = true;
            s.spaces[0].project.root = temp.path().join("GlobeProjects/Untitled");
            s.welcome_step(super::welcome::Step::Accounts, w, cx);
        })
    });
    cx.run_until_parked();
    click(cx, "welcome-next");
    click(cx, "welcome-skip");
    assert_eq!(super::Settings::load(&file).unwrap().projects.len(), 1);
    assert!(cx.debug_bounds("welcome").is_none());
    assert!(cx.debug_bounds("settings").is_some());
    // The folder is made now, and not for someone who opens their own.
    assert!(temp.path().join("GlobeProjects/Untitled").is_dir());
}

#[gpui::test]
fn replaying_welcome_preserves_existing_spaces_and_honors_import_options(cx: &mut TestAppContext) {
    let (shell, cx) = setup(cx);
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let file = home.join("spaces.json");
    let project = home.join("Second");
    std::fs::create_dir(&project).unwrap();
    cx.simulate_resize(size(px(720.), px(500.)));
    let original = shell.update(cx, |s, cx| {
        s.preferences = Some(file.clone());
        s.spaces[0].project.profile.name = "My setup".into();
        s.save();
        cx.notify();
        s.spaces[0].project.clone()
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.dispatch_action(Box::new(super::ShowWelcome), cx));
    cx.run_until_parked();
    click(cx, "welcome-next");
    show_imports(&shell, cx, std::slice::from_ref(&project));
    click(cx, "import-options");
    click(cx, "migration-option-0");
    click(cx, "migration-option-5");
    click(cx, "import-options");
    click(cx, "import-toggle-all");
    click(cx, "import-selected");
    cx.run_until_parked();
    let mut saved = super::Settings::load(&file).unwrap();
    assert_eq!(saved.projects.len(), 2);
    // Opening the new space records when this one was last in use.
    assert!(saved.projects[0].used_ms > original.used_ms);
    saved.projects[0].used_ms = original.used_ms;
    assert_eq!(saved.projects[0], original);
    assert_eq!(saved.projects[1].root, project);
    assert!(cx.debug_bounds("welcome").is_none());
    assert!(!home.join("threads").exists());
}

#[gpui::test]
fn a_click_cannot_select_a_thread_that_moved_under_the_pointer(cx: &mut TestAppContext) {
    use gpui::MouseButton::Left;
    cx.executor().allow_parking();
    let (shell, cx) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    let root = shell.read_with(cx, |s, _| s.spaces[0].project.root.clone());
    for title in ["One conversation", "Another conversation", "A third"] {
        let mut saved = Record::new(root.clone());
        saved.title = title.into();
        History::new(storage.path().into()).save(&saved).unwrap();
    }
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.update(|w, cx| {
        shell.update(cx, |s, cx| {
            s.use_storage(storage.path().into(), w, cx);
            s.load_threads(0, w, cx);
            s.engine.finish_saving();
        })
    });
    cx.run_until_parked();
    click(cx, "thread-2");
    let row = cx.debug_bounds("thread-0").unwrap().center();
    cx.simulate_mouse_down(row, Left, Modifiers::default());
    let [pressed, other, open] =
        shell.read_with(cx, |s, _| [0, 1, 2].map(|i| s.spaces[0].threads[i].clone()));
    pressed.update(cx, |chat, cx| chat.toggle_settled(cx));
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("thread-1").unwrap().center(), row);
    cx.simulate_mouse_up(row, Left, Modifiers::default());
    // The project's `last_thread` can't tell: the one on screen is noted there
    // whenever something about it changes.
    let selected = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let space = &s.spaces[0];
            space.threads[space.selected].clone()
        })
    };
    assert_eq!(selected(cx), open);
    click(cx, "thread-1");
    assert_eq!(selected(cx), other);
}

#[gpui::test]
fn a_click_cannot_select_a_different_project_after_refresh(cx: &mut TestAppContext) {
    use gpui::MouseButton::Left;
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    click(cx, "settings");
    click(cx, "import-projects");
    show_imports(&shell, cx, &["/old".into()]);
    let row = cx.debug_bounds("import-row-0").unwrap().center();
    cx.simulate_mouse_down(row, Left, Modifiers::default());
    show_imports(&shell, cx, &["/new".into()]);
    assert_eq!(cx.debug_bounds("import-row-0").unwrap().center(), row);
    cx.simulate_mouse_up(row, Left, Modifiers::default());
    let selected =
        |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.picker.as_ref().unwrap().selected());
    assert!(selected(cx).is_empty());
    click(cx, "import-row-0");
    assert_eq!(selected(cx), [PathBuf::from("/new")]);
}

#[gpui::test]
fn import_projects_keeps_other_folders_out_of_every_bulk_selection(cx: &mut TestAppContext) {
    use crate::discovery::{Candidate, Discovery};
    let (shell, cx) = setup(cx);
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.run_until_parked();
    click(cx, "settings");
    click_setting(cx, "import-projects");
    let home = tempfile::tempdir().unwrap();
    let root = home.path().canonicalize().unwrap();
    let candidate = |name: &str| {
        let root = root.join(name);
        std::fs::create_dir(&root).unwrap();
        Candidate {
            root,
            sources: vec!["T3 Code", "Claude Code", "Codex"],
        }
    };
    let data = Discovery {
        projects: vec![candidate("project")],
        other_folders: vec![candidate("scratch"), candidate("one-off")],
        errors: vec![],
    };
    let file = root.join("spaces.json");
    shell.update(cx, |s, cx| {
        s.preferences = Some(file.clone());
        s.show_projects(data, cx);
    });
    cx.run_until_parked();
    let selected =
        |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.picker.as_ref().unwrap().selected());
    for filter in ["import-t3", "import-claude", "import-codex", "import-all"] {
        click(cx, filter);
        click(cx, "import-toggle-all");
        assert_eq!(selected(cx), [root.join("project")]);
        click(cx, "import-toggle-all");
        assert!(selected(cx).is_empty());
    }
    click(cx, "import-toggle-all");
    assert!(cx.debug_bounds("import-other").unwrap().right() <= px(712.));
    click(cx, "import-other");
    assert!(cx.debug_bounds("import-toggle-all").is_none());
    click(cx, "import-row-0");
    click(cx, "import-all");
    click(cx, "import-selected");
    cx.run_until_parked();
    let saved = super::Settings::load(&file).unwrap();
    assert_eq!(saved.projects.len(), 3);
    assert_eq!(saved.projects[1].root, root.join("project"));
    assert_eq!(saved.projects[2].root, root.join("scratch"));
}
