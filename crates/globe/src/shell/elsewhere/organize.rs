//! What is done to a thread on another computer, beside its prompts.
use super::*;
use globe_core::runtime::Update;
use globe_engine::thread::Action;
use road::Cut;

#[gpui::test]
fn the_buttons_are_those_of_the_globe_that_answers(cx: &mut TestAppContext) {
    let desk = Desk::new([]);
    let (shell, cx) = desk.open(cx);
    let dials = desk.puppets(&shell, cx);
    let next = || road::within(dials.recv()).unwrap().unwrap();
    let buttons = |cx: &mut VisualTestContext| {
        let pin = read(&shell, cx, |chat, cx| chat.offers("pin", cx));
        (pin, shows(cx, "git-changes"))
    };
    let first = next();
    first.greet_as(&["organize", "changes"], &["a"]);
    until(cx, |cx| spaces(&shell, cx).len() == 2);
    go(&shell, cx, 1);
    first.show("done");
    until(cx, |cx| read(&shell, cx, |chat, _| chat.is_current()));
    assert_eq!(buttons(cx), (true, true));

    // It comes back with an older Globe, and later with a new one again.
    let again = |cx: &mut VisualTestContext, end: road::End, features: &[&str]| {
        drop(end);
        until(cx, |cx| line(&shell, cx).is_some());
        click(cx, "computer-retry");
        let end = next();
        end.greet_as(features, &["a"]);
        until(cx, |cx| line(&shell, cx).is_none());
        end
    };
    let second = again(cx, first, &[]);
    assert_eq!(buttons(cx), (false, false));
    let _third = again(cx, second, &["organize", "changes"]);
    assert_eq!(buttons(cx), (true, true));
}

#[gpui::test]
fn a_lost_session_is_left_from_here(cx: &mut TestAppContext) {
    let desk = Desk::new([("laptop", There::new(&replay(TEXT, &[])))]);
    let (shell, cx) = desk.at(cx);
    until(cx, |cx| line(&shell, cx).is_none());
    send(cx, "What is a git worktree?");
    let there = desk.there["laptop"].thread(cx);
    until(cx, |cx| {
        !busy(&shell, cx) && transcript(&shell, cx).contains("second")
    });
    assert!(!shows(cx, "fresh-session"));
    there.feed([Update::Event(globe_core::session::Event::ResumeFailed)]);
    until(cx, |cx| shows(cx, "fresh-session"));

    // Without a connection it says why nothing happens, and stays.
    let road = &desk.there["laptop"].road;
    road.close();
    until(cx, |cx| line(&shell, cx).is_some());
    click(cx, "fresh-session");
    let why = "laptop can’t be reached. Nothing was changed.";
    assert_eq!(
        read(&shell, cx, |chat, _| chat.problem()).as_deref(),
        Some(why)
    );
    road.open();
    click(cx, "computer-retry");
    until(cx, |cx| {
        line(&shell, cx).is_none() && shows(cx, "fresh-session")
    });
    until(cx, |cx| read(&shell, cx, |chat, _| chat.is_current()));
    click(cx, "fresh-session");
    until(cx, |cx| !shows(cx, "fresh-session"));
    assert!(!there.read(|thread| thread.session_lost()));
}

/// The prompts that wait in the thread's queue.
fn waiting(thread: &ThreadHandle) -> Vec<String> {
    let queue = thread.queue();
    queue
        .prompts()
        .map(|(_, prompt)| prompt.text.clone())
        .collect()
}

#[gpui::test]
fn a_queued_prompt_comes_back_once_and_answers_no_request(cx: &mut TestAppContext) {
    let desk = Desk::new([("laptop", There::new(&replay(ALLOW, &[])))]);
    let (shell, cx) = desk.at(cx);
    until(cx, |cx| line(&shell, cx).is_none());
    send(cx, "Make a file");
    until(cx, |cx| shows(cx, "request"));
    let there = desk.there["laptop"].thread(cx);
    for text in ["One.", "Two."] {
        there.desk(Action::Enqueue(text.into())).unwrap();
    }
    until(cx, |cx| shows(cx, "queue-edit-0"));
    click(cx, "queue-edit-0");
    until(cx, |cx| draft(&shell, cx) == "One.");
    assert_eq!(waiting(&there), ["Two."]);
    // It was a prompt, so it doesn't turn the request down.
    assert!(shows(cx, "queue") && !shows(cx, "reply"));
    // The composer has the keyboard, behind the text.
    cx.simulate_input(" And more.");
    assert_eq!(draft(&shell, cx), "One. And more.");

    // The connection ends before anybody knows whether it was taken out.
    let road = &desk.there["laptop"].road;
    road.cut_at(Cut::Before("\"remove_queued\""));
    click(cx, "queue-edit-1");
    until(cx, |cx| draft(&shell, cx).contains("Two."));
    assert!(road.was_cut());
    assert_eq!(draft(&shell, cx), "One. And more.\n\nTwo.");
    cx.simulate_input(" Typed on.");
    assert_eq!(draft(&shell, cx), "One. And more. Typed on.\n\nTwo.");

    // It stays in the queue when nothing can be asked.
    road.close();
    until(cx, |cx| line(&shell, cx).is_some());
    let before = draft(&shell, cx);
    click(cx, "queue-edit-1");
    let why = "laptop can’t be reached. Nothing was changed.";
    assert_eq!(
        read(&shell, cx, |chat, _| chat.problem()).as_deref(),
        Some(why)
    );
    assert_eq!(draft(&shell, cx), before);
    assert_eq!(waiting(&there), ["Two."]);
}
