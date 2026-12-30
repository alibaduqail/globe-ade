//! What one wrong key or click must not lose, and where the window goes.
use super::{add_project, click, drag, pick, setup, swipe};
use crate::{
    chat::Chat,
    history::{Listing, Record, millis},
    models::Model,
    shell::Shell,
    spaces::Settings,
};
use globe_core::session::{Command, Event, Outcome};
use gpui::{
    Entity, Modifiers, MouseButton, OperatingSystem, PlatformInfo, PlatformTarget, TestAppContext,
    TouchPhase, VisualTestContext, px, size,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

const SETTLE: &str = "secondary-shift-s";
const UNDO: &str = "secondary-z";

pub(super) fn window(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, w) = setup(cx);
    w.update(|_, cx| cx.set_reduce_motion(true));
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    (shell, w)
}

/// A tool opens once Git has been asked about the folder.
pub(super) fn wait_for(w: &mut VisualTestContext, selector: &'static str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while w.debug_bounds(selector).is_none() {
        assert!(Instant::now() < deadline, "no {selector}");
        std::thread::sleep(Duration::from_millis(5));
        w.run_until_parked();
    }
}

/// Lists saved threads in the first space, the first one on screen.
pub(super) fn list(shell: &Entity<Shell>, w: &mut VisualTestContext, titles: &[&str]) {
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let root = s.spaces[0].project.root.clone();
            let record = |title: &&str| {
                let mut record = Record::new(root.clone());
                record.title = (*title).into();
                // Older ones settle by themselves.
                record.updated_ms = millis(SystemTime::now());
                record
                    .session
                    .apply(Event::Sent(Command::Prompt("Go".into())));
                record.session.apply(Event::TurnFinished {
                    outcome: Outcome::Completed,
                });
                record
            };
            let listing = Listing {
                records: titles.iter().map(record).collect(),
                ..Default::default()
            };
            s.list_threads(0, Ok(listing), window, cx);
        })
    });
    w.run_until_parked();
}

pub(super) fn selected(shell: &Entity<Shell>, w: &VisualTestContext) -> Entity<Chat> {
    shell.read_with(w, |s, _| {
        let space = &s.spaces[s.active];
        space.threads[space.selected].clone()
    })
}

fn title(shell: &Entity<Shell>, w: &VisualTestContext) -> String {
    selected(shell, w).read_with(w, |chat, _| chat.summary().title.into_owned())
}

fn closed(shell: &Entity<Shell>, w: &VisualTestContext) -> Vec<String> {
    shell.read_with(w, |s, cx| {
        let threads = s.spaces[0].threads.iter().map(|chat| chat.read(cx));
        let closed = threads.filter(|chat| !chat.summary().open());
        closed
            .map(|chat| chat.summary().title.into_owned())
            .collect()
    })
}

fn later(w: &mut VisualTestContext, time: Duration) {
    w.executor().advance_clock(time);
    w.run_until_parked();
}

#[gpui::test]
fn a_repeated_settle_key_leaves_the_next_thread_and_undo_brings_the_first_back(
    cx: &mut TestAppContext,
) {
    let (shell, w) = window(cx);
    list(&shell, w, &["one", "two", "three"]);
    w.simulate_keystrokes(SETTLE);
    w.simulate_keystrokes(SETTLE);
    w.simulate_keystrokes(SETTLE);
    assert_eq!(closed(&shell, w), ["one"]);
    assert_eq!(title(&shell, w), "two");
    assert!(w.debug_bounds("undo-bar").is_some());
    // The composer of the next thread has the focus and nothing to undo.
    w.simulate_keystrokes(UNDO);
    assert!(closed(&shell, w).is_empty());
    assert_eq!(title(&shell, w), "one");
    assert!(w.debug_bounds("undo-bar").is_none());

    // After a moment the key means the thread on screen.
    w.simulate_keystrokes(SETTLE);
    later(w, Duration::from_millis(1100));
    w.simulate_keystrokes(SETTLE);
    assert_eq!(closed(&shell, w), ["one", "two"]);
    later(w, Duration::from_secs(11));
    assert!(w.debug_bounds("undo-bar").is_none());
    w.simulate_keystrokes(UNDO);
    assert_eq!(closed(&shell, w), ["one", "two"]);
}

#[gpui::test]
fn the_undo_key_stays_with_text_that_is_being_written(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    list(&shell, w, &["one", "two"]);
    w.simulate_keystrokes(SETTLE);
    w.simulate_input("words");
    w.simulate_keystrokes(UNDO);
    assert_eq!(closed(&shell, w), ["one"]);
    let draft = selected(&shell, w).read_with(w, |chat, cx| chat.draft_text(cx));
    assert_eq!(draft.as_deref(), Some(""));
    // Settled threads show the bar with the sidebar hidden as well.
    w.simulate_keystrokes("secondary-alt-s");
    click(w, "undo");
    assert!(closed(&shell, w).is_empty());
}

