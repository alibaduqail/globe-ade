use super::{Event, Fixture, Shell, settings::Catalog};
use crate::live::ConnectedTranscript;
use crate::shell::tests::{click, setup};
use crate::shell::voice::helper::Choice;
use globe_core::session::{BlockContent, Command, Event as ChatEvent, Outcome};
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px, size};
use std::sync::Arc;

fn speaker(
    shell: &Entity<Shell>,
    w: &mut VisualTestContext,
) -> (
    async_channel::Sender<Event>,
    async_channel::Receiver<String>,
) {
    let (send, events) = async_channel::bounded(8);
    let (sent, commands) = async_channel::bounded(8);
    shell.update(w, |s, _| {
        s.voice.reader.fixture = Some(Fixture { sent, events })
    });
    send.try_send(Event::Started).expect("start");
    (send, commands)
}

#[gpui::test]
fn read_aloud_only_plays_finished_replies_and_stops_when_the_thread_leaves(
    cx: &mut TestAppContext,
) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1120.), px(860.)));
    let chat = shell.read_with(w, |s, _| s.open_now().upgrade().expect("thread"));
    let feed = |w: &mut VisualTestContext, events| {
        w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
        w.run_until_parked();
    };
    let block = |id: u64, content, aborted| ChatEvent::BlockCompleted {
        block: serde_json::from_value(id.into()).expect("block"),
        content,
        aborted,
    };
    feed(
        w,
        vec![
            ChatEvent::Sent(Command::Prompt("Read my reply".into())),
            block(1, BlockContent::Thinking("private thought".into()), false),
            block(2, BlockContent::Text("partial".into()), true),
        ],
    );
    assert!(w.debug_bounds("read-reply").is_none());
    feed(
        w,
        vec![
            block(
                3,
                BlockContent::Text("Read **this**.\n\n```rs\nsecret()\n```\n\nDone.".into()),
                false,
            ),
            ChatEvent::TurnFinished {
                outcome: Outcome::Completed,
            },
        ],
    );
    let ready = |w: &mut VisualTestContext| {
        let (send, commands) = speaker(&shell, w);
        click(w, "read-reply");
        w.run_until_parked();
        assert_eq!(
            commands.try_recv().expect("spoken text"),
            "Read this.\nDone."
        );
        assert!(w.debug_bounds("reading-player").is_some());
        (send, commands)
    };
    let (send, commands) = ready(w);
    send.try_send(Event::Word { start: 5, end: 9 })
        .expect("word");
    w.run_until_parked();
    assert!(w.debug_bounds("reading-paragraph").is_some());
    let at = w.debug_bounds("reading-paragraph").unwrap().center();
    w.simulate_event(gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(60.))),
        ..Default::default()
    });
    w.run_until_parked();
    click(w, "reading-follow");
    w.run_until_parked();
    assert!(w.debug_bounds("reading-follow").is_none());
    w.dispatch_action(crate::shell::reading::PageBack);
    w.run_until_parked();
    click(w, "reading-follow");
    w.run_until_parked();
    click(w, "reading-pause");
    assert_eq!(commands.try_recv().expect("pause"), "pause");
    send.try_send(Event::Paused).expect("paused");
    w.run_until_parked();
    click(w, "reading-resume");
    assert_eq!(commands.try_recv().expect("resume"), "resume");
    send.try_send(Event::Resumed).expect("resumed");
    w.run_until_parked();
    click(w, "read-reply");
    w.run_until_parked();
    assert_eq!(commands.try_recv().expect("stop"), "cancel");
    assert!(w.debug_bounds("reading-player").is_none());
    let (send, commands) = ready(w);
    w.simulate_keystrokes("secondary-n");
    w.run_until_parked();
    assert_eq!(commands.try_recv().expect("left thread"), "cancel");
    let _ = send.try_send(Event::Started);
    w.run_until_parked();
    assert!(w.debug_bounds("reading-player").is_none());
}

fn reply(shell: &Entity<Shell>, w: &mut VisualTestContext, text: &str) {
    let chat = shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
    let messages = vec![
        ChatEvent::Sent(Command::Prompt("A list".into())),
        ChatEvent::BlockCompleted {
            block: serde_json::from_value(1.into()).unwrap(),
            content: BlockContent::Text(text.into()),
            aborted: false,
        },
        ChatEvent::TurnFinished {
            outcome: Outcome::Completed,
        },
    ];
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(messages, window, cx)));
    w.run_until_parked();
}

