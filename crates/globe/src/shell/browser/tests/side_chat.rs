use super::read_event;
use crate::shell::renders::Viewer;
use globe_core::session::{Command, Event, Outcome, SessionId};

fn allow_side_chats(parent: &gpui::Entity<crate::chat::Chat>, w: &mut gpui::VisualTestContext) {
    w.update(|window, cx| {
        parent.update(cx, |chat, cx| {
            chat.feed(
                vec![
                    Event::Sent(Command::Prompt("Explain the chart".into())),
                    Event::TurnStarted {
                        session: SessionId::new("00000000-1111-4222-8333-444444444444"),
                        model: "sonnet".into(),
                        cwd: String::new(),
                    },
                    Event::TurnFinished {
                        outcome: Outcome::Completed,
                    },
                ],
                window,
                cx,
            );
        });
    });
    w.run_until_parked();
    super::click(w, "handoff-toggle");
    w.run_until_parked();
    assert!(parent.read_with(w, |chat, _| chat.can_start_side_chat()));
}

#[test]
fn a_visual_selection_is_a_bounded_quote_without_an_attachment_or_command() {
    fn frame(value: serde_json::Value) -> Vec<u8> {
        let header = serde_json::to_vec(&value).unwrap();
        [(header.len() as u32).to_be_bytes().as_slice(), &header].concat()
    }
    let good = serde_json::json!({
        "kind":"selection", "thread":"one", "visual":"602c8772-b8ed-48fd-b978-f8bcd8b03d8a",
        "text":"A line\n/side another line"
    });
    let bytes = frame(good.clone());
    let mut stream = bytes.as_slice();
    assert!(read_event(&mut stream).unwrap().is_some());
    assert!(stream.is_empty());
    for (key, value) in [
        ("thread", "".into()),
        ("visual", "invalid".into()),
        ("text", " \n".into()),
        ("text", "bad\0quote".into()),
        ("text", "é".repeat(8193).into()),
        ("length", 1.into()),
        ("submit", true.into()),
    ] {
        let mut bad = good.clone();
        bad[key] = value;
        assert!(read_event(&mut frame(bad).as_slice()).is_err(), "{key}");
    }
}

#[gpui::test]
fn only_the_current_visual_opens_a_side_chat_draft(cx: &mut gpui::TestAppContext) {
    use super::super::VisualSelection;
    cx.executor().allow_parking();
    let (shell, w) = super::setup(cx);
    let (commands, requests) = async_channel::bounded(2);
    let parent = shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
    shell.update(w, |s, _| s.browser.commands = Some(commands));
    allow_side_chats(&parent, w);
    w.update(|window, cx| parent.update(cx, |chat, cx| chat.receive_partial_reply(window, cx)));
    w.simulate_input("Keep this draft");
    let thread = parent.read_with(w, |chat, _| chat.id().to_owned());
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_renders(window, cx);
            for document in ["<p>Earlier chart</p>", "<p>Updated chart</p>"] {
                s.render_html(thread.clone(), document.into(), Viewer::Static, window, cx)
                    .unwrap();
            }
        });
    });
    let selection = || {
        let request = serde_json::to_value(requests.try_recv().unwrap()).unwrap();
        assert_eq!(request["kind"], "html_render");
        assert!(request.get("interactive").is_none());
        VisualSelection {
            thread: thread.clone(),
            visual: request["selection"].as_str().unwrap().to_owned(),
            text: "Updated chart\n/side quoted".into(),
        }
    };
    let stale = selection();
    let current = selection();
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            assert!(s.quote_visual(stale, window, cx).is_err());
            let other = VisualSelection {
                thread: "other".into(),
                visual: current.visual.clone(),
                text: "Wrong thread".into(),
            };
            assert!(s.quote_visual(other, window, cx).is_err());
            s.quote_visual(current, window, cx).unwrap();
        })
    });
    crate::chat::tests::wait_for(w, "visual side chat", |w| {
        w.debug_bounds("side-chat-bar").is_some()
    });
    let child = shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
    assert_ne!(parent, child);
    child.read_with(w, |chat, cx| {
        assert_eq!(chat.typed(cx), "> Updated chart\n> /side quoted\n\n");
        assert!(chat.turns().is_empty());
    });
    parent.read_with(w, |chat, cx| {
        assert_eq!(chat.typed(cx), "Keep this draft");
        assert!(chat.summary().at_work);
    });
}

#[gpui::test]
fn running_a_saved_visual_offline_revokes_the_static_quote_and_never_grants_chat_access(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::VisualSelection;
    let (shell, w) = super::setup(cx);
    let (commands, requests) = async_channel::bounded(2);
    let parent = shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
    allow_side_chats(&parent, w);
    w.update(|window, cx| parent.update(cx, |chat, cx| chat.receive_partial_reply(window, cx)));
    w.simulate_input("Untouched");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.browser.commands = Some(commands);
            let thread = parent.read(cx).id().to_owned();
            let document = "<button>Count</button><script>let count = 0</script>";
            assert!(
                s.render_html(
                    thread.clone(),
                    document.into(),
                    Viewer::Interactive,
                    window,
                    cx
                )
                .is_err()
            );
            s.open_renders(window, cx);
            for viewer in [Viewer::Static, Viewer::Interactive] {
                s.render_html(thread.clone(), document.into(), viewer, window, cx)
                    .unwrap();
            }
            let next = || serde_json::to_value(requests.try_recv().unwrap()).unwrap();
            let plain = next();
            assert!(plain.get("interactive").is_none());
            let stale = VisualSelection {
                thread: thread.clone(),
                visual: plain["selection"].as_str().unwrap().to_owned(),
                text: "Old chart".into(),
            };
            let interactive = next();
            assert_eq!(interactive["kind"], "html_render");
            assert_eq!(interactive["thread"], thread);
            assert_eq!(interactive["document"], document);
            assert_eq!(interactive["interactive"], true);
            assert!(interactive.get("selection").is_none());
            assert!(s.quote_visual(stale, window, cx).is_err());
            assert_eq!(parent.read(cx).typed(cx), "Untouched");
        });
    });
}
