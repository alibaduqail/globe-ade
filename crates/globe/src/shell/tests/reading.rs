//! The size of the text, the keys that move through a thread, and motion.
use super::{
    click,
    safety::{list, selected, wait_for, window},
};
use crate::{
    motion::{Motion, reduce_motion},
    shell::Shell,
    spaces::Settings,
    text_size::TextSize,
};
use globe_core::session::{BlockContent, Command, Event, Outcome};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};

/// Fills the open thread with a reply that is longer than the window.
fn fill(shell: &Entity<Shell>, w: &mut VisualTestContext) {
    let chat = selected(shell, w);
    let line = "Some words about rye bread that go on for more than one line of the page. ";
    let mut events = Vec::new();
    for turn in 0..4_u64 {
        events.push(Event::Sent(Command::Prompt(format!("Prompt {turn}"))));
        events.push(Event::BlockCompleted {
            block: serde_json::from_value(turn.into()).unwrap(),
            content: BlockContent::Text(format!("{}\n\n", line.repeat(3)).repeat(12)),
            aborted: false,
        });
        events.push(Event::TurnFinished {
            outcome: Outcome::Completed,
        });
    }
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    w.run_until_parked();
}

fn typed(shell: &Entity<Shell>, w: &mut VisualTestContext) -> String {
    let chat = selected(shell, w);
    chat.read_with(w, |chat, cx| chat.typed(cx))
}

#[gpui::test]
fn one_size_is_kept_for_all_text_that_is_read(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    fill(&shell, w);
    w.simulate_resize(size(px(1800.), px(900.)));
    w.run_until_parked();
    let seen = |w: &mut VisualTestContext| {
        ["live-answer", "composer", "sidebar", "thread-bar"].map(|name| {
            let place = w.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"));
            place.size
        })
    };
    let usual = seen(w);
    assert_eq!(usual[0].width, px(740.));
    w.simulate_keystrokes("secondary-+ secondary-= secondary-+");
    let larger = seen(w);
    assert_eq!(larger[0].width, px(1110.));
    assert!(
        larger[1].height > usual[1].height * 1.2,
        "{larger:?} {usual:?}"
    );
    assert_eq!(
        larger[2..],
        usual[2..],
        "the frame around it keeps its size"
    );
    let saved = || Settings::load(&file).unwrap().text_size.name();
    assert_eq!(saved(), "150%");
    // The control in Settings is the same setting.
    w.simulate_keystrokes("secondary-,");
    click(w, "text-smaller");
    assert_eq!(saved(), "125%");
    w.simulate_keystrokes("secondary-0 escape");
    assert_eq!(saved(), "100%");
    assert_eq!(seen(w), usual);
}

#[gpui::test]
fn the_thread_moves_while_the_composer_has_the_focus(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    fill(&shell, w);
    let at_end = |w: &mut VisualTestContext| w.debug_bounds("latest").is_none();
    w.simulate_input("rye");
    assert!(at_end(w));
    for (up, down) in [
        ("pageup", "pagedown"),
        ("alt-up", "secondary-end"),
        ("secondary-home", "secondary-end"),
    ] {
        w.simulate_keystrokes(up);
        assert!(!at_end(w), "{up}");
        w.simulate_keystrokes(down);
        assert!(at_end(w), "{down}");
    }
    // The field keeps its text, its focus and the keys that it needs.
    w.simulate_keystrokes("home");
    w.simulate_input("dark ");
    assert_eq!(typed(&shell, w), "dark rye");
    assert!(at_end(w));
}

#[gpui::test]
fn the_search_opens_from_the_composer_and_gives_the_focus_back(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    w.simulate_keystrokes("secondary-f");
    assert!(w.debug_bounds("find-bar").is_none(), "nothing to search");
    fill(&shell, w);
    w.simulate_keystrokes("secondary-f");
    w.simulate_input("prompt");
    w.run_until_parked();
    let state = |w: &VisualTestContext| {
        let chat = selected(&shell, w);
        chat.read_with(w, |chat, cx| chat.find_state(cx))
    };
    assert_eq!(state(w), (Some(3), 4));
    w.simulate_keystrokes("secondary-g");
    assert_eq!(state(w), (Some(0), 4));
    w.simulate_keystrokes("secondary-shift-g");
    assert_eq!(state(w), (Some(3), 4));
    // The same key selects the words, so that others can take their place.
    w.simulate_keystrokes("secondary-f");
    w.simulate_input("bread");
    w.run_until_parked();
    assert_eq!(state(w).1, 4 * 12 * 3);
    w.simulate_keystrokes("escape");
    assert!(w.debug_bounds("find-bar").is_none());
    w.simulate_input("back");
    assert_eq!(typed(&shell, w), "back");
}

#[gpui::test]
fn files_and_changes_have_a_search_of_their_own(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (shell, w) = window(cx);
    list(&shell, w, &["one"]);
    click(w, "files");
    wait_for(w, "explorer-search");
    w.simulate_keystrokes("secondary-f");
    assert!(w.debug_bounds("find-bar").is_none());
    // Beside the chat, each has its own.
    click(w, "tool-split");
    w.simulate_keystrokes("secondary-f");
    assert!(w.debug_bounds("find-bar").is_none());
    let composer = w.debug_bounds("composer").unwrap().center();
    w.simulate_click(composer, Default::default());
    w.simulate_keystrokes("secondary-f");
    assert!(w.debug_bounds("find-bar").is_some());
}

#[gpui::test]
fn motion_can_be_reduced_in_globe_alone(cx: &mut TestAppContext) {
    let (shell, w) = super::setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(w, |s, _| s.preferences = Some(file.clone()));
    assert!(!w.update(|_, cx| reduce_motion(cx)));
    w.simulate_keystrokes("secondary-,");
    click(w, "motion-reduced");
    assert!(w.update(|_, cx| reduce_motion(cx)));
    assert_eq!(Settings::load(&file).unwrap().motion, Motion::Reduced);
    // Coming back to the window asks the system again, which has no say now.
    w.update(|_, cx| Shell::see(cx));
    assert!(w.update(|_, cx| reduce_motion(cx)));
}

#[gpui::test]
fn the_next_start_has_the_same_size_and_motion(cx: &mut TestAppContext) {
    // Phone access looks at its settings on a thread of its own.
    cx.executor().allow_parking();
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    let settings = Settings {
        text_size: TextSize::from(175),
        motion: Motion::Reduced,
        ..Default::default()
    };
    settings.save(&file).unwrap();
    cx.update(crate::initialize);
    let (_, w) = cx.add_window_view(|window, cx| Shell::open(Some(file), window, cx));
    w.update(|_, cx| {
        assert_eq!(TextSize::now(cx).name(), "175%");
        assert!(reduce_motion(cx));
    });
}