#[gpui::test]
fn undo_puts_a_thread_back_into_its_group(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    list(&shell, w, &["one", "two"]);
    drag(w, "thread-0", "thread-1");
    assert!(w.debug_bounds("thread-group").is_some());
    let name = title(&shell, w);
    w.simulate_keystrokes(SETTLE);
    assert!(w.debug_bounds("thread-group").is_none());
    click(w, "undo");
    assert!(w.debug_bounds("thread-group").is_some());
    assert_eq!(title(&shell, w), name);
}

#[gpui::test]
fn shortcuts_work_after_settling_from_a_menu(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    list(&shell, w, &["one", "two"]);
    click(w, "composer");
    pick(w, "settle");
    assert_eq!(closed(&shell, w), ["one"]);
    w.simulate_keystrokes(UNDO);
    assert!(closed(&shell, w).is_empty());

    click(w, "composer");
    let row = w.debug_bounds("thread-0").unwrap().center();
    w.simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
    w.simulate_mouse_up(row, MouseButton::Right, Modifiers::default());
    // The last line of the menu.
    w.simulate_keystrokes("up enter");
    assert_eq!(closed(&shell, w), ["one"]);
    w.simulate_keystrokes("secondary-k");
    assert!(w.debug_bounds("palette").is_some());
}

#[gpui::test]
fn a_removed_space_comes_back_as_it_was(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests");
    let folder = [folder, storage.path().to_path_buf()]
        .into_iter()
        .find(|folder| folder.is_dir())
        .unwrap();
    w.update(|window, cx| {
        shell.update(cx, |s, cx| s.open_folders(vec![folder.clone()], window, cx));
    });
    add_project(w);
    let named = |w: &mut VisualTestContext| {
        shell.read_with(w, |s, _| {
            let of = |space: &crate::shell::Space| space.project.profile.name.clone();
            s.spaces.iter().map(of).collect::<Vec<_>>()
        })
    };
    let first = shell.update(w, |s, _| {
        for (space, name) in s.spaces.iter_mut().zip(["a", "b", "c"]) {
            space.project.profile.name = name.into();
        }
        s.spaces[1].project.profile.model = Model::default();
        s.spaces[0].id()
    });
    let theme = shell.read_with(w, |s, _| s.spaces[1].project.theme);
    w.update(|window, cx| shell.update(cx, |s, cx| s.switch(1, window, cx)));
    click(w, "settings");
    click(w, "spaces");
    // The next space slides under the pointer, and stays.
    let button = w.debug_bounds("remove").unwrap().center();
    w.simulate_click(button, Modifiers::default());
    w.simulate_click(button, Modifiers::default());
    click(w, "remove");
    assert_eq!(named(w), ["a", "c"]);
    let saved = Settings::load(&file).unwrap();
    assert_eq!(saved.removed.len(), 1);
    assert_eq!(saved.removed[0].profile.name, "b");

    click(w, "undo");
    assert_eq!(named(w), ["a", "b", "c"]);
    assert_eq!(shell.read_with(w, |s, _| s.active), 1);
    assert!(Settings::load(&file).unwrap().removed.is_empty());

    // Also long after, by adding the folder.
    later(w, Duration::from_secs(2));
    click(w, "remove");
    later(w, Duration::from_secs(20));
    w.update(|window, cx| shell.update(cx, |s, cx| s.open_folders(vec![folder], window, cx)));
    assert_eq!(named(w), ["a", "c", "b"]);
    shell.read_with(w, |s, _| {
        assert_eq!(s.spaces[2].project.theme, theme);
        assert_eq!(s.spaces[0].id(), first);
    });
}

#[gpui::test]
fn scrolling_sideways_in_a_tool_or_picker_stays_in_the_space(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let (shell, w) = window(cx);
    w.update(|window, cx| {
        let folder = folder.path().to_path_buf();
        shell.update(cx, |s, cx| s.open_folders(vec![folder], window, cx));
    });
    w.run_until_parked();
    let space = |w: &VisualTestContext| shell.read_with(w, |s, _| s.active);
    let push = |w: &mut VisualTestContext| {
        w.executor().advance_clock(Duration::from_millis(300));
        swipe(w, 150., 0., TouchPhase::Started);
        swipe(w, 0., 0., TouchPhase::Ended);
        w.run_until_parked();
    };
    w.update(|window, cx| {
        let chat = shell.read(cx).spaces[1].threads[0].clone();
        chat.update(cx, |chat, cx| {
            chat.open_tool(crate::chat::Tool::Files, window, cx)
        });
    });
    wait_for(w, "tool-back");
    push(w);
    assert_eq!(space(w), 1);
    w.simulate_keystrokes("escape");
    let chat = selected(&shell, w);
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.choose_model(window, cx)));
    w.run_until_parked();
    push(w);
    assert_eq!(space(w), 1);
    w.simulate_keystrokes("escape");
    push(w);
    assert_eq!(space(w), 0);
}

