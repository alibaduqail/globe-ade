//! Globe asks before it stops an agent, and only then.
use super::{add_project, click, finish_slide, setup};
use crate::shell::Shell;
use globe_core::session::{Command, Event, Outcome};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use std::time::Duration;

fn window(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, w) = setup(cx);
    w.update(|_, cx| cx.set_reduce_motion(true));
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    (shell, w)
}

fn feed(shell: &Entity<Shell>, w: &mut VisualTestContext, space: usize, event: Event) {
    w.update(|window, cx| {
        let chat = shell.read(cx).spaces[space].threads[0].clone();
        chat.update(cx, |chat, cx| chat.feed(vec![event], window, cx));
    });
    w.run_until_parked();
}

fn prompt() -> Event {
    Event::Sent(Command::Prompt("Bake bread".into()))
}

fn finished() -> Event {
    Event::TurnFinished {
        outcome: Outcome::Completed,
    }
}

fn asks(w: &mut VisualTestContext) -> bool {
    w.debug_bounds("question").is_some()
}

fn spaces(shell: &Entity<Shell>, w: &VisualTestContext) -> usize {
    shell.read_with(w, |s, _| s.spaces.len())
}

/// As long as a question ignores the second half of a double click.
fn read_it(w: &mut VisualTestContext) {
    w.executor().advance_clock(Duration::from_millis(600));
}

#[gpui::test]
fn quitting_and_closing_ask_only_while_an_agent_is_at_work(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    assert!(w.simulate_close(), "nothing would be lost");
    w.simulate_keystrokes("secondary-q");
    assert!(!asks(w));

    feed(&shell, w, 0, prompt());
    assert!(!w.simulate_close());
    w.run_until_parked();
    assert!(asks(w));
    // No other shortcut acts behind the question.
    w.simulate_keystrokes("secondary-n secondary-k secondary-,");
    assert!(asks(w));
    assert!(w.debug_bounds("palette").is_none());
    assert!(w.debug_bounds("settings-panel").is_none());
    w.simulate_keystrokes("escape");
    assert!(!asks(w));
    // The keyboard is back where it was.
    w.simulate_input("typed after");
    let draft = |w: &VisualTestContext| {
        shell.read_with(w, |s, cx| s.spaces[0].threads[0].read(cx).draft_text(cx))
    };
    assert_eq!(draft(w).as_deref(), Some("typed after"));

    w.simulate_keystrokes("secondary-q");
    assert!(asks(w));
    // Tab stays with the two buttons. The second one quits.
    read_it(w);
    w.simulate_keystrokes("tab tab tab tab");
    // A button is pressed when the key comes up.
    let enter = gpui::Keystroke::parse("enter").unwrap();
    w.simulate_event(gpui::KeyDownEvent {
        keystroke: enter.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    w.simulate_event(gpui::KeyUpEvent { keystroke: enter });
    assert!(!asks(w));

    feed(&shell, w, 0, finished());
    assert!(w.simulate_close());
}

/// A full disk, for example. What is new is in memory only.
#[gpui::test]
fn quitting_asks_when_a_thread_could_not_be_saved(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    feed(&shell, w, 0, prompt());
    feed(&shell, w, 0, finished());
    let saved = |w: &mut VisualTestContext, result: Result<(), String>| {
        let id = shell.read_with(w, |s, cx| s.spaces[0].threads[0].read(cx).id().to_owned());
        let thread = shell.read_with(w, |s, _| s.engine.thread(&id).unwrap());
        thread.desk_with(|thread| thread.saved(result));
        w.update(|window, cx| {
            let chat = shell.read(cx).spaces[0].threads[0].clone();
            chat.update(cx, |chat, cx| chat.feed(Vec::new(), window, cx));
        });
        w.run_until_parked();
    };
    saved(w, Err("Couldn’t save thread: no space left".into()));
    assert!(w.debug_bounds("retry").is_some());
    w.simulate_keystrokes("secondary-q");
    assert!(asks(w));
    w.simulate_keystrokes("escape");
    saved(w, Ok(()));
    assert!(w.debug_bounds("retry").is_none());
    w.simulate_keystrokes("secondary-q");
    assert!(!asks(w));
}

#[gpui::test]
fn the_question_can_be_asked_over_settings(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    feed(&shell, w, 0, prompt());
    click(w, "settings");
    w.simulate_keystrokes("secondary-q");
    assert!(asks(w));
    // Escape answers the question and leaves the page.
    w.simulate_keystrokes("escape");
    assert!(!asks(w));
    assert!(w.debug_bounds("settings-panel").is_some());
}

#[gpui::test]
fn removing_a_space_asks_while_its_agent_is_at_work(cx: &mut TestAppContext) {
    let (shell, w) = window(cx);
    add_project(w);
    // An agent in another space has nothing to do with it.
    feed(&shell, w, 0, prompt());
    click(w, "settings");
    click(w, "spaces");
    click(w, "remove");
    assert!(!asks(w));
    assert_eq!(spaces(&shell, w), 1);
    click(w, "undo");
    finish_slide(w);
    assert_eq!(spaces(&shell, w), 2);

    feed(&shell, w, 1, prompt());
    click(w, "remove");
    assert!(asks(w));
    // The second half of a double click answers nothing.
    let answer = w.debug_bounds("question-go").unwrap().center();
    w.simulate_click(answer, Modifiers::default());
    assert!(asks(w));
    assert_eq!(spaces(&shell, w), 2);
    click(w, "question-stay");
    assert!(!asks(w));
    click(w, "remove");
    read_it(w);
    click(w, "question-go");
    assert_eq!(spaces(&shell, w), 1);
}