#[gpui::test]
fn clicking_a_word_seeks_and_a_missing_voice_can_be_dismissed(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1120.), px(860.)));
    reply(&shell, w, "Alpha **bravo** charlie.");
    let (started, original) = speaker(&shell, w);
    w.simulate_keystrokes("secondary-shift-r");
    w.run_until_parked();
    assert_eq!(original.try_recv().unwrap(), "Alpha bravo charlie.");
    started.try_send(Event::Word { start: 0, end: 5 }).unwrap();
    w.run_until_parked();
    let (finished, seek) = speaker(&shell, w);
    let row = w.debug_bounds("reading-paragraph").unwrap();
    w.simulate_click(
        point(row.left() + px(60.), row.center().y),
        Modifiers::default(),
    );
    w.run_until_parked();
    assert_eq!(original.try_recv().unwrap(), "cancel");
    assert_eq!(seek.try_recv().unwrap(), "bravo charlie.");
    finished.try_send(Event::Unavailable).unwrap();
    w.run_until_parked();
    assert!(w.debug_bounds("reading-pause").is_none());
    click(w, "reading-stop");
    w.run_until_parked();
    assert!(w.debug_bounds("reading-player").is_none());
}

#[gpui::test]
fn the_popout_shortcut_targets_its_own_reply_and_closing_it_stops_playback(
    cx: &mut TestAppContext,
) {
    let (shell, main) = setup(cx);
    shell.update(main, |shell, _| shell.popouts.enabled = true);
    reply(&shell, main, "Detached reply.");
    main.dispatch_action(crate::shell::PopOutThread);
    main.run_until_parked();
    let here = main.update(|window, _| window.window_handle());
    let other = main.cx.windows().into_iter().find(|w| *w != here).unwrap();
    let mut popout = VisualTestContext::from_window(other, &main.cx);
    main.dispatch_action(crate::shell::NewThread);
    main.run_until_parked();
    reply(&shell, main, "Main reply.");
    let (_events, commands) = speaker(&shell, &mut popout);
    popout.simulate_keystrokes("secondary-shift-r");
    popout.run_until_parked();
    assert_eq!(commands.try_recv().unwrap(), "Detached reply.");
    assert!(main.debug_bounds("reading-player").is_none());
    assert!(popout.debug_bounds("reading-player").is_some());
    popout.dispatch_action(super::PauseReadAloud);
    popout.run_until_parked();
    assert_eq!(commands.try_recv().unwrap(), "pause");
    popout.update(|window, _| window.remove_window());
    main.run_until_parked();
    assert_eq!(commands.try_recv().unwrap(), "cancel");
}

#[gpui::test]
fn the_selection_menu_reads_all_selected_paragraphs_and_nothing_else(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1120.), px(860.)));
    reply(&shell, w, "**One**.\n\nTwo.\n\nThree.");
    let (events, commands) = speaker(&shell, w);
    click(w, "read-reply");
    w.run_until_parked();
    assert_eq!(commands.try_recv().unwrap(), "One.\nTwo.\nThree.");
    let paragraph = |w: &mut VisualTestContext, start| {
        events
            .try_send(Event::Word {
                start,
                end: start + 3,
            })
            .unwrap();
        w.run_until_parked();
        w.debug_bounds("reading-paragraph").unwrap()
    };
    let first = paragraph(w, 0);
    let second = paragraph(w, 5);
    let from = point(first.left() + px(1.), first.center().y);
    let to = second.center();
    w.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    w.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    w.run_until_parked();
    w.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    let selected = w.update(gpui_base::TextSelection::selected_text);
    assert_eq!(selected.trim(), "One.\n\nTwo.");
    let (done, selection) = speaker(&shell, w);
    let here = from + point(px(9.), px(0.));
    w.simulate_mouse_down(here, MouseButton::Right, Modifiers::default());
    w.simulate_mouse_up(here, MouseButton::Right, Modifiers::default());
    w.run_until_parked();
    w.simulate_keystrokes("down down down down down enter");
    w.run_until_parked();
    assert_eq!(selection.try_recv().unwrap(), "One.\nTwo.");
    done.try_send(Event::Finished).unwrap();
    w.run_until_parked();
    assert!(w.debug_bounds("reading-player").is_none());
}