#[gpui::test]
fn every_thread_and_tool_has_a_key_that_all_keyboards_have(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    list(&shell, w, &["one", "two", "three"]);
    // A desktop on Linux often uses the arrows with these keys itself.
    let linux = w.update(|_, cx| cx.platform_info().os == OperatingSystem::Linux);
    let (next, previous) = match linux {
        true => ("ctrl-pagedown", "ctrl-pageup"),
        false => ("secondary-alt-down", "secondary-alt-up"),
    };
    w.simulate_keystrokes(next);
    assert_eq!(title(&shell, w), "two");
    w.simulate_keystrokes(previous);
    assert_eq!(title(&shell, w), "one");
    w.simulate_keystrokes("secondary-shift-e");
    assert!(w.debug_bounds("settings-panel").is_some());
    w.simulate_keystrokes("escape escape");
}

#[gpui::test]
fn the_list_of_shortcuts_opens_from_a_key_and_the_command_bar(cx: &mut TestAppContext) {
    let (_, w) = window(cx);
    w.simulate_keystrokes("secondary-/");
    assert!(w.debug_bounds("shortcuts-list").is_some());
    // The arrows go through the pages, and a page has every shortcut that is bound.
    w.simulate_keystrokes("up");
    assert!(w.debug_bounds("shortcuts-list").is_none());
    w.simulate_keystrokes("down");
    assert!(w.debug_bounds("shortcuts-list").is_some());
    w.update(|_, cx| {
        let rows = crate::shell::shortcuts::list(cx);
        let rows: Vec<_> = rows.into_iter().flat_map(|(_, rows)| rows).collect();
        for expected in [
            "New thread without a project",
            "Stash or restore prompt",
            "Show or hide the sidebar",
            "Switch between local projects and a T3 Code server",
            "Split side by side",
            "Split above and below",
        ] {
            assert!(rows.iter().any(|(name, _)| *name == expected), "{expected}");
        }
        let stash = crate::shell::shortcuts::label(&crate::shell::stash::StashPrompt, cx);
        let sidebar = crate::shell::shortcuts::label(&crate::shell::ToggleSidebar, cx);
        assert_ne!(stash, sidebar);
        assert!(
            rows.iter()
                .any(|(name, keys)| *name == "Stash or restore prompt" && keys.contains(&stash))
        );
        assert!(
            rows.iter()
                .any(|(name, keys)| *name == "Show or hide the sidebar" && keys.contains(&sidebar))
        );
        for (what, keys) in rows {
            assert!(
                !keys.is_empty() && keys.iter().all(|k| !k.is_empty()),
                "{what}"
            );
        }
    });
    // A page that is longer than the window moves without the pointer.
    w.simulate_resize(size(px(900.), px(600.)));
    let top = |w: &mut VisualTestContext| w.debug_bounds("shortcuts-list").unwrap().top();
    let start = top(w);
    w.simulate_keystrokes("pagedown");
    assert!(top(w) < start - px(300.));
    w.simulate_keystrokes("pageup");
    assert_eq!(top(w), start);
    w.simulate_keystrokes("secondary-end");
    let list = w.debug_bounds("shortcuts-list").unwrap();
    assert!(list.bottom() < px(600.), "{list:?}");
    // The next page starts at its top.
    w.simulate_keystrokes("up down");
    assert_eq!(top(w), start);
    // The command bar opens from Settings as well.
    w.simulate_keystrokes("secondary-k");
    assert!(w.debug_bounds("palette").is_some());
    w.simulate_input("accounts");
    w.simulate_keystrokes("enter");
    assert!(w.debug_bounds("settings-panel").is_some());
}

