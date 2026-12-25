//! Where the transcript is after the user sends something while reading further up.
use super::{Chat, Record, Worker, begun, click, composer::program, open, wait, wait_for};
use globe_core::session::{BlockContent, Command, Event, Outcome};
use gpui::{
    Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px,
};
use std::fs;

/// A finished turn that is longer than the window.
fn long_history(chat: &Entity<Chat>, w: &mut VisualTestContext) {
    let events = vec![
        Event::Sent(Command::Prompt("an earlier line\n\n".repeat(60))),
        Event::TurnFinished {
            outcome: Outcome::Completed,
        },
    ];
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    w.run_until_parked();
}

pub(super) fn scroll_up(w: &mut VisualTestContext) {
    let position = w.debug_bounds("live-transcript").unwrap().center();
    w.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(600.))),
        ..Default::default()
    });
    w.run_until_parked();
    assert!(!at_end(w), "the transcript did not scroll");
}

/// The transcript offers a way to its end only while it is not following it.
pub(super) fn at_end(w: &mut VisualTestContext) -> bool {
    w.run_until_parked();
    w.debug_bounds("latest").is_none()
}

#[gpui::test]
fn a_sent_prompt_brings_the_transcript_to_its_end(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    fs::write(tmp.path().join("release"), "").unwrap();
    long_history(&chat, w);

    for send in ["enter", "button"] {
        let turns = chat.read_with(w, |c, _| c.turns().len());
        scroll_up(w);
        w.simulate_input(send);
        match send {
            "enter" => w.simulate_keystrokes("enter"),
            _ => click(w, "send"),
        }
        assert!(at_end(w), "{send}");
        wait(&chat, w, |c| c.turns().len() > turns && !c.thread.busy());
        assert!(at_end(w), "the reply to {send} is out of view");
    }
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn only_what_the_user_sends_now_moves_the_transcript(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    let release = tmp.path().join("release");
    long_history(&chat, w);
    w.simulate_input("first");
    w.simulate_keystrokes("enter");
    wait(&chat, w, begun);

    // A queued follow-up shows above the composer, so the reader stays put, also when it is sent.
    scroll_up(w);
    w.simulate_input("second");
    w.simulate_keystrokes("enter");
    assert!(w.debug_bounds("queue-bar").is_some());
    assert!(!at_end(w), "queueing moved the transcript");
    fs::write(&release, "").unwrap();
    wait(&chat, w, |c| c.turns().len() == 3 && !c.thread.busy());
    assert!(!at_end(w), "the queue moved the transcript");

    // Resume is the user sending it now.
    fs::remove_file(&release).unwrap();
    w.simulate_input("third");
    w.simulate_keystrokes("enter");
    wait(&chat, w, begun);
    w.simulate_input("fourth");
    w.simulate_keystrokes("enter");
    // The queue waits while the model picker is open, and stays paused after it.
    click(w, "choose-model");
    fs::write(&release, "").unwrap();
    wait(&chat, w, |c| !c.thread.busy());
    w.simulate_keystrokes("escape");
    scroll_up(w);
    click(w, "queue-resume");
    assert!(at_end(w), "resume");
    wait(&chat, w, |c| c.turns().len() == 5 && !c.thread.busy());
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn a_path_in_a_reply_opens_in_files(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("shelf.rs"), "one\ntwo\n").unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    let block = serde_json::from_value(1.into()).unwrap();
    let events = vec![
        Event::Sent(Command::Prompt("Where?".into())),
        Event::BlockCompleted {
            block,
            content: BlockContent::Text("`shelf.rs:2` has it".into()),
            aborted: false,
        },
        Event::TurnFinished {
            outcome: Outcome::Completed,
        },
    ];
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    w.run_until_parked();
    let path = w.debug_bounds("live-answer").unwrap();
    let at = path.bottom_left() + point(px(20.), px(-12.));
    w.simulate_click(at, Modifiers::default());
    wait_for(w, "the file", |w| {
        w.run_until_parked();
        w.debug_bounds("explorer-preview").is_some()
    });
    chat.update(w, |c, _| c.shutdown());
}