#[gpui::test]
fn linked_replies_resume_at_the_paused_word_and_stop_on_thread_change(cx: &mut TestAppContext) {
    let (shell, _) = setup(cx);
    let (transcript, w) = cx.add_window_view(|_, _| ConnectedTranscript::default());
    w.simulate_resize(size(px(800.), px(500.)));
    let display = |w: &mut VisualTestContext, thread: &str, streaming| {
        let thread = t3_client::Thread {
            id: thread.into(),
            history: Default::default(),
            sessions: Default::default(),
            queue: vec![],
            messages: vec![Arc::new(t3_client::Message {
                thread_id: thread.into(),
                id: "same-id".into(),
                role: "assistant".into(),
                run_id: None,
                item: Default::default(),
                text: "From **there** on.".into(),
                streaming,
                attachments: vec![],
            })],
            activity: vec![],
            checkpoints: vec![],
            approvals: vec![],
            questions: vec![],
        };
        transcript.update(w, |view, cx| view.sync(&thread, None, cx));
        w.run_until_parked();
    };
    display(w, "first", true);
    assert!(w.debug_bounds("read-reply").is_none());
    display(w, "first", false);
    let (first, commands) = speaker(&shell, w);
    click(w, "read-reply");
    w.run_until_parked();
    assert_eq!(commands.try_recv().unwrap(), "From there on.");
    first.try_send(Event::Word { start: 5, end: 10 }).unwrap();
    w.run_until_parked();
    let at = w.debug_bounds("reading-paragraph").unwrap().center();
    w.simulate_event(gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(50.))),
        ..Default::default()
    });
    w.run_until_parked();
    assert!(w.debug_bounds("reading-follow").is_some());
    click(w, "reading-pause");
    assert_eq!(commands.try_recv().unwrap(), "pause");
    first.try_send(Event::Paused).unwrap();
    w.run_until_parked();
    let (second, next) = speaker(&shell, w);
    click(w, "reading-speed");
    w.run_until_parked();
    assert!(next.is_empty());
    click(w, "reading-resume");
    w.run_until_parked();
    assert_eq!(commands.try_recv().unwrap(), "cancel");
    assert_eq!(next.try_recv().unwrap(), "there on.");
    second.try_send(Event::Word { start: 0, end: 5 }).unwrap();
    let _ = first.try_send(Event::Finished);
    w.run_until_parked();
    assert!(w.debug_bounds("reading-pause").is_some());
    assert!(w.debug_bounds("reading-follow").is_some());
    display(w, "second", false);
    assert_eq!(next.try_recv().unwrap(), "cancel");
    assert!(w.debug_bounds("reading-player").is_none());
}

#[gpui::test]
fn reading_options_are_saved_with_dictation_off_and_previews_stop_on_leaving(
    cx: &mut TestAppContext,
) {
    let (shell, w) = setup(cx);
    let storage = tempfile::tempdir().unwrap();
    shell.update(w, |s, _| {
        s.preferences = Some(storage.path().join("spaces.json"));
        s.voice.reader.catalog = Catalog::Voices(vec![Choice {
            id: "test.voice".into(),
            name: "Test voice".into(),
        }]);
    });
    w.simulate_resize(size(px(1240.), px(940.)));
    w.update(|window, cx| shell.update(cx, |s, cx| s.open_panel(super::Panel::Voice, window, cx)));
    w.run_until_parked();
    click(w, "voice-enabled");
    w.run_until_parked();
    click(w, "reading-voice");
    w.run_until_parked();
    assert!(w.debug_bounds("reading-choice-0").is_some());
    w.simulate_input("TEST");
    w.run_until_parked();
    assert!(w.debug_bounds("reading-choice-0").is_none());
    click(w, "reading-choice-1");
    w.run_until_parked();
    click(w, "reading-rate-150");
    w.run_until_parked();
    click(w, "reading-skip-code");
    w.run_until_parked();
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(storage.path().join("voice.json")).unwrap()).unwrap();
    assert_eq!(stored["enabled"], false);
    assert_eq!(
        stored["reading"],
        serde_json::json!({
            "voice": "test.voice", "speed": 150, "skipCode": false
        })
    );
    let (_events, commands) = speaker(&shell, w);
    click(w, "reading-preview");
    w.run_until_parked();
    assert_eq!(commands.try_recv().unwrap(), super::PREVIEW);
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert_eq!(commands.try_recv().unwrap(), "cancel");
}