#[gpui::test]
fn on_linux_the_terminal_keeps_its_keys(cx: &mut TestAppContext) {
    cx.set_platform_info(PlatformInfo {
        os: OperatingSystem::Linux,
        target: PlatformTarget::Native,
    });
    cx.executor().allow_parking();
    let (shell, w) = window(cx);
    list(&shell, w, &["one", "two"]);
    w.simulate_keystrokes("ctrl-pagedown");
    assert_eq!(title(&shell, w), "two");
    w.simulate_keystrokes("ctrl-j");
    wait_for(w, "terminal-pane");
    let threads = shell.read_with(w, |s, _| s.spaces[0].threads.len());
    w.simulate_keystrokes(
        "ctrl-k ctrl-n ctrl-s ctrl-j ctrl-z ctrl-/ ctrl-f ctrl-home pageup alt-up",
    );
    assert!(w.debug_bounds("palette").is_none());
    assert!(w.debug_bounds("sidebar").is_some());
    assert!(w.debug_bounds("terminal-pane").is_some());
    assert!(w.debug_bounds("find-bar").is_none());
    assert!(w.debug_bounds("settings-panel").is_none());
    assert_eq!(
        shell.read_with(w, |s, _| s.spaces[0].threads.len()),
        threads
    );
    w.simulate_keystrokes("ctrl-shift-k");
    assert!(w.debug_bounds("palette").is_some());
    w.simulate_keystrokes("escape ctrl-shift-f");
    assert!(w.debug_bounds("terminal-find-input").is_some());
    assert!(w.debug_bounds("recall").is_none());
    w.simulate_keystrokes("escape");
    assert!(w.debug_bounds("terminal-find-input").is_none());
    w.simulate_keystrokes("ctrl-shift-j");
    assert!(w.debug_bounds("terminal-pane").is_none());
    w.simulate_keystrokes("ctrl-shift-f");
    assert!(w.debug_bounds("recall").is_some());
}

#[gpui::test]
fn errors_stay_until_they_are_closed(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    let storage = tempfile::tempdir().unwrap();
    // Nothing can be saved in a folder that is a file.
    let taken = storage.path().join("taken");
    std::fs::write(&taken, "").unwrap();
    shell.update(w, |s, cx| {
        s.preferences = Some(taken.join("spaces.json"));
        s.error = Some("Something else");
        s.save();
        cx.notify();
    });
    w.run_until_parked();
    assert!(w.debug_bounds("unsaved").is_some());
    // What a save says about itself goes when one works. The other error stays.
    shell.update(w, |s, _| {
        s.preferences = Some(storage.path().join("spaces.json"))
    });
    click(w, "save-again");
    assert!(w.debug_bounds("unsaved").is_none());
    assert!(w.debug_bounds("error").is_some());
    click(w, "close-error");
    assert!(w.debug_bounds("error").is_none());

    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.list_threads(0, Err("The disk is gone.".into()), window, cx);
        });
    });
    w.run_until_parked();
    click(w, "new-thread");
    assert!(w.debug_bounds("unlisted-threads").is_some());
    add_project(w);
    // It belongs to the space whose threads are missing.
    assert!(w.debug_bounds("unlisted-threads").is_none());
    click(w, "space-0");
    click(w, "close-unlisted-threads");
    assert!(w.debug_bounds("unlisted-threads").is_none());
}

#[gpui::test]
fn the_window_is_saved_once_it_rests(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    w.simulate_resize(size(px(900.), px(700.)));
    w.run_until_parked();
    assert!(!file.exists());
    later(w, Duration::from_secs(1));
    let saved = Settings::load(&file).unwrap().window;
    w.update(|window, cx| {
        assert_eq!(saved, Some(crate::placement::Placement::of(window, cx)));
    });
    // Half of a small laptop's screen.
    w.simulate_resize(crate::placement::LEAST);
    w.run_until_parked();
    let card = w.debug_bounds("card").unwrap();
    assert!(card.right() <= crate::placement::LEAST.width);
    assert!(w.debug_bounds("composer").unwrap().right() <= card.right());
}

#[test]
fn a_desktop_without_a_folder_picker_says_what_to_install() {
    let gpui = "Couldn't open file picker due to missing xdg-desktop-portal implementation.";
    assert!(crate::shell::no_picker(gpui).contains("xdg-desktop-portal-gtk"));
    assert!(!crate::shell::no_picker("timed out").contains("portal"));
}

#[gpui::test]
fn the_first_prompt_of_a_new_thread_makes_it_the_last_thread(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    let last =
        |w: &VisualTestContext| shell.read_with(w, |s, _| s.spaces[0].project.last_thread.clone());
    assert_eq!(last(w), None);
    let chat = selected(&shell, w);
    w.update(|window, cx| {
        let sent = Event::Sent(Command::Prompt("Go".into()));
        chat.update(cx, |chat, cx| chat.feed(vec![sent], window, cx));
    });
    w.run_until_parked();
    assert_eq!(
        last(w),
        Some(chat.read_with(w, |chat, _| chat.id().to_owned()))
    );
}
